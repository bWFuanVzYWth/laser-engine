//! 相邻曲线的候选交点。只消去一侧参数，另一侧全程保留 Bernstein 基。
//! 隐式方程也包含原段以外的分支，必须再由扫描器验证离散次序。
use crate::{
    glyph::Piece,
    jump_curve::Curve,
    roots::{Roots, isolate},
};

type Point = [f64; 2];
fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}
fn cross(a: Point, b: Point) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

const CHOOSE: [[f64; 10]; 10] = {
    let mut a = [[0.; 10]; 10];
    let mut i = 0;
    while i < 10 {
        a[i][0] = 1.;
        a[i][i] = 1.;
        let mut j = 1;
        while j < i {
            a[i][j] = a[i - 1][j - 1] + a[i - 1][j];
            j += 1;
        }
        i += 1;
    }
    a
};

#[derive(Clone, Copy)]
struct Poly {
    n: usize,
    c: [f64; 10],
    // 保留相消前各项的量级，近零结式不能用来排除交点。
    scale: f64,
}
impl Poly {
    fn new(n: usize, mut f: impl FnMut(usize) -> f64) -> Self {
        let mut p = Self {
            n,
            c: [0.; 10],
            scale: 0.,
        };
        for i in 0..=n {
            p.c[i] = f(i);
            p.scale = p.scale.max(p.c[i].abs());
        }
        p
    }
    fn times(mut self, k: f64) -> Self {
        for x in &mut self.c[..=self.n] {
            *x *= k;
        }
        self.scale *= k.abs();
        self
    }
    fn shift(mut self, k: f64) -> Self {
        for x in &mut self.c[..=self.n] {
            *x += k;
        }
        self.scale += k.abs();
        self
    }
    fn minus(mut self, other: Self) -> Self {
        debug_assert_eq!(self.n, other.n);
        for i in 0..=self.n {
            self.c[i] -= other.c[i];
        }
        self.scale += other.scale;
        self
    }
    fn product(self, other: Self) -> Self {
        let n = self.n + other.n;
        let mut c = [0.; 10];
        for i in 0..=self.n {
            let a = self.c[i] * CHOOSE[self.n][i];
            for j in 0..=other.n {
                c[i + j] += a * other.c[j] * CHOOSE[other.n][j];
            }
        }
        for (k, v) in c[..=n].iter_mut().enumerate() {
            *v /= CHOOSE[n][k];
        }
        Self {
            n,
            c,
            scale: self.scale * other.scale,
        }
    }
    fn roots(&self) -> Option<Roots> {
        if !self.scale.is_finite()
            || self.c[..=self.n]
                .iter()
                .all(|v| v.abs() <= self.scale * 256. * f64::EPSILON)
        {
            return None;
        }
        isolate(&self.c[..=self.n])
    }
}

fn circle(p: Piece, center: Point, r: f64) -> Poly {
    let [x, y] = [0, 1].map(|k| Poly::new(p.degree, |i| p.points[i][k] - center[k]));
    x.product(x).minus(y.product(y).times(-1.)).shift(-r * r)
}

// Q(u)-P(t) = d(t)+cu+bu²+au³。两分量的 Bézout 矩阵为
// [ c×d   b×d       a×d ]
// [ b×d   a×d+b×c   a×c ]
// [ a×d   a×c       a×b ]。
// 线性、二次和三次分别取对应阶的行列式。仅 Q 转幂基，用相邻差分消去公共平移。
fn resultant(p: Piece, q: Piece) -> Poly {
    let v = q.points;
    let det = |k: Point| {
        let mut scale = 0f64;
        let mut out = Poly::new(p.degree, |i| {
            let d = sub(v[0], p.points[i]);
            scale = scale.max((k[0] * d[1]).abs() + (k[1] * d[0]).abs());
            cross(k, d)
        });
        out.scale = scale;
        out
    };
    let delta = sub(v[1], v[0]);
    if q.degree == 1 {
        return det(delta);
    }
    let second = sub(sub(v[2], v[1]), delta);
    let a = if q.degree == 3 {
        sub(sub(sub(v[3], v[2]), sub(v[2], v[1])), second)
    } else {
        [0.; 2]
    };
    let c = delta.map(|x| x * q.degree as f64);
    let b = second.map(|x| if q.degree == 3 { 3. * x } else { x });
    // 行列式各项必须同阶，乘常量 1 的 Bernstein 表示即为升阶。
    let one = Poly::new(p.degree, |_| 1.);
    if a == [0.; 2] {
        if b == [0.; 2] {
            return det(c);
        }
        let u = det(b);
        return det(c).times(cross(b, c)).product(one).minus(u.product(u));
    }
    let (l, m, n) = (det(c), det(b), det(a));
    let (g, h, k) = (n.shift(cross(b, c)), cross(a, c), cross(a, b));
    let first = l.product(g.times(k).shift(-h * h));
    let second = m.product(m.times(k).minus(n.times(2. * h)));
    first
        .minus(second)
        .product(one)
        .minus(n.product(n).product(g))
}

