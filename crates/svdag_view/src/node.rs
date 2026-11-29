//! CPU 与 GPU 共用的 64 叉节点数据。payload 与类型 mask 分别连续存储；维护侧表不属于此 ABI。
use crate::ZOrder20x3;

use verus_std_ext::simd_ops;
use vstd::prelude::*;

verus! {

pub(crate) const PTR_TAG: u64 = 1 << 63;

/// 层内节点编号；字节偏移须在扩宽后计算。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NodeIdx(pub(crate) u32);

impl NodeIdx {
    /// 层内零号位置，不表示它当前存活。
    pub exec const ZERO: Self
        ensures
            proof::index(Self::ZERO) == 0,
    {
        Self(0)
    }

    /// 层内可表示的最大位置。
    pub exec const MAX: Self
        ensures
            proof::index(Self::MAX) == u32::MAX,
    {
        Self(u32::MAX)
    }

    /// 从位置数值构造，超出 u32 范围返回 `None`；不验证槽的所属实例或存活状态。
    #[must_use]
    pub const fn new(value: u64) -> (result: Option<Self>)
        ensures
            result == if value <= u32::MAX as u64 {
                Some(proof::at_index(value as u32))
            } else {
                None
            },
        no_unwind
    {
        if value <= u32::MAX as u64 {
            Some(Self(value as u32))
        } else {
            None
        }
    }

    /// 返回层内位置，字节偏移计算应先扩宽。
    #[must_use]
    pub const fn get(self) -> (result: u64)
        ensures
            result == proof::index(self) as u64,
        no_unwind
    {
        self.0 as u64
    }

    #[inline]
    /// 将层内索引转换为数组下标。
    pub fn as_usize(self) -> (result: usize)
        ensures
            result == proof::index(self) as usize,
        no_unwind
    {
        self.0 as usize
    }
}

/// 完整 32 位叶数据或下一层的节点编号。节点层级由遍历位置确定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Child {
    /// 下一层节点的位置；依赖原 DAG、原生层级和有效 root 的生命周期。
    Ptr(NodeIdx),
    /// 整个子区域的同一值，不赋予空气或材料含义。
    Leaf(u32),
}

/// 构建 scratch 的比较键；不进入常驻节点数组或上传 ABI。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct EncodedChild(pub(crate) u64);

impl EncodedChild {
    /// 把完整的 32 位叶值编码成构建键。
    pub const fn leaf(value: u32) -> (result: Self)
        ensures
            proof::encoded(result) == value as u64,
        no_unwind
    {
        Self(value as u64)
    }

    /// 把层内指针编码成构建键。
    pub const fn ptr(index: NodeIdx) -> (result: Self)
        ensures
            proof::encoded(result) == (1u64 << 63) | proof::index(index) as u64,
        no_unwind
    {
        Self(PTR_TAG | index.get())
    }

    /// 还原键中的叶值或层内指针。
    pub const fn decode(self) -> (result: Child)
        ensures
            result == proof::decode(self),
        no_unwind
    {
        let payload = self.0 as u32;
        if self.0 & PTR_TAG == 0 {
            Child::Leaf(payload)
        } else {
            Child::Ptr(NodeIdx(payload))
        }
    }

    /// 提取叶值，指针键返回 `None`。
    pub const fn leaf_value(self) -> (result: Option<u32>)
        ensures
            result == match proof::decode(self) {
                Child::Leaf(value) => Some(value),
                Child::Ptr(_) => None,
            },
        no_unwind
    {
        match self.decode() {
            Child::Leaf(value) => Some(value),
            Child::Ptr(_) => None,
        }
    }
}

impl Child {
    /// 比较类型与完整 payload；常量入口也供无 unwind 的内部路径复用。
    pub const fn same(self, other: Self) -> (result: bool)
        ensures
            result == (self == other),
        no_unwind
    {
        match (self, other) {
            (Self::Leaf(a), Self::Leaf(b)) => a == b,
            (Self::Ptr(a), Self::Ptr(b)) => a.0 == b.0,
            _ => false,
        }
    }

