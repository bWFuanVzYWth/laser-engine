//! 原生节点的固定分层与扇出。
use vstd::prelude::*;

verus! {

/// 从根到单体素的原生节点层数。
pub const DAG_DEPTH: u8 = 10;

/// 根节点所在的物理层号，第 0 层最细。
pub const ROOT_LOD: u8 = DAG_DEPTH - 1;

/// 每个节点的 64 个 Morton 子槽。
pub const NODE_FANOUT: usize = 64;

} // verus!
