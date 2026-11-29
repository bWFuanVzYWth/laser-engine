#[path = "write_built.rs"]
pub mod built;
#[path = "write_commit.rs"]
pub mod commit;
#[path = "write_dense_chunks.rs"]
pub mod dense_chunks;
#[path = "write_fill_uniform.rs"]
pub mod fill_uniform;
#[path = "write_frames.rs"]
pub mod frames;
#[path = "write_frontier.rs"]
mod frontier;
#[path = "write_import.rs"]
mod import;
#[path = "write_input.rs"]
mod input;
#[path = "write_ordered.rs"]
mod ordered;
#[path = "write_patch.rs"]
pub(crate) mod patch;
#[path = "write_resolve.rs"]
mod resolve;
#[path = "write_route.rs"]
mod route;
#[path = "write_set_cells.rs"]
pub mod set_cells;
#[path = "write_transaction.rs"]
mod transaction;
#[path = "write_validate.rs"]
mod validate;

use crate::hashdag::{Error, HashDag, RootId};
use crate::node::Child;
use crate::pool::Pool;
#[cfg(verus_only)]
use proof::BatchModel;
use vstd::prelude::*;
#[cfg(not(verus_only))]
pub(super) trait BatchModel {}
#[cfg(not(verus_only))]
impl<T> BatchModel for T {}

verus! {

/// 静态批写输入；校验与构造只借用调用方数据，不保存展开后的批次。
pub(super) trait Batch: BatchModel {
    fn validate(&self) -> (result: Result<(), Error>)
        ensures
            result is Ok <==> self.accepted(),
    ;

    fn build(
        self,
        pools: &mut [Pool; crate::hashdag::DAG_DEPTH as usize],
        old_root: Child,
        scratch: &mut frames::WriteScratch,
    ) -> (result: Result<Child, Error>)
        requires
            self.accepted(),
            commit::proof::building(old(pools)),
            old(scratch).routing_empty(),
            crate::state::child_valid(crate::state::pools_view(old(pools)), old_root, 10),
        ensures
            commit::proof::building(final(pools)),
            crate::state::build_step(
                crate::state::pools_view(old(pools)),
                crate::state::pools_view(final(pools)),
            ),
            result is Ok ==> crate::state::child_valid(
                crate::state::pools_view(final(pools)),
                result->Ok_0,
                10,
            ) && forall|path: int|
                0 <= path < crate::state::span(10) ==> #[trigger] crate::state::eval(
                    crate::state::pools_view(final(pools)),
                    result->Ok_0,
                    10,
                    path,
                ) == self.effect(
                    |p: int|
                        crate::state::eval(crate::state::pools_view(old(pools)), old_root, 10, p),
                    path,
                ),
    ;
}

impl HashDag {
    /// 同步修改单点数据。`cells` 须按 `path` 非降序，同坐标采用最后一项。
    /// 空批次保持原值；所有输入和值在调用结束后均不保留借用。
    ///
    /// # Errors
    ///
    /// root 失效或属于其他实例、输入未排序、节点缺失、容量或引用计数耗尽、
    /// 分配失败时返回错误；失败保持原 root。
    pub fn set_cells(&mut self, root: RootId, cells: &[set_cells::SetCell]) -> (result: Result<
        (),
        Error,
    >)
        requires
            old(self).valid(),
        ensures
            final(self).set_cells_post(old(self), root, cells, result),
    {
        proof {
            crate::balance::stable_has_no_orphans(
                crate::state::pools_view(&self.pools),
                self.root_children(),
            );
        }
        if cells.is_empty() {
            return self.root_child(root).map(|_| ());
        }
        let batch = set_cells::Cells::checked(cells)?;
        self.write_root(root, batch)
    }

