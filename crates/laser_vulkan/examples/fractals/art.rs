//! 纯几何生成器。参数、时钟和取景给定后，图元顺序与随机轨迹完全确定。
use render2d::{Color, DrawList, Point, Rect};
use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    Tree,
    Fern,
    Dragon,
}
impl Kind {
    pub(super) const ALL: [Self; 3] = [Self::Tree, Self::Fern, Self::Dragon];
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Tree => "Pythagoras tree",
            Self::Fern => "Barnsley fern",
            Self::Dragon => "Heighway dragon",
        }
    }
    pub(super) fn levels(self) -> [u32; 2] {
        match self {
            Self::Tree => [1, 15],
            Self::Fern => [8, 20],
            Self::Dragon => [1, 16],
        }
    }
    pub(super) fn count(self, n: u32) -> u32 {
        if self == Self::Tree {
            (2 << n) - 1
        } else {
            1 << n
        }
    }
    pub(super) fn controls(self) -> [(&'static str, [f32; 2]); 2] {
        match self {
            Self::Tree => [("Branch angle", [31., 59.]), ("Square fill", [0.45, 1.])],
            Self::Fern => [("Curl", [-0.07, 0.13]), ("Point size", [0.4, 5.])],
            Self::Dragon => [("Fold angle", [35., 50.]), ("Line width", [0.4, 6.])],
        }
    }
    pub(super) fn preset(self) -> Params {
        match self {
            Self::Tree => Params {
                level: 10,
                angle: 42.,
                width: 0.972,
                palette: 0,
            },
            Self::Fern => Params {
                level: 16,
                angle: 0.04,
                width: 1.25,
                palette: 1,
            },
            Self::Dragon => Params {
                level: 12,
                angle: 45.,
                width: 2.3,
                palette: 2,
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Params {
    pub level: u32,
    pub angle: f32,
    pub width: f32,
    pub palette: usize,
}

#[derive(Clone, Copy, Debug)]
struct V(f32, f32);
impl Add for V {
    type Output = V;
    fn add(self, b: V) -> V {
        V(self.0 + b.0, self.1 + b.1)
    }
}
impl Sub for V {
    type Output = V;
    fn sub(self, b: V) -> V {
        V(self.0 - b.0, self.1 - b.1)
    }
}
impl Mul<f32> for V {
    type Output = V;
    fn mul(self, k: f32) -> V {
        V(self.0 * k, self.1 * k)
    }
}
impl V {
    fn normal(self) -> Self {
        V(-self.1, self.0)
    }
    fn screen(self) -> Point {
        Point::new(self.0, -self.1)
    }
}
const O: V = V(0., 0.);
const X: V = V(1., 0.);

struct Bounds {
    lo: V,
    hi: V,
}
impl Bounds {
    fn add(&mut self, p: V) {
        self.lo = V(self.lo.0.min(p.0), self.lo.1.min(p.1));
        self.hi = V(self.hi.0.max(p.0), self.hi.1.max(p.1));
    }
    fn fit(&self, view: Rect, zoom: f32, pan: Point) -> (V, f32) {
        let d = self.hi - self.lo;
        let s = (view.width / d.0.max(0.01)).min(view.height / d.1.max(0.01)) * 0.90 * zoom;
        (
            V(
                view.x + view.width * 0.5 + pan.x,
                -view.y - view.height * 0.5 - pan.y,
            ) - (self.lo + self.hi) * (s * 0.5),
            s,
        )
    }
}

// 左右子边拼成父方形的顶边，点积为零。局部基保持正交，无需逐节点求角度。
fn tree(o: V, u: V, split: V, n: u32, emit: &mut impl FnMut(V, V, u32)) {
    emit(o, u, n);
    if n == 0 {
        return;
    }
    let v = u.normal();
    let a = u * split.0 + v * split.1;
    tree(o + v, a, split, n - 1, emit);
    tree(o + v + a, u - a, split, n - 1, emit);
}
// 纸折曲线的第二段翻转折向，仍按从头到尾的顺序着色。
fn dragon(a: V, b: V, k: f32, n: u32, emit: &mut impl FnMut(V, V)) {
    if n == 0 {
        emit(a, b);
        return;
    }
    let mid = (a + b) * 0.5 + (b - a).normal() * k;
    dragon(a, mid, k.abs(), n - 1, emit);
    dragon(mid, b, -k.abs(), n - 1, emit);
}
fn fern(curl: f32, count: u32, mut emit: impl FnMut(V)) {
    let mut seed = 0x3c68_4a91u32;
    let (mut x, mut y) = (0., 0.);
    for i in 0..count + 32 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let pick = (u64::from(seed) * 100) >> 32;
        (x, y) = match pick {
            0 => (0., 0.16 * y),
            1..=85 => (0.85 * x + curl * y, -curl * x + 0.85 * y + 1.6),
            86..=92 => (0.2 * x - 0.26 * y, 0.23 * x + 0.22 * y + 1.6),
            _ => (-0.15 * x + 0.28 * y, 0.26 * x + 0.24 * y + 0.44),
        };
        // 同一前缀在各密度下完全相同。斜置叶片以适应宽屏。
        if i >= 32 {
            emit(V(x * 0.8 + y * 0.6, y * 0.8 - x * 0.6));
        }
    }
}

const STOPS: [[[u8; 3]; 5]; 3] = [
    [
        [194, 103, 61],
        [249, 169, 83],
        [255, 221, 139],
        [248, 117, 92],
        [205, 67, 102],
    ],
    [
        [22, 103, 111],
        [34, 172, 145],
        [109, 223, 157],
        [199, 238, 134],
        [255, 228, 145],
    ],
    [
        [93, 100, 231],
        [162, 112, 246],
        [247, 144, 191],
        [130, 195, 249],
        [86, 238, 212],
    ],
];
pub(super) fn gradient(palette: usize, t: f32, alpha: u8) -> Color {
    let f = t.clamp(0., 1.) * 4.;
    let i = (f as usize).min(3);
    let p = STOPS[palette];
    let channel = |j: usize| {
        (p[i][j] as f32 + (p[i + 1][j] as f32 - p[i][j] as f32) * (f - i as f32)).round() as u8
    };
    Color::srgb8(channel(0), channel(1), channel(2), alpha)
}

pub(super) fn tree_params(
    view: Rect,
    state: &super::State,
    scale: f32,
) -> laser_vulkan::SquareTree {
    let p = state.params();
    let (zoom, pan, n, wave) = (state.zoom, state.pan, p.level, state.phase.sin());
    let mut bounds = Bounds { lo: O, hi: O };
    let (sin, cos) = (p.angle + wave * 4.).to_radians().sin_cos();
    let split = V(cos * cos, sin * cos);
    tree(O, X, split, n.min(11), &mut |o, u, _| {
        bounds.add(o);
        bounds.add(o + u);
        bounds.add(o + u.normal());
        bounds.add(o + u + u.normal());
    });
    let (o, s) = bounds.fit(view, zoom, pan);
    let colors: [_; 16] =
        std::array::from_fn(|i| gradient(p.palette, (i as f32 / n.min(13) as f32).powf(0.8), 241));
    laser_vulkan::SquareTree {
        origin: [o.0, o.1],
        side: s,
        split: [split.0, split.1],
        scale,
        depth: n,
        fill: p.width,
        palette: colors,
        background: Color::srgb8(12, 16, 23, 255),
    }
}

/// 返回实际进入绘制列表的图元数。估计取景只用低阶前缀，绘制不做小图元剔除。
pub(super) fn draw(list: &mut DrawList, view: Rect, state: &super::State, scale: f32) -> usize {
    let (kind, p, phase, zoom, pan) = (
        state.kind,
        state.params(),
        state.phase,
        state.zoom,
        state.pan,
    );
    let start = list.shapes().len();
    let mut canvas = list.canvas(view);
    let mut bounds = Bounds { lo: O, hi: O };
    let wave = phase.sin();
    let n = p.level;
    match kind {
        Kind::Tree => {
            let t = tree_params(view, state, scale);
            let o = V(t.origin[0], t.origin[1]);
            let s = t.side;
            let split = V(t.split[0], t.split[1]);
            let colors = t.palette;
            tree(o, X * s, split, n, &mut |o, u, left| {
                let v = u.normal();
                let inset = (1. - p.width) * 0.5;
                canvas.parallelogram(
                    (o + (u + v) * inset).screen(),
                    (u * p.width).screen(),
                    (v * p.width).screen(),
                    colors[(n - left) as usize],
                );
            });
        }
        Kind::Fern => {
            let curl = p.angle + wave * 0.022;
            fern(curl, 1 << 14, |v| bounds.add(v));
            let (o, s) = bounds.fit(view, zoom, pan);
            let colors: [_; 256] =
                std::array::from_fn(|i| gradient(p.palette, i as f32 / 255., 166));
            // 网格和自由坐标共用相同的 IFS 样本，保留重叠图元与原始绘制顺序。
            let step = 0.25 / scale;
            use super::controls::Mark;
            let grid = matches!(state.mark, Mark::Grid | Mark::GridCircle);
            let circle = matches!(state.mark, Mark::Circle | Mark::GridCircle);
            let width = p.width * zoom;
            let w = if grid {
                (width / step).round().max(1.) * step
            } else {
                width
            };
            let radius = w * 0.5;
            fern(curl, 1 << n, |v| {
                let pos = (o + v * s).screen();
                let t = ((v.1 * 0.8 + v.0 * 0.6) * 24.).clamp(0., 255.);
                let origin = |x: f32| {
                    if grid {
                        ((x - radius) / step).round() * step
                    } else {
                        x - radius
                    }
                };
                canvas.rounded_rect(
                    Rect::new(origin(pos.x), origin(pos.y), w, w),
                    if circle { radius } else { 0. },
                    colors[t as usize],
                );
            });
        }
        Kind::Dragon => {
            let k = 0.5 * (p.angle + wave * 2.5).to_radians().tan();
            dragon(O, X, k, n.min(12), &mut |_, b| bounds.add(b));
            let (o, s) = bounds.fit(view, zoom, pan);
            let colors: [_; 256] =
                std::array::from_fn(|i| gradient(p.palette, i as f32 / 255., 240));
            let mut index = 0u32;
            // 所有线段等长，只求一次法向的归一化倍率。
            let width = p.width * zoom;
            let length = s * (0.25 + k * k).sqrt().powi(n as i32);
            let factor = width / length;
            dragon(o, o + X * s, k, n, &mut |a, b| {
                let u = b - a;
                let v = u.normal() * factor;
                let c = colors[((index << 8) >> n) as usize];
                canvas.parallelogram(
                    (a - v * 0.5 - u * (factor * 0.15)).screen(),
                    (u * (1. + factor * 0.3)).screen(),
                    v.screen(),
                    c,
                );
                index += 1;
            });
        }
    }
    list.shapes().len() - start
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identical_inputs_replay_and_motion_changes_geometry() {
        for kind in Kind::ALL {
            let mut s = super::super::State::default();
            s.kind = kind;
            let mut list = DrawList::new();
            let view = Rect::new(0., 0., 960., 640.);
            let count = draw(&mut list, view, &s, 1.25);
            list.validate().unwrap();
            assert_eq!(count, kind.count(s.params().level) as usize);
            let snapshot = list.shapes().to_vec();
            list.clear();
            draw(&mut list, view, &s, 1.25);
            assert!(snapshot == list.shapes());
            list.clear();
            s.phase = 1.;
            draw(&mut list, view, &s, 1.25);
            assert!(snapshot != list.shapes());
        }
    }
    #[test]
    fn exact_counts_and_safe_instance_sizes() {
        for k in Kind::ALL {
            let n = k.levels()[1];
            let count = k.count(n);
            assert!((count as usize + 4096) * 48 < render2d_gpu::MAX_BUFFER_BYTES);
            let mut total = 0;
            match k {
                Kind::Tree => tree(O, X, V(0.5, 0.5), n, &mut |_, _, _| total += 1),
                Kind::Fern => fern(0.04, 1 << n, |_| total += 1),
                Kind::Dragon => dragon(O, X, 0.5, n, &mut |_, _| total += 1),
            }
            assert_eq!(total, count);
        }
    }
    #[test]
    fn children_share_one_right_triangle() {
        let mut edges = vec![];
        tree(O, X, V(0.64, 0.48), 1, &mut |a, u, _| edges.push((a, u)));
        let (_, u) = edges[1];
        let (b, v) = edges[2];
        assert!((u.0 * v.0 + u.1 * v.1).abs() < 1e-6);
        assert_eq!((b + v).0, 1.);
        assert!(((b + v).1 - 1.).abs() < 1e-6);
    }
}