    /// 转成用于写入缓冲的标量键。
    pub const fn encode(self) -> (result: EncodedChild)
        ensures
            result == proof::encode(self),
        no_unwind
    {
        match self {
            Self::Leaf(value) => EncodedChild::leaf(value),
            Self::Ptr(index) => EncodedChild::ptr(index),
        }
    }
}

/// 64 个 Morton 顺序子项，步长 256 B，CPU 起址按 cache line 对齐。
/// 每个 u32 是完整叶数据或层内节点编号，解释由独立 `NodeMask` 决定。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C, align(64))]
pub struct NodeValues {
    pub(crate) words: [u32; 64],
}

impl NodeValues {
    /// 按局部 Morton 顺序借用 payload；指针槽由对应 [`NodeMask`] 标记。
    pub const fn words(&self) -> (result: &[u32; 64])
        ensures
            result@ == proof::values(*self),
        no_unwind
    {
        &self.words
    }
}

/// 64 位指针 mask，以低、高两个 u32 表示，步长和对齐均为 8 B。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C, align(8))]
pub struct NodeMask {
    pub(crate) words: [u32; 2],
}

impl NodeMask {
    /// 指针位图的低、高各 32 bit；置位表示对应 payload 是下一层节点编号。
    pub const fn words(&self) -> (result: &[u32; 2])
        ensures
            result@ == proof::mask_words(*self),
        no_unwind
    {
        &self.words
    }

    const fn from_bits(bits: u64) -> (result: Self)
        ensures
            proof::mask(result) == bits,
        no_unwind
    {
        proof {
            proof::split_mask(bits);
        }
        Self { words: [bits as u32, (bits >> 32) as u32] }
    }

    /// 合并低、高两字得到完整掩码。
    pub const fn bits(self) -> (result: u64)
        ensures
            result == proof::mask(self),
        no_unwind
    {
        self.words[0] as u64 | ((self.words[1] as u64) << 32)
    }
}

/// 构建期独占节点；含 CPU 对齐填充，不作为整体上传。
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PoolEntry {
    pub values: NodeValues,
    pub mask: NodeMask,
}

/// 不复制 payload 的节点只读视图，借用期受节点池约束。
#[derive(Clone, Copy, Debug, Hash)]
pub struct NodeRef<'a> {
    pub values: &'a NodeValues,
    pub mask: NodeMask,
}

/// 按槽号递增枚举每条 Ptr 边；重复目标仍逐次返回，不复制 payload。
pub struct Pointers<'a> {
    pub(crate) values: &'a [u32; 64],
    pub(crate) bits: u64,
}

impl Pointers<'_> {
    /// 取出最低尚未枚举的指针槽；耗尽后持续返回 `None`。
    pub fn next(&mut self) -> (result: Option<NodeIdx>)
        ensures
            proof::pointer_values(*final(self)) == proof::pointer_values(*old(self)),
            result is None <==> proof::remaining(*old(self)).len() == 0,
            result is Some ==> result->Some_0 == proof::remaining(*old(self))[0]
                && proof::remaining(*final(self)) == proof::remaining(*old(self)).drop_first(),
            proof::pointer_bits(*old(self)) == 0 ==> result is None && proof::pointer_bits(
                *final(self),
            ) == 0,
            proof::pointer_bits(*old(self)) != 0 ==> result == Some(
                proof::at_index(
                    proof::pointer_values(*old(self))[proof::pointer_bits(
                        *old(self),
                    ).trailing_zeros() as int],
                ),
            ) && proof::pointer_bits(*final(self)) == proof::pointer_bits(*old(self)) & ((
            proof::pointer_bits(*old(self)) - 1) as u64),
        no_unwind
    {
        proof {
            proof::pointer_step(self.values@, self.bits);
        }
        if self.bits == 0 {
            return None;
        }
        let slot = simd_ops::trailing_zeros(self.bits) as usize;
        self.bits &= self.bits - 1;
        Some(NodeIdx(self.values[slot]))
    }
}

} // verus!
impl Iterator for Pointers<'_> {
    type Item = NodeIdx;
    fn next(&mut self) -> Option<Self::Item> {
        Pointers::next(self)
    }
}