    /// 同步填充均匀区域。`fills` 按对齐后的 `path` 升序且互不重叠。
    /// `path` 按各项 `lod` 向下对齐；空批次保持原值。
    /// 奇数空间 LOD 按序展开八个原生子树，复用实例持有的深度有界候选缓冲。
    /// root 身份与输入约束在资源准备前检查，输入错误不增加保留容量。
    ///
    /// # Errors
    ///
    /// root 失效或属于其他实例、LOD 越界、区域重叠或未排序、节点缺失、
    /// 容量或引用计数耗尽、分配失败时返回错误；失败保持原 root。
    pub fn fill_uniform(&mut self, root: RootId, fills: &[fill_uniform::UniformFill]) -> (result:
        Result<(), Error>)
        requires
            old(self).valid(),
        ensures
            final(self).fill_uniform_post(old(self), root, fills, result),
    {
        proof {
            crate::balance::stable_has_no_orphans(
                crate::state::pools_view(&self.pools),
                self.root_children(),
            );
        }
        if fills.is_empty() {
            return self.root_child(root).map(|_| ());
        }
        self.write_root(root, fill_uniform::Fills(fills))
    }
}

} // verus!
#[cfg(verus_only)]
pub(crate) mod proof {
    //! 批次的输入边界和逐体素覆盖语义；只存在于擦除的规范。
    use crate::{Child, Error, HashDag, RootId, state};
    use vstd::prelude::*;

    verus! {

pub(crate) trait BatchModel {
    spec fn accepted(&self) -> bool;

    spec fn effect(&self, initial: spec_fn(int) -> u32, path: int) -> u32;
}

pub(crate) open spec fn root_value(dag: &HashDag, root: RootId, path: int) -> u32 {
    match dag.roots.lookup(root) {
        Some(child) => state::eval(state::pools_view(&dag.pools), child, 10, path),
        None => 0,
    }
}

pub open(crate) spec fn input_written(
    before: &HashDag,
    after: &HashDag,
    root: RootId,
    accepted: bool,
    effect: spec_fn(spec_fn(int) -> u32, int) -> u32,
    result: Result<(), Error>,
) -> bool {
    &&& after.valid()
    &&& after.keeps_identity(before)
    &&& crate::balance::no_orphans(state::pools_view(&after.pools), after.root_children())
    &&& after.roots.owner == before.roots.owner
    &&& (result is Err ==> after.roots.same_entries(&before.roots))
    &&& (result is Ok ==> before.roots.lookup(root) is Some && accepted && after.roots.lookup(
        root,
    ) is Some && forall|path: int|
        0 <= path < state::span(10) ==> #[trigger] root_value(after, root, path) == effect(
            |p: int| root_value(before, root, p),
            path,
        ))
    &&& (forall|key: RootId|
        key != root || result is Err ==> after.roots.lookup(key) == before.roots.lookup(key))
    &&& (forall|key: RootId, path: int|
        before.roots.lookup(key) is Some && (key != root || result is Err) && 0 <= path
            < state::span(10) ==> #[trigger] root_value(after, key, path) == root_value(
            before,
            key,
            path,
        ))
}

pub(crate) open spec fn written<B: BatchModel>(
    before: &HashDag,
    after: &HashDag,
    root: RootId,
    batch: B,
    result: Result<(), Error>,
) -> bool {
    input_written(
        before,
        after,
        root,
        batch.accepted(),
        |initial: spec_fn(int) -> u32, path: int| batch.effect(initial, path),
        result,
    )
}

proof fn phase_value(
    before: state::Pools,
    after: state::Pools,
    child: Child,
    height: nat,
    path: int,
)
    requires
        state::valid_pools(before),
        state::child_valid(before, child, height),
        crate::layers::proof::phase(before, after, true),
    ensures
        state::eval(before, child, height, path) == state::eval(after, child, height, path),
    decreases height,
{
    if let Child::Ptr(index) = child {
        let i = crate::node::proof::idx(index);
        let row = before[height - 1].nodes[i]->Some_0;
        let slot = (path / state::span((height - 1) as nat) as int) % 64;
        if 0 <= slot < row.len() {
            phase_value(
                before,
                after,
                row[slot],
                (height - 1) as nat,
                path % state::span((height - 1) as nat) as int,
            );
        }
    }
}

