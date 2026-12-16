//! 双轴单调边。事件高度量化到 2^-26 物理像素，积分保留原曲线。
use crate::{Error, glyph::Piece};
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
fn root(p: Piece, axis: usize, v: f64) -> f64 {
    let a = p.points[0][axis];
    let b = p.points[p.degree][axis];
    if a == b {
        return 0.;
    }
    if p.degree == 1 {
        return ((v - a) / (b - a)).clamp(0., 1.);
    }
    if (b > a && v <= a) || (b < a && v >= a) {
        return 0.;
    }
    if (b > a && v >= b) || (b < a && v <= b) {
        return 1.;
    }
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..52 {
        let mid = (lo + hi) * 0.5;
        if (at(p, mid, axis) < v) == (b > a) {
            lo = mid
        } else {
            hi = mid
        }
    }
    (lo + hi) * 0.5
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
    pub(super) fn x(self, y: f64) -> f64 {
        match self {
            Self::Arc([cx, cy], r, _) => cx + r.signum() * leg(r.abs(), y - cy),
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
    // 证书只关心下次次序翻转。对于相切和多重根，先验证有序区间再二分。
    pub(super) fn next(self, b: Self, t: i64, tie: bool) -> Result<Option<i64>, Error> {
        let last = self.end.min(b.end) - 1;
        if last <= t {
            return Ok(None);
        }
        let left = self.curve;
        let right = b.curve;
        match (left, right) {
            (Curve::Bezier(p), Curve::Bezier(q))
                if p.points == q.points && p.degree == q.degree =>
            {
                return Ok(None);
            }
            (Curve::Bezier(p), Curve::Bezier(q)) if p.degree == 1 && q.degree == 1 => {
                if self.before(b, last, tie) {
                    return Ok(None);
                }
                // 线性差值预测交换高度。验证相邻两个量化位置，近退化时仍走原二分。
                let start = y_at(t);
                let end = y_at(last);
                let a = right.x(start) - left.x(start);
                let gap = left.x(end) - right.x(end);
                if a + gap > 0. {
                    let guess = tick(start + (end - start) * (a / (a + gap)));
                    for j in [guess, guess.saturating_add(1)] {
                        if t < j
                            && j <= last
                            && self.before(b, j - 1, tie)
                            && !self.before(b, j, tie)
                        {
                            return Ok(Some(j));
                        }
                    }
                }
                let (mut lo, mut hi) = (t, last);
                while hi - lo > 1 {
                    let mid = (lo + hi) / 2;
                    if self.before(b, mid, tie) {
                        lo = mid
                    } else {
                        hi = mid
                    }
                }
                return Ok(Some(hi));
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
            let mid = (lo + hi) / 2;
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
