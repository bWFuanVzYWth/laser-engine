use crate::{Child, DagView, NodeRef};

impl DagView<'_> {
    /// 只访问与半开盒相交的非零均匀叶，回调接收裁剪后的世界坐标范围。
    /// 范围可越过 DAG 边界，界外为空。遇到损坏的节点时返回 None，此前的回调已执行。
    pub fn visit_nonzero(
        &self,
        min: [i32; 3],
        max: [i32; 3],
        mut visit: impl FnMut([i32; 3], [i32; 3], u32),
    ) -> Option<()> {
        fn walk(
            dag: &DagView<'_>,
            child: Child,
            height: usize,
            origin: [i32; 3],
            min: [i32; 3],
            max: [i32; 3],
            visit: &mut impl FnMut([i32; 3], [i32; 3], u32),
        ) -> Option<()> {
            let index = match child {
                Child::Leaf(0) => return Some(()),
                Child::Leaf(value) => {
                    visit(min, max, value);
                    return Some(());
                }
                Child::Ptr(index) => index.as_usize(),
            };
            let next = height.checked_sub(1)?;
            let level = &dag.levels[next];
            let node = NodeRef {
                values: level.values.get(index)?,
                mask: *level.masks.get(index)?,
            };
            let shift = next * 2;
            let size = 1 << shift;
            let start = |i: usize| (min[i] - origin[i]) >> shift;
            let end = |i: usize| (max[i] - 1 - origin[i]) >> shift;
            // 每轴两位的 Morton 槽，按裁剪范围只进入相交子树。
            let spread = [0u8, 1, 8, 9];
            for z in start(2)..=end(2) {
                for y in start(1)..=end(1) {
                    for x in start(0)..=end(0) {
                        let slot =
                            spread[x as usize] | spread[y as usize] << 1 | spread[z as usize] << 2;
                        let child = node.child(slot);
                        if child == Child::Leaf(0) {
                            continue;
                        }
                        let base: [i32; 3] =
                            std::array::from_fn(|i| origin[i] + [x, y, z][i] * size);
                        let lo = std::array::from_fn(|i| min[i].max(base[i]));
                        let hi = std::array::from_fn(|i| max[i].min(base[i] + size));
                        walk(dag, child, next, base, lo, hi, visit)?;
                    }
                }
            }
            Some(())
        }
        let min = min.map(|n| n.max(0));
        let max = max.map(|n| n.min(1 << (2 * crate::DAG_DEPTH)));
        if (0..3).all(|i| min[i] < max[i]) {
            walk(
                self,
                self.root,
                self.levels.len(),
                [0; 3],
                min,
                max,
                &mut visit,
            )?;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LevelView, NodeIdx, PoolEntry};
    #[test]
    fn clips_root_and_ignores_unvisited_invalid_children() {
        let empty = LevelView {
            masks: &[],
            values: &[],
        };
        let mut view = DagView {
            root: Child::Leaf(42),
            levels: [empty; 10],
        };
        let mut seen = Vec::new();
        view.visit_nonzero([-5, 9, 3], [22, i32::MAX, 11], |lo, hi, id| {
            seen.push((lo, hi, id))
        })
        .unwrap();
        assert_eq!(seen, [([0, 9, 3], [22, 1 << 20, 11], 42)]);
        let mut parent = PoolEntry::new(&[0; 64], 0);
        parent.set_child(63, Child::Ptr(NodeIdx::ZERO));
        view.root = Child::Ptr(NodeIdx::ZERO);
        view.levels[9] = LevelView {
            values: std::slice::from_ref(&parent.values),
            masks: std::slice::from_ref(&parent.mask),
        };
        assert_eq!(
            view.visit_nonzero([0; 3], [64; 3], |_, _, _| unreachable!()),
            Some(())
        );
        assert_eq!(
            view.visit_nonzero([0; 3], [1 << 20; 3], |_, _, _| unreachable!()),
            None
        );
    }
}
