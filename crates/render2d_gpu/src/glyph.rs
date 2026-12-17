//! 字形与路径按双轴极值拆成单调段，保留原始阶数。带表和曲线偏移均以 u32 为单位。
use super::{Error, Frame2d};
use render2d::{
    OutlineSegment,
    text::{OutlineKey, TextSystem},
};

#[derive(Clone, Copy)]
pub(super) struct Glyph {
    pub origin: [f32; 2],
    pub size: [f32; 2],
    pub table: u32,
    pub bands: u32,
}

type Point = [f64; 2];
#[derive(Clone, Copy, Debug)]
pub(super) struct Piece {
    pub(super) degree: usize,
    pub(super) points: [Point; 4],
}

impl Piece {
    pub(super) fn new(segment: OutlineSegment) -> Self {
        let p = segment.points();
        let mut points = [[0.; 2]; 4];
        for (dst, src) in points.iter_mut().zip(p) {
            *dst = src.map(f64::from)
        }
        Self {
            degree: p.len() - 1,
            points,
        }
    }

    // 拓扑求交与描边产生的控制点以 FP64 保留至分段及归一化完成。
    pub(super) fn from_curve(seg: kurbo::PathSeg) -> Self {
        use kurbo::PathSeg::*;
        let p = |v: kurbo::Point| [v.x, v.y];
        let zero = [0.; 2];
        match seg {
            Line(l) => Self {
                degree: 1,
                points: [p(l.p0), p(l.p1), zero, zero],
            },
            Quad(q) => Self {
                degree: 2,
                points: [p(q.p0), p(q.p1), p(q.p2), zero],
            },
            Cubic(c) => Self {
                degree: 3,
                points: [p(c.p0), p(c.p1), p(c.p2), p(c.p3)],
            },
        }
    }
    pub(super) fn bounds(&self, axis: usize) -> (f64, f64) {
        let a = self.points[0][axis];
        let b = self.points[self.degree][axis];
        (a.min(b), a.max(b))
    }

    // de Casteljau 同时构造左右段，共用切点，避免段间裂缝。
    pub(super) fn split(self, t: f64) -> (Self, Self) {
        let mut work = self.points;
        let mut l = self;
        let mut r = self;
        for k in 1..=self.degree {
            let n = self.degree - k;
            for j in 0..=n {
                for axis in 0..2 {
                    work[j][axis] = (work[j + 1][axis] - work[j][axis]).mul_add(t, work[j][axis]);
                }
            }
            l.points[k] = work[0];
            r.points[n] = work[n];
        }
        (l, r)
    }

    // 导数的 Bernstein 控制点为相邻差分。二次求根用共轭式避免相消。
    fn extrema(&self, axis: usize) -> [f64; 2] {
        let [p, q, r, s] = self.points.map(|v| v[axis]);
        let (d, e, f) = (q - p, r - q, s - r);
        let (a, b, c) = match self.degree {
            1 => return [0.; 2],
            2 => (0., e - d, d),
            _ => (d - 2. * e + f, 2. * (e - d), d),
        };
        if a == 0. {
            return [if b == 0. { 0. } else { -c / b }, 0.];
        }
        let disc = b.mul_add(b, -4. * a * c);
        if disc <= 0. {
            return [0.; 2];
        }
        let k = -0.5 * (b + disc.sqrt().copysign(b));
        [k / a, c / k]
    }
    pub(super) fn monotone(self, out: &mut Vec<Self>) {
        let [a, b] = self.extrema(0);
        let [c, d] = self.extrema(1);
        let mut cuts = [a, b, c, d];
        cuts.sort_unstable_by(f64::total_cmp);
        let mut suffix = self;
        let mut start = 0.;
        for end in cuts {
            if end > start && end < 1. {
                let (l, r) = suffix.split((end - start) / (1. - start));
                out.push(l);
                suffix = r;
                start = end;
            }
        }
        out.push(suffix);
    }
}

impl Frame2d {
    pub(super) fn glyph(
        &mut self,
        text: &mut TextSystem,
        key: OutlineKey,
    ) -> Result<Option<Glyph>, Error> {
        let pos = match self.keys.binary_search_by_key(&key, |v| v.0) {
            Ok(i) => return Ok(self.keys[i].1),
            Err(i) => i,
        };
        text.outline(key, &mut self.scratch);
        super::topology::prepare(
            &self.scratch,
            render2d::PathStyle::Fill(render2d::FillRule::NonZero),
            1.,
            &mut self.pieces,
        )?;
        // 空间分类仅对持久字形有效，表前一字为根地址，零表示回退。
        if let Some(index) = &mut self.spatial {
            super::check_len::<u32>(self.words.len() + 1)?;
            self.words.push(0);
            index.bytes += 4;
        }
        let glyph = pack(&mut self.words, &mut self.pieces, &mut self.order)?;
        if let (Some(index), Some(g)) = (&mut self.spatial, glyph) {
            // 读取实际上传的归一化控制点，保留分带省去的水平边。
            let base = g.table as usize + 2 * g.bands as usize;
            for (piece, raw) in self
                .pieces
                .iter_mut()
                .zip(self.words[base..].chunks_exact(8))
            {
                for (point, xy) in piece.points.iter_mut().zip(raw.chunks_exact(2)) {
                    *point = [
                        f32::from_bits(xy[0]) as f64 * 64.,
                        f32::from_bits(xy[1]) as f64 * 64.,
                    ];
                }
            }
            index.add(&mut self.words, g.table, &self.pieces);
        }
        self.keys.insert(pos, (key, glyph));
        Ok(glyph)
    }
}

