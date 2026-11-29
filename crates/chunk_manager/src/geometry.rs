//! 各级使用独立的最近网格锚点，区块边长为 `2^lod` 个 LOD0 单位。
//! 半格位置向正方向舍入；负坐标采用向负无穷取整。球与区块闭包相交时保留区块，
//! 因而相切的两侧均可入选；实际所有权仍按区块的半开空间划分。
//!
//! 游标不分配内存。一次推进至多检查一个区块候选或一行区间，空候选和阶段切换也显式返回，
//! 规划器记录推进次数以测量工作量。

#[path = "geometry_difference.rs"]
mod difference;
#[path = "geometry_roots.rs"]
mod roots;
pub use difference::{LevelDiffCursor, RootChange, RootDiffCursor};
pub use roots::RootCursor;

/// 层级、球半径和状态容量的输入错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// 层数不在 `1..=31`。
    #[error("LOD count must be in 1..=31")]
    LodCount,
    /// 每层半径小于四个本级区块。
    #[error("LOD radius must be at least four chunks")]
    Radius,
    /// 根据配置推导的状态容量无法表示。
    #[error("capacity out of range")]
    Capacity,
    /// 目标坐标超出 [`Target::LIMIT`]。
    #[error("target coordinates out of range")]
    Coordinates,
    /// 半开边界必须在每轴满足最小值小于最大值。
    #[error("empty chunk bounds")]
    Bounds,
    /// 动态配置不能改变已分配的层数。
    #[error("reconfiguration cannot change LOD count")]
    Storage,
}

/// 以 LOD0 网格为单位的整数半开空间边界。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bounds {
    minimum: [i64; 3],
    maximum: [i64; 3],
}

impl Bounds {
    /// 校验三轴均非空；允许负坐标，不分配内存。
    pub const fn new(minimum: [i64; 3], maximum: [i64; 3]) -> Result<Self, ConfigError> {
        let mut axis = 0;
        while axis < 3 {
            if minimum[axis] >= maximum[axis] {
                return Err(ConfigError::Bounds);
            }
            axis += 1;
        }
        Ok(Self { minimum, maximum })
    }

    /// 包含的最小网格角。
    pub const fn minimum(self) -> [i64; 3] {
        self.minimum
    }

    /// 不包含的最大网格角。
    pub const fn maximum(self) -> [i64; 3] {
        self.maximum
    }

    /// `self \ other` 的至多六个互不重叠的非空半开盒，按轴顺序返回。
    ///
    /// 仅比较端点，不计算跨度或体积，因此也支持 i64 两端；不分配或遍历内部网格。
    pub fn difference(self, other: Self) -> impl ExactSizeIterator<Item = Self> {
        let mut boxes = [self; 6];
        let mut count = 0;
        let low = std::array::from_fn::<_, 3, _>(|i| self.minimum[i].max(other.minimum[i]));
        let high = std::array::from_fn::<_, 3, _>(|i| self.maximum[i].min(other.maximum[i]));
        if (0..3).any(|i| low[i] >= high[i]) {
            count = 1;
        } else {
            let mut middle = self;
            for axis in 0..3 {
                if middle.minimum[axis] < low[axis] {
                    let mut slab = middle;
                    slab.maximum[axis] = low[axis];
                    boxes[count] = slab;
                    count += 1;
                    middle.minimum[axis] = low[axis];
                }
                if high[axis] < middle.maximum[axis] {
                    let mut slab = middle;
                    slab.minimum[axis] = high[axis];
                    boxes[count] = slab;
                    count += 1;
                    middle.maximum[axis] = high[axis];
                }
            }
        }
        boxes.into_iter().take(count)
    }

    /// 区块与边界是否有正体积交集；相切不算相交。
    pub const fn intersects(self, chunk: Chunk) -> bool {
        if chunk.lod > 30 {
            return false;
        }
        let scale = 1_i128 << chunk.lod;
        let mut axis = 0;
        while axis < 3 {
            let lower = chunk.coord[axis] as i128 * scale;
            if lower >= self.maximum[axis] as i128 || lower + scale <= self.minimum[axis] as i128 {
                return false;
            }
            axis += 1;
        }
        true
    }
}

/// 与物理单位无关的三维层级配置。
///
/// `radius` 以各自层级的区块边长为单位，外层根球额外保留两个区块。
/// 构造本身不分配内存；状态可按各层几何范围推导预留容量。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    lod_count: u8,
    radius: u32,
    bounds: Option<Bounds>,
}

impl Config {
    /// 校验层数和半径；构造不分配内存。
    pub const fn new(lod_count: u8, radius: u32) -> Result<Self, ConfigError> {
        if lod_count == 0 || lod_count > 31 {
            return Err(ConfigError::LodCount);
        }
        if radius < 4 {
            return Err(ConfigError::Radius);
        }
        Ok(Self {
            lod_count,
            radius,
            bounds: None,
        })
    }

