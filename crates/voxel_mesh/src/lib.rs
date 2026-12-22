//! 64³ 体素建网。SVDAG 和程序地形共用列掩码、面判据及最少矩形分解。
//! 只输出区块局部坐标，纹理、着色与 GPU 资源由上层持有。
#![forbid(unsafe_code)]
use rectangle_decomposition::{DenseLabels64, SparseOptimalScratch64};
use std::borrow::Borrow;
use svdag_view::DagView;

mod terrain;
pub use terrain::TerrainGrid;

/// 方块的几何和遮挡语义。同介质按方块编号判等，裁切面永远不遮挡邻面。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Empty,
    Solid,
    Cutout,
    Medium,
    Cross,
}

/// 顺序顶点与平铺次数。face 为 -X、+X、-Y、+Y、-Z、+Z 的序号，双面十字片为 None。
#[derive(Debug, PartialEq)]
pub struct Quad {
    pub points: [[f32; 3]; 4],
    pub face: Option<usize>,
    pub id: u8,
    pub tiles: [u32; 2],
}

struct Output<F>(F);
impl<F: FnMut(Quad)> Output<F> {
    fn rect(
        &mut self,
        face: usize,
        plane: usize,
        [mut a, mut b]: [usize; 2],
        [c, d]: [usize; 2],
        id: u8,
    ) {
        let (w, h) = (b - a, d - c);
        if matches!(face, 1 | 3 | 4) {
            std::mem::swap(&mut a, &mut b);
        }
        let p = |u, v| {
            match face / 2 {
                0 => [plane, v, u],
                1 => [u, plane, v],
                _ => [u, v, plane],
            }
            .map(|i| i as f32)
        };
        (self.0)(Quad {
            points: [p(a, c), p(b, c), p(b, d), p(a, d)],
            face: Some(face),
            id,
            tiles: [w as u32, h as u32],
        });
    }

    fn crosses(&mut self, x: usize, z: usize, col: &Column) {
        let mut mask = col.cross;
        while mask != 0 {
            let id = col.blocks[mask.trailing_zeros() as usize];
            let y = mask.trailing_zeros() as f32;
            mask &= mask - 1;
            let (x, z) = (x as f32, z as f32);
            // 两个双面片共享一整张纹理。下边对应图集末行，透明纹素由 any-hit 继续遍历。
            for (a, b) in [(x, x + 1.), (x + 1., x)] {
                (self.0)(Quad {
                    points: [
                        [a, y, z],
                        [b, y, z + 1.],
                        [b, y + 1., z + 1.],
                        [a, y + 1., z],
                    ],
                    face: None,
                    id,
                    tiles: [1; 2],
                });
            }
        }
    }
}

// 一个索引表示一列。0 是所有未触及列共享的空列，非零列只按需分配。
#[derive(Clone)]
struct Column {
    k: usize,
    blocks: [u8; 64],
    opaque: u64,
    cubes: u64,
    media: u64,
    // 非零时所有介质位同号，混合列用逐位比较。
    medium_id: u8,
    cross: u64,
    below: u8,
    above: u8,
}
impl Column {
    const EMPTY: Self = Self {
        k: 0,
        blocks: [0; 64],
        opaque: 0,
        cubes: 0,
        media: 0,
        medium_id: 0,
        cross: 0,
        below: 0,
        above: 0,
    };

    fn add_medium(&mut self, id: u8, mask: u64) {
        if self.media == 0 {
            self.medium_id = id;
        } else if self.medium_id != id {
            self.medium_id = 0;
        }
        self.media |= mask;
    }

    fn new(k: usize, blocks: [u8; 64], kinds: &[Kind; 256]) -> Self {
        let mut c = Self {
            k,
            blocks,
            ..Self::EMPTY
        };
        let mut cutout = 0;
        for (y, &id) in blocks.iter().enumerate() {
            let bit = 1u64 << y;
            match kinds[id as usize] {
                Kind::Empty => (),
                Kind::Solid => c.opaque |= bit,
                Kind::Cutout => cutout |= bit,
                Kind::Medium => c.add_medium(id, bit),
                Kind::Cross => c.cross |= bit,
            }
        }
        c.cubes = c.opaque | cutout | c.media;
        c
    }

