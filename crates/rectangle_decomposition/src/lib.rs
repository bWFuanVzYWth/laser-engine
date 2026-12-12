//! 64×64 标签区域的最少同标签矩形分解。
//! [`optimal`] 提供稀疏正方形与连续 `u16` 标签输入、验证规范及当前证明范围。

#![forbid(unsafe_code)]

#[cfg(any(test, verus_only))]
mod chord_graph;
mod error;
mod geometry;
mod index;
pub mod optimal;

pub use optimal::{
    DenseLabels64, PackedRectangles64, QuadLeaf64, RangeU8, Rectangle, SparseOptimalScratch64,
    SparseQuadError,
};

/// 切面的固定边长。
pub const SIDE: usize = 64;
/// 完整切面的标签数量。
pub const AREA: usize = SIDE * SIDE;

#[cfg(verus_only)]
#[path = "../verify/partition/mod.rs"]
mod partition;
