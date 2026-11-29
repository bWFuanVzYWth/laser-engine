//! 原生叶内的批量修改；只借用调用方的 64 槽输出。
use super::input::{DenseRegion, SetCell};
use vstd::prelude::*;

verus! {

pub(super) fn sorted(cells: &[SetCell]) -> (result: bool)
    ensures
        result == proof::sorted(cells@),
        result ==> proof::input_domain(cells@),
    no_unwind
{
    if cells.is_empty() {
        return true;
    }
    let mut previous = cells[0].path.value();
    let mut index = 1;
    while index < cells.len()
        invariant
            1 <= index <= cells@.len(),
            proof::sorted_prefix(cells@, index as nat),
            previous == proof::code(cells@[(index - 1) as int]),
            forall|i: int|
                0 <= i < index ==> #[trigger] proof::code(cells@[i]) < 0x1000_0000_0000_0000u64,
        decreases cells@.len() - index,
    {
        let current = cells[index].path.value();
        if previous > current {
            proof {
                proof::ordering_failure(cells@, (index - 1) as nat);
            }
            return false;
        }
        previous = current;
        index += 1;
    }
    true
}

#[inline]
fn group_end(cells: &[SetCell], start: usize) -> (result: usize)
    requires
        start < cells@.len(),
    ensures
        start < result <= cells@.len(),
        proof::same_group(cells@, start as nat, result as nat),
    no_unwind
{
    let code = cells[start].path.value();
    let mut end = start + 1;
    while end < cells.len() && cells[end].path.value() == code
        invariant
            start < end <= cells@.len(),
            code == proof::code(cells@[start as int]),
            proof::same_group(cells@, start as nat, end as nat),
        decreases cells@.len() - end,
    {
        end += 1;
    }
    end
}

#[inline]
const fn apply_last(values: &mut [u32; 64], cell: &SetCell) -> (result: bool)
    ensures
        final(values)@ == old(values)@.update(proof::slot(*cell), cell.data),
        result == (old(values)@[proof::slot(*cell)] != cell.data),
        !result ==> final(values)@ == old(values)@,
    no_unwind
{
    let code = cell.path.value();
    proof {
        proof::slot_bits(code);
    }
    let slot = (code & 63) as usize;
    let changed = values[slot] != cell.data;
    values[slot] = cell.data;
    proof {
        if !changed {
            assert(values@ =~= old(values)@);
        }
    }
    changed
}

pub(crate) fn apply_cells(values: &mut [u32; 64], cells: &[SetCell]) -> (result: bool)
    ensures
        final(values)@ == proof::apply(old(values)@, cells@, cells@.len()),
        !result ==> final(values)@ == old(values)@,
    no_unwind
{
    let Some((mut last, mut pending)) = cells.split_first() else {
        return false;
    };
    let mut changed = false;
    let ghost mut start = 0nat;
    let ghost mut processed = 1nat;
    // 耗尽前须连接最后一组的擦除证明，不能直接改为 while let。
    #[allow(clippy::while_let_loop)]
    loop
        invariant
            old(values)@.len() == 64,
            cells@.len() > 0,
            start < processed <= cells@.len(),
            pending@ == cells@.subrange(processed as int, cells@.len() as int),
            *last == cells@[(processed - 1) as int],
            proof::same_group(cells@, start, processed),
            values@ == proof::apply(old(values)@, cells@, start),
            !changed ==> values@ == old(values)@,
        decreases pending@.len(),
    {
        let Some((cell, rest)) = pending.split_first() else {
            let differs = apply_last(values, last);
            proof {
                assert(processed == cells@.len());
                proof::group_applied(old(values)@, cells@, start, processed);
                assert(values@ == proof::apply(old(values)@, cells@, cells@.len()));
            }
            return changed | differs;
        };
        if last.path.value() != cell.path.value() {
            changed |= apply_last(values, last);
            proof {
                proof::group_applied(old(values)@, cells@, start, processed);
                start = processed;
            }
        }
        proof {
            proof::pending_step(cells@, start, processed);
        }
        last = cell;
        pending = rest;
        proof {
            processed = processed + 1;
        }
    }
}

pub(super) fn keeps_cells(cells: &[SetCell], value: u32) -> (result: bool)
    ensures
        result ==> proof::apply(Seq::new(64, |i: int| value), cells@, cells@.len()) == Seq::new(
            64,
            |i: int| value,
        ),
    no_unwind
{
    let mut position = 0;
    while position < cells.len()
        invariant
            position <= cells@.len(),
            proof::apply(Seq::new(64, |i: int| value), cells@, position as nat) == Seq::new(
                64,
                |i: int| value,
            ),
        decreases cells@.len() - position,
    {
        let end = group_end(cells, position);
        if cells[end - 1].data != value {
            return false;
        }
        proof {
            proof::kept_group(cells@, position as nat, end as nat, value);
        }
        position = end;
    }
    true
}

pub(super) fn apply_dense(values: &mut [u32; 64], regions: &[DenseRegion<'_>]) -> (result: bool)
    requires
        proof::leaf_regions(regions@),
    ensures
        final(values)@ == proof::dense_apply(old(values)@, regions@, regions@.len()),
        !result ==> final(values)@ == old(values)@,
{
    let mut changed = false;
    let mut index = 0;
    while index < regions.len()
        invariant
            old(values)@.len() == 64,
            proof::leaf_regions(regions@),
            index <= regions@.len(),
            values@ == proof::dense_apply(old(values)@, regions@, index as nat),
            !changed ==> values@ == old(values)@,
        decreases regions@.len() - index,
    {
        proof {
            proof::region_valid(regions@, index as nat);
        }
        let region = &regions[index];
        let code = region.path.value();
        proof {
            proof::slot_bits(code);
        }
        let start = (code & 63) as usize;
        if region.lod == 0 {
            let data = region.values[0];
            changed |= values[start] != data;
            values[start] = data;
        } else {
            let target = &mut values[start..start + 8];
            let differs = &*target != region.values;
            changed |= differs;
            proof {
                if !differs {
                    assert(target@ =~= region.values@);
                }
            }
            target.copy_from_slice(region.values);
        }
        index += 1;
    }
    changed
}

pub(super) fn keeps_dense(regions: &[DenseRegion<'_>], value: u32) -> (result: bool)
    ensures
        result ==> proof::all_values(regions@, regions@.len(), value),
    no_unwind
{
    let mut index = 0;
    while index < regions.len()
        invariant
            index <= regions@.len(),
            proof::all_values(regions@, index as nat, value),
        decreases regions@.len() - index,
    {
        let data = regions[index].values;
        let mut position = 0;
        while position < data.len()
            invariant
                position <= data@.len(),
                data@ == regions@[index as int].values@,
                forall|i: int| 0 <= i < position ==> #[trigger] data@[i] == value,
            decreases data@.len() - position,
        {
            if data[position] != value {
                return false;
            }
            position += 1;
        }
        index += 1;
        proof {
            proof::values_step(regions@, ((index - 1) as nat), value);
        }
    }
    true
}

} // verus!
#[cfg(verus_only)]
#[path = "../verify/proofs/write_patch.rs"]
pub(crate) mod proof;