    /// 包含 LOD0 的层数。
    pub const fn lod_count(self) -> u8 {
        self.lod_count
    }

    /// 最大层级，区块边长为 `2^max_lod` 个 LOD0 单位。
    pub const fn max_lod(self) -> u8 {
        self.lod_count - 1
    }

    /// 各级球半径，以对应层级的区块边长为单位。
    pub const fn radius(self) -> u32 {
        self.radius
    }

    /// 按层返回两份目标区域所需的槽位保守上界。未配置的层为零。
    ///
    /// 根按本层根球计数，子节点按上一层细分球计数。有限边界裁剪对应的根或父区块，
    /// 一个被细分的父区块仍预留完整八子家族。球半径不超过 32 时使用精确计数，
    /// 更大半径使用解析上界。计算只访问各层的投影边界，不枚举区块。
    /// 延迟确认与多次目标变化可以使更多区域同时存活，此时按容量等待。
    ///
    /// # Errors
    ///
    /// 任一层或合计的槽位上界超出 `usize` 时返回 [`ConfigError::Capacity`]。
    pub fn pool_limits(self) -> Result<[usize; 31], ConfigError> {
        let mut limits = [0; 31];
        let top = usize::from(self.max_lod());
        let radius = u128::from(self.radius);
        let root_limit = sphere_box_count(radius + 2).min(self.projected_volume(top));
        let split_limit = sphere_box_count(radius);
        limits[top] = usize::try_from(2 * root_limit).map_err(|_| ConfigError::Capacity)?;
        let mut total = limits[top];
        for (lod, limit) in limits[..top].iter_mut().enumerate() {
            let parents = split_limit.min(self.projected_volume(lod + 1));
            *limit = usize::try_from(16 * parents).map_err(|_| ConfigError::Capacity)?;
            total = total.checked_add(*limit).ok_or(ConfigError::Capacity)?;
        }
        Ok(limits)
    }

    fn projected_volume(self, lod: usize) -> u128 {
        let Some(bounds) = self.bounds else {
            return u128::MAX;
        };
        let scale = 1_i64 << lod;
        (0..3).fold(1_u128, |volume, axis| {
            let minimum = bounds.minimum[axis].div_euclid(scale);
            let maximum = (bounds.maximum[axis] - 1).div_euclid(scale);
            volume.saturating_mul(u128::from(maximum.abs_diff(minimum)) + 1)
        })
    }

    /// 返回替换后的有效半径，不改变层数或边界。
    pub const fn with_radius(mut self, radius: u32) -> Result<Self, ConfigError> {
        if radius < 4 {
            return Err(ConfigError::Radius);
        }
        self.radius = radius;
        Ok(self)
    }

    /// 限制根分配及内部细分；完整八子家族仍保留边界外的叶。
    ///
    /// 这里不裁剪网格，宿主应为不相交的边界外孩子构建空资源。
    pub const fn with_bounds(mut self, bounds: Option<Bounds>) -> Self {
        self.bounds = bounds;
        self
    }

    /// 当前可选的有限空间边界。
    pub const fn bounds(self) -> Option<Bounds> {
        self.bounds
    }

    /// 区块是否与配置边界相交；无边界时接受所有有效层。
    pub const fn intersects_bounds(self, chunk: Chunk) -> bool {
        if chunk.lod >= self.lod_count {
            return false;
        }
        match self.bounds {
            Some(bounds) => bounds.intersects(chunk),
            None => true,
        }
    }

    /// 目标在指定层的最近整数锚点。
    ///
    /// # Panics
    ///
    /// `lod` 不在配置范围内时 panic。
    pub const fn anchor(self, target: Target, lod: u8) -> [i64; 3] {
        assert!(lod < self.lod_count, "LOD 超出配置范围");
        anchor(target, lod)
    }

    /// 非最细区块与本级目标球相交时要求细分。
    ///
    /// LOD0 和不存在的层返回 `false`；本接口只决定目标几何，不检查异步资源。
    pub const fn should_split(self, chunk: Chunk, target: Target) -> bool {
        chunk.lod != 0
            && chunk.lod < self.lod_count
            && self.intersects_bounds(chunk)
            && intersects(chunk.coord, anchor(target, chunk.lod), self.radius as u64)
    }

    /// 区块是否属于最高层根球；其他层返回 `false`。
    ///
    /// 根球采用 `radius + 2`，为内部细分保留外围覆盖。
    pub const fn contains_root(self, chunk: Chunk, target: Target) -> bool {
        chunk.lod == self.max_lod()
            && self.intersects_bounds(chunk)
            && intersects(
                chunk.coord,
                anchor(target, chunk.lod),
                self.radius as u64 + 2,
            )
    }