    fn patch(&mut self, lo: i32, hi: i32, id: u8, kind: Kind) {
        if lo < 0 {
            self.below = id;
        }
        if hi > 64 {
            self.above = id;
        }
        let (lo, hi) = (lo.max(0) as usize, hi.min(64) as usize);
        if lo >= hi {
            return;
        }
        self.blocks[lo..hi].fill(id);
        let mask = (u64::MAX << lo) & (u64::MAX >> (64 - hi));
        self.opaque &= !mask;
        self.media &= !mask;
        self.cubes &= !mask;
        self.cross &= !mask;
        match kind {
            Kind::Empty => return,
            Kind::Cross => {
                self.cross |= mask;
                return;
            }
            Kind::Solid => self.opaque |= mask,
            Kind::Medium => self.add_medium(id, mask),
            Kind::Cutout => (),
        }
        self.cubes |= mask;
    }

    fn faces(
        &self,
        b: &Self,
        face: usize,
        kinds: &[Kind; 256],
        floor: bool,
        mut emit: impl FnMut(usize, u8),
    ) {
        let shift = |m: u64| match face {
            2 => m << 1,
            3 => m >> 1,
            _ => m,
        };
        let mut visible = self.cubes & !shift(b.opaque);
        // 介质只有在编号相同时才能消去公共面。树叶之间两侧都保留。
        let mut pairs = self.media & shift(b.media);
        if pairs != 0 && self.medium_id != 0 && b.medium_id != 0 {
            if self.medium_id == b.medium_id {
                visible &= !pairs;
            }
            pairs = 0;
        }
        while pairs != 0 {
            let y = pairs.trailing_zeros() as usize;
            pairs &= pairs - 1;
            let j = match face {
                2 => y - 1,
                3 => y + 1,
                _ => y,
            };
            if self.blocks[y] == b.blocks[j] {
                visible &= !(1 << y);
            }
        }
        let covered = |i: usize, other: u8| match kinds[other as usize] {
            Kind::Solid => true,
            Kind::Medium => self.blocks[i] == other,
            _ => false,
        };
        if face == 2 && (floor || covered(0, self.below)) {
            visible &= !1;
        }
        if face == 3 && covered(63, self.above) {
            visible &= !(1 << 63);
        }
        while visible != 0 {
            let y = visible.trailing_zeros() as usize;
            visible &= visible - 1;
            emit(y, self.blocks[y]);
        }
    }
}

fn face_coords(face: usize, x: usize, y: usize, z: usize) -> [usize; 3] {
    match face / 2 {
        0 => [x, z, y],
        1 => [y, x, z],
        _ => [z, x, y],
    }
}

/// 单次建网的列和一格采样环。编号 0 必须是空气。可在写入 SVDAG 前提供底图。
pub struct Chunk<'a> {
    kinds: &'a [Kind; 256],
    index: [u16; 66 * 66],
    cols: Vec<Column>,
    floor: bool,
}

impl<'a> Chunk<'a> {
    /// 创建六面开放的空区块，稀疏场景无需分配 64³ 稠密体素。
    pub fn empty(kinds: &'a [Kind; 256]) -> Self {
        assert_eq!(kinds[0], Kind::Empty);
        Self {
            kinds,
            index: [0; 66 * 66],
            cols: vec![Column::EMPTY],
            floor: false,
        }
    }

    /// 采样相对 XZ 坐标 -1..=64 的完整列，底部封闭，顶部开放。
    pub fn terrain(kinds: &'a [Kind; 256], sample: impl Fn(i32, i32) -> [u8; 64]) -> Self {
        let mut chunk = Self::empty(kinds);
        chunk.floor = true;
        chunk.cols.reserve_exact(66 * 66);
        for z in -1..=64 {
            for x in -1..=64 {
                let k = chunk.cols.len() - 1;
                chunk.index[k] = chunk.cols.len() as u16;
                chunk.cols.push(Column::new(k, sample(x, z), kinds));
            }
        }
        chunk
    }

