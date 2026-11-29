//! 枚举移动前后三维需求范围的差集。
use super::{Chunk, Config, CursorStep, Target, axis_distance, intersects};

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
/// 总工作量为 `O(A_old + A_new + K)`，其中两个 `A` 是裁剪后的包围盒行数，
/// `K` 是集合对称差的大小。移动距离与中途经过的区块不影响扫描边界。
/// 有限边界同时裁剪扫描行和输出区间，半径再大也不扫描边界外的行。
/// 两端球与裁剪范围相同，或两端球完整覆盖同一个裁剪盒时，立即结束。
#[derive(Clone, Debug)]
pub struct LevelDiffCursor {
    old: Endpoint,
    new: Endpoint,
    old_rows: Rows,
    new_rows: Rows,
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
        Self::between(config, previous, config, current, lod, root)
    }

    pub(crate) const fn between(
        previous_config: Config,
        previous: Target,
        current_config: Config,
        current: Target,
        lod: u8,
        root: bool,
    ) -> Self {
        let old = Endpoint::new(previous_config, previous, lod, root);
        let new = Endpoint::new(current_config, current, lod, root);
        let old_rows = Rows::new(old);
        let new_rows = Rows::new(new);
        Self {
            old,
            new,
            scan_new: !old_rows.same_extent(&new_rows),
            old_rows,
            new_rows,
            lod,
            phase: if old.same_geometry(new) { 2 } else { 0 },
            runs: [Run::EMPTY; 4],
            run_index: 0,
            run_count: 0,
        }
    }

    pub(crate) fn prefers_root_rebuild(&self, occupied: usize) -> bool {
        self.old.volume() > 8 * (self.new.volume() + occupied as u128)
    }

    pub(crate) const fn is_done(&self) -> bool {
        self.phase == 2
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
                    let old = self.old.interval(y, z);
                    let new = self.new.interval(y, z);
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
                        let new = self.new.interval(y, z);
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

#[derive(Clone, Copy, Debug)]
struct Endpoint {
    center: [i64; 3],
    radius: u64,
    minimum: [i64; 3],
    maximum: [i64; 3],
}

impl Endpoint {
    const fn new(config: Config, target: Target, lod: u8, root: bool) -> Self {
        let center = config.anchor(target, lod);
        let radius = config.radius as u64 + if root { 2 } else { 0 };
        let scale = 1_i64 << lod;
        let mut minimum = [0; 3];
        let mut maximum = [0; 3];
        let mut axis = 0;
        while axis < 3 {
            minimum[axis] = center[axis] - radius as i64 - 1;
            maximum[axis] = center[axis] + radius as i64;
            if let Some(bounds) = config.bounds {
                let low = bounds.minimum[axis].div_euclid(scale);
                let high = (bounds.maximum[axis] - 1).div_euclid(scale);
                if low > minimum[axis] {
                    minimum[axis] = low;
                }
                if high < maximum[axis] {
                    maximum[axis] = high;
                }
            }
            axis += 1;
        }
        Self {
            center,
            radius,
            minimum,
            maximum,
        }
    }

    const fn empty(self) -> bool {
        self.minimum[0] > self.maximum[0]
            || self.minimum[1] > self.maximum[1]
            || self.minimum[2] > self.maximum[2]
    }

    fn volume(self) -> u128 {
        if self.empty() {
            return 0;
        }
        (0..3)
            .map(|axis| u128::from(self.minimum[axis].abs_diff(self.maximum[axis])) + 1)
            .product()
    }

    const fn same_geometry(self, other: Self) -> bool {
        if self.empty() || other.empty() {
            return self.empty() && other.empty();
        }
        let mut same_sphere = self.radius == other.radius;
        let mut axis = 0;
        while axis < 3 {
            if self.minimum[axis] != other.minimum[axis]
                || self.maximum[axis] != other.maximum[axis]
            {
                return false;
            }
            same_sphere = same_sphere && self.center[axis] == other.center[axis];
            axis += 1;
        }
        same_sphere || (self.contains_box() && other.contains_box())
    }

    const fn contains_box(self) -> bool {
        let mut farthest = self.minimum;
        let mut axis = 0;
        while axis < 3 {
            if axis_distance(self.maximum[axis], self.center[axis])
                > axis_distance(self.minimum[axis], self.center[axis])
            {
                farthest[axis] = self.maximum[axis];
            }
            axis += 1;
        }
        intersects(farthest, self.center, self.radius)
    }

    fn interval(self, y: i64, z: i64) -> Option<(i64, i64)> {
        if !(self.minimum[1]..=self.maximum[1]).contains(&y)
            || !(self.minimum[2]..=self.maximum[2]).contains(&z)
        {
            return None;
        }
        let (low, high) = row_interval(self.center, self.radius, y, z)?;
        let low = low.max(self.minimum[0]);
        let high = high.min(self.maximum[0]);
        (low <= high).then_some((low, high))
    }
}

#[derive(Clone, Debug)]
struct Rows {
    minimum: [i64; 2],
    maximum: [i64; 2],
    current: [i64; 2],
    done: bool,
    empty: bool,
}

impl Rows {
    const fn new(endpoint: Endpoint) -> Self {
        let minimum = [endpoint.minimum[1], endpoint.minimum[2]];
        Self {
            minimum,
            maximum: [endpoint.maximum[1], endpoint.maximum[2]],
            current: minimum,
            done: endpoint.empty(),
            empty: endpoint.empty(),
        }
    }

    const fn same_extent(&self, other: &Self) -> bool {
        self.empty == other.empty
            && self.minimum[0] == other.minimum[0]
            && self.minimum[1] == other.minimum[1]
            && self.maximum[0] == other.maximum[0]
            && self.maximum[1] == other.maximum[1]
    }

    fn contains(&self, row: [i64; 2]) -> bool {
        !self.empty
            && (0..2).all(|axis| row[axis] >= self.minimum[axis] && row[axis] <= self.maximum[axis])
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Bounds;
    use std::collections::BTreeSet;

    #[test]
    fn changed_radius_and_bounds_match_endpoint_membership() {
        let previous = Target::new([-5, 2, 1]).unwrap();
        let current = Target::new([3, -2, 2]).unwrap();
        let config = Config::new(3, 4).unwrap();
        let old = config.with_bounds(Some(Bounds::new([-20, -12, -10], [6, 15, 14]).unwrap()));
        let new = config
            .with_radius(6)
            .unwrap()
            .with_bounds(Some(Bounds::new([-4, -18, -8], [22, 12, 17]).unwrap()));
        for (lod, root) in [(1, false), (2, false), (2, true)] {
            let mut cursor = LevelDiffCursor::between(old, previous, new, current, lod, root);
            let mut entered = BTreeSet::new();
            let mut exited = BTreeSet::new();
            loop {
                match cursor.advance() {
                    CursorStep::Item(RootChange::Enter(chunk)) => assert!(entered.insert(chunk)),
                    CursorStep::Item(RootChange::Exit(chunk)) => assert!(exited.insert(chunk)),
                    CursorStep::Progress => {}
                    CursorStep::Done => break,
                }
            }
            for x in -12..12 {
                for y in -12..12 {
                    for z in -12..12 {
                        let chunk = Chunk::new([x, y, z], lod);
                        let (before, after) = if root {
                            (
                                old.contains_root(chunk, previous),
                                new.contains_root(chunk, current),
                            )
                        } else {
                            (
                                old.should_split(chunk, previous),
                                new.should_split(chunk, current),
                            )
                        };
                        assert_eq!(entered.remove(&chunk), after && !before);
                        assert_eq!(exited.remove(&chunk), before && !after);
                    }
                }
            }
            assert!(entered.is_empty() && exited.is_empty());
        }
    }

    #[test]
    fn extreme_radius_skips_equal_fully_covered_bounds() {
        let bounds = Bounds::new([0, -(1 << 29), -(1 << 29)], [2, 1 << 29, 1 << 29]).unwrap();
        let old = Config::new(3, u32::MAX).unwrap().with_bounds(Some(bounds));
        let new = old.with_radius(u32::MAX - 2).unwrap();
        let previous = Target::new([0; 3]).unwrap();
        let current = Target::new([8, 4, -4]).unwrap();
        for (lod, root) in [(1, false), (2, false), (2, true)] {
            let mut cursor = LevelDiffCursor::between(old, previous, new, current, lod, root);
            assert_eq!(cursor.advance(), CursorStep::Done);
        }
    }
}
