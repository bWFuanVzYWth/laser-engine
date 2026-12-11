use crate::{Result, VcmIndex, prism_scene::Triangle};
use laser_vulkan::RayComputeDispatch;

const SORT_TILE: u32 = 256;
const PIXEL_BYTES: u64 = 32;
const PHOTON_BYTES: u64 = 48;
// 与 vcm_cache_layout.inc.slang 保持一致。
const VCM_VERTEX_BYTES: u64 = 80;
const VCM_QUERY_BYTES: u64 = 16;
const VCM_DIRECTORY_ENTRIES: u32 = (1 << 14) + 1;
const KEY_BYTES: u64 = 8;
const VCM_LEAF_WIDTH: u32 = 8;
const VCM_BOUNDS_BYTES: u64 = 32;

/// 一轮仅发射一个光子批次。网格尺度、光子缓冲与派发序列在渲染期间保持稳定。
pub(super) struct Settings {
    photon_count: u32,
    vertex_slots: u32,
    vcm_index: Option<VcmIndex>,
    sorted_count: u32,
    initial_radius: f32,
    photon_origin: [f32; 4],
    photon_scale: [f32; 4],
}

impl Settings {
    /// 从三角形全局包围盒选择有限半径。网格坐标在整个场景上须可由有符号 32 位表示。
    pub fn new(
        photon_count: u32,
        radius: Option<f32>,
        triangles: &[Triangle],
        vcm_path_vertices: Option<u32>,
        index: VcmIndex,
    ) -> Result<Self> {
        let mut low = [f32::INFINITY; 3];
        let mut high = [f32::NEG_INFINITY; 3];
        for position in triangles.iter().flatten() {
            for axis in 0..3 {
                low[axis] = low[axis].min(position[axis]);
                high[axis] = high[axis].max(position[axis]);
            }
        }
        let squared_diagonal = (0..3).map(|i| (high[i] - low[i]).powi(2)).sum::<f32>();
        let initial_radius = radius.unwrap_or(0.01 * squared_diagonal.sqrt());
        let largest_coordinate = low.into_iter().chain(high).map(f32::abs).fold(0., f32::max);
        if !(initial_radius.is_finite()
            && initial_radius > 0.
            && (initial_radius * initial_radius).is_normal()
            && largest_coordinate / initial_radius < 1e9)
        {
            return Err(
                "SPPM radius must be finite, positive and representable on the grid".into(),
            );
        }
        if let Some(vertices) = vcm_path_vertices {
            if !vertices.is_power_of_two() {
                return Err("VCM path vertex capacity must be a power of two".into());
            }
            let eta = std::f32::consts::PI * initial_radius * initial_radius * photon_count as f32;
            if !(eta * eta).is_normal() {
                return Err("VCM merging density exceeds shader float range".into());
            }
        }
        let vertex_slots = photon_count
            .checked_mul(vcm_path_vertices.unwrap_or(1))
            .ok_or("Photon vertex count overflow")?;
        let sorted_count = vertex_slots
            .checked_next_power_of_two()
            .ok_or("Photon sort count overflow")?;
        let mut photon_origin = [0.; 4];
        let mut photon_scale = [0.; 4];
        photon_origin[..3].copy_from_slice(&low);
        for axis in 0..3 {
            photon_scale[axis] = 1024. / (high[axis] - low[axis]).max(initial_radius);
        }
        let settings = Self {
            initial_radius,
            photon_count,
            vertex_slots,
            vcm_index: vcm_path_vertices.map(|_| index),
            sorted_count,
            photon_origin,
            photon_scale,
        };
        settings.workspace_bytes(0, 0)?;
        Ok(settings)
    }

    /// 光子缓存大小，包含排序索引、光子记录及 VCM 合并查询目录和候选数据。
    pub fn photon_bytes(&self) -> u64 {
        let keys = KEY_BYTES * u64::from(self.sorted_count);
        let slots = u64::from(self.vertex_slots);
        let Some(index) = self.vcm_index else {
            return keys + PHOTON_BYTES * slots;
        };
        let leaves = u64::from(self.leaf_capacity());
        self.index_base()
            + match index {
                VcmIndex::Hash => 4 * u64::from(VCM_DIRECTORY_ENTRIES),
                VcmIndex::Rtnn => VCM_BOUNDS_BYTES * leaves,
            }
    }

    /// 空间索引及 AABB 表在同一个光子工作区内，起点与 shader 布局相同。
    pub fn index_base(&self) -> u64 {
        KEY_BYTES * u64::from(self.sorted_count)
            + (VCM_VERTEX_BYTES + VCM_QUERY_BYTES) * u64::from(self.vertex_slots)
    }

    /// 层次索引用固定宽度的叶，覆盖排序容量。
    pub fn leaf_capacity(&self) -> u32 {
        self.sorted_count / VCM_LEAF_WIDTH
    }

    /// Morton 编码的场景原点和非退化的各轴缩放。
    pub fn morton_params(&self) -> ([f32; 4], [f32; 4]) {
        (self.photon_origin, self.photon_scale)
    }

    /// 先分配光子缓存，再为使用逐像素历史的 SPPM 分配空间。
    pub fn workspace_bytes(&self, width: usize, height: usize) -> Result<u64> {
        let pixels = (width as u64)
            .checked_mul(height as u64)
            .and_then(|n| n.checked_mul(PIXEL_BYTES))
            .ok_or("SPPM pixel workspace overflow")?;
        let total = pixels
            .checked_add(self.photon_bytes())
            .ok_or("SPPM workspace overflow")?;
        if total > u64::from(u32::MAX) {
            return Err("Photon workspace exceeds shader address range".into());
        }
        Ok(total)
    }

    /// 依次传递发射路径数、排序长度、半径位模式和顶点槽数。
    pub fn params(&self) -> [u32; 4] {
        [
            self.photon_count,
            self.sorted_count,
            self.initial_radius.to_bits(),
            self.vertex_slots,
        ]
    }

    /// 先排序和跨组归并，再为 VCM 构建查询目录及连续候选数据。
    pub fn sort_dispatches(&self) -> Vec<RayComputeDispatch> {
        let tiles = self.sorted_count / SORT_TILE;
        let columns = tiles.min(32768);
        let groups = [columns, tiles / columns, 1];
        let step = |width, stride| RayComputeDispatch {
            groups,
            constants: [self.vertex_slots, width, stride, columns * SORT_TILE],
        };
        let mut result = vec![step(SORT_TILE, 0)];
        let mut width = 2 * SORT_TILE;
        while width <= self.sorted_count {
            let mut stride = width / 2;
            while stride >= SORT_TILE / 2 {
                result.push(step(width, stride));
                stride >>= 1;
            }
            width <<= 1;
        }
        if let Some(index) = self.vcm_index {
            let build = |count: u32, op| {
                let tiles = count.div_ceil(SORT_TILE);
                let columns = tiles.min(32768);
                RayComputeDispatch {
                    groups: [columns, tiles.div_ceil(columns), 1],
                    constants: [
                        self.vertex_slots,
                        self.sorted_count,
                        op,
                        columns * SORT_TILE,
                    ],
                }
            };
            result.push(build(
                self.vertex_slots.max(VCM_DIRECTORY_ENTRIES),
                u32::MAX,
            ));
            if index == VcmIndex::Rtnn {
                result.push(build(self.leaf_capacity(), u32::MAX - 1));
            }
        }
        result
    }
}
