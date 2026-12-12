//! 64 叉持久化体素 DAG。每轴 20 位的 [`ZOrder20x3`] 路径经过十层，每层取六个 Morton 位。
//! 每个叶保存完整的 `u32`。调用者用 [`DagOwners`] 创建实例，用 [`Dag::fork_root`] 保留快照。
//!
//! # 已验证的性质
//!
//! 下述保证适用于通过公开接口构造和编辑的健康 DAG。体素值定义为从根沿 Morton 路径逐层取子项，
//! 直到遇到叶。空间 LOD 为 `l` 的区域在每轴向下对齐到 `2^l`，覆盖对应的整个立方体。
//!
//! 1. **路径与节点表示**（`node`）。合法坐标与 60 位 Morton 码双向互逆。
//!    每个子槽的独立掩码位区分叶与指针，所有 `u32` 叶值都可往返编码。
//!    [`DagView::uniform_at`] 的循环等于该物理视图上的逐层查找语义，返回叶值和叶的空间 LOD。
//!    遇到越界指针、缺少对应掩码或穿过最细层的指针时返回 `None`。
//!    区域解码中，整节点和对齐八分体内的列、行、层经过轴置换后都能从子槽号还原。
//! 2. **规范化与共享**（`storage`、`canonical`）。只有 64 个同值叶才能折叠。已发布节点的
//!    子项保持不变，指针指向下一层的存活节点。同一层按完整 payload 和掩码唯一化，哈希碰撞仍须比较内容。
//!    在同一 DAG、同一有效高度，两个有效子项相等，当且仅当它们在该区域的所有体素值都相等。
//! 3. **引用守恒与回收**（`storage`、`rc`、`owner`）。在公开操作之间，每个节点的计数等于
//!    活根对它的引用数，加上所有存活物理父节点中指向它的槽数。同一父节点的重复边逐条计数。
//!    构建期间首次入池的节点另有一份临时持有，复用已有节点不会重复认领子边。最后一份持有释放后逐层回收，
//!    其它根仍引用的子图继续存活。回收使用预留栈，最多需要 `1 + 63 × 10 = 631` 项。
//! 4. **根与缓存身份**（`roots`、`owner`）。域内实例编号单调发行，耗尽时返回错误。
//!    复制 [`Root`] 只复制句柄，成功 fork 才增加一份独立持有。同域的外来根被拒绝。成功释放的根在槽复用后
//!    仍然失效。默认根不可释放，根代次饱和时拒绝释放并保留该根。[`NodeIdx`] 是可复用的位置，
//!    跨编辑缓存用层级、槽号和 [`NodeIdentity`] 联合标识内容，节点代次耗尽时拒绝发行。
//!    跨发行域的句柄隔离由 Rust 的不变生命周期保证，编译失败文档测试覆盖了这一边界。
//! 5. **批写与快照隔离**（`write`、`owner`）。点写、均匀填充、dense 写入和局部树导入成功后，目标根在
//!    覆盖区内等于输入，区外逐体素保持原值。重复点取最后一项，dense 值按区域内 Morton 顺序解释。
//!    其它保活快照保持原值。可恢复的输入或资源失败保留旧根，清理构造持有和孤立节点，容量和已消耗的代次允许增长。
//!    [`LocalBuilder::build`] 的输入校验失败保留旧结果，通过校验后构建失败则清空结果槽。
//! 6. **增量上传集合**（`diff`）。设 `R(r)` 是根可达的唯一物理地址 `(层级, 槽号)`。
//!    对同一 DAG 的两个保活根，[`NodeDiff::between`] 精确返回 `R(after) ∖ R(before)`，按地址排序且无重复。
//!    新根在不同空间位置复用的旧节点也会排除。失败清空输出，差分期间两个根的引用计数保持不变。
//!    叶根变化时差集可以为空，调用者应单独更新设备端根描述。
//!
//! # 验证入口与边界
//!
//! 括号内的名称对应 `verify/<名称>.rs`。用 `cargo test -p svdag --test formal -- --ignored`
//! 运行生产同源的完整证明和反例检查。设置 `VERUS` 或将固定版本的 `verus` 加入 PATH。
//! 标准库、SIMD、分配与 hashbrown 单次容器操作使用适配层声明的契约。上述结论针对正常返回，
//! 区域和切片的完整遍历及输出布局由逐体素对照测试覆盖。panic 展开恢复、CPU 射线算法及设备端
//! Slang 执行在这组证明范围之外。
//!
//! # 布局与代价
//!
//! 每层将 256 B 节点值和 8 B 指针掩码分开存储，可借用到 GPU 上传边界。点读最多访问十个节点。
//! 设物理槽总数为 S，旧根可达唯一节点数为 A，差集大小为 K。差分重置 O(S/64 + 10) 个位图字，
//! 最多检查 O(64(A + K)) 条边，排序花 O(K log K)。相等根或新叶根直接返回空集。
//! 池和差分缓冲分别由所属对象保留高水位容量。
//! 物理布局和独立的只读查询由 [`svdag_view`] 提供。

#![forbid(unsafe_code)]

mod diff;
mod domain;
mod error;
mod hashdag;
mod identity;
mod layers;
mod pool;
mod raycast;
mod rc;
mod read;
mod roots;
#[cfg(not(verus_only))]
mod table_ops;
mod write;

pub use diff::{NodeAddress, NodeDiff};
pub use domain::{Dag, DagOwners, DagPage, NodeIdentity, Root};
pub use hashdag::Error;
pub(crate) use hashdag::{HashDag, RootId};
pub use read::SubtreeState;
pub use svdag_view::{
    AbortReason, Axis, BlockedReason, Child, DagView, EncodedChild, HitBehavior,
    InvalidInputReason, LevelView, MissReason, NODE_FANOUT, NodeIdx, NodeMask, NodeRef, NodeValues,
    Pointers, PoolEntry, Ray, RaySample, RaycastResult, SignedVoxelCoord, VoxelCoord, VoxelHit,
    ZOrder20x3,
};
use svdag_view::{layout, node, wide};
pub use write::built::{BuiltRegion, LocalBuilder, LocalTree};
pub use write::dense_chunks::DenseRegion;
pub use write::fill_uniform::UniformFill;
pub use write::set_cells::SetCell;

#[cfg(verus_only)]
#[path = "../verify/proofs/balance.rs"]
pub(crate) mod balance;

#[cfg(verus_only)]
#[path = "../verify/proofs/canonical.rs"]
pub(crate) mod canonical;

#[cfg(verus_only)]
#[path = "../verify/proofs/commit_proof.rs"]
pub(crate) mod commit_proof;

#[cfg(verus_only)]
#[path = "../verify/proofs/state.rs"]
pub(crate) mod state;

#[cfg(test)]
mod test_util;