pub(crate) proof fn finish<B: BatchModel>(
    before: &HashDag,
    phase: state::Pools,
    built: &HashDag,
    published: &HashDag,
    after: &HashDag,
    root: RootId,
    old_root: Child,
    batch: B,
    candidate: Result<Child, Error>,
    result: Result<(), Error>,
)
    requires
        before.valid(),
        before.roots.lookup(root) == Some(old_root),
        batch.accepted(),
        crate::layers::proof::phase(state::pools_view(&before.pools), phase, true),
        state::build_step(phase, state::pools_view(&built.pools)),
        built.roots.same_entries(&before.roots),
        candidate is Ok ==> state::child_valid(state::pools_view(&built.pools), candidate->Ok_0, 10)
            && forall|path: int|
            0 <= path < state::span(10) ==> #[trigger] state::eval(
                state::pools_view(&built.pools),
                candidate->Ok_0,
                10,
                path,
            ) == batch.effect(|p: int| state::eval(phase, old_root, 10, p), path),
        candidate is Ok ==> published.publish_result(
            built,
            root,
            old_root,
            candidate->Ok_0,
            result,
        ),
        candidate is Err ==> result is Err && published.roots.same_entries(&built.roots)
            && state::pools_view(&published.pools) == state::pools_view(&built.pools),
        after.valid(),
        after.roots.same_entries(&published.roots),
        after.keeps_identity(before),
        crate::balance::no_orphans(state::pools_view(&after.pools), after.root_children()),
        state::frozen(state::pools_view(&after.pools), state::pools_view(&published.pools)),
    ensures
        written(before, after, root, batch, result),
{
    let b = state::pools_view(&before.pools);
    let a = state::pools_view(&after.pools);
    let built_pools = state::pools_view(&built.pools);
    crate::hashdag::view_proof::root_valid(before, root, old_root);
    crate::layers::proof::valid_phase(b, phase, true);
    crate::balance::frozen_transitive(b, phase, built_pools);
    crate::balance::frozen_transitive(a, state::pools_view(&published.pools), built_pools);
    assert forall|path: int|
        state::eval(phase, old_root, 10, path) == root_value(before, root, path) by {
        phase_value(b, phase, old_root, 10, path);
    }
    assert((|p: int| state::eval(phase, old_root, 10, p)) =~= (|p: int|
        root_value(before, root, p)));
    assert forall|key: RootId, path: int|
        before.roots.lookup(key) is Some && (key != root || result is Err) && 0 <= path
            < state::span(10) implies root_value(after, key, path) == root_value(
        before,
        key,
        path,
    ) by {
        let child = before.roots.lookup(key)->Some_0;
        crate::hashdag::view_proof::root_valid(before, key, child);
        crate::hashdag::view_proof::root_valid(after, key, child);
        crate::canonical::frozen_value(b, built_pools, child, 10, path);
        crate::canonical::frozen_value(a, built_pools, child, 10, path);
    }
    if result is Ok {
        let child = candidate->Ok_0;
        assert(after.roots.lookup(root) == Some(child));
        crate::hashdag::view_proof::root_valid(after, root, child);
        assert forall|path: int| 0 <= path < state::span(10) implies root_value(after, root, path)
            == batch.effect(|p: int| root_value(before, root, p), path) by {
            crate::canonical::frozen_value(a, built_pools, child, 10, path);
        }
    }
}

} // verus!
}

#[cfg(test)]
mod tests {
    use crate::ZOrder20x3;
    use proptest::{prop_assert, prop_assert_eq, prop_assert_ne, test_runner::TestCaseError};

    use crate::hashdag::{DAG_DEPTH, Error, HashDag};
    use crate::node::Child;
    use crate::test_util;
    use crate::write::fill_uniform::UniformFill;
    use crate::write::set_cells::SetCell;

    fn checked<T>(result: Result<T, Error>) -> Result<T, TestCaseError> {
        result.map_err(|error| TestCaseError::fail(format!("HashDag 返回意外错误： {error:?}")))
    }

    #[test]
    fn empty_writes_still_validate_owner() -> Result<(), Error> {
        let mut owners = crate::identity::Counter::new();
        let source = HashDag::new(&mut owners)?;
        let mut target = HashDag::new(&mut owners)?;
        let root = source.root();
        assert!(matches!(
            target.set_cells(root, &[]),
            Err(Error::WrongOwner)
        ));
        assert!(matches!(
            target.fill_uniform(root, &[]),
            Err(Error::WrongOwner)
        ));
        assert!(matches!(
            target.set_dense_regions(root, &[]),
            Err(Error::WrongOwner)
        ));
        Ok(())
    }