    /// 覆盖世界坐标 origin 起的 64³ 区块和六邻域。零叶保留原值，非零叶可映射为空气。
    /// 原点及采样环超出 i32 范围或视图损坏时丢弃局部修改，返回 None。
    pub fn with_dag(
        mut self,
        dag: &DagView<'_>,
        origin: [i32; 3],
        decode: impl Fn(u32) -> u8,
    ) -> Option<Self> {
        if origin.iter().any(|&n| n == i32::MIN || n > i32::MAX - 65) {
            return None;
        }
        let [x, y, z] = origin;
        dag.visit_nonzero(
            origin.map(|v| v - 1),
            origin.map(|v| v + 65),
            |lo, hi, value| {
                let id = decode(value);
                if self.cols.len() == 1 && id != 0 {
                    self.cols
                        .reserve(((hi[2] - lo[2]) * (hi[0] - lo[0])) as usize);
                }
                for j in lo[2] - z + 1..hi[2] - z + 1 {
                    for i in lo[0] - x + 1..hi[0] - x + 1 {
                        let k = (j * 66 + i) as usize;
                        let slot = &mut self.index[k];
                        if *slot == 0 {
                            if id == 0 {
                                continue;
                            }
                            *slot = self.cols.len() as u16;
                            self.cols.push(Column { k, ..Column::EMPTY });
                        }
                        self.cols[*slot as usize].patch(
                            lo[1] - y,
                            hi[1] - y,
                            id,
                            self.kinds[id as usize],
                        );
                    }
                }
            },
        )?;
        Some(self)
    }

    /// 消费当前快照，输出中心区块的可见四边形，邻块只参与遮挡。
    pub fn mesh(self, emit: impl FnMut(Quad)) {
        self.build(1, |_, _| -> Column { unreachable!() }, emit);
    }

    fn build<C: Borrow<Column>>(
        self,
        scale: usize,
        source: impl Fn(i32, i32) -> C,
        emit: impl FnMut(Quad),
    ) {
        if self.cols.len() == 1 {
            return;
        }
        let mut mesh = Output(emit);
        let size = 64 * scale;
        let rim = usize::from(scale > 1);
        let col = |k: usize| &self.cols[self.index[k] as usize];
        let mut planes: Vec<Vec<(u8, u8, u8)>> = (0..384).map(|_| Vec::new()).collect();
        for a in &self.cols[1..] {
            let k = a.k;
            if k % 66 == 0 || k % 66 == 65 || !(66..65 * 66).contains(&k) {
                continue;
            }
            let (x, z) = (k % 66 - 1, k / 66 - 1);
            // 粗层草片仍为一格宽。落在细采样边圈的中心点由边圈唯一生成。
            let (cx, cz) = (x * scale + scale / 2, z * scale + scale / 2);
            if a.cross != 0 && cx < size - rim && cz < size - rim {
                mesh.crosses(cx, cz, a);
            }
            for (face, j) in [k - 1, k + 1, k, k, k - 66, k + 66].into_iter().enumerate() {
                if rim != 0
                    && matches!(
                        (face, x, z),
                        (0, 0, _) | (1, 63, _) | (4, _, 0) | (5, _, 63)
                    )
                {
                    continue;
                }
                a.faces(col(j), face, self.kinds, self.floor, |y, id| {
                    let [plane, u, v] = face_coords(face, x, y, z);
                    planes[64 * face + plane].push((u as u8, v as u8, id));
                });
            }
        }
        let mut scratch = SparseOptimalScratch64::new();
        for (i, plane) in planes.iter().enumerate() {
            if plane.is_empty() {
                continue;
            }
            let face = i / 64;
            let map = |k: usize| (k * scale).clamp(rim, size - rim);
            let axis = |k| if face / 2 == 1 { k } else { map(k) };
            let vertical = |k| if face / 2 == 1 { map(k) } else { k };
            let depth = axis(i % 64 + (face & 1));
            let mut rect =
                |a, b, c, d, id| mesh.rect(face, depth, [a, b].map(map), [c, d].map(vertical), id);
            if let &[(u, v, id)] = plane.as_slice() {
                let (u, v) = (u as usize, v as usize);
                rect(u, u + 1, v, v + 1, id);
                continue;
            }
            let mut labels = DenseLabels64::new();
            for &(u, v, id) in plane {
                labels.rows_mut()[v as usize][u as usize] = id.into();
            }
            for &r in scratch
                .decompose_labels_borrowed(&labels)
                .expect("valid labels")
            {
                rect(
                    r.x.start as usize,
                    r.x.end as usize,
                    r.y.start as usize,
                    r.y.end as usize,
                    r.value as u8,
                );
            }
        }
        if rim != 0 {
            // 四个角只归 X 边。朝向内部的界面同时负责内侧粗列的反向面。
            let n = size as i32;
            let mut edge = |x: i32, z: i32| {
                let current = source(x, z);
                let a = current.borrow();
                mesh.crosses(x as usize, z as usize, a);
                for (face, (dx, dz)) in [(-1, 0), (1, 0), (0, 0), (0, 0), (0, -1), (0, 1)]
                    .into_iter()
                    .enumerate()
                {
                    let (bx, bz) = (x + dx, z + dz);
                    let inner = (1..n - 1).contains(&bx) && (1..n - 1).contains(&bz);
                    let neighbor;
                    let b = if inner {
                        col(66 * (bz as usize / scale + 1) + bx as usize / scale + 1)
                    } else if face / 2 == 1 {
                        a
                    } else {
                        neighbor = source(bx, bz);
                        neighbor.borrow()
                    };
                    let mut emit = |y, id, side| {
                        let [plane, u, v] = face_coords(face, x as usize, y, z as usize);
                        mesh.rect(side, plane + (face & 1), [u, u + 1], [v, v + 1], id);
                    };
                    a.faces(b, face, self.kinds, self.floor, |y, id| emit(y, id, face));
                    if inner {
                        b.faces(a, face ^ 1, self.kinds, self.floor, |y, id| {
                            emit(y, id, face ^ 1)
                        });
                    }
                }
            };
            for t in 0..n {
                edge(0, t);
                edge(n - 1, t);
            }
            for t in 1..n - 1 {
                edge(t, 0);
                edge(t, n - 1);
            }
        }
    }
}

