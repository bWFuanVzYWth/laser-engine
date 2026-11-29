//! 枚举移动前后三维需求范围的差集。
use super::{Chunk, Config, CursorStep, Target, axis_distance};

/// 同层两个目标球之间的集合变化。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootChange {
    /// 新目标需要、旧目标不需要的区块。
    Enter(Chunk),
    /// 旧目标需要、新目标不需要的区块。
    Exit(Chunk),
}

/// 单层球的扫描线差分，不枚举未变化的区块体积。
///
/// 分别推进旧、新球的 `(y, z)` 行，直接计算本行的两个 `x` 区间之差。
/// 新球阶段跳过旧球已经覆盖的行，不重复产出。
/// 总工作量为 `O(radius² + K)`，其中 `K` 是两端集合的对称差；大跳不扫描沿途。
/// 有限边界同时裁剪扫描行和输出区间，半径再大也不扫描边界外的行。
/// 各级独立锚点未变化时立即结束。
#[derive(Clone, Debug)]
pub struct LevelDiffCursor {
    old_center: [i64; 3],
    new_center: [i64; 3],
    old_rows: Rows,
    new_rows: Rows,
    radius: u64,
    x_bounds: Option<(i64, i64)>,
    lod: u8,
    phase: u8,
    scan_new: bool,
    runs: [Run; 4],
    run_index: usize,
    run_count: usize,
}

impl LevelDiffCursor {
    /// 保存层级与两端快照；`root` 选择 `radius + 2`，否则使用 `radius`。
    ///
    /// 构造不分配内存、不扫描行；`root` 不额外限制层级。
    ///
    /// # Panics
    ///
    /// `lod` 不在配置范围内时 panic。
    pub const fn new(
        config: Config,
        previous: Target,
        current: Target,
        lod: u8,
        root: bool,
    ) -> Self {
        let old_center = config.anchor(previous, lod);
        let new_center = config.anchor(current, lod);
        let radius = config.radius as u64 + if root { 2 } else { 0 };
        let same = old_center[0] == new_center[0]
            && old_center[1] == new_center[1]
            && old_center[2] == new_center[2];
        Self {
            old_center,
            new_center,
            old_rows: Rows::new(config, lod, old_center, radius),
            new_rows: Rows::new(config, lod, new_center, radius),
            radius,
            x_bounds: match config.bounds {
                Some(bounds) => {
                    let scale = 1_i64 << lod;
                    Some((
                        bounds.minimum[0].div_euclid(scale),
                        (bounds.maximum[0] - 1).div_euclid(scale),
                    ))
                }
                None => None,
            },
            lod,
            phase: if same { 2 } else { 0 },
            scan_new: old_center[1] != new_center[1] || old_center[2] != new_center[2],
            runs: [Run::EMPTY; 4],
            run_index: 0,
            run_count: 0,
        }
    }

    /// 推进一行、一个结果或一次阶段切换；所有分支均为有界工作。
    ///
    /// 行检查即使没有差分也返回 `Progress`，不会在内部跳过任意多的空行。
    pub fn advance(&mut self) -> CursorStep<RootChange> {
        if self.run_index < self.run_count {
            let run = &mut self.runs[self.run_index];
            let chunk = Chunk::new([run.start, run.y, run.z], self.lod);
            let change = if run.enter {
                RootChange::Enter(chunk)
            } else {
                RootChange::Exit(chunk)
            };
            if run.start == run.end {
                self.run_index += 1;
            } else {
                run.start += 1;
            }
            return CursorStep::Item(change);
        }
        self.run_index = 0;
        self.run_count = 0;
        match self.phase {
            0 => {
                if let Some([y, z]) = self.old_rows.next() {
                    let old = self.interval(self.old_center, y, z);
                    let new = self.interval(self.new_center, y, z);
                    self.append_difference(old, new, y, z, false);
                    self.append_difference(new, old, y, z, true);
                    CursorStep::Progress
                } else if self.scan_new {
                    self.phase = 1;
                    CursorStep::Progress
                } else {
                    self.phase = 2;
                    CursorStep::Done
                }
            }
            1 => {
                if let Some([y, z]) = self.new_rows.next() {
                    if !self.old_rows.contains([y, z]) {
                        let new = self.interval(self.new_center, y, z);
                        self.append_difference(new, None, y, z, true);
                    }
                    CursorStep::Progress
                } else {
                    self.phase = 2;
                    CursorStep::Done
                }
            }
            _ => CursorStep::Done,
        }
    }

