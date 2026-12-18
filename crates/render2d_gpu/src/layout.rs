//! 二维表的物理协议。块头与裁剪地址以 u32 为单位，分桶缓冲以字节绑定。
use vstd::prelude::*;

verus! {

/// 矩形占实例前缀，其中 split 个密集块先单独积分。局部扫描只存在于混合路径。
#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct RunLayout {
    pub rectangles: u32,
    pub split: u32,
    pub local: u32,
    pub paths: bool,
}

#[inline(always)]
pub(crate) fn stride(instances: usize, clips: usize) -> (s: u32)
    ensures
        (s == 1) == (instances <= 1048576 && clips <= 4096),
        s == 1 || s == 2,
{
    if instances <= 1048576 && clips <= 4096 {
        1
    } else {
        2
    }
}

#[inline(always)]
pub(crate) fn packed(id: u32, clip: u32) -> (word: u32)
    requires
        id < 1048576,
        clip < 4096,
    ensures
        word & 0xfffffu32 == id,
        word >> 20 == clip,
{
    assert((id | (clip << 20)) & 0xfffffu32 == id && (id | (clip << 20)) >> 20 == clip)
        by (bit_vector)
        requires
            id < 1048576u32,
            clip < 4096u32,
    ;
    id | (clip << 20)
}

#[inline(always)]
pub(crate) fn clip_address(base: u32, clip: u32) -> (addr: u32)
    requires
        base + 4 * clip <= u32::MAX,
    ensures
        addr == base + 4 * clip,
{
    base + 4 * clip
}

#[inline(always)]
pub(crate) fn unpack(word: u32, tiles: u32) -> (r: [u32; 2])
    requires
        4 * (tiles + 4095) <= u32::MAX,
    ensures
        r[0] == word & 0xfffffu32,
        r[1] == 4 * (tiles + (word >> 20)),
{
    assert(word >> 20 <= 4095u32) by (bit_vector);
    [word & 0xfffff, clip_address(4 * tiles, word >> 20)]
}

// 间接命令与计数共用 12 个字：dispatch/长度、draw、dispatch/长度。
pub(crate) const JUMP: u32 = 0;

pub(crate) const DRAW: u64 = 16;

pub(crate) const ROWS: u32 = 32;

pub(crate) const VISIBLE_COUNT: u64 = 12;

pub(crate) const DENSE_COUNT: u64 = 44;

pub(crate) const HEADER: u64 = 48;

#[inline(always)]
pub(crate) fn dense_start(n: u32) -> (offset: u64)
    ensures
        offset == 48 + 8 * n,
{
    HEADER + 8 * (n as u64)
}

// 6 对头部，两列输出，局部秩，最后是每组一对前缀。额外子行工作区紧随其后。
#[inline(always)]
pub(crate) fn bin_bytes(n: u32) -> (bytes: u64)
    ensures
        bytes == 8 * (6 + 3 * n + (n + 255) / 256),
{
    8 * (6 + 3 * (n as u64) + bin_groups(n) as u64)
}

// 固定版本 Verus 尚不支持 div_ceil。先扩展再向上取整，避免引入外部算术假设。
#[allow(clippy::manual_div_ceil)]
#[inline(always)]
pub(crate) fn bin_groups(n: u32) -> (groups: u32)
    ensures
        groups == (n + 255) / 256,
{
    ((n as u64 + 255) / 256) as u32
}

#[allow(clippy::manual_div_ceil)]
#[inline(always)]
pub(crate) fn grid(n: u32) -> (d: (u32, u32))
    ensures
        d.0 <= 65535,
        d.0 == if n <= 65535 {
            n
        } else {
            65535
        },
        d.1 == (n + 65534) / 65535,
{
    (
        if n <= 65535 {
            n
        } else {
            65535
        },
        ((n as u64 + 65534) / 65535) as u32,
    )
}

} // verus!
