use crate::MAX_BOUNCES;
use laser_vulkan::{Error, RayProgramVariants, Result};

const VERTEX_BYTES: u64 = 64;
const CONNECTION_BYTES: u64 = 16;
const BOUNDS_BYTES: u64 = 24;

/// `vcm::Iteration` 的宿主布局。必须放在渲染 uniform 的起始位置，
/// 供两个 raygen 读取同一轮的样本编号和半径。
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Iteration {
    /// 样本计数低字、反弹上限、样本计数高字和采样种子。
    pub frame: [u32; 4],
    cache: [u32; 4],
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

/// GPU 工作区由录制渲染的会话独占。每条光路占用一个按 2 的幂对齐的槽块，
/// 每个顶点槽对应同编号的 RTNN 图元，空槽也占用构建容量。
pub struct Cache {
    iteration: Iteration,
    bounds: [[f32; 3]; 2],
}

impl Cache {
    /// 每槽顶点、连接和 AABB 在同一工作区的总字节数，供宿主按设备限制规划容量。
    pub const SLOT_BYTES: u64 = VERTEX_BYTES + CONNECTION_BYTES + BOUNDS_BYTES;

    /// 检查场景位置范围以及所有缓存地址是否可由 shader 表示。
    pub fn new(
        light_paths: u32,
        path_vertices: u32,
        positions: impl IntoIterator<Item = [f32; 3]>,
    ) -> Result<Self> {
        if light_paths < 256 {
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
        for axis in 0..3 {
            let extent = high[axis] - low[axis];
            if !(extent >= 0. && extent.is_finite()) {
                return Err(Error::InvalidInput("invalid VCM scene bounds"));
            }
        }
        let vertex_slots = light_paths
            .checked_mul(path_vertices)
            .ok_or(Error::InvalidInput("VCM vertex count overflow"))?;
        let bounds_offset = u64::from(vertex_slots) * (VERTEX_BYTES + CONNECTION_BYTES);
        let workspace_bytes = bounds_offset + u64::from(vertex_slots) * BOUNDS_BYTES;
        if workspace_bytes > u64::from(u32::MAX) {
            return Err(Error::InvalidInput(
                "VCM workspace exceeds shader address range",
            ));
        }
        Ok(Self {
            bounds: [low, high],
            iteration: Iteration {
                frame: [0; 4],
                cache: [
                    light_paths,
                    path_vertices,
                    vertex_slots,
                    bounds_offset as u32,
                ],
                ..Default::default()
            },
        })
    }

    /// 创建时验证过的场景包围盒，可用于无限光源发射平面的投影。
    pub fn bounds(&self) -> [[f32; 3]; 2] {
        self.bounds
    }

    /// 返回固定大小的 GPU 工作区，包含光路顶点、连接附加数据和逐槽 AABB 表。
    pub fn workspace_bytes(&self) -> u64 {
        let [_, _, slots, offset] = self.iteration.cache;
        u64::from(offset) + u64::from(slots) * BOUNDS_BYTES
    }

    /// 返回缓存配置固定后的参数。渲染会话在提交前填写 `frame` 和相机投影。
    pub fn iteration(&self) -> Iteration {
        self.iteration
    }

    /// 在发射与相机 pass 之间构建 RTNN。发射 pass 须写完所有槽的 AABB，
    /// 两个 pass 须共用这份缓存布局和同一轮的 [`Iteration`]。
    pub fn configure<'a>(
        &self,
        program: RayProgramVariants<'a>,
        camera: &'a [&'a [u8]; 1],
    ) -> RayProgramVariants<'a> {
        let [paths, _, slots, offset] = self.iteration.cache;
        let width = paths.min(1024);
        program
            .with_main_extent(width, paths.div_ceil(width))
            .with_ray_passes(camera)
            .with_aabb_query(u64::from(offset), slots)
    }
}