// 选低次侧隐式化，直线与曲线只需要控制点的有向距离。
pub(super) fn candidates(a: Curve, b: Curve) -> Option<(Piece, Roots)> {
    let (p, polynomial) = match (a, b) {
        (Curve::Bezier(x), Curve::Bezier(y)) => {
            // 共享 y 参数时，同高的两个参数必然相同，直接取控制点差。
            // 近重合边由此避免在高次行列式中丢失低位。
            if x.degree == y.degree && (0..=x.degree).all(|i| x.points[i][1] == y.points[i][1]) {
                let diff = Poly::new(x.degree, |i| x.points[i][0] - y.points[i][0]);
                return Some((x, diff.roots()?));
            }
            let (p, q) = if x.degree >= y.degree { (x, y) } else { (y, x) };
            (p, resultant(p, q))
        }
        (Curve::Bezier(p), Curve::Arc(o, r, _)) | (Curve::Arc(o, r, _), Curve::Bezier(p)) => {
            (p, circle(p, o, r))
        }
        _ => return None,
    };
    Some((p, polynomial.roots()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nine_real_roots_and_two_close_roots() {
        let mut p = Poly::new(0, |_| 1.);
        for i in 1..10 {
            p = p.product(Poly::new(1, |j| j as f64 - i as f64 / 10.));
        }
        let roots = p.roots().unwrap();
        assert_eq!(roots.as_slice().len(), 9);
        for (i, t) in roots.as_slice().iter().enumerate() {
            assert!((*t - (i + 1) as f64 / 10.).abs() < 5e-12);
        }
        let p = Poly::new(1, |i| i as f64 - 0.5);
        let q = p.product(p).shift(-1e-12);
        let r = q.roots().unwrap();
        assert_eq!(r.as_slice().len(), 2);
        assert!((r.as_slice()[0] - 0.499999).abs() < 1e-10);
    }
    #[test]
    fn close_cubics_sharing_height_keep_three_roots() {
        let mut first = Piece {
            degree: 3,
            points: [[1024., 0.], [1025., 0.5], [1025.25, 1.5], [1026., 2.]],
        };
        let second = first;
        for (point, n) in first.points.iter_mut().zip([-3., 7., -7., 3.]) {
            point[0] += n / 1073741824.;
        }
        let (_, r) = candidates(Curve::Bezier(first), Curve::Bezier(second)).unwrap();
        assert_eq!(r.as_slice().len(), 3);
        assert_eq!(r.as_slice()[1], 0.5);
    }
    #[test]
    fn full_degree_pairs_match_exhaustive_tick_order() {
        use crate::jump_curve::{Edge, SCALE};
        let mut seed = 802u32;
        let mut random = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            f64::from(seed) / f64::from(u32::MAX)
        };
        const N: i64 = 257;
        let h = N as f64 / SCALE;
        let mut make = |degree: usize| {
            let curve = if degree == 0 {
                Curve::Arc([h * (random() - 0.4), 0.], h, 1.)
            } else {
                let mut x = [random(), random(), random(), random()];
                let mut y = [0., random(), random(), 1.];
                x[..=degree].sort_by(f64::total_cmp);
                if random() > 0.5 {
                    x[..=degree].reverse();
                }
                y[degree] = 1.;
                y[..=degree].sort_by(f64::total_cmp);
                Curve::Bezier(Piece {
                    degree,
                    points: std::array::from_fn(|i| [h * x[i], h * y[i]]),
                })
            };
            Edge {
                curve,
                layer: 0,
                winding: 1,
                start: 0,
                end: N,
            }
        };
        for i in 0..=3 {
            for j in 1..=3 {
                let mut solved = 0;
                for _ in 0..128 {
                    let a = make(i);
                    let b = make(j);
                    if candidates(a.curve, b.curve).is_some() {
                        solved += 1;
                    }
                    let mut t = 0;
                    loop {
                        let order = a.before(b, t, true);
                        let expected = (t + 1..N).find(|&k| a.before(b, k, true) != order);
                        let actual = if order {
                            a.next(b, t, true)
                        } else {
                            b.next(a, t, false)
                        }
                        .unwrap();
                        assert_eq!(actual, expected, "{a:?} {b:?} start={t}");
                        let Some(k) = actual else {
                            break;
                        };
                        t = k;
                    }
                }
                assert!(solved > 120, "{i} {j} {solved}");
            }
        }
    }
}
