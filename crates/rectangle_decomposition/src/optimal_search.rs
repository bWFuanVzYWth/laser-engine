//! HK 搜索的初始化与未匹配编号稳定过滤；复用固定缓冲。
//! owner 字段分借用包装及后续增广搜索另行审查。
use crate::optimal::{copy, fixed::FixedVec, get_mut, u16_index};
use vstd::prelude::*;

#[cfg(verus_only)]
pub(crate) use proof::free_prefix;

verus! {

/// 输入左右顶点数量不超过输出容量，编号避开 `u16::MAX` sentinel。
/// 结果距离全部为 sentinel，访问标记全部清零；未匹配编号按原序各出现一次。
#[inline]
pub(crate) fn initialize<const N: usize>(
    pair_left: &[u16],
    right_size: usize,
    right_distance: &mut FixedVec<u16, N>,
    reachable_left: &mut FixedVec<bool, N>,
    reachable_right: &mut FixedVec<bool, N>,
    unmatched_lefts: &mut FixedVec<u16, N>,
)
    requires
        pair_left@.len() <= N,
        right_size <= N,
        N <= u16::MAX,
        old(right_distance).valid(),
        old(reachable_left).valid(),
        old(reachable_right).valid(),
        old(unmatched_lefts).valid(),
    ensures
        final(right_distance).valid(),
        final(reachable_left).valid(),
        final(reachable_right).valid(),
        final(unmatched_lefts).valid(),
        final(right_distance)@ == Seq::new(right_size as nat, |_: int| u16::MAX),
        final(reachable_left)@ == Seq::new(pair_left@.len(), |_: int| false),
        final(reachable_right)@ == Seq::new(right_size as nat, |_: int| false),
        final(unmatched_lefts)@ == proof::free_prefix(pair_left@, pair_left@.len() as int),
        proof::enumerated(pair_left@, final(unmatched_lefts)@, pair_left@.len() as int),
{
    right_distance.clear();
    right_distance.resize(right_size, u16::MAX);
    reachable_left.clear();
    reachable_left.resize(pair_left.len(), false);
    reachable_right.clear();
    reachable_right.resize(right_size, false);
    unmatched_lefts.clear();
    let mut left = 0;
    while left < pair_left.len()
        invariant
            left <= pair_left@.len() <= N,
            N <= u16::MAX,
            unmatched_lefts.valid(),
            unmatched_lefts@ == proof::free_prefix(pair_left@, left as int),
            unmatched_lefts@.len() <= left,
        decreases pair_left@.len() - left,
    {
        if copy(pair_left, left) == u16::MAX {
            unmatched_lefts.push(u16_index(left));
        }
        proof {
            proof::prefix_step(pair_left@, left as int);
        }
        left += 1;
    }
    proof {
        proof::complete(pair_left@, pair_left@.len() as int);
    }
}

/// 原位移除已匹配左顶点，保留原有顺序和重复次数；只要求本次输入编号有效。
#[inline]
pub(crate) fn remove_matched<const N: usize>(pair_left: &[u16], unmatched: &mut FixedVec<u16, N>)
    requires
        old(unmatched).valid(),
        proof::valid_ids(pair_left@, old(unmatched)@),
    ensures
        final(unmatched).valid(),
        final(unmatched)@ == proof::unmatched_ids(pair_left@, old(unmatched)@),
{
    let len = remove_matched_ids(pair_left, unmatched.as_mut_slice());
    unmatched.truncate(len);
}

/// 压缩后的有效前缀长度；前缀之外的原有字节不变。
#[inline]
fn remove_matched_ids(pair_left: &[u16], ids: &mut [u16]) -> (result: usize)
    requires
        proof::valid_ids(pair_left@, old(ids)@),
    ensures
        result <= old(ids)@.len(),
        final(ids)@.len() == old(ids)@.len(),
        final(ids)@.take(result as int) == proof::unmatched_ids(pair_left@, old(ids)@),
        final(ids)@.skip(result as int) == old(ids)@.skip(result as int),
{
    let mut read = 0;
    let mut write = 0;
    proof {
        proof::filter_started(pair_left@, old(ids)@);
    }
    while read < ids.len()
        invariant
            proof::filter_loop(pair_left@, old(ids)@, ids@, read as int, write as int),
        decreases old(ids)@.len() - read,
    {
        let ghost before = ids@;
        let ghost previous_write = write;
        let id = copy(ids, read);
        if copy(pair_left, usize::from(id)) == u16::MAX {
            *get_mut(ids, write) = id;
            write += 1;
        }
        proof {
            proof::filter_step(
                pair_left@,
                old(ids)@,
                before,
                ids@,
                read as int,
                previous_write as int,
                write as int,
            );
        }
        read += 1;
    }
    proof {
        proof::filter_done(pair_left@, old(ids)@, ids@, write as int);
    }
    write
}

} // verus!
#[cfg(verus_only)]
pub(super) mod proof {
    //! 搜索初始化与未匹配编号稳定过滤。
    use super::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

pub(crate) open spec fn free_prefix(pairs: Seq<u16>, end: int) -> Seq<u16>
    decreases end,
{
    if end <= 0 {
        Seq::empty()
    } else {
        let before = free_prefix(pairs, end - 1);
        if pairs[end - 1] == u16::MAX {
            before.push((end - 1) as u16)
        } else {
            before
        }
    }
}

pub(super) proof fn prefix_step(pairs: Seq<u16>, left: int)
    requires
        0 <= left < pairs.len(),
    ensures
        free_prefix(pairs, left + 1) == if pairs[left] == u16::MAX {
            free_prefix(pairs, left).push(left as u16)
        } else {
            free_prefix(pairs, left)
        },
{
    reveal_with_fuel(free_prefix, 1);
}

pub(crate) open spec fn enumerated(pairs: Seq<u16>, output: Seq<u16>, end: int) -> bool {
    output.len() <= end && output.no_duplicates() && (forall|id: u16| #[trigger]
        output.contains(id) <==> (id as int) < end && pairs[id as int] == u16::MAX) && (forall|
        i: int,
        j: int,
    |
        #![auto]
        0 <= i < j < output.len() ==> output[i] < output[j])
}

pub(super) proof fn complete(pairs: Seq<u16>, end: int)
    requires
        0 <= end <= pairs.len(),
        end <= u16::MAX,
    ensures
        enumerated(pairs, free_prefix(pairs, end), end),
    decreases end,
{
    reveal_with_fuel(free_prefix, 1);
    if end > 0 {
        complete(pairs, end - 1);
        let previous = free_prefix(pairs, end - 1);
        let current = free_prefix(pairs, end);
        if pairs[end - 1] == u16::MAX {
            assert(!previous.contains((end - 1) as u16));
            assert forall|id: u16| #[trigger]
                current.contains(id) <==> (id as int) < end && pairs[id as int] == u16::MAX by {
                if current.contains(id) && !previous.contains(id) {
                    assert(id == (end - 1) as u16);
                }
            }
            assert forall|i: int, j: int| #![auto] 0 <= i < j < current.len() implies current[i]
                < current[j] by {
                if j == previous.len() {
                    assert(previous.contains(previous[i]));
                }
            }
        }
    }
}

pub(crate) open spec fn valid_ids(pairs: Seq<u16>, ids: Seq<u16>) -> bool {
    forall|i: int| #![auto] 0 <= i < ids.len() ==> ids[i] < pairs.len()
}

pub(crate) open spec fn unmatched_ids(pairs: Seq<u16>, ids: Seq<u16>) -> Seq<u16> {
    ids.filter(|id: u16| pairs[id as int] == u16::MAX)
}

pub(super) open spec fn filter_loop(
    pairs: Seq<u16>,
    input: Seq<u16>,
    current: Seq<u16>,
    read: int,
    write: int,
) -> bool {
    valid_ids(pairs, input) && 0 <= write <= read <= input.len() && current.len() == input.len()
        && current.take(write) == unmatched_ids(pairs, input.take(read)) && (forall|i: int|
        #![auto]
        write <= i < input.len() ==> current[i] == input[i])
}

pub(super) proof fn filter_started(pairs: Seq<u16>, input: Seq<u16>)
    requires
        valid_ids(pairs, input),
    ensures
        filter_loop(pairs, input, input, 0, 0),
{
    assert(input.take(0) =~= Seq::<u16>::empty());
    reveal_with_fuel(Seq::filter, 1);
}

pub(super) proof fn filter_step(
    pairs: Seq<u16>,
    input: Seq<u16>,
    before: Seq<u16>,
    after: Seq<u16>,
    read: int,
    write: int,
    next: int,
)
    requires
        filter_loop(pairs, input, before, read, write),
        read < input.len(),
        after == if pairs[input[read] as int] == u16::MAX {
            before.update(write, input[read])
        } else {
            before
        },
        next == if pairs[input[read] as int] == u16::MAX {
            write + 1
        } else {
            write
        },
    ensures
        filter_loop(pairs, input, after, read + 1, next),
{
    let prefix = input.take(read);
    assert(input.take(read + 1) =~= prefix.push(input[read]));
    prefix.lemma_filter_push(input[read], |id: u16| pairs[id as int] == u16::MAX);
    assert(after.take(next) =~= unmatched_ids(pairs, input.take(read + 1)));
}

pub(super) proof fn filter_done(pairs: Seq<u16>, input: Seq<u16>, current: Seq<u16>, write: int)
    requires
        filter_loop(pairs, input, current, input.len() as int, write),
    ensures
        current.take(write) == unmatched_ids(pairs, input),
        current.skip(write) == input.skip(write),
{
    assert(input.take(input.len() as int) =~= input);
    assert(current.skip(write) =~= input.skip(write));
}

} // verus!
}
