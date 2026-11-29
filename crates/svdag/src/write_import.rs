//! 局部节点逐层翻译到目标池；映射只借用目标构造持有的节点。
use super::built::{ImportScratch, LocalTree};
use super::commit::commit_node;
use crate::hashdag::{DAG_DEPTH, Error};
use crate::node::{Child, PoolEntry};
use crate::pool::Pool;
use verus_std_ext::{simd_ops, vec_ops};
use vstd::prelude::*;

verus! {

impl ImportScratch {
    pub(super) fn import(
        &mut self,
        pools: &mut [Pool; DAG_DEPTH as usize],
        tree: &LocalTree,
    ) -> (result: Result<(), Error>)
        requires
            super::commit::proof::building(old(pools)),
            proof::source_valid(tree),
        ensures
            super::commit::proof::building(final(pools)),
            crate::state::build_step(
                crate::state::pools_view(old(pools)),
                crate::state::pools_view(final(pools)),
            ),
            result is Ok ==> proof::imported(
                tree,
                crate::state::pools_view(final(pools)),
                final(self),
            ),
    {
        self.clear();
        let mut level = 0usize;
        while level < DAG_DEPTH as usize
            invariant
                level <= 10,
                self.empty(),
                proof::source_valid(tree),
                super::commit::proof::building(pools),
                crate::state::pools_view(pools) == crate::state::pools_view(old(pools)),
                forall|l: int|
                    0 <= l < level ==> verus_std_ext::vec_model::capacity(self.maps@[l])
                        >= crate::state::pools_view(&tree.pools)[l].nodes.len(),
            decreases 10 - level,
        {
            let ghost old_maps = proof::maps(self);
            vec_ops::reserve_exact(&mut self.maps[level], tree.pools[level].arrays().0.len())?;
            proof {
                assert(proof::maps(self) =~= old_maps);
                assert(self.empty());
            }
            level += 1;
        }
        level = 0;
        while level < DAG_DEPTH as usize
            invariant
                level <= 10,
                proof::source_valid(tree),
                super::commit::proof::building(pools),
                crate::state::pools_view(old(pools)) == crate::state::pools_view(old(pools)),
                crate::state::build_step(
                    crate::state::pools_view(old(pools)),
                    crate::state::pools_view(pools),
                ),
                proof::prefix(
                    tree,
                    crate::state::pools_view(pools),
                    proof::maps(self),
                    level as nat,
                    0,
                ),
                forall|l: int|
                    0 <= l < 10 ==> verus_std_ext::vec_model::capacity(self.maps@[l])
                        >= crate::state::pools_view(&tree.pools)[l].nodes.len(),
            decreases 10 - level,
        {
            let (values, masks) = tree.pools[level].arrays();
            let row_count = values.len().min(masks.len());
            let mut position = 0usize;
            while position < row_count
                invariant
                    level < 10,
                    proof::source_valid(tree),
                    super::commit::proof::building(pools),
                    values@.len() == masks@.len() == crate::state::pools_view(
                        &tree.pools,
                    )[level as int].nodes.len(),
                    row_count == values@.len(),
                    position <= values@.len(),
                    crate::state::pools_view(old(pools)) == crate::state::pools_view(old(pools)),
                    crate::state::build_step(
                        crate::state::pools_view(old(pools)),
                        crate::state::pools_view(pools),
                    ),
                    proof::prefix(
                        tree,
                        crate::state::pools_view(pools),
                        proof::maps(self),
                        level as nat,
                        position as nat,
                    ),
                    forall|l: int|
                        0 <= l < 10 ==> verus_std_ext::vec_model::capacity(self.maps@[l])
                            >= crate::state::pools_view(&tree.pools)[l].nodes.len(),
                    forall|i: int|
                        0 <= i < values@.len() ==> crate::state::pools_view(
                            &tree.pools,
                        )[level as int].nodes[i] == Some(
                            crate::node::proof::children(
                                PoolEntry { values: values@[i], mask: masks@[i] },
                            ),
                        ),
                decreases values@.len() - position,
            {
                let mut entry = PoolEntry { values: values[position], mask: masks[position] };
                let ghost source_entry = entry;
                let ghost step = crate::state::pools_view(pools);
                let ghost old_maps = proof::maps(self);
                proof {
                    proof::row_domain(tree, step, old_maps, level as nat, position as nat);
                }
                self.translate_entry(&mut entry, level)?;
                proof {
                    proof::entry_ready(tree, step, old_maps, level as nat, source_entry, entry);
                }
                let result = commit_node(pools, level as u8, &entry);
                proof {
                    crate::balance::build_transitive(
                        crate::state::pools_view(old(pools)),
                        step,
                        crate::state::pools_view(pools),
                    );
                }
                let child = result?;
                proof {
                    proof::map_position(self, old_maps, level as nat, position as nat);
                }
                vec_ops::push(&mut self.maps[level], child);
                position += 1;
                proof {
                    proof::map_pushed(old_maps, self, level as nat, child);
                    proof::row_added(
                        tree,
                        step,
                        crate::state::pools_view(pools),
                        old_maps,
                        proof::maps(self),
                        level as nat,
                        ((position - 1) as nat),
                        source_entry,
                        entry,
                        child,
                    );
                }
            }
            level += 1;
        }
        let lod = tree.lod.ok_or(Error::SubtreeNotBuilt)?;
        let count = if lod.is_multiple_of(2) {
            1
        } else {
            8
        };
        let mut part = 0usize;
        while part < count
            invariant
                part <= count <= 8,
                lod == tree.lod->Some_0,
                count == proof::parts(lod),
                proof::source_valid(tree),
                super::commit::proof::building(pools),
                crate::state::build_step(
                    crate::state::pools_view(old(pools)),
                    crate::state::pools_view(pools),
                ),
                proof::prefix(tree, crate::state::pools_view(pools), proof::maps(self), 10, 0),
                proof::roots_prefix(
                    tree,
                    crate::state::pools_view(pools),
                    self.roots@,
                    part as nat,
                ),
            decreases count - part,
        {
            proof {
                proof::child_domain(
                    tree,
                    crate::state::pools_view(pools),
                    proof::maps(self),
                    tree.roots@[part as int],
                    (lod / 2) as nat,
                );
            }
            self.roots[part] = self.translate(usize::from(lod / 2), tree.roots[part])?;
            part += 1;
        }
        Ok(())
    }

    #[inline(always)]
    fn translate(&self, height: usize, child: Child) -> (result: Result<Child, Error>)
        requires
            height <= 10,
            proof::lookup_domain(proof::maps(self), child, height as nat),
        ensures
            result == Ok(proof::mapped(proof::maps(self), child, height as nat)),
    {
        match child {
            Child::Leaf(value) => Ok(Child::Leaf(value)),
            Child::Ptr(index) => {
                let layer = height.checked_sub(1).ok_or(Error::NodeMissing(index))?;
                let map = self.maps.get(layer).ok_or(Error::NodeMissing(index))?;
                let position = index.as_usize();
                map.get(position).copied().ok_or(Error::NodeMissing(index))
            },
        }
    }

    #[inline(always)]
    fn translate_entry(&self, entry: &mut PoolEntry, level: usize) -> (result: Result<(), Error>)
        requires
            level <= 10,
            proof::row_lookup(
                proof::maps(self),
                crate::node::proof::children(*old(entry)),
                level as nat,
            ),
        ensures
            result is Ok,
            crate::node::proof::children(*final(entry)) == proof::row_mapped(
                proof::maps(self),
                crate::node::proof::children(*old(entry)),
                level as nat,
            ),
    {
        let ghost row = crate::node::proof::children(*entry);
        let mut bits = entry.mask.bits();
        proof {
            proof::pending_initial(*entry, proof::maps(self), level as nat);
        }
        while bits != 0
            invariant
                level <= 10,
                proof::row_lookup(proof::maps(self), row, level as nat),
                proof::pending(
                    row,
                    crate::node::proof::children(*entry),
                    proof::maps(self),
                    level as nat,
                    bits,
                ),
            decreases bits,
        {
            let ghost before = *entry;
            let ghost old_bits = bits;
            let slot = simd_ops::trailing_zeros(bits) as u8;
            bits &= bits - 1;
            proof {
                proof::lowest_cleared(old_bits, bits, slot);
            }
            if let Child::Ptr(index) = entry.child(slot) {
                proof {
                    assert(crate::node::proof::children(before)[slot as int] == row[slot as int]);
                }
                let mapped = self.translate(level, Child::Ptr(index))?;
                entry.set_child(slot, mapped);
            }
            proof {
                proof::pending_step(
                    row,
                    crate::node::proof::children(before),
                    crate::node::proof::children(*entry),
                    proof::maps(self),
                    level as nat,
                    old_bits,
                    bits,
                    slot,
                );
            }
        }
        proof {
            proof::pending_finished(
                row,
                crate::node::proof::children(*entry),
                proof::maps(self),
                level as nat,
            );
        }
        Ok(())
    }
}

} // verus!
#[cfg(verus_only)]
#[path = "../verify/proofs/write_import.rs"]
pub(crate) mod proof;