    fn interval(&self, center: [i64; 3], y: i64, z: i64) -> Option<(i64, i64)> {
        let (mut low, mut high) = row_interval(center, self.radius, y, z)?;
        if let Some((minimum, maximum)) = self.x_bounds {
            low = low.max(minimum);
            high = high.min(maximum);
        }
        (low <= high).then_some((low, high))
    }

    fn append_difference(
        &mut self,
        source: Option<(i64, i64)>,
        other: Option<(i64, i64)>,
        y: i64,
        z: i64,
        enter: bool,
    ) {
        let Some((start, end)) = source else {
            return;
        };
        let Some((other_start, other_end)) = other else {
            self.append_run(start, end, y, z, enter);
            return;
        };
        if end < other_start || other_end < start {
            self.append_run(start, end, y, z, enter);
            return;
        }
        if start < other_start {
            self.append_run(start, other_start - 1, y, z, enter);
        }
        if other_end < end {
            self.append_run(other_end + 1, end, y, z, enter);
        }
    }

    fn append_run(&mut self, start: i64, end: i64, y: i64, z: i64, enter: bool) {
        self.runs[self.run_count] = Run {
            start,
            end,
            y,
            z,
            enter,
        };
        self.run_count += 1;
    }
}

/// 最高层根球的惰性扫描线差分。
#[derive(Clone, Debug)]
pub struct RootDiffCursor {
    inner: LevelDiffCursor,
}

impl RootDiffCursor {
    /// 只保存移动两端，不枚举中间路径或完整差分。
    pub const fn new(config: Config, previous: Target, current: Target) -> Self {
        Self {
            inner: LevelDiffCursor::new(config, previous, current, config.max_lod(), true),
        }
    }

    /// 推进一个有界工作单位；输出中不包含重复区块。
    pub fn advance(&mut self) -> CursorStep<RootChange> {
        self.inner.advance()
    }
}

#[derive(Clone, Copy, Debug)]
struct Run {
    start: i64,
    end: i64,
    y: i64,
    z: i64,
    enter: bool,
}

impl Run {
    const EMPTY: Self = Self {
        start: 0,
        end: 0,
        y: 0,
        z: 0,
        enter: false,
    };
}

#[derive(Clone, Debug)]
struct Rows {
    minimum: [i64; 2],
    maximum: [i64; 2],
    current: [i64; 2],
    done: bool,
}

impl Rows {
    const fn new(config: Config, lod: u8, center: [i64; 3], radius: u64) -> Self {
        let radius = radius as i64;
        let mut minimum = [center[1] - radius - 1, center[2] - radius - 1];
        let mut maximum = [center[1] + radius, center[2] + radius];
        let mut done = false;
        if let Some(bounds) = config.bounds {
            let scale = 1_i64 << lod;
            let mut axis = 0;
            while axis < 2 {
                let low = bounds.minimum[axis + 1].div_euclid(scale);
                let high = (bounds.maximum[axis + 1] - 1).div_euclid(scale);
                if low > minimum[axis] {
                    minimum[axis] = low;
                }
                if high < maximum[axis] {
                    maximum[axis] = high;
                }
                if minimum[axis] > maximum[axis] {
                    done = true;
                }
                axis += 1;
            }
        }
        Self {
            minimum,
            maximum,
            current: minimum,
            done,
        }
    }

    fn contains(&self, row: [i64; 2]) -> bool {
        (0..2).all(|axis| row[axis] >= self.minimum[axis] && row[axis] <= self.maximum[axis])
    }
}

impl Iterator for Rows {
    type Item = [i64; 2];

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let row = self.current;
        if self.current[0] < self.maximum[0] {
            self.current[0] += 1;
        } else if self.current[1] < self.maximum[1] {
            self.current[0] = self.minimum[0];
            self.current[1] += 1;
        } else {
            self.done = true;
        }
        Some(row)
    }
}

fn row_interval(center: [i64; 3], radius: u64, y: i64, z: i64) -> Option<(i64, i64)> {
    let dy = axis_distance(y, center[1]);
    let dz = axis_distance(z, center[2]);
    if dy > radius as u128 || dz > radius as u128 {
        return None;
    }
    let limit = radius as u128 * radius as u128;
    let distance = dy * dy + dz * dz;
    if distance > limit {
        return None;
    }
    let extent = (limit - distance).isqrt() as i64;
    Some((center[0] - extent - 1, center[0] + extent))
}