/// 粗层只缩减内部 XZ 采样。边缘整圈和相邻列始终读取原始体素，
/// 任意层差独立建网。坐标相对区块原点，垂直方向使用完整 64 格，底部封闭。
pub fn mesh_terrain(
    kinds: &[Kind; 256],
    lod: u8,
    source: impl Fn(i32, i32) -> [u8; 64],
    emit: impl FnMut(Quad),
) {
    assert!(lod <= 14, "terrain exceeds 20-bit coordinates");
    let scale = 1usize << lod;
    let center = |i| i * scale as i32 + (scale / 2) as i32;
    let chunk = Chunk::terrain(kinds, |x, z| source(center(x), center(z)));
    chunk.build(scale, |x, z| Column::new(0, source(x, z), kinds), emit);
}

#[cfg(test)]
mod tests {
    use super::*;
    use svdag::{DagOwners, DagPage, SetCell, UniformFill, ZOrder20x3};

    const PALETTE: [Kind; 256] = {
        let mut k = [Kind::Solid; 256];
        k[0] = Kind::Empty;
        k[2] = Kind::Cutout;
        k[3] = Kind::Medium;
        k[4] = Kind::Medium;
        k[5] = Kind::Cross;
        k
    };

    #[test]
    fn masks_match_scalar_on_all_axes_including_halo() {
        for a in 0..=5 {
            for b in 0..=5 {
                let mut x = Column::new(0, [a; 64], &PALETTE);
                let y = Column::new(0, [b; 64], &PALETTE);
                x.below = b;
                x.above = b;
                for face in 0..6 {
                    let mut mask = 0u64;
                    x.faces(&y, face, &PALETTE, false, |i, id| {
                        assert_eq!(a, id);
                        mask |= 1u64 << i;
                    });
                    let visible = !matches!(a, 0 | 5) && b != 1 && !(a == b && matches!(a, 3 | 4));
                    assert_eq!(mask, if visible { u64::MAX } else { 0 }, "{a} {b} {face}");
                }
            }
        }
    }

    #[test]
    fn mixed_media_hide_only_equal_ids_after_patches() {
        let mut a = Column::new(0, [3; 64], &PALETTE);
        let mut b = a.clone();
        a.patch(22, 26, 4, Kind::Medium);
        b.patch(24, 28, 4, Kind::Medium);
        let mut visible = Vec::new();
        a.faces(&b, 1, &PALETTE, false, |i, _| visible.push(i));
        assert_eq!(visible, [22, 23, 26, 27]);
        visible.clear();
        a.faces(&a, 3, &PALETTE, false, |i, _| visible.push(i));
        assert_eq!(visible, [21, 25, 63]);
    }

