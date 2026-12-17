//! 不超过九次的 Bernstein 多项式。定长工作区，参数域固定为 [0,1]。
use crate::glyph::Piece;

// 直接在目标轴局部坐标求根。二次式令 s=t/(1-t)，只取正根，
// 以齐次形式计算 t，避免二次项退化时相消或除以接近零的首项。
pub(super) fn invert(p: Piece, axis: usize, target: f64) -> f64 {
    let a = p.points[0][axis];
    let d = p.points[p.degree][axis];
    if a == d {
        return 0.;
    }
    if p.degree == 1 {
        return ((target - a) / (d - a)).clamp(0., 1.);
    }
    let sign = if d > a { 1. } else { -1. };
    let x = (target - a) * sign;
    let y = (d - target) * sign;
    if x <= 0. {
        return 0.;
    }
    if y <= 0. {
        return 1.;
    }
    let b = (p.points[1][axis] - target) * sign;
    if p.degree == 2 {
        let h = (b * b + x * y).sqrt() + b.abs();
        return if b < 0. { h / (h + y) } else { x / (x + h) };
    }
    let c = (p.points[2][axis] - target) * sign;
    bracket(&[-x, b, c, y], 0., 1., -x, y)
}

#[inline]
fn blend(a: f64, b: f64, t: f64) -> f64 {
    (1. - t) * a + t * b
}

// de Casteljau 倒数第二层同时给出导数，三次反解是热路径。
#[inline]
fn eval(p: &[f64], t: f64) -> (f64, f64) {
    let n = p.len() - 1;
    let (a, b) = if let &[a, b, c, d] = p {
        let m = blend(b, c, t);
        (blend(blend(a, b, t), m, t), blend(m, blend(c, d, t), t))
    } else {
        let mut v = [0.; 10];
        v[..=n].copy_from_slice(p);
        for k in (2..=n).rev() {
            for i in 0..k {
                v[i] = blend(v[i], v[i + 1], t);
            }
        }
        (v[0], v[1])
    };
    (blend(a, b, t), n as f64 * (b - a))
}

// 前八次可采用 Newton；区间外、零斜率或未收敛时保留 52 次二分。
fn bracket(p: &[f64], mut lo: f64, mut hi: f64, a: f64, b: f64) -> f64 {
    let mut t = lo + (hi - lo) * (a / (a - b));
    for i in 0..60 {
        let (f, slope) = eval(p, t);
        if f == 0. {
            return t;
        }
        if (f < 0.) == (a < 0.) {
            lo = t;
        } else {
            hi = t;
        }
        if i < 8 && slope != 0. {
            let next = t - f / slope;
            if next == t {
                return t;
            }
            if lo < next && next < hi {
                t = next;
                continue;
            }
        }
        t = (lo + hi) * 0.5;
        if t == lo || t == hi {
            break;
        }
    }
    t
}

#[derive(Default, Debug)]
pub(super) struct Roots {
    values: [f64; 9],
    len: usize,
}
impl Roots {
    pub(super) fn as_slice(&self) -> &[f64] {
        &self.values[..self.len]
    }
    fn push(&mut self, t: f64) -> Option<()> {
        if !t.is_finite() {
            return None;
        }
        if (0.0..=1.0).contains(&t) && self.as_slice().last() != Some(&t) {
            *self.values.get_mut(self.len)? = t;
            self.len += 1;
        }
        Some(())
    }
}

// 二次转幂基，仅用于求全部候选根。常量非零无根，零多项式不表示孤立交点。
fn quadratic(p: &[f64]) -> Option<Roots> {
    let mut r = Roots::default();
    let c = p[0];
    let b = p[1] - c;
    let a = (p[2] - p[1]) - b;
    if a == 0. {
        if b != 0. {
            r.push(-0.5 * c / b)?;
        }
        return Some(r);
    }
    let disc = b.mul_add(b, -a * c);
    if disc < 0. {
        if -disc <= 16. * f64::EPSILON * (b * b + (a * c).abs()) {
            return None;
        }
    } else if disc == 0. {
        r.push(-b / a)?;
    } else {
        let q = -b - disc.sqrt().copysign(b);
        let (x, y) = (q / a, c / q);
        r.push(x.min(y))?;
        r.push(x.max(y))?;
    }
    Some(r)
}