verus! {

/// 取 Morton 路径在指定物理层的子槽号，层号须在 `0..10`。
pub const fn slot_at(path: ZOrder20x3, level: u8) -> (result: u8)
    requires
        level < 10,
    ensures
        result == ((crate::morton::proof::value(path) >> (6 * level)) & 63) as u8,
        result < 64,
        result as u64 == (crate::morton::proof::value(path) >> (6 * level)) & 63,
    no_unwind
{
    proof {
        proof::selected_slot(crate::morton::proof::value(path), level);
    }
    ((path.value() >> (6 * level)) & 63) as u8
}

impl PoolEntry {
    /// 仅枚举指针槽，不解码和复制叶项；调用方借用节点到维护结束。
    pub fn pointers(&self) -> (result: Pointers<'_>)
        ensures
            proof::pointer_values(result) == proof::values(self.values),
            proof::pointer_bits(result) == proof::mask(self.mask),
            proof::remaining(result).len() <= 64,
        no_unwind
    {
        proof {
            proof::pointer_sequence_bound(self.values.words@, proof::mask(self.mask));
        }
        Pointers { values: &self.values.words, bits: self.mask.bits() }
    }

    /// 64 个子项都是相同的叶时返回该值。
    pub fn uniform_value(&self) -> (result: Option<u32>)
        ensures
            result is Some <==> proof::uniform(proof::children(*self)),
            result is Some ==> forall|i: int|
                0 <= i < 64 ==> #[trigger] proof::children(*self)[i] == Child::Leaf(result->Some_0),
        no_unwind
    {
        proof {
            proof::uniform_entry(*self);
        }
        if self.mask.bits() != 0 {
            return None;
        }
        let result = crate::wide::uniform_values(self.values.words.as_slice());
        proof {
            proof::fold_result(*self, result);
        }
        result
    }

    /// 由 Morton 顺序的 64 个 payload 构造节点。`mixed` 的置位槽保存指针。
    pub const fn new(slots: &[u32; 64], mixed: u64) -> (result: Self)
        ensures
            proof::values(result.values) == slots@,
            proof::mask(result.mask) == mixed,
        no_unwind
    {
        Self { values: NodeValues { words: *slots }, mask: NodeMask::from_bits(mixed) }
    }

    /// 把 64 个构建键解码成分离的 payload 和掩码。
    pub fn from_encoded_slots(slots: &[EncodedChild; 64]) -> (result: Self)
        ensures
            forall|i: int|
                0 <= i < 64 ==> #[trigger] proof::children(result)[i] == proof::decode(slots@[i]),
        no_unwind
    {
        let mut entry = Self::new(&simd_ops::array_fill(0), 0);
        let mut slot = 0usize;
        while slot < 64
            invariant
                slot <= 64,
                forall|i: int|
                    0 <= i < slot ==> #[trigger] proof::children(entry)[i] == proof::decode(
                        slots@[i],
                    ),
            decreases 64 - slot,
        {
            entry.set_child(slot as u8, slots[slot].decode());
            slot += 1;
        }
        entry
    }

    /// 借用节点的 payload 并复制掩码。
    pub const fn as_ref(&self) -> (result: NodeRef<'_>)
        ensures
            proof::values(*result.values) == proof::values(self.values),
            result.mask == self.mask,
        no_unwind
    {
        NodeRef { values: &self.values, mask: self.mask }
    }

    /// 读取 Morton 路径在指定层的子项，层号须在 `0..10`。
    pub fn child_at(&self, path: ZOrder20x3, level: u8) -> (result: Child)
        requires
            level < 10,
        ensures
            result == proof::children(*self)[((crate::morton::proof::value(path) >> (6 * level))
                & 63) as int],
        no_unwind
    {
        self.child(slot_at(path, level))
    }

    /// 读取一个子槽。槽号越界时返回 `Child::Leaf(0)`。
    pub fn child(&self, slot: u8) -> (result: Child)
        ensures
            result == proof::child_at(
                proof::values(self.values),
                proof::mask(self.mask),
                slot as int,
            ),
        no_unwind
    {
        self.as_ref().child(slot)
    }

    /// 更新 Morton 路径在指定层的子项，层号须在 `0..10`。
    pub fn set_child_at(&mut self, path: ZOrder20x3, level: u8, child: Child)
        requires
            level < 10,
        ensures
            proof::children(*final(self)) == proof::children(*old(self)).update(
                ((crate::morton::proof::value(path) >> (6 * level)) & 63) as int,
                child,
            ),
        no_unwind
    {
        self.set_child(slot_at(path, level), child);
    }

    /// 更新子槽的 payload 和指针位，忽略越界槽号。
    pub fn set_child(&mut self, slot: u8, child: Child)
        ensures
            proof::children(*final(self)) == if slot < 64 {
                proof::children(*old(self)).update(slot as int, child)
            } else {
                proof::children(*old(self))
            },
        no_unwind
    {
        if slot >= 64 {
            return;
        }
        let ghost before = *self;
        let (value, pointer) = match child {
            Child::Leaf(value) => (value, false),
            Child::Ptr(index) => (index.0, true),
        };
        self.values.words[slot as usize] = value;
        let bits = self.mask.bits() & !(1_u64 << slot);
        self.mask = NodeMask::from_bits(bits | ((pointer as u64) << slot));
        proof {
            proof::changed_child(before, *self, slot, child);
        }
    }

    #[cfg(test)]
    pub fn children(&self) -> [Child; 64] {
        self.as_ref().children()
    }
}

impl NodeRef<'_> {
    /// 完整比较 payload 与 mask，哈希值不参与相等判定。
    #[inline]
    pub fn same(self, other: &PoolEntry) -> (result: bool)
        ensures
            result == proof::raw_equal(self, *other),
            result <==> proof::ref_children(self) == proof::children(*other),
        no_unwind
    {
        proof {
            proof::same_children(self, *other);
        }
        simd_ops::equal_words(self.values.words(), other.values.words()) && simd_ops::equal_words(
            self.mask.words(),
            other.mask.words(),
        )
    }

    /// 复制节点的 payload 和掩码，得到可独立编辑的节点。
    pub const fn to_entry(self) -> (result: PoolEntry)
        ensures
            result.values == *self.values,
            result.mask == self.mask,
        no_unwind
    {
        PoolEntry { values: *self.values, mask: self.mask }
    }

    /// 读取一个子槽。槽号越界时返回 `Child::Leaf(0)`。
    #[inline]
    pub fn child(self, slot: u8) -> (result: Child)
        ensures
            result == proof::child_at(
                proof::values(*self.values),
                proof::mask(self.mask),
                slot as int,
            ),
        no_unwind
    {
        if slot >= 64 {
            return Child::Leaf(0);
        }
        let value = self.values.words[slot as usize];
        if self.mask.bits() & (1_u64 << slot) == 0 {
            Child::Leaf(value)
        } else {
            Child::Ptr(NodeIdx(value))
        }
    }

    /// 读取 Morton 路径在指定层的子项，层号须在 `0..10`。
    #[inline]
    pub fn child_at(self, path: ZOrder20x3, level: u8) -> (result: Child)
        requires
            level < 10,
        ensures
            result == proof::ref_children(self)[((crate::morton::proof::value(path) >> (6 * level))
                & 63) as int],
        no_unwind
    {
        self.child(slot_at(path, level))
    }

    /// 按槽号顺序解码全部 64 个子项。
    pub fn children(self) -> (result: [Child; 64])
        ensures
            result@ == proof::ref_children(self),
        no_unwind
    {
        let mut out = simd_ops::array_fill(Child::Leaf(0));
        let mut slot = 0usize;
        while slot < 64
            invariant
                slot <= 64,
                forall|i: int| 0 <= i < slot ==> #[trigger] out@[i] == proof::ref_children(self)[i],
            decreases 64 - slot,
        {
            out[slot] = self.child(slot as u8);
            slot += 1;
        }
        out
    }
}

impl PartialEq<PoolEntry> for NodeRef<'_> {
    fn eq(&self, other: &PoolEntry) -> (result: bool)
        ensures
            result == proof::raw_equal(*self, *other),
    {
        self.same(other)
    }
}

} // verus!
const _: () = assert!(size_of::<NodeIdx>() == 4);
const _: () = assert!(size_of::<NodeValues>() == 256 && align_of::<NodeValues>() == 64);
const _: () = assert!(size_of::<NodeMask>() == 8 && align_of::<NodeMask>() == 8);

