use crate::{Child, NodeMask, NodeRef, NodeValues, ZOrder20x3};
use vstd::prelude::*;

verus! {

/// 一层已上传或待上传的物理槽。读取只沿所选根的可达路径访问。
#[derive(Clone, Copy)]
pub struct LevelView<'a> {
    /// 槽 i 的 64 个完整 payload。
    pub values: &'a [NodeValues],
    /// 槽 i 的指针位；低字对应前 32 个槽。
    pub masks: &'a [NodeMask],
}

/// 固定根和十层只读数组。借用期间底层数组和层内编号保持有效。
pub struct DagView<'a> {
    /// 根可以直接保存均匀值。
    pub root: Child,
    /// 从最细到最粗排列，第 0 层的合法节点只含叶子。
    pub levels: [LevelView<'a>; 10],
}

impl DagView<'_> {
    /// 沿 Morton 路径返回均匀叶的值和边长的二进制指数。
    /// 坏指针或缺失的掩码返回 None。最多读取十个节点，不分配、不展开兄弟子树。
    pub fn uniform_at(&self, path: ZOrder20x3) -> (result: Option<(u32, u8)>)
        ensures
            result == self.lookup(self.root, 10, path),
    {
        let mut height = 10u8;
        let mut child = self.root;
        loop
            invariant
                height <= 10,
                self.lookup(self.root, 10, path) == self.lookup(child, height, path),
            decreases height,
        {
            match child {
                Child::Leaf(value) => return Some((value, 2 * height)),
                Child::Ptr(index) => {
                    if height == 0 {
                        return None;
                    }
                    height -= 1;
                    let level = &self.levels[height as usize];
                    let i = index.get() as usize;
                    if i >= level.values.len() || i >= level.masks.len() {
                        return None;
                    }
                    let node = NodeRef { values: &level.values[i], mask: level.masks[i] };
                    child = node.child_at(path, height);
                },
            }
        }
    }

    /// 在剩余高度内展开一条路径；即使输入物理数组损坏，该语义也有定义。
    pub open spec fn lookup(&self, child: Child, height: u8, path: ZOrder20x3) -> Option<(u32, u8)>
        decreases height,
    {
        match child {
            Child::Leaf(value) => Some((value, (2 * height) as u8)),
            Child::Ptr(idx) => {
                if height == 0 || height > 10 {
                    None
                } else {
                    let level = self.levels@[height - 1];
                    let i = crate::node::proof::index(idx) as int;
                    if i >= level.values@.len() || i >= level.masks@.len() {
                        None
                    } else {
                        let node = NodeRef { values: &level.values@[i], mask: level.masks@[i] };
                        let slot = ((crate::morton::proof::value(path) >> (6 * (height - 1)))
                            & 63) as int;
                        self.lookup(
                            crate::node::proof::ref_children(node)[slot],
                            (height - 1) as u8,
                            path,
                        )
                    }
                }
            },
        }
    }
}

} // verus!
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeIdx, PoolEntry};

    #[test]
    fn shared_subtree_is_read_at_both_spatial_positions() {
        let mut parent = PoolEntry::new(&[17; 64], 0);
        let ptr = Child::Ptr(NodeIdx::ZERO);
        parent.set_child(0, ptr);
        parent.set_child(63, ptr);
        let words = std::array::from_fn(|i| if i == 63 { u32::MAX } else { i as u32 });
        let child = PoolEntry::new(&words, 0);
        let empty = LevelView {
            values: &[],
            masks: &[],
        };
        let mut levels = [empty; 10];
        levels[9] = LevelView {
            values: std::slice::from_ref(&parent.values),
            masks: std::slice::from_ref(&parent.mask),
        };
        levels[8] = LevelView {
            values: std::slice::from_ref(&child.values),
            masks: std::slice::from_ref(&child.mask),
        };
        let dag = DagView { root: ptr, levels };
        for high in [0u32, 3] {
            let coord = (high << 18) | (3 << 16);
            let path = ZOrder20x3::encode(coord, coord, coord).unwrap();
            assert_eq!(dag.uniform_at(path), Some((u32::MAX, 16)));
        }
        let middle = ZOrder20x3::encode(1 << 18, 0, 0).unwrap();
        assert_eq!(dag.uniform_at(middle), Some((17, 18)));
        levels[8] = empty;
        let invalid = DagView { root: ptr, levels };
        assert_eq!(invalid.uniform_at(ZOrder20x3::ZERO), None);
    }
}
