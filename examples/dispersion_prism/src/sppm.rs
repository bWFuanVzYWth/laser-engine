use crate::{Result, prism_scene::Triangle};
use laser_vulkan::RayComputeDispatch;

const SORT_TILE: u32 = 256;
const PIXEL_BYTES: u64 = 32;
const PHOTON_BYTES: u64 = 48;
const KEY_BYTES: u64 = 8;

/// 一轮仅发射一个光子批次。网格尺度、光子缓冲与派发序列在渲染期间保持稳定。
pub(super) struct Settings {
    photon_count: u32,
    sorted_count: u32,
    initial_radius: f32,
}

impl Settings {
    /// 从三角形全局包围盒选择有限半径。网格坐标在整个场景上须可由有符号 32 位表示。
    pub fn new(photon_count: u32, radius: Option<f32>, triangles: &[Triangle]) -> Result<Self> {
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
        Ok(Self {
            initial_radius,
            photon_count,
            sorted_count: photon_count.next_power_of_two(),
        })
    }

    /// 排序索引和光子记录的共享缓存大小，适用于只读种子查询。
    pub fn photon_bytes(&self) -> u64 {
        KEY_BYTES * u64::from(self.sorted_count) + PHOTON_BYTES * u64::from(self.photon_count)
    }

    /// 与 shader 的布局一致，依次为排序索引、光子记录和逐像素历史。
    pub fn workspace_bytes(&self, width: usize, height: usize) -> Result<u64> {
        let pixels = (width as u64)
            .checked_mul(height as u64)
            .and_then(|n| n.checked_mul(PIXEL_BYTES))
            .ok_or("SPPM pixel workspace overflow")?;
        let total = pixels
            .checked_add(self.photon_bytes())
            .ok_or("SPPM workspace overflow")?;
        if total > u64::from(u32::MAX) {
            return Err("SPPM workspace exceeds shader address range".into());
        }
        Ok(total)
    }

    /// 推送的前三项分别是实存光子数、排序长度和半径位模式。
    pub fn params(&self) -> [u32; 4] {
        [
            self.photon_count,
            self.sorted_count,
            self.initial_radius.to_bits(),
            0,
        ]
    }

    /// 先在工作组内排序，再做跨组归并。小于一个工作组的归并尾部在共享内存完成。
    pub fn sort_dispatches(&self) -> Vec<RayComputeDispatch> {
        let groups = [self.sorted_count / SORT_TILE, 1, 1];
        let step = |width, stride| RayComputeDispatch {
            groups,
            constants: [self.photon_count, width, stride, 0],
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
        result
    }
}