// 导数根划分单调区间。忽略导数的正比例因子，逐阶回升，不分配递归树。
// 临界点符号接近舍入误差时交回几何谓词，不将疑似重根当作无交点。
pub(super) fn isolate(p: &[f64]) -> Option<Roots> {
    let n = p.len() - 1;
    debug_assert!((1..=9).contains(&n));
    if !p.iter().all(|v| v.is_finite()) || p.iter().all(|&v| v == 0.) {
        return None;
    }
    if p.iter().all(|&x| x > 0.) || p.iter().all(|&x| x < 0.) {
        return Some(Roots::default());
    }
    let mut rows = [[0.; 10]; 10];
    rows[n][..=n].copy_from_slice(p);
    let mut k = n;
    while k > 2 {
        for i in 0..k {
            rows[k - 1][i] = rows[k][i + 1] - rows[k][i];
        }
        if rows[k - 1][..k].iter().all(|&v| v >= 0.) || rows[k - 1][..k].iter().all(|&v| v <= 0.) {
            break;
        }
        k -= 1;
    }
    let mut roots = Roots::default();
    if k == 1 {
        roots.push(p[0] / (p[0] - p[1]))?;
        return Some(roots);
    }
    if k == 2 {
        roots = quadratic(&rows[2])?;
        k += 1;
    }
    for degree in k..=n {
        let row = &rows[degree][..=degree];
        let noise = row.iter().fold(0f64, |m, x| m.max(x.abs())) * 128. * f64::EPSILON;
        let mut next = Roots::default();
        let (mut start, mut a) = (0., row[0]);
        if a == 0. {
            next.push(0.)?;
        }
        for &end in roots.as_slice().iter().chain([&1.]) {
            if end <= start {
                continue;
            }
            let b = if end == 1. {
                row[degree]
            } else {
                eval(row, end).0
            };
            if end < 1. && b != 0. && b.abs() <= noise {
                return None;
            }
            if b == 0. {
                next.push(end)?;
            } else if a != 0. && (a < 0.) != (b < 0.) {
                next.push(bracket(row, start, end, a, b))?;
            }
            start = end;
            a = b;
        }
        roots = next;
    }
    Some(roots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_quadratic_cubic_and_multiple_roots() {
        for (p, expect) in [
            (&[0., 1.][..], &[0.][..]),
            (&[1., 0.], &[1.]),
            (&[0., -1., 0.], &[0., 1.]),
            (&[1., -1., 1.], &[0.5]),
            (&[-1., 0., 1.], &[0.5]),
            (&[-1., 1., -1., 1.], &[0.5]),
            (&[1., 1., 1., 1.], &[]),
            (
                &[1., -1., -1., 1.],
                &[(3. - 3f64.sqrt()) / 6., (3. + 3f64.sqrt()) / 6.],
            ),
        ] {
            let r = isolate(p).unwrap();
            assert_eq!(r.len, expect.len(), "{p:?}");
            for (x, y) in r.as_slice().iter().zip(expect) {
                assert!((x - y).abs() < 1e-13);
            }
        }
        assert!(isolate(&[0.; 4]).is_none());
    }
    #[test]
    fn monotone_inversion_matches_independent_bernstein_evaluation() {
        for (degree, coords) in [
            (2, [0., 0., 1., 0.]),
            (2, [0., 1., 1., 0.]),
            (2, [0., 0.5, 1., 0.]),
            (3, [0., 0., 0., 1.]),
            (3, [0., 1., 0., 1.]),
            (3, [0., 0.001, 0.999, 1.]),
        ] {
            for scale in [1., -1., 65536.] {
                let p = Piece {
                    degree,
                    points: coords.map(|x| [x * scale, 0.]),
                };
                for y in (0..=512)
                    .map(|i| i as f64 / 512.)
                    .chain([1e-15, 1. - 1e-15, 0.5 + 1e-12])
                {
                    let t = invert(p, 0, y * scale);
                    let s = 1. - t;
                    let z = if degree == 2 {
                        2. * s * t * coords[1] + t * t
                    } else {
                        3. * s * t * (s * coords[1] + t * coords[2]) + t * t * t
                    };
                    assert!(
                        (0.0..=1.).contains(&t) && (y - z).abs() < 2e-15,
                        "{coords:?} {y} {t} {z}"
                    );
                }
            }
        }
    }
}