    /// 目标到区块 AABB 的距离平方，以 LOD0 单位计。
    ///
    /// 此处使用原始目标位置，而非各级锚点。无效层或无法用 `u128` 表示的
    /// 极远外部区块返回 `u128::MAX`；游标产生的合法区块不会饱和。
    pub const fn distance2(self, chunk: Chunk, target: Target) -> u128 {
        if chunk.lod >= self.lod_count {
            return u128::MAX;
        }
        let scale = 1_i128 << chunk.lod;
        let mut result = 0_u128;
        let mut axis = 0;
        while axis < 3 {
            let lower = chunk.coord[axis] as i128 * scale;
            let upper = lower + scale;
            let point = target.coord[axis] as i128;
            let delta = if point < lower {
                (lower - point) as u128
            } else if point > upper {
                (point - upper) as u128
            } else {
                0
            };
            result = result.saturating_add(delta.saturating_mul(delta));
            axis += 1;
        }
        result
    }
}

const EXACT_SPHERE_BOX_COUNTS: [u32; 33] = {
    let mut counts = [0; 33];
    let mut radius = 0_u32;
    while (radius as usize) < counts.len() {
        let limit = radius * radius;
        let mut y = 0;
        while y <= radius {
            let mut z = 0;
            while y * y + z * z <= limit {
                // 每个非负距离沿每轴对应两个区块，距离为零的也包括锚点两侧。
                let x_count = (limit - y * y - z * z).isqrt() + 1;
                counts[radius as usize] += 8 * x_count;
                z += 1;
            }
            y += 1;
        }
        radius += 1;
    }
    counts
};

fn sphere_box_count(radius: u128) -> u128 {
    if radius < EXACT_SPHERE_BOX_COUNTS.len() as u128 {
        return u128::from(EXACT_SPHERE_BOX_COUNTS[radius as usize]);
    }

    // 与球相交的单位立方体并集落入半径 r + √3 的球。用 7/4 和 22/7
    // 分别上界 √3 和 π，再与轴对齐包围盒的体积取较小值。
    let sphere = 88 * (4 * radius + 7).pow(3) / (21 * 64);
    sphere.min((2 * radius + 2).pow(3))
}

/// 稳定区块身份；坐标以本级区块为单位，与资源版本无关。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Chunk {
    /// 区块最小角的整数网格坐标，负坐标同样有效。
    pub coord: [i64; 3],
    /// 层级；有效范围由 [`Config::lod_count`] 限定。
    pub lod: u8,
}

impl Chunk {
    /// 保存区块身份；几何查询会拒绝超出配置的层级。
    pub const fn new(coord: [i64; 3], lod: u8) -> Self {
        Self { coord, lod }
    }
}

/// 已校验的观察目标，以 LOD0 整数网格坐标表示。
///
/// 调用方负责物理单位换算；格内移动无需提交新目标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    coord: [i64; 3],
}

impl Target {
    /// 每轴允许的绝对值上界；为最大半径和层级的几何运算保留余量。
    pub const LIMIT: i64 = 1_i64 << 50;

    /// 校验三轴坐标；任一绝对值超出 [`Self::LIMIT`] 时返回输入错误。
    pub const fn new(coord: [i64; 3]) -> Result<Self, ConfigError> {
        let mut axis = 0;
        while axis < 3 {
            if coord[axis] < -Self::LIMIT || coord[axis] > Self::LIMIT {
                return Err(ConfigError::Coordinates);
            }
            axis += 1;
        }
        Ok(Self { coord })
    }

    /// 原始 LOD0 整数坐标。
    pub const fn coords(self) -> [i64; 3] {
        self.coord
    }
}

/// 一次有界游标推进；`Progress` 同样消耗一个规划工作单位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorStep<T> {
    /// 本次只排除了候选或切换阶段，尚有后续工作。
    Progress,
    /// 本次产生一个有效结果。
    Item(T),
    /// 全部工作已结束；后续推进仍返回此值。
    Done,
}

const fn axis_distance(cell: i64, point: i64) -> u128 {
    let lower = cell as i128;
    let upper = lower + 1;
    let point = point as i128;
    if point < lower {
        (lower - point) as u128
    } else if point > upper {
        (point - upper) as u128
    } else {
        0
    }
}

const fn anchor(target: Target, lod: u8) -> [i64; 3] {
    if lod == 0 {
        return target.coord;
    }
    let scale = 1_i64 << lod;
    let half = scale / 2;
    let mut result = [0; 3];
    let mut axis = 0;
    while axis < 3 {
        result[axis] = (target.coord[axis] + half).div_euclid(scale);
        axis += 1;
    }
    result
}

const fn intersects(coord: [i64; 3], center: [i64; 3], radius: u64) -> bool {
    let limit = radius as u128 * radius as u128;
    let mut distance = 0_u128;
    let mut axis = 0;
    while axis < 3 {
        let delta = axis_distance(coord[axis], center[axis]);
        if delta > radius as u128 {
            return false;
        }
        distance += delta * delta;
        axis += 1;
    }
    distance <= limit
}
