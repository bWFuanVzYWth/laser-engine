//! 测试与 bench 共用输入；八类单位面来自 Prime 686f5fdc，另加 1/9 挖孔和混合 LOD。
//! 原八类的矩形数量来自同源 334d078，仅作回归指纹；覆盖检查独立回填像素。

use std::num::NonZeroU16;

use rectangle_decomposition::{DenseLabels64, QuadLeaf64};

#[derive(Clone, Copy, Debug)]
pub enum Case {
    Solid,
    Stripes,
    Checkerboard,
    Sparse,
    Dense,
    Holes,
    HolesOneNinth,
    MaxChords,
    ManyLabels,
    MixedLod,
}

pub const CASES: [Case; 10] = [
    Case::Solid,
    Case::Stripes,
    Case::Checkerboard,
    Case::Sparse,
    Case::Dense,
    Case::Holes,
    Case::HolesOneNinth,
    Case::MaxChords,
    Case::ManyLabels,
    Case::MixedLod,
];

/// 将合法的测试叶子逐格展开。越界或重叠说明样本构造有误。
pub fn dense_labels(leaves: &[QuadLeaf64]) -> DenseLabels64 {
    let mut labels = DenseLabels64::new();
    for leaf in leaves {
        let x = usize::from(leaf.u);
        let y = usize::from(leaf.v);
        let side = 1 << leaf.lod;
        for row in &mut labels.rows_mut()[y..y + side] {
            let cells = &mut row[x..x + side];
            assert!(cells.iter().all(|&cell| cell == 0), "overlapping leaves");
            cells.fill(leaf.value.get());
        }
    }
    labels
}

impl Case {
    /// 基准名称，供跨版本比较。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Stripes => "stripes",
            Self::Checkerboard => "checkerboard",
            Self::Sparse => "sparse",
            Self::Dense => "dense",
            Self::Holes => "holes",
            Self::HolesOneNinth => "holes_one_ninth",
            Self::MaxChords => "max_chords",
            Self::ManyLabels => "many_labels",
            Self::MixedLod => "mixed_lod",
        }
    }

    /// 样本预期的矩形数，用于检测回归。
    pub const fn count(self) -> usize {
        match self {
            Self::Solid => 1,
            Self::Stripes => 16,
            Self::Checkerboard => 4096,
            Self::Sparse => 213,
            Self::Dense => 448,
            Self::Holes => 521,
            Self::HolesOneNinth => 480,
            Self::MaxChords => 1025,
            Self::ManyLabels => 768,
            Self::MixedLod => 6,
        }
    }

    /// 生成指定样本的非零叶子。
    pub fn leaves(self) -> Result<Vec<QuadLeaf64>, String> {
        if matches!(self, Self::MixedLod) {
            return [(0, 5), (32, 4), (48, 3), (56, 2), (60, 1), (62, 0)]
                .into_iter()
                .zip(1..=6)
                .map(|((u, lod), value)| {
                    Ok(QuadLeaf64 {
                        u,
                        v: 0,
                        lod,
                        value: NonZeroU16::new(value).ok_or("zero label")?,
                    })
                })
                .collect();
        }
        let mut cells = [0_u16; 4096];
        for (index, cell) in (0_u16..4096).zip(&mut cells) {
            let x = index % 64;
            let y = index / 64;
            let hash = (u32::from(index) + 1).wrapping_mul(0x9e37_79b9);
            let hash = (hash ^ (hash >> 16)).wrapping_mul(0x21f0_aaad);
            let hash = hash ^ (hash >> 15);
            *cell = match self {
                Self::Solid | Self::Holes | Self::HolesOneNinth => 1,
                Self::Stripes => 1 + x / 4,
                Self::Checkerboard => 1 + ((x + y) & 1),
                Self::Sparse => u16::from(hash.is_multiple_of(16)),
                Self::Dense => u16::from(!hash.is_multiple_of(8)),
                Self::MaxChords => u16::from(x & 1 != 0 || y & 1 != 0),
                Self::ManyLabels => {
                    if (x.is_multiple_of(4) && y.is_multiple_of(4)) || (x & 3 == 3 && y & 3 == 3) {
                        0
                    } else {
                        0x8000 + y / 4 * 16 + x / 4
                    }
                }
                Self::MixedLod => 0,
            };
        }
        let hole_target = match self {
            Self::Holes => 512,
            Self::HolesOneNinth => cells.len() / 9,
            _ => 0,
        };
        if hole_target > 0 {
            // 二维 Halton 序列（基数 2 和 3），同一格只计一次。
            let mut holes = 0;
            let mut sample = 0_u32;
            while holes < hole_target {
                let x = sample.reverse_bits() >> 26;
                let (mut numerator, mut denominator, mut value) = (0, 1, sample);
                while denominator < 729 {
                    numerator = numerator * 3 + value % 3;
                    denominator *= 3;
                    value /= 3;
                }
                let index = usize::try_from(numerator * 64 / denominator * 64 + x)
                    .map_err(|error| error.to_string())?;
                let cell = cells.get_mut(index).ok_or("hole outside grid")?;
                if *cell != 0 {
                    *cell = 0;
                    holes += 1;
                }
                sample += 1;
            }
        }
        let mut leaves = Vec::with_capacity(4096);
        for (row, v) in cells.as_chunks::<64>().0.iter().zip(0_u8..64) {
            for (&value, u) in row.iter().zip(0_u8..64) {
                if let Some(value) = NonZeroU16::new(value) {
                    leaves.push(QuadLeaf64 {
                        u,
                        v,
                        lod: 0,
                        value,
                    });
                }
            }
        }
        Ok(leaves)
    }
}
