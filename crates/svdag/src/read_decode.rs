use crate::ZOrder20x3;
use crate::hashdag::{Error, HashDag, RootId};
use crate::node::{Child, slot_at};

const VOLUME: usize = 3;

impl HashDag {
    /// 展开对齐区域到 x 最快、其次 y 和 z 的完整密集输出；不分配、不调度。
    ///
    /// `lod` 为边长指数 `0..=20`，每轴起点须按边长对齐，输出恰好 `2^(3lod)` 项。
    /// 输入形状和 root 错误在写输出前返回；内部结构错误可能留下部分结果。
    pub fn decode_region(
        &self,
        root: RootId,
        path: ZOrder20x3,
        lod: u8,
        output: &mut [u32],
    ) -> Result<(), Error> {
        let side = region(path, lod)?;
        let count = side.checked_pow(3).ok_or(Error::CapacityOverflow)?;
        if output.len() != count {
            return Err(Error::InvalidDenseValues);
        }
        Decoder {
            dag: self,
            output,
            stride: side,
            plane: 0,
        }
        .run::<VOLUME>(root, path, lod)
    }

    /// 展开对齐区域内的一张材料平面；形状和失败语义同 [`Self::decode_region`]。
    ///
    /// `axis` 为法线轴 `0..3`，`plane` 为区域内该轴的坐标；输出恰好 `2^(2lod)` 项，
    /// 列沿 `(axis + 1) % 3`，行沿 `(axis + 2) % 3`。仅遍历与平面相交的子区域。
    pub fn decode_plane(
        &self,
        root: RootId,
        path: ZOrder20x3,
        lod: u8,
        axis: u8,
        plane: usize,
        output: &mut [u32],
    ) -> Result<(), Error> {
        let side = region(path, lod)?;
        if axis >= 3 || plane >= side {
            return Err(Error::InvalidInput);
        }
        if output.len() != side.checked_pow(2).ok_or(Error::CapacityOverflow)? {
            return Err(Error::InvalidDenseValues);
        }
        let mut decoder = Decoder {
            dag: self,
            output,
            stride: side,
            plane,
        };
        match axis {
            0 => decoder.run::<0>(root, path, lod),
            1 => decoder.run::<1>(root, path, lod),
            _ => decoder.run::<2>(root, path, lod),
        }
    }
}

fn region(path: ZOrder20x3, lod: u8) -> Result<usize, Error> {
    if lod > HashDag::AXIS_BITS {
        return Err(Error::InvalidLod(lod));
    }
    if path.value() & ((1_u64 << (3 * lod)) - 1) != 0 {
        return Err(Error::InvalidInput);
    }
    1_usize
        .checked_shl(u32::from(lod))
        .ok_or(Error::CapacityOverflow)
}

#[path = "read_slot.rs"]
mod read_slot;

/// 输出按列、行、层排列。体积按 XYZ 遍历，切片把法线轴转到最后并只访问一层。
struct Decoder<'a> {
    dag: &'a HashDag,
    output: &'a mut [u32],
    stride: usize,
    plane: usize,
}