pub(super) fn pack(
    words: &mut Vec<u32>,
    curves: &mut [Piece],
    order: &mut Vec<usize>,
) -> Result<Option<Glyph>, Error> {
    if curves.is_empty() {
        return Ok(None);
    }
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for curve in curves.iter() {
        for p in &curve.points[..=curve.degree] {
            if p.iter().any(|v| !v.is_finite()) {
                return Err(Error::Invalid);
            }
        }
        for i in 0..2 {
            let (a, b) = curve.bounds(i);
            lo[i] = lo[i].min(a);
            hi[i] = hi[i].max(b);
        }
    }
    let size = [hi[0] - lo[0], hi[1] - lo[1]];
    if size.contains(&0.) {
        return Ok(None);
    }
    if size
        .iter()
        .any(|&v| !(v as f32).is_finite() || v as f32 == 0.)
        || lo.iter().any(|&v| !(v as f32).is_finite())
    {
        return Err(Error::Invalid);
    }
    let bands = curves.len().div_ceil(4).clamp(1, 16);
    // 每条曲线占 8 字，标签只需 26 位槽号，余下 6 位记录首带和次数。
    let base = (words.len() + 2 * bands).next_multiple_of(8);
    let table = base - 2 * bands;
    super::check_len::<u32>(base + 8 * curves.len())?;
    words.resize(base, 0);
    for curve in curves.iter_mut() {
        for j in 0..4 {
            for i in 0..2 {
                let v = if j <= curve.degree {
                    ((curve.points[j][i] - lo[i]) / size[i]) as f32
                } else {
                    0.
                };
                curve.points[j][i] = v as f64;
                words.push(v.to_bits());
            }
        }
    }
    // 水平边的 dy 为零。其余曲线按最大 x 降序放入连续的行带。
    order.clear();
    order.extend(0..curves.len());
    order.sort_unstable_by(|&i, &j| curves[j].bounds(0).1.total_cmp(&curves[i].bounds(0).1));
    for band in 0..bands {
        let slot = table + 2 * band;
        words[slot] = words.len() as u32;
        for &i in order.iter() {
            let (a, b) = curves[i].bounds(1);
            let first = ((a as f32 * bands as f32) as usize).min(bands - 1);
            if a != b && first <= band && b as f32 * bands as f32 >= band as f32 {
                // 记录首带，像素跨带时只积分一次。
                super::check_len::<u32>(words.len() + 1)?;
                words.push(
                    (curves[i].degree as u32) << 30 | (first as u32) << 26 | (base / 8 + i) as u32,
                );
            }
        }
        words[slot + 1] = words.len() as u32;
    }
    // 带表之后保存与字号无关的求交分组，供逐帧调度复用。
    super::grid::pack(words, curves, order, base)?;
    Ok(Some(Glyph {
        origin: lo.map(|v| v as f32),
        size: size.map(|v| v as f32),
        table: table as u32,
        bands: bands as u32,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_slot_above_old_word_limit() {
        let mut words = Vec::with_capacity((1 << 24) + 32);
        words.resize((1 << 24) + 1, 0);
        let mut curves = [Piece::new(OutlineSegment::Line([[0., 0.], [1., 1.]]))];
        let g = pack(&mut words, &mut curves, &mut Vec::new())
            .unwrap()
            .unwrap();
        let table = g.table as usize;
        assert!(table > 1 << 24);
        let tag = words[words[table] as usize];
        assert_eq!((tag & 0x03ff_ffff) as usize * 8, table + 2);
        assert_eq!(words[table + 4], 1f32.to_bits());
    }
    #[test]
    fn perpendicular_lines_are_binned_and_sorted() {
        let mut curves = [
            [[0., 0.], [0., 1.]],
            [[1., 0.], [1., 1.]],
            [[0., 0.], [1., 0.]],
        ]
        .map(|p| Piece::new(OutlineSegment::Line(p)));
        let mut words = Vec::new();
        pack(&mut words, &mut curves, &mut Vec::new()).unwrap();
        assert_eq!(&words[6..8], &[32, 34]);
        assert_eq!(&words[32..], &[0x40000002, 0x40000001, 0]);
    }
    #[test]
    fn split_preserves_cubic_and_shared_extrema() {
        let c = Piece::new(OutlineSegment::Cubic([
            [0., 0.],
            [2., 3.],
            [-1., -3.],
            [1., 0.],
        ]));
        let mut pieces = Vec::new();
        c.monotone(&mut pieces);
        assert_eq!(pieces.len(), 5);
        let mut cuts = vec![0., 1.];
        cuts.extend(c.extrema(0));
        cuts.extend(c.extrema(1));
        cuts.sort_by(f64::total_cmp);
        for (piece, range) in pieces.iter().zip(cuts.windows(2)) {
            assert_eq!(piece.degree, 3);
            for i in 0..=100 {
                let t = i as f64 / 100.;
                let p = piece.split(t).0.points[3];
                let original = c.split(range[0] + t * (range[1] - range[0])).0.points[3];
                for axis in 0..2 {
                    let (a, b) = piece.bounds(axis);
                    assert!((p[axis] - original[axis]).abs() < 1e-12);
                    assert!(p[axis] >= a - 1e-14 && p[axis] <= b + 1e-14);
                }
            }
        }
        assert!(pieces.windows(2).all(|w| w[0].points[3] == w[1].points[0]));
    }
    #[test]
    fn quadratic_and_degenerate_cubic_have_stable_extrema() {
        for curve in [
            OutlineSegment::Quadratic([[0., 0.], [1., 2.], [2., 0.]]),
            OutlineSegment::Cubic([[0., 0.], [0., 1.], [1., 1.], [1., 0.]]),
        ] {
            let mut pieces = Vec::new();
            Piece::new(curve).monotone(&mut pieces);
            assert_eq!(pieces.len(), 2);
            assert_eq!(pieces[0].points[pieces[0].degree], pieces[1].points[0]);
        }
    }
}
