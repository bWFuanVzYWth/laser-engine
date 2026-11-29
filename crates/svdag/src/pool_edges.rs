//! 物理子边认领与失败回滚；重复目标逐边计数。
use super::{Error, Pool, PoolEntry};
use vstd::prelude::*;

verus! {

impl Pool {
    /// 按物理边认领；失败仅撤销本次已经认领的边，不触发节点回收。
    pub(crate) fn retain_edges(&mut self, entry: &PoolEntry) -> (result: Result<(), Error>)
        requires
            old(self).valid(),
            old(self).edge_domain(super::proof::entry_edges(*entry)),
        ensures
            final(self).valid(),
            final(self).same_storage(old(self)),
            result is Ok ==> final(self).credits(old(self), super::proof::entry_edges(*entry)),
            result is Err ==> final(self).counts() == old(self).counts(),
    {
        let ghost base = *self;
        let ghost edges = super::proof::entry_edges(*entry);
        let mut pointers = entry.pointers();
        let mut retained = 0usize;
        proof {
            proof::empty(&base);
            assert(edges.subrange(0, 0) == Seq::empty());
        }
        loop
            invariant
                self.valid(),
                base.valid(),
                base.edge_domain(edges),
                edges.len() <= 64,
                base.same_storage(old(self)),
                base.counts() == old(self).counts(),
                edges == super::proof::entry_edges(*entry),
                retained <= edges.len(),
                self.credits(&base, edges.subrange(0, retained as int)),
                proof::bounded(edges, 0, retained as int, self.counts().len()),
                crate::node::proof::remaining(pointers) == edges.subrange(
                    retained as int,
                    edges.len() as int,
                ),
            decreases crate::node::proof::remaining(pointers).len(),
        {
            let Some(idx) = pointers.next() else {
                proof {
                    assert(retained == edges.len());
                    assert(edges.subrange(0, retained as int) == edges);
                }
                return Ok(());
            };
            proof {
                proof::slice_step(edges, 0, retained as int);
                proof::domain(&base, self, edges, retained as int);
            }
            let ghost before_increment = *self;
            if let Err(error) = self.rc_inc(idx) {
                let ghost acquired = retained as int;
                let mut rollback = entry.pointers();
                while retained != 0
                    invariant
                        self.valid(),
                        base.valid(),
                        base.edge_domain(edges),
                        edges.len() <= 64,
                        base.same_storage(old(self)),
                        base.counts() == old(self).counts(),
                        edges == super::proof::entry_edges(*entry),
                        retained <= acquired <= edges.len(),
                        proof::bounded(edges, 0, acquired, self.counts().len()),
                        proof::outstanding(&base, self, edges, acquired - retained, acquired),
                        crate::node::proof::remaining(rollback) == edges.subrange(
                            acquired - retained,
                            edges.len() as int,
                        ),
                    decreases retained,
                {
                    proof {
                        proof::rollback_target(&base, self, edges, acquired - retained, acquired);
                        proof::slice_step(edges, 0, acquired - retained);
                    }
                    let previous = rollback.next().ok_or(Error::NodeMissing(idx))?;
                    let ghost before_rollback = *self;
                    let count = self.rcs.get_mut(previous.as_usize()).ok_or(
                        Error::NodeMissing(previous),
                    )?;
                    *count -= 1;
                    proof {
                        proof::rollback(
                            &base,
                            &before_rollback,
                            self,
                            edges,
                            acquired - retained,
                            acquired,
                        );
                    }
                    retained -= 1;
                }
                proof {
                    assert(edges.subrange(acquired, acquired) == Seq::empty());
                    reveal(Seq::filter);
                    assert(self.same_storage(&base));
                    assert(self.counts() =~= base.counts());
                }
                return Err(error);
            }
            retained += 1;
            proof {
                proof::increment(&base, &before_increment, self, edges, ((retained - 1) as int));
            }
        }
    }
}

} // verus!
#[cfg(verus_only)]
#[path = "../verify/proofs/pool_edges.rs"]
mod proof;