impl Decoder<'_> {
    fn run<const AXIS: usize>(
        &mut self,
        root: RootId,
        path: ZOrder20x3,
        lod: u8,
    ) -> Result<(), Error> {
        let level = lod.div_ceil(2);
        let root = self.dag.root_child(root)?;
        let child = super::descend::to_lod(&self.dag.pools, root, path, level)?;
        // 奇数 LOD 只取首节点中连续的 2³ 个槽。其余节点均完整对齐。
        let first = if lod % 2 == 1 {
            slot_at(path, level - 1)
        } else {
            0
        };
        self.block::<AXIS>(child, level, self.stride, 0, first)
    }

    #[inline(always)]
    fn fill<const AXIS: usize>(&mut self, side: usize, start: usize, value: u32) {
        let layers = if AXIS == VOLUME { side } else { 1 };
        for z in 0..layers {
            for y in 0..side {
                let i = start + (z * self.stride + y) * self.stride;
                self.output[i..i + side].fill(value);
            }
        }
    }

    fn block<const AXIS: usize>(
        &mut self,
        child: Child,
        level: u8,
        side: usize,
        start: usize,
        first: u8,
    ) -> Result<(), Error> {
        // 每级消耗两位坐标。只挂起尚有兄弟的父块，最多十层，不分配堆内存。
        let mut stack =
            [(child, level, side, start, first, 0usize, None); crate::hashdag::DAG_DEPTH as usize];
        let mut pending = Some(stack[0]);
        let mut depth = 0;
        'walk: loop {
            let (child, level, side, start, first, resume, cached) =
                if let Some(task) = pending.take() {
                    task
                } else if depth > 0 {
                    depth -= 1;
                    stack[depth]
                } else {
                    break;
                };
            let index = match child {
                Child::Leaf(value) => {
                    if side == self.stride {
                        self.output.fill(value);
                    } else if side == 4 {
                        self.fill::<AXIS>(4, start, value);
                    } else {
                        self.fill::<AXIS>(side, start, value);
                    }
                    continue;
                }
                Child::Ptr(index) => index,
            };
            let level = level.checked_sub(1).ok_or(Error::NodeMissing(index))?;
            let node = if let Some(parent) = cached {
                parent
            } else {
                self.dag.pools[usize::from(level)]
                    .get(index)
                    .ok_or(Error::NodeMissing(index))?
            };
            let normal = if AXIS == VOLUME { 2 } else { AXIS as u8 };
            let shift = 2 * level;
            let width = side >> shift;
            let layers = if AXIS == VOLUME { width } else { 1 };
            let mut next = resume;
            for z in resume / (width * width)..layers {
                let slice = if AXIS == VOLUME {
                    z
                } else {
                    (self.plane >> shift) & (width - 1)
                };
                for y in (next / width) % width..width {
                    let offset = start + (((z * self.stride + y) * self.stride) << shift);
                    let slot = |x| read_slot::slot(first, normal, x, y as u8, slice as u8);
                    if level == 0 && node.mask.bits() == 0 {
                        let words = node.values.words();
                        if width == 4 {
                            // 完整末层的首槽必为零，固定它可消去逐元素的下标检查。
                            let src = |x| {
                                words[usize::from(read_slot::slot(
                                    0,
                                    normal,
                                    x,
                                    y as u8,
                                    slice as u8,
                                ))]
                            };
                            self.output[offset..offset + 4].copy_from_slice(&[
                                src(0),
                                src(1),
                                src(2),
                                src(3),
                            ]);
                        } else {
                            let src = |x| words[usize::from(slot(x))];
                            self.output[offset..offset + 2].copy_from_slice(&[src(0), src(1)]);
                        }
                    } else {
                        for x in next % width..width {
                            let sub = node.child(slot(x as u8));
                            let pos = offset + (x << shift);
                            if let Child::Leaf(value) = sub {
                                if level == 1 {
                                    self.fill::<AXIS>(4, pos, value)
                                } else {
                                    self.fill::<AXIS>(1 << shift, pos, value)
                                }
                            } else {
                                let cursor = (z * width + y) * width + x + 1;
                                if cursor < layers * width * width {
                                    stack[depth] =
                                        (child, level + 1, side, start, first, cursor, Some(node));
                                    depth += 1;
                                }
                                pending = Some((sub, level, 1 << shift, pos, 0, 0, None));
                                continue 'walk;
                            }
                        }
                    }
                    next = 0;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{DenseRegion, SetCell};

    use super::*;

    fn patterned() -> Result<HashDag, Error> {
        let values: Vec<_> = (0..64_u64.pow(3))
            .map(|code| {
                let (x, y, z) = ZOrder20x3::from_value(code).unwrap().decode();
                x + 100 * y + 10000 * z
            })
            .collect();
        let mut owners = crate::identity::Counter::new();
        let mut dag = HashDag::new(&mut owners)?;
        dag.set_dense_regions(
            dag.root(),
            &[DenseRegion {
                path: ZOrder20x3::ZERO,
                lod: 6,
                values: &values,
            }],
        )?;
        Ok(dag)
    }

    #[test]
    fn region_decodes_both_lod_parities_in_x_fast_order() -> Result<(), Error> {
        let dag = patterned()?;
        for lod in 0..=6 {
            let side = 1_usize << lod;
            let base = if lod == 6 { 0 } else { 32 };
            let path = ZOrder20x3::encode(base, base, base).unwrap();
            let mut output = vec![u32::MAX; side.pow(3)];
            dag.decode_region(dag.root(), path, lod, &mut output)?;
            for (index, &value) in output.iter().enumerate() {
                let x = base + (index % side) as u32;
                let y = base + ((index / side) % side) as u32;
                let z = base + (index / side.pow(2)) as u32;
                assert_eq!(value, x + 100 * y + 10000 * z);
            }
        }
        Ok(())
    }

    #[test]
    fn planes_preserve_axis_and_row_column_order() -> Result<(), Error> {
        let dag = patterned()?;
        for axis in 0..3_u8 {
            for plane in [0, 27, 63] {
                let mut output = vec![0; 64 * 64];
                dag.decode_plane(dag.root(), ZOrder20x3::ZERO, 6, axis, plane, &mut output)?;
                for (index, &value) in output.iter().enumerate() {
                    let mut xyz = [0_u32; 3];
                    xyz[usize::from(axis)] = plane as u32;
                    xyz[(usize::from(axis) + 1) % 3] = (index % 64) as u32;
                    xyz[(usize::from(axis) + 2) % 3] = (index / 64) as u32;
                    assert_eq!(value, xyz[0] + 100 * xyz[1] + 10000 * xyz[2]);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn mixed_blocks_and_all_octants_match_point_reads() -> Result<(), Error> {
        let mut owners = crate::identity::Counter::new();
        let mut dag = HashDag::new(&mut owners)?;
        let root = dag.root();
        let high = ZOrder20x3::RANGE_END - 16;
        let origin = ZOrder20x3::encode(high, high, high).unwrap();
        // 相邻 4³ 区域交替使用均匀叶和重复的细节子树。
        let values: Vec<_> = (0..4096u32)
            .map(|i| if i & 64 == 0 { u32::MAX } else { i % 64 })
            .collect();
        dag.set_dense_regions(
            root,
            &[DenseRegion {
                path: origin,
                lod: 4,
                values: &values,
            }],
        )?;
        for lod in 0..=4 {
            let edge = 1usize << lod;
            let steps = if lod == 4 { 1 } else { 8 };
            for octant in 0..steps {
                let offset = (octant << (3 * lod)) | if lod < 2 { 64 } else { 0 };
                let path = ZOrder20x3::from_value(origin.value() | offset).unwrap();
                let (x, y, z) = path.decode();
                let mut cube = vec![0; edge.pow(3)];
                dag.decode_region(root, path, lod, &mut cube)?;
                for (i, &v) in cube.iter().enumerate() {
                    let p = ZOrder20x3::encode(
                        x + (i % edge) as u32,
                        y + (i / edge % edge) as u32,
                        z + (i / edge / edge) as u32,
                    )
                    .unwrap();
                    assert_eq!(v, dag.value_at(root, p)?);
                }
                let mut plane = vec![0; edge * edge];
                for axis in 0..3u8 {
                    for depth in 0..edge {
                        dag.decode_plane(root, path, lod, axis, depth, &mut plane)?;
                        for (i, &v) in plane.iter().enumerate() {
                            let mut p = [depth, i % edge, i / edge];
                            p.rotate_right(usize::from(axis));
                            assert_eq!(v, cube[p[0] + edge * (p[1] + edge * p[2])]);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn uniform_region_preserves_full_value() -> Result<(), Error> {
        let mut owners = crate::identity::Counter::new();
        let mut dag = HashDag::new(&mut owners)?;
        dag.set_cells(
            dag.root(),
            &[SetCell {
                path: ZOrder20x3::ZERO,
                data: u32::MAX,
            }],
        )?;
        let mut output = [0];
        dag.decode_region(dag.root(), ZOrder20x3::ZERO, 0, &mut output)?;
        assert_eq!(output, [u32::MAX]);
        Ok(())
    }

    #[test]
    fn invalid_shape_preserves_output() -> Result<(), Error> {
        let mut owners = crate::identity::Counter::new();
        let dag = HashDag::new(&mut owners)?;
        let mut output = [91; 8];
        assert!(matches!(
            dag.decode_region(
                dag.root(),
                ZOrder20x3::encode(1, 0, 0).unwrap(),
                1,
                &mut output
            ),
            Err(Error::InvalidInput)
        ));
        assert_eq!(output, [91; 8]);
        Ok(())
    }
}
