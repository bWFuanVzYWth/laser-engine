use crate::{Child, DenseRegion, HashDag, NodeIdx, SetCell, UniformFill, ZOrder20x3};
use proptest::prelude::*;

use crate::hashdag::DAG_DEPTH;
use crate::node::PoolEntry;
use crate::pool::Pool;

pub const fn cell(path: ZOrder20x3, data: u32) -> SetCell {
    SetCell { path, data }
}

pub const fn fill(path: ZOrder20x3, lod: u8, data: u32) -> UniformFill {
    UniformFill { path, lod, data }
}

pub const fn dense(path: ZOrder20x3, lod: u8, values: &[u32]) -> DenseRegion<'_> {
    DenseRegion { path, lod, values }
}

// 根据所有在用节点的边和给定根重算引用次数，不读取生产引用计数来建立预期。
pub fn assert_reference_counts(dag: &HashDag, roots: impl IntoIterator<Item = Child>) {
    let mut expected: Vec<_> = dag
        .pools
        .iter()
        .map(|pool| vec![0; pool.slot_count()])
        .collect();
    for (level, pool) in dag.pools.iter().enumerate() {
        for slot in 0..pool.slot_count() {
            if let Some(node) = pool.get(NodeIdx::new(slot as u64).unwrap()) {
                for child in 0..64 {
                    if let Child::Ptr(index) = node.child(child) {
                        let child_level = level.checked_sub(1).expect("叶节点不能包含指针");
                        expected[child_level][index.as_usize()] += 1;
                    }
                }
            }
        }
    }
    for root in roots {
        if let Child::Ptr(index) = root {
            expected[DAG_DEPTH as usize - 1][index.as_usize()] += 1;
        }
    }
    for (level, (pool, counts)) in dag.pools.iter().zip(expected).enumerate() {
        for (slot, count) in counts.into_iter().enumerate() {
            assert_eq!(
                pool.ref_count(NodeIdx::new(slot as u64).unwrap()),
                Some(count),
                "第 {level} 层第 {slot} 个槽的引用次数"
            );
        }
    }
}

pub fn total_len(pools: &[Pool; DAG_DEPTH as usize]) -> usize {
    pools.iter().map(Pool::len).sum()
}

pub fn entry_from_children(children: &[Child; 64]) -> PoolEntry {
    PoolEntry::from_encoded_slots(&children.map(Child::encode))
}

pub fn arb_entry() -> impl Strategy<Value = PoolEntry> {
    (prop::collection::vec(any::<u32>(), 64), any::<u64>()).prop_map(|(slots, mixed)| {
        let mut arr = [0u32; 64];
        arr.copy_from_slice(&slots);
        PoolEntry::new(&arr, mixed)
    })
}

pub fn path(x: u32, y: u32, z: u32) -> ZOrder20x3 {
    ZOrder20x3::encode(x, y, z).unwrap()
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Point {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

impl Point {
    pub const fn new(x: u32, y: u32, z: u32) -> Self {
        Self { x, y, z }
    }
    pub fn path(self) -> ZOrder20x3 {
        path(self.x, self.y, self.z)
    }
    pub fn aligned_to(self, lod: u8) -> Self {
        let size = 1u32 << lod;
        let mask = !(size - 1);
        Self {
            x: self.x & mask,
            y: self.y & mask,
            z: self.z & mask,
        }
    }
}

pub fn local_point(index: usize, lod: u8) -> Point {
    let mut point = Point { x: 0, y: 0, z: 0 };
    for bit in 0..lod {
        let shift = usize::from(bit) * 3;
        point.x |= u32::from(((index >> shift) & 1) != 0) << bit;
        point.y |= u32::from(((index >> (shift + 1)) & 1) != 0) << bit;
        point.z |= u32::from(((index >> (shift + 2)) & 1) != 0) << bit;
    }
    point
}