    #[test]
    fn invalid_dense_tail_does_not_prepare_resources() -> Result<(), Error> {
        let mut owners = crate::identity::Counter::new();
        let mut dag = HashDag::new(&mut owners)?;
        let before = dag.retained_bytes();
        let regions = [
            crate::DenseRegion {
                path: ZOrder20x3::ZERO,
                lod: 0,
                values: &[7],
            },
            crate::DenseRegion {
                path: ZOrder20x3::from_value(8).unwrap(),
                lod: 0,
                values: &[],
            },
        ];
        assert!(matches!(
            dag.set_dense_regions(dag.root(), &regions),
            Err(Error::InvalidDenseValues)
        ));
        assert_eq!(dag.retained_bytes(), before);
        Ok(())
    }

    #[test]
    fn invalid_fill_tail_does_not_prepare_resources() -> Result<(), Error> {
        let mut owners = crate::identity::Counter::new();
        let mut dag = HashDag::new(&mut owners)?;
        let before = dag.retained_bytes();
        let fills = [
            UniformFill {
                path: ZOrder20x3::ZERO,
                lod: 0,
                data: 7,
            },
            UniformFill {
                path: ZOrder20x3::from_value(8).unwrap(),
                lod: HashDag::AXIS_BITS + 1,
                data: 9,
            },
        ];
        assert!(matches!(
            dag.fill_uniform(dag.root(), &fills),
            Err(Error::InvalidLod(_))
        ));
        assert_eq!(dag.retained_bytes(), before);
        Ok(())
    }

