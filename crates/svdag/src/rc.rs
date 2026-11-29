use crate::node::{NodeIdx, PoolEntry};
use crate::pool::Pool;
use verus_std_ext::vec_ops;

use crate::hashdag::{DAG_DEPTH, Error};
use vstd::prelude::*;

verus! {

// 同源固定公式；proof::capacity_layout 强制绑定公共布局常量。
pub(crate) const RELEASE_CAPACITY: usize = 1 + (64 - 1) * 10;

/// 用显式栈递减引用计数，移除 RC=0 的节点；不分配内存。
/// `start_lod` 为 `root` 所在的 pool 层级。
/// `scratch` 由所有者预先准备至少 `RELEASE_CAPACITY` 项，调用后内容未定义。
// 弹栈前记录尚未消费的边，用于核对本轮回收的引用重数。
#[allow(clippy::while_let_loop)]
pub(crate) fn rc_dec_or_remove(
    pools: &mut [Pool; DAG_DEPTH as usize],
    root: NodeIdx,
    start_lod: u8,
    scratch: &mut Vec<(NodeIdx, u8)>,
) -> (result: Result<(), Error>)
    requires
        proof::eligible(old(pools), root, start_lod),
    ensures
        crate::state::well_formed(final(pools)),
        verus_std_ext::vec_model::capacity(*final(scratch)) == verus_std_ext::vec_model::capacity(
            *old(scratch),
        ),
        result is Ok ==> proof::release_step(
            crate::state::pools_view(old(pools)),
            crate::state::pools_view(final(pools)),
            root,
            start_lod,
        ) && final(scratch)@.len() == 0,
        result is Err ==> crate::state::pools_view(final(pools)) == crate::state::pools_view(
            old(pools),
        ),
        result is Ok <==> verus_std_ext::vec_model::capacity(*old(scratch)) >= proof::capacity(),
{
    if start_lod >= DAG_DEPTH {
        return Err(Error::InvalidLod(start_lod));
    }
    if vec_ops::capacity(scratch) < RELEASE_CAPACITY {
        return Err(Error::CapacityOverflow);
    }
    let ghost origin = crate::state::pools_view(pools);
    vec_ops::clear(scratch);
    vec_ops::push(scratch, (root, start_lod));
    proof {
        assert(scratch@ =~= seq![(root, start_lod)]);
        assert(crate::state::pools_view(pools) == origin);
        proof::initial_ledger(origin, root, start_lod);
        proof::seed_shape(root, start_lod);
    }
    loop
        invariant
            proof::releasing(origin, pools, scratch@, root, start_lod),
            verus_std_ext::vec_model::capacity(*scratch) == verus_std_ext::vec_model::capacity(
                *old(scratch),
            ),
            verus_std_ext::vec_model::capacity(*scratch) >= proof::capacity(),
        ensures
            scratch@.len() == 0,
        decreases proof::weight(scratch@),
    {
        let ghost old_work = scratch@;
        let ghost before = crate::state::pools_view(pools);
        let Some((idx, lod)) = vec_ops::pop(scratch) else {
            break;
        };
        proof {
            proof::pending_credit(origin, before, old_work, root, start_lod);
            proof::positive_live(before, idx, lod);
            proof::shape_popped(old_work, 9);
        }
        let deleted = release_one(pools, idx, lod)?;
        match &deleted {
            Some(node) if lod > 0 => push_nonuniform_children(scratch, node, lod - 1),
            _ => {},
        }
        proof {
            let after = crate::state::pools_view(pools);
            proof::emitted_bound(deleted, lod);
            proof::weight_decreases(old_work, proof::emitted(deleted, lod));
            proof::advance_ledger(
                origin,
                before,
                after,
                old_work,
                scratch@,
                root,
                start_lod,
                deleted,
            );
            proof::appended_domain(origin, before, after, old_work.drop_last(), idx, lod, deleted);
            crate::balance::frozen_transitive(after, before, origin);
        }
    }
    proof {
        proof::finish(origin, crate::state::pools_view(pools), scratch@, root, start_lod);
    }
    Ok(())
}

#[inline(always)]
fn release_one(pools: &mut [Pool; DAG_DEPTH as usize], index: NodeIdx, level: u8) -> (result:
    Result<Option<PoolEntry>, Error>)
    requires
        crate::state::well_formed(old(pools)),
        crate::state::all_occupied_live(crate::state::pools_view(old(pools))),
        level < 10,
        crate::state::net_credit(
            crate::state::pools_view(old(pools)),
            level as int,
            crate::node::proof::idx(index),
        ) > 0,
    ensures
        result is Ok,
        crate::state::well_formed(final(pools)),
        crate::state::all_occupied_live(crate::state::pools_view(final(pools))),
        result is Ok ==> proof::one_step(
            crate::state::pools_view(old(pools)),
            crate::state::pools_view(final(pools)),
            index,
            level,
            result->Ok_0,
        ),
{
    proof {
        proof::positive_live(crate::state::pools_view(old(pools)), index, level);
        if crate::state::pools_view(old(pools))[level as int].rcs[crate::node::proof::idx(index)]
            == 1 {
            crate::balance::last_credit(crate::state::pools_view(old(pools)), level as int, index);
        }
    }
    let Some(pool) = pools.get_mut(usize::from(level)) else {
        return Err(Error::InvalidLod(level));
    };
    proof {
        pool.valid_model();
        assert(pool.state() == crate::state::pools_view(old(pools))[level as int]);
    }
    let result = pool.rc_dec_or_remove(index);
    proof {
        pool.valid_model();
    }
    proof {
        assert(result is Ok);
        proof::one_effect(
            crate::state::pools_view(old(pools)),
            crate::state::pools_view(pools),
            index,
            level,
            result->Ok_0,
        );
    }
    result
}

#[inline(always)]
// 耗尽分支需先证明所有重复边均已转移到待释放栈。
#[allow(clippy::while_let_loop)]
fn push_nonuniform_children(stack: &mut Vec<(NodeIdx, u8)>, entry: &PoolEntry, child_lod: u8)
    requires
        proof::shape(old(stack)@, 9),
        child_lod < 9,
        verus_std_ext::vec_model::capacity(*old(stack)) >= proof::capacity(),
        forall|i: int| 0 <= i < old(stack)@.len() ==> old(stack)@[i].1 > child_lod,
    ensures
        final(stack)@ == old(stack)@ + proof::pairs(
            crate::pool::proof::entry_edges(*entry),
            child_lod,
        ),
        proof::shape(final(stack)@, 9),
        verus_std_ext::vec_model::capacity(*final(stack)) == verus_std_ext::vec_model::capacity(
            *old(stack),
        ),
    no_unwind
{
    let ghost base = stack@;
    let ghost edges = crate::pool::proof::entry_edges(*entry);
    let ghost mut processed = 0int;
    let mut pointers = entry.pointers();
    loop
        invariant
            proof::shape(base, 9),
            child_lod < 9,
            verus_std_ext::vec_model::capacity(*stack) == verus_std_ext::vec_model::capacity(
                *old(stack),
            ),
            verus_std_ext::vec_model::capacity(*stack) >= proof::capacity(),
            forall|i: int| 0 <= i < base.len() ==> base[i].1 > child_lod,
            0 <= processed <= edges.len() <= 64,
            edges == crate::pool::proof::entry_edges(*entry),
            crate::node::proof::remaining(pointers) == edges.subrange(
                processed,
                edges.len() as int,
            ),
            stack@ == base + proof::pairs(edges.subrange(0, processed), child_lod),
        ensures
            stack@ == base + proof::pairs(edges, child_lod),
        decreases crate::node::proof::remaining(pointers).len(),
    {
        let Some(idx) = pointers.next() else {
            proof {
                assert(processed == edges.len());
                assert(edges.subrange(0, processed) == edges);
            }
            break;
        };
        proof {
            proof::append_shape(base, edges.subrange(0, processed), child_lod, 9);
            proof::shape_bound(stack@, 9);
            proof::prefix_step(edges, processed);
            proof::pairs_push(edges.subrange(0, processed), idx, child_lod);
        }
        vec_ops::push(stack, (idx, child_lod));
        proof {
            processed = processed + 1;
        }
    }
    proof {
        proof::append_shape(base, edges, child_lod, 9);
    }
}

} // verus!
#[cfg(verus_only)]
#[path = "../verify/proofs/rc.rs"]
pub(crate) mod proof;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hashdag::NODE_FANOUT;
    use crate::node::{Child, PoolEntry};
    use crate::write::commit::commit_node_layered;

    #[test]
    fn rc_dec_or_remove_cascades() -> Result<(), Error> {
        let mut pools: [Pool; DAG_DEPTH as usize] = std::array::from_fn(|_| Pool::new());

        let mut leaf_arr = [42u32; NODE_FANOUT];
        leaf_arr[0] = 99;
        let leaf = PoolEntry::new(&leaf_arr, 0);
        let (leaf_idx, _) = commit_node_layered(&mut pools, 0, &leaf, 0)?;

        let mut mid_children = [Child::Leaf(0); NODE_FANOUT];
        mid_children[0] = Child::Ptr(leaf_idx);
        let mid = PoolEntry::from_encoded_slots(&mid_children.map(Child::encode));
        let (mid_idx, _) = commit_node_layered(&mut pools, 1, &mid, 0)?;

        let mut root_children = [Child::Leaf(0); NODE_FANOUT];
        root_children[0] = Child::Ptr(mid_idx);
        let root = PoolEntry::from_encoded_slots(&root_children.map(Child::encode));
        let (root_idx, _) = commit_node_layered(&mut pools, 2, &root, 1)?;

        let count_before: usize = pools.iter().map(Pool::len).sum();
        let mut scratch = Vec::with_capacity(RELEASE_CAPACITY);
        rc_dec_or_remove(&mut pools, root_idx, 2, &mut scratch)?;
        assert_eq!(pools.iter().map(Pool::len).sum::<usize>(), 0);
        assert!(count_before >= 3);
        Ok(())
    }

    #[test]
    fn shared_child_survives_one_parent_release() -> Result<(), Error> {
        let mut pools: [Pool; DAG_DEPTH as usize] = std::array::from_fn(|_| Pool::new());

        // 插入子节点
        let mut leaf_slots = [0u32; NODE_FANOUT];
        leaf_slots[0] = 1;
        let leaf = PoolEntry::new(&leaf_slots, 0);
        let (leaf_idx, _) = commit_node_layered(&mut pools, 0, &leaf, 0)?;

        // 父节点 A 引用子节点（slot 0），RC=1
        let mut parent_a = [Child::Leaf(0); NODE_FANOUT];
        parent_a[0] = Child::Ptr(leaf_idx);
        let node_a = PoolEntry::from_encoded_slots(&parent_a.map(Child::encode));
        let (idx_a, _) = commit_node_layered(&mut pools, 1, &node_a, 1)?;

        // 父节点 B 也引用同一个子节点（slot 1），RC=1，由于去重子节点 RC=2
        let mut parent_b = [Child::Leaf(0); NODE_FANOUT];
        parent_b[1] = Child::Ptr(leaf_idx);
        let node_b = PoolEntry::from_encoded_slots(&parent_b.map(Child::encode));
        let (idx_b, _) = commit_node_layered(&mut pools, 1, &node_b, 1)?;

        // 释放 A — 子节点 RC 从 2 → 1
        let mut scratch = Vec::with_capacity(RELEASE_CAPACITY);
        rc_dec_or_remove(&mut pools, idx_a, 1, &mut scratch)?;
        assert!(pools[0].get(leaf_idx).is_some());

        // 释放 B — 子节点 RC 从 1 → 0，级联删除
        rc_dec_or_remove(&mut pools, idx_b, 1, &mut scratch)?;
        assert_eq!(
            pools
                .iter()
                .map(super::super::pool::Pool::len)
                .sum::<usize>(),
            0
        );
        Ok(())
    }
}
