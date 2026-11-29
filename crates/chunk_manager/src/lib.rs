//! 预算驱动的三维区块生命周期；不创建线程，不绑定建网或 GPU 后端。
//!
//! [`State<R>`] 是资源、当前覆盖 cut、异步请求和暂停位置的唯一所有者；
//! [`plan`] 推进所有可运行的协调，输出不持资源的 [`Build`] 与 [`Patch`]。
//! 没有第二份已加载或可见集合，也不要求 `R: Clone`。本 crate 无递归、引用计数或 `unsafe`。
//!
//! # 空间与优先级
//!
//! LOD0 边长由宿主决定；若为 64m，LOD1 为 128m，之后逐层翻倍。
//! [`Target`] 使用 LOD0 整数坐标，各层球心独立吸附到最近本级网格。
//! 目标以球和 AABB 相交决定完整父块细化，根球额外保留外围覆盖。
//! 原始观察位置到 AABB 的平方距离决定常规优先级，采用有界数量级桶，允许近似顺序。
//! 每八次出队轮询下一非空桶，避免持续近处工作永久饿死已发现的远处工作。
//!
//! # 异步与覆盖
//!
//! 宿主将请求交给自己的调度器，构建完成后把 owned 资源交回 [`State::complete`]。
//! 父叶始终保留，直到八个子资源完成并准备好最终渲染覆盖、GPU资源和接缝；
//! [`State::publish`] 才整体切换。合并按相反方向进行；编辑刷新也直到新资源发布才替换。
//! 未完成、失败、取消、GPU准备失败或容量压力都不提前撤掉旧覆盖。未知/未加载源不能
//! 伪装成真实空几何提交，只有确知真实为空的输入才允许空资源；源语义由宿主负责。
//! 管理器保证替换不产生父子重叠或半家族空洞，几何接缝由宿主
//! 根据 [`Change`] 准备，邻接 LOD 的平衡或具体 stitching 方法不在通用资源类型中假定。
//! 家族锁不锁相邻区块；宿主须按同一发布边界的最终邻接准备所有受影响接缝。
//! 延迟确认期间邻接变化时须重新准备，不能复用旧邻接的结果。只支持相邻一级的
//! stitching 还需要宿主适配层约束当前覆盖的 2:1 平衡。
//! 根退出需求域后可逐叶回收；新区域和瞬移需要加载，不能凭空保证立即覆盖。
//!
//! 编辑通过 [`State::invalidate`] 标记，规划按请求额度构建新资源。旧可见资源一直保留到
//! [`Change::Replace`] 发布；反复编辑会取消过期请求，晚到结果仍交回宿主。
//! split/merge锁定家族中任一父/子节点的编辑均使整项变化不可发布，拒绝后旧覆盖仍保留。
//! [`State::prepared_visible`] 和 [`State::prepared_face_neighbors`] 直接投影所有待确认变化，
//! 宿主无需另建资源所有者；提交前以 [`State::validate_patch`] 检查计划仍有效。
//! 面邻居游标逐节点枚举任意层差的叶与 AIR 缺口，覆盖变化时返回 [`NeighborStep::Changed`]。
//!
//! [`Bounds`] 使用 LOD0 整数半开单位；根分配和后续细分受其约束，完整八子家族保持不变，
//! 边界外的叶由宿主提供空资源。它不负责裁剪网格。半径和边界可通过 [`State::reconfigure`]
//! 在帧外修改。层数固定，各层根据新几何补足容量，保留已有句柄、资源和请求。
//!
//! 原子发布只改变之后使用的可见集合；已被旧提交引用的资源仍由状态持有，
//! 在最后一次使用的完成值到达后才可由 [`State::take_retired`] 取回。
//! 相机移动不会全局作废仍可使用的 ticket。未被接受的完成值通过 [`Rejected<R>`]
//! 原样返还，宿主负责其最终处理。状态和退役队列均有容量上限，需保留转换余量。
//! 不再需要的在途请求通过 [`Plan::cancellations`] 通知宿主；取消不了的外部任务
//! 仍可交回结果，状态会拒绝旧 ticket 并返还资源。
//!
//! # 复杂度与帧预算
//!
//! 设 `L` 为层数（最多 31），`r` 为各层半径，`C` 为所有层预留的节点槽数，`N` 为已占用槽数。
//! 初始化一次性分配 O(C) 空间，包括每层独立的节点槽与坐标索引。
//! [`Config::pool_limits`] 给出新配置的分层预留量，[`State::capacity`] 给出实际总槽数。
//!
//! | 操作 | 管理器工作量 |
//! |---|---|
//! | 已收敛、目标和配置不变的 [`plan`] | O(1)，零次节点访问 |
//! | 一次几何端点差分 | 单格移动 O(1) 选层，多格移动或配置变化用 O(L) 选层。每个变化球的扫描为 O(YZ + K)，YZ 为两端裁后的候选扫描行数，K 为对称差区块数。无裁剪时 YZ 为 O((r+2)²) |
//! | 单层完整矩形窗口平移 | O(1 + K)，只枚举两个窗口的对称差 |
//! | 冷启动或全局回退的候选发现 | 枚举裁后的最高层根包围盒，未裁剪时为 O((r+2)³)。回退另加 O(N) 检查现存节点 |
//! | [`State::invalidate`]、按句柄完成或取消一个请求 | O(1)，固定数量的节点和队列操作 |
//! | [`State::invalidate_region`] 标记采样影响盒 | O(L + min(G, N))。G 为影响盒投影到各层后的候选区块数之和 |
//! | 准备、校验、发布一个覆盖变化 | O(1)，每个家族最多九个节点。批量 [`State::prepare_publication`] 处理 B 项耗时 O(B) |
//! | 完整遍历 [`State::visible`] 或 [`State::prepared_visible`] | O(N)。按单个事务读取 [`State::patch_resources`] 最多九项 |
//!
//! 差分成本只包含候选发现。实际协调还取决于受影响家族、在途请求、等待发布的变化和退役进度。
//! [`Budget`] 限制输出，[`Stats::visits`] 记录本轮实际管理步骤；一个额度很小的调用仍可能推进完整个差分。
//! [`Stats::capacity_pressure`] 表示分层槽位或退役空间产生背压。宿主推进请求、发布与退役后，等待项可继续运行。
//! 规划阶段不会扩容；上表不计宿主建网、GPU 访问以及宿主传入的回调。
//!
//!
//! ```
//! use chunk_manager::{Budget, Config, Plan, State, Target, plan};
//!
//! let mut state = State::<String>::new(Config::new(3, 4)?);
//! let mut batch = Plan::with_capacity(8, 4);
//! let target = Target::new([0, 0, 0])?;
//! let stats = plan(&mut state, target,
//!     Budget { requests: 8, switches: 4 }, &mut batch)?;
//! for build in batch.requests() {
//!     // 示例同步完成；实际应用可将 ticket 和坐标交给外部异步调度器。
//!     state.complete(build.ticket, format!("{:?}", build.chunk)).unwrap();
//! }
//! for patch in batch.switches() {
//!     // 先准备接缝与绘制集合；publish 成功后一起启用。此处没有 GPU，完成值为 0。
//!     state.publish(patch.token, 0)?;
//! }
//! batch.clear();
//! assert!(stats.requests <= 8);
//! // 每次最多取回一个资源，宿主也应限制回收次数。
//! drop(state.take_retired(0));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]

mod bounds_diff;
mod changes;
mod geometry;
mod index;
mod neighbors;
mod planner;
mod queue;
mod state;

pub use changes::{PatchResources, VisibleChange};
pub use geometry::{
    Bounds, Chunk, Config, ConfigError, CursorStep, LevelDiffCursor, RootChange, RootCursor,
    RootDiffCursor, Target,
};
pub use neighbors::{Face, FaceNeighbor, FaceNeighbors, NeighborStep};
pub use planner::{Budget, Plan, PlanError, Stats, plan};
pub use state::{
    Build, Change, GrowthError, Handle, Patch, PatchPublication, PatchToken, Rejected, State,
    StateError, Ticket,
};