    #[test]
    fn invalid_region_data_does_not_override_root_identity_error() -> Result<(), Error> {
        let mut owners = crate::identity::Counter::new();
        let source = HashDag::new(&mut owners)?;
        let mut target = HashDag::new(&mut owners)?;
        let released = target.fork_root(target.root())?;
        target.release_root(released)?;
        let regions = [crate::DenseRegion {
            path: ZOrder20x3::ZERO,
            lod: HashDag::AXIS_BITS + 1,
            values: &[],
        }];
        let fills = [UniformFill {
            path: ZOrder20x3::ZERO,
            lod: HashDag::AXIS_BITS + 1,
            data: 7,
        }];
        for (root, expected) in [
            (source.root(), Error::WrongOwner),
            (released, Error::RootMissing),
        ] {
            for result in [
                target.set_dense_regions(root, &regions),
                target.fill_uniform(root, &fills),
            ] {
                let error = result.unwrap_err();
                assert_eq!(
                    std::mem::discriminant(&error),
                    std::mem::discriminant(&expected),
                    "{error:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn unchanged_batches_do_not_retain_replaced_roots() -> Result<(), TestCaseError> {
        let path = ZOrder20x3::ZERO;
        let same_value = [SetCell { path, data: 1 }];
        let reverted = [SetCell { path, data: 2 }, SetCell { path, data: 1 }];
        for batch in [same_value.as_slice(), reverted.as_slice()] {
            let mut owners = crate::identity::Counter::new();
            let mut dag = checked(HashDag::new(&mut owners))?;
            let root = dag.root();
            checked(dag.set_cells(root, &same_value))?;
            let original = checked(dag.root_child(root))?;
            prop_assert!(matches!(original, Child::Ptr(_)));

            checked(dag.set_cells(root, batch))?;
            prop_assert_eq!(checked(dag.root_child(root))?, original);
            prop_assert_eq!(checked(dag.value_at(root, path))?, 1);
            checked(dag.fill_uniform(
                root,
                &[UniformFill {
                    path,
                    lod: HashDag::AXIS_BITS,
                    data: 0,
                }],
            ))?;
            prop_assert_eq!(test_util::total_len(&dag.pools), 0);
        }
        Ok(())
    }

    #[test]
    fn snapshot_releases_after_reverted_batch() -> Result<(), TestCaseError> {
        let mut owners = crate::identity::Counter::new();
        let mut dag = checked(HashDag::new(&mut owners))?;
        let root = dag.root();
        let path = ZOrder20x3::ZERO;
        checked(dag.set_cells(root, &[SetCell { path, data: 1 }]))?;
        let snapshot = checked(dag.fork_root(root))?;

        checked(dag.set_cells(
            root,
            &[SetCell { path, data: 2 }, SetCell { path, data: 1 }],
        ))?;
        prop_assert_eq!(
            checked(dag.root_child(root))?,
            checked(dag.root_child(snapshot))?
        );
        checked(dag.fill_uniform(
            root,
            &[UniformFill {
                path,
                lod: HashDag::AXIS_BITS,
                data: 0,
            }],
        ))?;
        prop_assert_eq!(checked(dag.value_at(snapshot, path))?, 1);
        prop_assert_eq!(test_util::total_len(&dag.pools), usize::from(DAG_DEPTH));
        checked(dag.release_root(snapshot))?;
        prop_assert_eq!(test_util::total_len(&dag.pools), 0);
        Ok(())
    }

    #[test]
    fn reverted_batches_reuse_slots_across_versions() -> Result<(), TestCaseError> {
        let mut owners = crate::identity::Counter::new();
        let mut dag = checked(HashDag::new(&mut owners))?;
        let root = dag.root();
        let path = ZOrder20x3::ZERO;
        for data in 1..=32 {
            checked(dag.set_cells(root, &[SetCell { path, data }]))?;
            checked(dag.set_cells(
                root,
                &[
                    SetCell {
                        path,
                        data: data + 1,
                    },
                    SetCell { path, data },
                ],
            ))?;
            prop_assert_eq!(checked(dag.value_at(root, path))?, data);
            checked(dag.fill_uniform(
                root,
                &[UniformFill {
                    path,
                    lod: HashDag::AXIS_BITS,
                    data: 0,
                }],
            ))?;
            prop_assert_eq!(test_util::total_len(&dag.pools), 0);
            for lod in 0..DAG_DEPTH {
                prop_assert_eq!(checked(dag.pool_slot_count(lod))?, 1);
            }
        }
        Ok(())
    }

    #[test]
    fn changed_batch_can_reuse_snapshot_root() -> Result<(), TestCaseError> {
        let mut owners = crate::identity::Counter::new();
        let mut dag = checked(HashDag::new(&mut owners))?;
        let root = dag.root();
        let path = ZOrder20x3::ZERO;
        checked(dag.set_cells(root, &[SetCell { path, data: 1 }]))?;
        let snapshot = checked(dag.fork_root(root))?;
        checked(dag.set_cells(root, &[SetCell { path, data: 2 }]))?;
        prop_assert_ne!(
            checked(dag.root_child(root))?,
            checked(dag.root_child(snapshot))?
        );

        checked(dag.set_cells(root, &[SetCell { path, data: 1 }]))?;
        prop_assert_eq!(
            checked(dag.root_child(root))?,
            checked(dag.root_child(snapshot))?
        );
        checked(dag.release_root(snapshot))?;
        prop_assert_eq!(checked(dag.value_at(root, path))?, 1);
        checked(dag.fill_uniform(
            root,
            &[UniformFill {
                path,
                lod: HashDag::AXIS_BITS,
                data: 0,
            }],
        ))?;
        prop_assert_eq!(test_util::total_len(&dag.pools), 0);
        Ok(())
    }

    #[test]
    fn mixed_region_depths_preserve_gaps() -> Result<(), Error> {
        let mut owners = crate::identity::Counter::new();
        let mut dag = HashDag::new(&mut owners)?;
        let root = dag.root();
        dag.fill_uniform(
            root,
            &[UniformFill {
                path: ZOrder20x3::ZERO,
                lod: HashDag::AXIS_BITS,
                data: 17,
            }],
        )?;
        let mut fills = Vec::new();
        for (base, lod) in [(0, 1), (64, 2), (512, 3), (4096, 4), (32768, 5)] {
            fills.push(UniformFill {
                path: ZOrder20x3::from_value(base + 1).expect("区域内坐标"),
                lod,
                data: u32::from(lod),
            });
        }
        dag.fill_uniform(root, &fills)?;
        for fill in fills {
            let span = 1_u64 << (u32::from(fill.lod) * 3);
            let base = fill.path.value() & !(span - 1);
            for code in [base, base + span - 1] {
                assert_eq!(
                    dag.value_at(root, ZOrder20x3::from_value(code).expect("区域坐标"))?,
                    fill.data
                );
            }
            let after = ZOrder20x3::from_value(base + span).expect("相邻坐标");
            assert_eq!(dag.value_at(root, after)?, 17);
        }
        Ok(())
    }
}
