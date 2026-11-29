//! DAG 局部射线；归一化与 root 求交使用 `f64`。
//!
//! root 内的方向、局部边界距离与剩余射程按 Q40 舍入；非零方向至少保留一个单位。
//! 有限射程的支持域见 [`Ray::max_t`]；超出上界不额外检查或修复。
//! 推进比较整数时间比值，等时按 X、Y、Z 顺序跨面。命中身份取整数体素，输出距离只供查询。
//! 均匀叶可整体跳过，predicate 不被拆分或重排；根生命周期错误不属于单射线结果。

use crate::{DAG_DEPTH, DagView, ZOrder20x3};
#[path = "raycast_dda.rs"]
mod dda;
#[path = "raycast_math.rs"]
mod math;
#[path = "raycast_prepare.rs"]
mod prepare;
#[path = "raycast_traverse.rs"]
mod traverse;
#[path = "raycast_types.rs"]
mod types;

pub use types::{
    AbortReason, Axis, BlockedReason, HitBehavior, InvalidInputReason, MissReason, Ray, RaySample,
    RaycastResult, SignedVoxelCoord, VoxelCoord, VoxelHit,
};

const SAFETY_COUNTER: u32 = 8192;
const DIR_ZERO_SQ: f64 = 1e-24;
const ROOT_EDGE: i32 = 1i32 << ZOrder20x3::BIT_DEPTH;
const ROOT_EDGE_U32: u32 = 1u32 << ZOrder20x3::BIT_DEPTH;
const CACHE_LEVELS: usize = DAG_DEPTH as usize + 1;
const DDA_FIXED_SHIFT: u32 = 40;
const DDA_FIXED_SHIFT_I32: i32 = 40;
const DDA_FIXED_ONE: u64 = 1u64 << DDA_FIXED_SHIFT;
const DDA_FIXED_ONE_U128: u128 = 1u128 << DDA_FIXED_SHIFT;
const F64_MANTISSA_BITS: u32 = 52;
const F64_EXP_BIAS: i32 = 1023;

impl DagView<'_> {
    /// 遍历从当前快照的根出发的一条射线；每个均匀叶回调一次。每条射线独占深度有界的祖先缓存。
    /// 根外或超过射程返回 Miss；遇到缺失节点返回 DagCorruption。
    pub fn raycast(
        &self,
        ray: Ray,
        predicate: impl FnMut(RaySample) -> HitBehavior,
    ) -> RaycastResult {
        let prepared = match prepare::prepare_ray(ray) {
            Ok(ray) => ray,
            Err(error) => return error.into_result(),
        };
        traverse::traverse(self, prepared, predicate)
    }
}
