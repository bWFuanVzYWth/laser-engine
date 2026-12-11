use crate::MAX_BOUNCES;
use laser_vulkan::{Error, RayComputeDispatch, RayProgramVariants, Result};

const SORT_TILE: u32 = 256;
const KEY_BYTES: u64 = 8;
const VERTEX_BYTES: u64 = 80;
const QUERY_BYTES: u64 = 16;
const LEAF_WIDTH: u32 = 8;
const BOUNDS_BYTES: u64 = 32;
const MIN_MORTON_EXTENT: f32 = 0.004;

/// `vcm::Iteration` 的宿主布局。必须放在渲染 uniform 的起始位置，
/// 供索引 compute 与两个 raygen 读取同一轮的样本编号和半径。
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Iteration {
    /// 样本计数低字、反弹上限、样本计数高字和采样种子。
    pub frame: [u32; 4],
    cache: [u32; 4],
    morton_origin: [f32; 4],
    morton_scale: [f32; 4],
    radius_origin: [f32; 4],
    radius_gradient: [f32; 4],
}

impl Iteration {
    /// 用相机前向深度乘以 `radius_per_depth` 得到首轮世界空间半径。
    /// 该轮的发射、索引和相机阶段必须使用同一份参数。
    pub fn set_pixel_radius(
        &mut self,
        origin: [f32; 3],
        forward: [f32; 3],
        radius_per_depth: f32,
    ) -> Result<()> {
        let length = forward.iter().map(|x| x * x).sum::<f32>().sqrt();
        let gradient = forward.map(|x| x / length * radius_per_depth);
        if !(radius_per_depth.is_finite()
            && radius_per_depth > 0.
            && length.is_normal()
            && origin.iter().chain(&gradient).all(|x| x.is_finite()))
        {
            return Err(Error::InvalidInput("invalid VCM pixel radius projection"));
        }
        self.radius_origin = [origin[0], origin[1], origin[2], 0.];
        self.radius_gradient = [gradient[0], gradient[1], gradient[2], radius_per_depth];
        Ok(())
    }
}

/// 只拥有初始化时生成的派发序列和缓存布局。GPU 工作区由录制渲染的会话独占。
/// 每条光路占用一个按 2 的幂对齐的槽块，RTNN 按固定叶容量构建。
pub struct Cache {
    iteration: Iteration,
    bounds_offset: u64,
    leaf_capacity: u32,
    workspace_bytes: u64,
    dispatches: Vec<RayComputeDispatch>,
}

impl Cache {
    /// 用世界空间位置包围盒决定 Morton 编码映射，并验证所有缓存地址可由 shader 表示。
    pub fn new(
        light_paths: u32,
        path_vertices: u32,
        positions: impl IntoIterator<Item = [f32; 3]>,
    ) -> Result<Self> {
        if light_paths < SORT_TILE {
            return Err(Error::InvalidInput("VCM requires at least 256 light paths"));
        }
        if !path_vertices.is_power_of_two() || path_vertices > MAX_BOUNCES {
            return Err(Error::InvalidInput(
                "VCM path vertex capacity must be a power of two up to 256",
            ));
        }
        let mut low = [f32::INFINITY; 3];
        let mut high = [f32::NEG_INFINITY; 3];
        for position in positions {
            if position.iter().any(|coordinate| !coordinate.is_finite()) {
                return Err(Error::InvalidInput("non-finite VCM scene position"));
            }
            for axis in 0..3 {
                low[axis] = low[axis].min(position[axis]);
                high[axis] = high[axis].max(position[axis]);
            }
        }
        let mut origin = [0.; 4];
        let mut scale = [0.; 4];
        for axis in 0..3 {
            let extent = high[axis] - low[axis];
            if !(extent >= 0. && extent.is_finite()) {
                return Err(Error::InvalidInput("invalid VCM scene bounds"));
            }
            origin[axis] = low[axis];
            scale[axis] = 1024. / extent.max(MIN_MORTON_EXTENT);
        }
        let vertex_slots = light_paths
            .checked_mul(path_vertices)
            .ok_or(Error::InvalidInput("VCM vertex count overflow"))?;
        let sorted = vertex_slots
            .checked_next_power_of_two()
            .ok_or(Error::InvalidInput("VCM sort count overflow"))?;
        let leaf_capacity = sorted / LEAF_WIDTH;
        let bounds_offset =
            u64::from(sorted) * KEY_BYTES + u64::from(vertex_slots) * (VERTEX_BYTES + QUERY_BYTES);
        let workspace_bytes = bounds_offset + u64::from(leaf_capacity) * BOUNDS_BYTES;
        if workspace_bytes > u64::from(u32::MAX) {
            return Err(Error::InvalidInput(
                "VCM workspace exceeds shader address range",
            ));
        }
        Ok(Self {
            iteration: Iteration {
                frame: [0; 4],
                cache: [light_paths, sorted, vertex_slots, 0],
                morton_origin: origin,
                morton_scale: scale,
                ..Default::default()
            },
            bounds_offset,
            leaf_capacity,
            workspace_bytes,
            dispatches: index_dispatches(sorted, vertex_slots, leaf_capacity),
        })
    }

    /// 返回固定大小的 GPU 工作区，包含槽、排序键、查询记录及 AABB 表。
    pub fn workspace_bytes(&self) -> u64 {
        self.workspace_bytes
    }

    /// 返回缓存配置固定后的参数。渲染会话在提交前填写 `frame` 和相机投影。
    pub fn iteration(&self) -> Iteration {
        self.iteration
    }

    /// 在发射与相机 pass 之间插入索引及 RTNN 构建。调用方在提交前分配工作区，
    /// 两个 pass 须共用这份缓存布局和同一轮的 [`Iteration`]。
    pub fn configure<'a>(
        &'a self,
        program: RayProgramVariants<'a>,
        camera: &'a [&'a [u8]; 1],
    ) -> RayProgramVariants<'a> {
        program
            .with_ray_passes(camera)
            .with_compute_sequence_before(
                0,
                include_bytes!(concat!(env!("OUT_DIR"), "/vcm_index.spv")),
                &self.dispatches,
            )
            .with_aabb_query(self.bounds_offset, self.leaf_capacity)
    }
}

fn index_dispatches(sorted: u32, slots: u32, leaves: u32) -> Vec<RayComputeDispatch> {
    let tiles = sorted / SORT_TILE;
    let columns = tiles.min(32768);
    let groups = [columns, tiles / columns, 1];
    let step = |width, stride| RayComputeDispatch {
        groups,
        constants: [slots, width, stride, columns * SORT_TILE],
    };
    let mut result = vec![step(SORT_TILE, 0)];
    let mut width = 2 * SORT_TILE;
    while width <= sorted {
        let mut stride = width / 2;
        while stride >= SORT_TILE / 2 {
            result.push(step(width, stride));
            stride >>= 1;
        }
        width <<= 1;
    }
    let index = |count: u32, stage| {
        let tiles = count.div_ceil(SORT_TILE);
        let columns = tiles.min(32768);
        RayComputeDispatch {
            groups: [columns, tiles.div_ceil(columns), 1],
            constants: [slots, sorted, stage, columns * SORT_TILE],
        }
    };
    result.push(index(slots, u32::MAX));
    result.push(index(leaves, u32::MAX - 1));
    result
}
