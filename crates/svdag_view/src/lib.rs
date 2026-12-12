//! 64 叉体素 DAG 的物理布局和只读查询。视图借用十层 payload 和指针掩码，根与数组须来自同一快照。
//! [`DagView::uniform_at`] 沿 Morton 路径返回均匀值与空间 LOD；[`DagView::raycast`] 在一次射线内复用祖先路径。
//!
//! # 已验证的性质
//!
//! - 三轴各 20 位的坐标与 60 位 Morton 码双向互逆。所有 `u32` 叶值都可以往返编码。
//! - 指针枚举按槽号保留重复边。节点相等同时比较 payload 和掩码，均匀折叠要求 64 个子项都是同值叶。
//! - [`DagView::uniform_at`] 等价于沿路径逐层解释物理数组。访问到越界指针、缺失的掩码或最细层以下的指针时返回 `None`。
//!
//! 在 workspace 中运行 `cargo test -p svdag --test formal -- --ignored` 可验证以上性质。CPU 射线由数值和遍历测试覆盖。
//!
//! # 示例
//!
//! ```
//! use svdag_view::{Child, DAG_DEPTH, DagView, LevelView, ZOrder20x3};
//!
//! let empty = LevelView { values: &[], masks: &[] };
//! let view = DagView { root: Child::Leaf(42), levels: [empty; DAG_DEPTH as usize] };
//! assert_eq!(view.uniform_at(ZOrder20x3::ZERO), Some((42, 20)));
//! ```
#![feature(portable_simd)]
#![forbid(unsafe_code)]

pub mod layout;
mod morton;
pub mod node;
mod raycast;
mod view;
mod visit;
pub mod wide;

pub use layout::{DAG_DEPTH, NODE_FANOUT, ROOT_LOD};
pub use morton::ZOrder20x3;
pub use node::{
    Child, EncodedChild, NodeIdx, NodeMask, NodeRef, NodeValues, Pointers, PoolEntry, slot_at,
};
pub use raycast::{
    AbortReason, Axis, BlockedReason, HitBehavior, InvalidInputReason, MissReason, Ray, RaySample,
    RaycastResult, SignedVoxelCoord, VoxelCoord, VoxelHit,
};
pub use view::{DagView, LevelView};
