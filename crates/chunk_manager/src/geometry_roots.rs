//! 从近到远枚举目标周围的根区块。
use super::{Chunk, Config, CursorStep, Target, anchor};

/// 根球的无分配候选游标，从靠近本级锚点的区块开始。
///
/// 按 AABB 到锚点的 Chebyshev 距离壳枚举，壳内不承诺欧氏距离顺序；
/// 每次最多检查一个整数区块，总候选数为 `O((radius + 2)^3)`。
/// 有限边界直接裁剪各壳的矩形范围，工作量为裁后包围盒体积加其最长边，
/// 不为边界外的大球逐格或逐壳推进。
/// 游标保存目标快照，调用方应在使用结果时重新校验最新目标。
#[derive(Clone, Debug)]
pub struct RootCursor {
    config: Config,
    target: Target,
    center: [i64; 3],
    minimum: [i64; 3],
    maximum: [i64; 3],
    radius: i64,
    shell: i64,
    face: u8,
    first: u8,
    u: i64,
    v: i64,
    done: bool,
}

impl RootCursor {
    /// 常量工作量建立扫描边界，不预先枚举球内区块。
    pub const fn new(config: Config, target: Target) -> Self {
        let center = anchor(target, config.max_lod());
        let radius = config.radius as i64 + 2;
        let mut minimum = [-radius - 1; 3];
        let mut maximum = [radius; 3];
        let mut shell = 0;
        let mut last_shell = 0;
        let mut done = false;
        let mut axis = 0;
        while axis < 3 {
            if let Some(bounds) = config.bounds {
                let scale = 1_i64 << config.max_lod();
                let low = bounds.minimum[axis].div_euclid(scale);
                let high = (bounds.maximum[axis] - 1).div_euclid(scale);
                // 先在绝对坐标内裁剪，避免外部极远 bounds 的减法溢出。
                let low = if low > center[axis] + minimum[axis] {
                    low
                } else {
                    center[axis] + minimum[axis]
                };
                let high = if high < center[axis] + maximum[axis] {
                    high
                } else {
                    center[axis] + maximum[axis]
                };
                if low > high {
                    done = true;
                } else {
                    minimum[axis] = low - center[axis];
                    maximum[axis] = high - center[axis];
                }
            }
            let nearest = if minimum[axis] > 0 {
                minimum[axis]
            } else if maximum[axis] < -1 {
                -maximum[axis] - 1
            } else {
                0
            };
            if nearest > shell {
                shell = nearest;
            }
            let farthest = if maximum[axis] > -minimum[axis] - 1 {
                maximum[axis]
            } else {
                -minimum[axis] - 1
            };
            if farthest > last_shell {
                last_shell = farthest;
            }
            axis += 1;
        }
        let mut result = Self {
            config,
            target,
            center,
            minimum,
            maximum,
            radius: last_shell,
            shell,
            face: 0,
            first: 0,
            u: 0,
            v: 0,
            done,
        };
        if shell != 0 {
            result.reset_face();
        }
        result
    }

    /// 检查一个候选并推进，空候选返回 [`CursorStep::Progress`]。
    pub fn advance(&mut self) -> CursorStep<Chunk> {
        if self.done {
            return CursorStep::Done;
        }
        let current = self.current();
        self.increment();
        let Some(current) = current else {
            return CursorStep::Progress;
        };
        let chunk = Chunk::new(current, self.config.max_lod());
        if self.config.contains_root(chunk, self.target) {
            CursorStep::Item(chunk)
        } else {
            CursorStep::Progress
        }
    }

    fn current(&self) -> Option<[i64; 3]> {
        let offset = if self.shell == 0 {
            [
                (self.first & 1) as i64 - 1,
                ((self.first >> 1) & 1) as i64 - 1,
                ((self.first >> 2) & 1) as i64 - 1,
            ]
        } else {
            self.face_limits()?;
            let fixed = if self.face & 1 == 0 {
                -self.shell - 1
            } else {
                self.shell
            };
            match self.face / 2 {
                0 => [fixed, self.u, self.v],
                1 => [self.u, fixed, self.v],
                _ => [self.u, self.v, fixed],
            }
        };
        if (0..3).any(|axis| offset[axis] < self.minimum[axis] || offset[axis] > self.maximum[axis])
        {
            return None;
        }
        Some([
            self.center[0] + offset[0],
            self.center[1] + offset[1],
            self.center[2] + offset[2],
        ])
    }

    fn increment(&mut self) {
        if self.shell == 0 {
            self.first += 1;
            if self.first == 8 {
                self.shell = 1;
                if self.shell > self.radius {
                    self.done = true;
                    return;
                }
                self.reset_face();
            }
            return;
        }
        if let Some((minimum_u, maximum_u, _, maximum_v)) = self.face_limits() {
            if self.u < maximum_u {
                self.u += 1;
                return;
            } else if self.v < maximum_v {
                self.u = minimum_u;
                self.v += 1;
                return;
            }
        }
        self.face += 1;
        if self.face == 6 {
            self.face = 0;
            self.shell += 1;
            if self.shell > self.radius {
                self.done = true;
                return;
            }
        }
        self.reset_face();
    }

    const fn reset_face(&mut self) {
        if let Some((minimum_u, _, minimum_v, _)) = self.face_limits() {
            self.u = minimum_u;
            self.v = minimum_v;
        }
    }

    const fn face_limits(&self) -> Option<(i64, i64, i64, i64)> {
        let axis = self.face as usize / 2;
        let fixed = if self.face & 1 == 0 {
            -self.shell - 1
        } else {
            self.shell
        };
        if fixed < self.minimum[axis] || fixed > self.maximum[axis] {
            return None;
        }
        let u = if axis == 0 { 1 } else { 0 };
        let v = if axis == 2 { 1 } else { 2 };
        let low_u = if axis == 0 {
            -self.shell - 1
        } else {
            -self.shell
        };
        let high_u = if axis == 0 {
            self.shell
        } else {
            self.shell - 1
        };
        let low_v = if axis == 2 {
            -self.shell
        } else {
            -self.shell - 1
        };
        let high_v = if axis == 2 {
            self.shell - 1
        } else {
            self.shell
        };
        let low_u = if low_u > self.minimum[u] {
            low_u
        } else {
            self.minimum[u]
        };
        let high_u = if high_u < self.maximum[u] {
            high_u
        } else {
            self.maximum[u]
        };
        let low_v = if low_v > self.minimum[v] {
            low_v
        } else {
            self.minimum[v]
        };
        let high_v = if high_v < self.maximum[v] {
            high_v
        } else {
            self.maximum[v]
        };
        if low_u > high_u || low_v > high_v {
            None
        } else {
            Some((low_u, high_u, low_v, high_v))
        }
    }
}