    #[test]
    fn sparse_voxel_and_neighbors_in_all_six_directions() {
        for face in 0..6 {
            let axis = face / 2;
            let mut p = [80; 3];
            p[axis] = if face % 2 == 0 { 64 } else { 127 };
            let mut neighbor = p;
            neighbor[axis] = if face % 2 == 0 { 63 } else { 128 };
            let mut page = DagPage::new().unwrap();
            for ([x, y, z], data, count) in [(p, 1, 6), (neighbor, 1, 5), (neighbor, 2, 6)] {
                page.set_cells(&[SetCell {
                    path: ZOrder20x3::encode(x, y, z).unwrap(),
                    data,
                }])
                .unwrap();
                let chunk = Chunk::empty(&PALETTE)
                    .with_dag(&page.view(), [64; 3], |i| i as u8)
                    .unwrap();
                assert!(chunk.cols.len() <= 3);
                let mut quads = Vec::new();
                chunk.mesh(|q| quads.push(q));
                assert_eq!(quads.len(), count);
                assert_eq!(quads.iter().any(|q| q.face == Some(face)), count == 6);
            }
        }
    }

    #[test]
    fn uniform_tiles_merge_but_cutouts_keep_both_interior_faces() {
        DagOwners::scope(|mut owners| {
            let mut dag = owners.create().unwrap();
            let root = dag.root();
            for (data, expected) in [(1, 6), (2, 384), (3, 6), (0, 0)] {
                dag.fill_uniform(
                    root,
                    &[UniformFill {
                        path: ZOrder20x3::ZERO,
                        lod: 6,
                        data,
                    }],
                )
                .unwrap();
                let view = dag.view(root).unwrap();
                let mut seen = [[false; 64]; 6];
                let mut count = 0;
                Chunk::empty(&PALETTE)
                    .with_dag(&view, [0; 3], |v| v as u8)
                    .unwrap()
                    .mesh(|q| {
                        assert_eq!(q.tiles, [64, 64]);
                        let face = q.face.unwrap();
                        let i = q.points[0][face / 2] as usize - face % 2;
                        assert!(!seen[face][i]);
                        seen[face][i] = true;
                        count += 1;
                    });
                assert_eq!(count, expected);
            }
        });
    }

    #[test]
    fn sparse_overlay_matches_dense_reference() {
        let mut cells = Vec::new();
        let mut data = vec![[1u8; 64]; 66 * 66];
        let mut state = 42u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state >> 8
        };
        for _ in 0..2048 {
            let (x, y, z) = (next() % 66, next() % 64, next() % 66);
            let id = next() % 6;
            data[(z * 66 + x) as usize][y as usize] = id as u8;
            let path = ZOrder20x3::encode(x + 63, y + 64, z + 63).unwrap();
            cells.push(SetCell { path, data: id + 1 });
        }
        cells.sort_by_key(|c| c.path.value());
        let mut page = DagPage::new().unwrap();
        page.set_cells(&cells).unwrap();
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        Chunk::terrain(&PALETTE, |_, _| [1; 64])
            .with_dag(&page.view(), [64; 3], |v| (v - 1) as u8)
            .unwrap()
            .mesh(|q| actual.push(q));
        Chunk::terrain(&PALETTE, |x, z| data[((z + 1) * 66 + x + 1) as usize])
            .mesh(|q| expected.push(q));
        assert_eq!(expected, actual);
    }

    #[test]
    #[ignore = "manual CPU timing"]
    fn measure_sparse() {
        use std::hint::black_box;
        DagOwners::scope(|mut owners| {
            let mut dag = owners.create().unwrap();
            let root = dag.root();
            for (data, lod, n) in [(1, 0, 5000u32), (1, 6, 250), (3, 6, 250)] {
                dag.fill_uniform(
                    root,
                    &[UniformFill {
                        path: ZOrder20x3::ZERO,
                        lod,
                        data,
                    }],
                )
                .unwrap();
                let view = dag.view(root).unwrap();
                let mut timings = [std::time::Duration::ZERO; 5];
                for t in &mut timings {
                    let start = std::time::Instant::now();
                    for _ in 0..n {
                        let mut count = 0;
                        Chunk::empty(&PALETTE)
                            .with_dag(black_box(&view), [0; 3], |v| v as u8)
                            .unwrap()
                            .mesh(|q| {
                                black_box(q);
                                count += 1;
                            });
                        assert_eq!(count, 6);
                    }
                    *t = start.elapsed() / n;
                }
                timings.sort();
                eprintln!("id={data} lod={lod}: {:?}", timings[2]);
            }
        });
    }
}