#[cfg(verus_only)]
#[path = "../verify/proofs/node.rs"]
pub(crate) mod proof;

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn new_preserves_values(
            slots in prop::collection::vec(any::<u32>(), 64),
            mixed in any::<u64>(),
        ) {
            let mut arr = [0u32; 64];
            arr.copy_from_slice(&slots);
            let entry = PoolEntry::new(&arr, mixed);
            let all = entry.as_ref().children();
            for (idx, (child, slot)) in all.into_iter().zip(slots).enumerate() {
                if (mixed & (1u64 << idx)) != 0 {
                    assert_eq!(child, Child::Ptr(NodeIdx::new(u64::from(slot)).unwrap_or(NodeIdx::ZERO)));
                } else {
                    assert_eq!(child, Child::Leaf(slot));
                }
            }
        }

        #[test]
        fn all_children_preserves_order(
            slots in prop::collection::vec(any::<u32>(), 64),
            mixed in any::<u64>(),
        ) {
            let mut arr = [0u32; 64];
            arr.copy_from_slice(&slots);
            let entry = PoolEntry::new(&arr, mixed);
            let children = entry.as_ref().children();
            for (slot, child) in (0u8..).zip(children) {
                assert_eq!(child, entry.child(slot));
            }
        }

        #[test]
        fn child_mixed_flag_matches(
            slots in prop::collection::vec(any::<u32>(), 64),
            mixed in any::<u64>(),
            slot in 0u8..64u8,
        ) {
            let mut arr = [0u32; 64];
            arr.copy_from_slice(&slots);
            let entry = PoolEntry::new(&arr, mixed);
            let expected_mixed = (mixed & (1u64 << slot)) != 0;
            match entry.child(slot) {
                Child::Ptr(_) => assert!(expected_mixed),
                Child::Leaf(_) => assert!(!expected_mixed),
            }
        }

        #[test]
        fn equality_matches_same_encoded_key(
            slots in prop::collection::vec(any::<u32>(), 64),
            mixed in any::<u64>(),
        ) {
            let mut arr = [0u32; 64];
            arr.copy_from_slice(&slots);
            let a = PoolEntry::new(&arr, mixed);
            let b = PoolEntry::new(&arr, mixed);
            assert_eq!(a, b);
        }

        #[test]
        fn inequality_different_mixed(
            slots in prop::collection::vec(any::<u32>(), 64),
            a_mixed in any::<u64>(),
            b_mixed in any::<u64>(),
        ) {
            prop_assume!(a_mixed != b_mixed);
            let mut arr = [0u32; 64];
            arr.copy_from_slice(&slots);
            let a = PoolEntry::new(&arr, a_mixed);
            let b = PoolEntry::new(&arr, b_mixed);
            assert_ne!(a, b);
        }

        #[test]
        fn clone_preserves_equality(slots in any::<[u32; 64]>(), mask in any::<u64>()) {
            let entry = PoolEntry::new(&slots, mask);
            let cloned = entry.clone();
            assert_eq!(entry, cloned);
        }

        #[test]
        fn child_at_matches_octant_at_then_child(
            slots in prop::collection::vec(any::<u32>(), 64),
            mixed in any::<u64>(),
            x in 0u32..16u32,
            y in 0u32..16u32,
            z in 0u32..16u32,
            lod in 0u8..4u8,
        ) {
            let mut arr = [0u32; 64];
            arr.copy_from_slice(&slots);
            let entry = PoolEntry::new(&arr, mixed);
            let path = ZOrder20x3::encode(x, y, z).unwrap();
            let slot = slot_at(path, lod);
            assert_eq!(entry.child_at(path, lod), entry.child(slot));
        }

        #[test]
        fn set_child_at_round_trip(
            x in 0u32..16u32,
            y in 0u32..16u32,
            z in 0u32..16u32,
            lod in 0u8..4u8,
            data in any::<u32>(),
        ) {
            let mut entry = PoolEntry::new(&[0u32; 64], 0);
            let path = ZOrder20x3::encode(x, y, z).unwrap();
            entry.set_child_at(path, lod, Child::Leaf(data));
            assert_eq!(entry.child_at(path, lod), Child::Leaf(data));
        }
    }

    #[test]
    fn shared_arrays_preserve_full_payload_and_all_mask_bits() {
        for slot in 0_u8..64 {
            let mut entry = PoolEntry::new(&[u32::MAX; 64], 0);
            entry.set_child(slot, Child::Ptr(NodeIdx::MAX));
            let payload: &[u32] = bytemuck::cast_slice(std::slice::from_ref(&entry.values));
            let mask: &[u32] = bytemuck::cast_slice(std::slice::from_ref(&entry.mask));
            assert_eq!(payload, &[u32::MAX; 64]);
            let expected = if slot < 32 {
                [1 << slot, 0]
            } else {
                [0, 1 << (slot - 32)]
            };
            assert_eq!(mask, &expected);
            assert_eq!(entry.pointers().collect::<Vec<_>>(), [NodeIdx::MAX]);
            assert_eq!(entry.uniform_value(), None);
            for (index, actual) in (0_u8..64).zip(entry.children()) {
                assert_eq!(
                    actual,
                    if index == slot {
                        Child::Ptr(NodeIdx::MAX)
                    } else {
                        Child::Leaf(u32::MAX)
                    }
                );
            }
            entry.set_child(slot, Child::Leaf(u32::MAX));
            assert_eq!(entry.mask.bits(), 0);
            assert_eq!(entry.pointers().next(), None);
            assert_eq!(entry.uniform_value(), Some(u32::MAX));
        }
        assert!(NodeIdx::new(u64::from(u32::MAX) + 1).is_none());
    }

    #[test]
    fn pointer_iteration_matches_decoded_children() {
        let mut values = [0_u32; 64];
        for (value, index) in values.iter_mut().zip(0_u32..64) {
            *value = index;
        }
        for bits in [0, u64::MAX, 0xaaaa_5555_8000_0001, 0x0000_0001_8000_0000] {
            let entry = PoolEntry::new(&values, bits);
            let expected: Vec<_> = entry
                .children()
                .into_iter()
                .filter_map(|child| match child {
                    Child::Ptr(index) => Some(index),
                    Child::Leaf(_) => None,
                })
                .collect();
            assert_eq!(entry.pointers().collect::<Vec<_>>(), expected);
            assert_eq!(entry.uniform_value(), None);
        }
    }
}
