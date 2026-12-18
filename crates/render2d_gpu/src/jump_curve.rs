//! 双轴单调边。事件高度量化到 2^-26 物理像素，积分保留原曲线。
use crate::{Error, glyph::Piece, roots::invert as root};
pub(super) const SCALE: f64 = 67108864.;
pub(super) fn y_at(t: i64) -> f64 {
    (t as f64 + 0.5) / SCALE
}
pub(super) fn tick(y: f64) -> i64 {
    (y * SCALE).round() as i64
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Curve {
    Bezier(Piece),
    // 圆心、带左右符号的半径和上下象限
    Arc([f64; 2], f64, f64),
}
fn at(p: Piece, t: f64, axis: usize) -> f64 {
    if p.degree == 1 {
        let x = p.points[0][axis];
        return x + (p.points[1][axis] - x) * t;
    }
    let mut a = p.points.map(|q| q[axis]);
    for k in (1..=p.degree).rev() {
        for i in 0..k {
            a[i] += (a[i + 1] - a[i]) * t;
        }
    }
    a[0]
}
fn leg(r: f64, d: f64) -> f64 {
    ((r - d) * (r + d)).max(0.).sqrt()
}
impl Curve {
    pub(super) fn line(a: [f64; 2], b: [f64; 2]) -> Self {
        Self::Bezier(Piece {
            degree: 1,
            points: [a, b, [0.; 2], [0.; 2]],
        })
    }
    pub(super) fn wall(&self) -> Option<f64> {
        match self {
            Self::Bezier(p) if p.degree == 1 && p.points[0][0] == p.points[1][0] => {
                Some(p.points[0][0])
            }
            _ => None,
        }
    }
    #[inline]
    pub(super) fn x(self, y: f64) -> f64 {
        match self {
            Self::Arc([cx, cy], r, _) => cx + r.signum() * leg(r.abs(), y - cy),
            Self::Bezier(p) if p.degree == 1 && p.points[0][0] == p.points[1][0] => p.points[0][0],
            // 与 invert 和 at 保持相同运算次序，直线查秩无需走多项式反解。
            Self::Bezier(p) if p.degree == 1 => {
                let [[x0, y0], [x1, y1], ..] = p.points;
                if y0 == y1 {
                    return x0;
                }
                x0 + (x1 - x0) * ((y - y0) / (y1 - y0)).clamp(0., 1.)
            }
            Self::Bezier(p) => at(p, root(p, 1, y), 0),
        }
    }
    pub(super) fn y(self, x: f64) -> f64 {
        match self {
            Self::Arc([cx, cy], r, sign) => cy + sign * leg(r.abs(), x - cx),
            Self::Bezier(p) => at(p, root(p, 0, x), 1),
        }
    }
    pub(super) fn section(self, a: f64, b: f64) -> Self {
        let Self::Bezier(p) = self else { return self };
        if p.degree == 1 {
            return Self::line([self.x(a), a], [self.x(b), b]);
        }
        let t = root(p, 1, b);
        if t == 0. {
            return Self::line([self.x(a), a], [self.x(b), b]);
        }
        let l = p.split(t).0;
        Self::Bezier(l.split((root(p, 1, a) / t).clamp(0., 1.)).1)
    }
    // x - m(y-a) 的凸包界，比逐轴包围盒更容易排除接近平行的曲线。
    fn projection(self, a: f64, b: f64, m: f64) -> (f64, f64) {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        let mut add = |x: f64, y: f64| {
            let v = x - m * (y - a);
            lo = lo.min(v);
            hi = hi.max(v)
        };
        match self.section(a, b) {
            Self::Bezier(p) => {
                for &[x, y] in &p.points[..=p.degree] {
                    add(x, y)
                }
            }
            Self::Arc([_, cy], r, _) => {
                let y = (cy - r * m / m.hypot(1.)).clamp(a, b);
                for v in [a, y, b] {
                    add(self.x(v), v)
                }
            }
        }
        (lo, hi)
    }
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Edge {
    pub curve: Curve,
    pub layer: usize,
    pub winding: i32,
    pub start: i64,
    pub end: i64,
}
impl Edge {
    pub(super) fn before(self, rhs: Self, t: i64, tie: bool) -> bool {
        let a = self.curve.x(y_at(t));
        let b = rhs.curve.x(y_at(t));
        a < b || (a == b && tie)
    }
    // 区间端点分别有序、逆序，且已知只有一次翻转。返回第一个逆序的刻度。
    fn transition(self, b: Self, mut lo: i64, mut hi: i64, tie: bool) -> i64 {
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if self.before(b, mid, tie) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hi
    }

    // 候选来自整条隐式曲线，也可能属于另一象限、延长线或相切点。
    // 只在两边共同活动的区间验证。两个根间补查一次，覆盖根舍入到同一侧的情况。
    fn exchanges(
        self,
        b: Self,
        t: i64,
        last: i64,
        tie: bool,
        p: Piece,
        roots: &[f64],
    ) -> Option<i64> {
        let mut lo = t;
        for &u in roots {
            let j = tick(at(p, u, 1));
            if j < lo {
                continue;
            }
            if j > last.saturating_add(1) {
                break;
            }
            for k in [lo + (j - lo) / 2, j - 1, j, j.saturating_add(1)] {
                if k <= lo || k > last {
                    continue;
                }
                if !self.before(b, k, tie) {
                    return Some(self.transition(b, lo, k, tie));
                }
                lo = k;
            }
        }
        if lo < last && !self.before(b, last, tie) {
            return Some(self.transition(b, lo, last, tie));
        }
        None
    }

    // 证书只关心下次次序翻转。对于相切和多重根，先验证有序区间再二分。
    pub(super) fn next(self, b: Self, t: i64, tie: bool) -> Result<Option<i64>, Error> {
        let last = self.end.min(b.end) - 1;
        if last <= t {
            return Ok(None);
        }
        let left = self.curve;
        let right = b.curve;
        // 竖边横坐标与稳定边号在整个共同活动区间保持不变。
        if left.wall().is_some() && right.wall().is_some() {
            return Ok(None);
        }
        match (left, right) {
            (Curve::Bezier(p), Curve::Bezier(q))
                if p.degree == q.degree && p.points[..=p.degree] == q.points[..=q.degree] =>
            {
                return Ok(None);
            }
            // 两条直线之差是线性的。竖线与双轴单调曲线之差也单调，
            // 即便高阶相切使大量相邻刻度舍入到同一 x，次序也至多翻转一次。
            (Curve::Bezier(p), Curve::Bezier(q))
                if (p.degree == 1 && q.degree == 1)
                    || (p.degree == 1 && p.points[0][0] == p.points[1][0])
                    || (q.degree == 1 && q.points[0][0] == q.points[1][0]) =>
            {
                if self.before(b, last, tie) {
                    return Ok(None);
                }
                // 竖线直接反解另一条曲线的 x，只在量化落点异常时二分。
                let guess = if p.degree != 1 {
                    tick(left.y(q.points[0][0]))
                } else if q.degree != 1 {
                    tick(right.y(p.points[0][0]))
                } else {
                    let start = y_at(t);
                    let end = y_at(last);
                    let a = right.x(start) - left.x(start);
                    let gap = left.x(end) - right.x(end);
                    tick(start + (end - start) * (a / (a + gap)))
                };
                for j in [guess, guess.saturating_add(1)] {
                    if t < j && j <= last && self.before(b, j - 1, tie) && !self.before(b, j, tie) {
                        return Ok(Some(j));
                    }
                }
                return Ok(Some(self.transition(b, t, last, tie)));
            }
            (Curve::Arc([x, y], r, _), Curve::Arc([u, v], s, _)) => {
                let dx = u - x;
                let dy = v - y;
                let d = dx.hypot(dy);
                if d == 0. || d > r.abs() + s.abs() || d < (r.abs() - s.abs()).abs() {
                    return Ok(None);
                }
                let l = (d * d + (r - s) * (r + s)) / (2. * d);
                let h = leg(r.abs(), l) * dx.abs() / d;
                let mid = y + dy * l / d;
                for root in [mid - h, mid + h] {
                    for j in tick(root).saturating_sub(2)..=tick(root).saturating_add(2) {
                        if j > t && j <= last && !self.before(b, j, tie) {
                            return Ok(Some(j));
                        }
                    }
                }
                return Ok(None);
            }
            _ => {}
        }
        // 两条双轴单调边的横向区间已分离时，不需要反复反解 y 参数。
        if let (Curve::Bezier(p), Curve::Bezier(q)) = (left, right)
            && p.bounds(0).1 < q.bounds(0).0
        {
            return Ok(None);
        }
        if let Some((p, roots)) = crate::jump_polynomial::candidates(left, right) {
            return Ok(self.exchanges(b, t, last, tie, p, roots.as_slice()));
        }
        // 结式接近零或临界值不可靠时，保留有界的几何判定。
        let mut stack = [(0i64, 0i64); 64];
        stack[0] = (t + 1, last);
        let mut len = 1;
        for _ in 0..4096 {
            if len == 0 {
                return Ok(None);
            }
            len -= 1;
            let (lo, hi) = stack[len];
            if !self.before(b, lo, tie) {
                return Ok(Some(lo));
            }
            if lo == hi {
                continue;
            }
            let a = y_at(lo);
            let z = y_at(hi);
            let x = left.x(a);
            let w = left.x(z);
            if x.max(w) < right.x(a).min(right.x(z)) {
                continue;
            }
            let m = (w - x) / (z - a);
            let upper = left.projection(a, z, m).1;
            let lower = right.projection(a, z, m).0;
            if upper + 32. * f64::EPSILON * (1. + upper.abs() + lower.abs() + x.abs() + w.abs())
                < lower
            {
                continue;
            }
            let mid = lo + (hi - lo) / 2;
            stack[len] = (mid + 1, hi);
            stack[len + 1] = (lo, mid);
            len += 2;
        }
        Err(Error::JumpPredicate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn three_exchanges_between_the_same_monotone_edges() {
        // x-y=(t-1/4)(t-1/2)(t-3/4)，两个坐标各自单调。
        let a = Edge {
            curve: Curve::Bezier(Piece {
                degree: 3,
                points: [
                    [-3. / 32., 0.],
                    [1. + 13. / 96., 1.],
                    [2. - 13. / 96., 2.],
                    [3. + 3. / 32., 3.],
                ],
            }),
            layer: 0,
            winding: 1,
            start: 0,
            end: tick(3.),
        };
        let b = Edge {
            curve: Curve::line([0., 0.], [3., 3.]),
            layer: 1,
            ..a
        };
        let mut t = 0;
        for (left, right, y) in [(a, b, 0.75), (b, a, 1.5), (a, b, 2.25)] {
            t = left.next(right, t, left.layer == 0).unwrap().unwrap();
            assert_eq!(t, tick(y));
        }
        assert_eq!(b.next(a, t, false).unwrap(), None);
        // 在真实活动边中重复预约同一对，验证交换后方向与起点仍重新判定。
        let wall = |x, layer| Edge {
            curve: Curve::line([x, 0.], [x, 3.]),
            layer,
            winding: -1,
            ..a
        };
        for pair in [
            [a, b, wall(4., 0), wall(5., 1)],
            [b, a, wall(4., 0), wall(5., 1)],
        ] {
            let mut stats = crate::jump_sweep::Counters::default();
            crate::jump_sweep::sweep(&pair, &[[0.5; 4]; 2], &[], &mut stats).unwrap();
            assert_eq!(stats.swaps, 3);
        }
    }

    #[test]
    fn tangent_does_not_exchange_and_clipping_skips_earlier_roots() {
        let edge = Edge {
            curve: Curve::Bezier(Piece {
                degree: 2,
                points: [[0., 0.], [0., 0.5], [1., 1.], [0.; 2]],
            }),
            layer: 0,
            winding: 1,
            start: 0,
            end: tick(1.),
        };
        // y-1/4 与 y² 仅在 y=1/2 接触。
        let mut line = Edge {
            curve: Curve::line([-0.25, 0.], [0.75, 1.]),
            layer: 1,
            ..edge
        };
        assert_eq!(line.next(edge, 0, true).unwrap(), None);
        // 向内平移，第一次交换在 1/4，第二次在 3/4。
        line.curve = Curve::line([-0.1875, 0.], [0.8125, 1.]);
        assert_eq!(line.next(edge, 0, true).unwrap(), Some(tick(0.25)));
        assert_eq!(edge.next(line, tick(0.5), false).unwrap(), Some(tick(0.75)));
        line.end = tick(0.625);
        assert_eq!(edge.next(line, tick(0.5), false).unwrap(), None);
    }
    #[test]
    fn vertical_tangent_cubic_finds_first_changed_tick() {
        let a = Edge {
            curve: Curve::Bezier(Piece {
                degree: 3,
                points: [
                    [176., 2496.],
                    [176., 2498.666748046875],
                    [176., 2501.333251953125],
                    [184., 2504.],
                ],
            }),
            layer: 0,
            winding: 1,
            start: tick(2496.),
            end: tick(2504.),
        };
        let b = Edge {
            curve: Curve::line([176., 2496.], [176., 2504.]),
            layer: 1,
            winding: -1,
            ..a
        };
        let t = a.next(b, a.start, true).unwrap().unwrap();
        assert!(a.before(b, t - 1, true) && !a.before(b, t, true));
        assert_eq!(b.next(a, t, false).unwrap(), None);
    }
    #[test]
    fn unresolved_coincidence_fails_closed() {
        let a = Edge {
            curve: Curve::Bezier(Piece {
                degree: 2,
                points: [[0., 0.], [0.5, 0.5], [1., 1.], [0., 0.]],
            }),
            layer: 0,
            winding: 1,
            start: 0,
            end: tick(1.),
        };
        let b = Edge {
            curve: Curve::line([0., 0.], [1., 1.]),
            layer: 1,
            ..a
        };
        assert!(matches!(a.next(b, 0, true), Err(Error::JumpPredicate)));
    }
}
