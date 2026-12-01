//! 区块、异步请求、可见覆盖与延迟释放的唯一所有者。

#[path = "state_build.rs"]
mod build;
#[path = "state_publication.rs"]
mod publication;
pub use publication::PatchPublication;

use crate::{Bounds, Chunk, Config, Target, index::Index, planner::Schedule};
use std::num::NonZeroU64;

/// 带槽代号的区块句柄；槽复用不会使旧句柄重新有效。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Handle {
    pub(crate) index: usize,
    pub(crate) generation: NonZeroU64,
}

impl Handle {
    /// 返回所属状态内的槽索引，可用于长度为配置容量的临时位图。
    ///
    /// 槽可复用；跨批缓存须同时保存完整句柄并校验代号，或在每批清空位图。
    /// 索引不延长节点有效期，也不能在另一份状态中解释。
    pub const fn slot(self) -> usize {
        self.index
    }
}

/// 一次构建请求的代号；相机移动不使它失效。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Ticket {
    handle: Handle,
    generation: u64,
}

/// 交给宿主异步构建的请求，不持有资源。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Build {
    /// 完成或失败时交回的请求代号。
    pub ticket: Ticket,
    /// 要构建的区块。
    pub chunk: Chunk,
}

/// 待宿主准备接缝并确认发布的覆盖变化。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    /// 同一区块的编辑结果替换，不改变覆盖 cut。
    Replace(Chunk),
    /// 启用一个此前没有覆盖的根区块。
    Activate(Chunk),
    /// 移除一个叶区块；设置目标后仅允许移除需求根域之外的叶。
    Remove(Chunk),
    /// 用八个子区块替换父区块。
    Split {
        /// 当前可见的父区块。
        parent: Chunk,
        /// 按 xyz 三位索引排列的子区块。
        children: [Chunk; 8],
    },
    /// 用父区块替换八个子区块。
    Merge {
        /// 即将可见的父区块。
        parent: Chunk,
        /// 当前可见的八个子区块。
        children: [Chunk; 8],
    },
}

/// 待发布变化的代号；关联节点在确认前保持锁定。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PatchToken {
    handle: Handle,
    generation: u64,
}

/// 不持有资源的宿主准备请求。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Patch {
    /// 准备成功后传给 [`State::publish`] 的代号。
    pub token: PatchToken,
    /// 接缝与可见集合须共同应用的变化。
    pub change: Change,
}

/// 状态转换失败；容量失败不会部分修改资源或拓扑。
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum StateError {
    /// 节点槽已满。
    #[error("chunk capacity exhausted")]
    Capacity,
    /// 延迟释放队列没有可预留的位置。
    #[error("retirement queue full")]
    RetirementFull,
    /// 句柄已释放或其槽已复用。
    #[error("stale chunk handle")]
    StaleHandle,
    /// 请求已经完成、取消或被替代。
    #[error("stale build ticket")]
    StaleTicket,
    /// 待确认变化已取消或发布。
    #[error("stale coverage patch")]
    StalePatch,
    /// 节点正在等待宿主确认。
    #[error("chunk has a pending coverage patch")]
    PendingPatch,
    /// 当前资源或拓扑不允许此操作。
    #[error("invalid chunk state")]
    Transition,
    /// 父子坐标、LOD 或索引不合法。
    #[error("invalid chunk LOD")]
    Hierarchy,
    /// 单调代号已经用尽。
    #[error("generation counter exhausted")]
    GenerationExhausted,
}

/// 未被状态接受的完成结果；宿主仍拥有 `resource`。
#[derive(Debug, thiserror::Error)]
#[error("build result rejected: {error}")]
pub struct Rejected<R> {
    /// 拒绝原因。
    #[source]
    pub error: StateError,
    /// 原样返还的资源，不会被状态隐式销毁。
    pub resource: R,
}

pub(crate) use crate::planner_policy::Topology;
use crate::planner_policy::{Phase, child_ready};

pub(crate) enum ResourcePhase<R> {
    Empty,
    Requested(Ticket),
    Ready(R),
    Visible(R),
    Refreshing { current: R, ticket: Ticket },
    Replacement { current: R, next: R },
}

impl<R> ResourcePhase<R> {
    pub(crate) fn phase(&self) -> Phase {
        match self {
            ResourcePhase::Empty => Phase::Empty,
            ResourcePhase::Requested(_) => Phase::Requested,
            ResourcePhase::Ready(_) => Phase::Ready,
            ResourcePhase::Visible(_) => Phase::Visible,
            ResourcePhase::Refreshing { .. } => Phase::Refreshing,
            ResourcePhase::Replacement { .. } => Phase::Replacement,
        }
    }
}

pub(crate) struct Node<R> {
    pub(crate) chunk: Chunk,
    pub(crate) parent: Option<Handle>,
    pub(crate) children: [Option<Handle>; 8],
    pub(crate) topology: Topology,
    pub(crate) phase: ResourcePhase<R>,
    pub(crate) pending: Option<PatchToken>,
    pub(crate) invalidated: bool,
    patch: Option<Kind>,
    patch_planned: bool,
    patch_invalidated: bool,
    pub(crate) presentation_index: Option<usize>,
    publication_checked: bool,
}

impl<R> Node<R> {
    pub(crate) fn ready_for_exchange(&self, split: bool, allow_dirty_outgoing: bool) -> bool {
        child_ready(
            self.topology,
            self.phase.phase(),
            self.invalidated,
            self.presentation_index.is_none(),
            split,
            allow_dirty_outgoing,
        )
    }
}

struct Slot<R> {
    generation: u64,
    occupied_index: usize,
    node: Option<Node<R>>,
}

// 每级独立保留槽位与坐标索引。全局槽号不随扩容移动，队列与宿主句柄可直接寻址。
struct LevelPool {
    free: Vec<usize>,
    index: Index,
}

impl LevelPool {
    fn capacity(&self) -> usize {
        self.free.len() + self.index.len()
    }
}

/// 帧外扩容失败；失败保留资源、身份、队列和逻辑容量，已成功预留的内存可保留。
#[derive(Debug, thiserror::Error)]
pub enum GrowthError {
    /// 请求容量不合法。
    #[error("invalid capacity: {0}")]
    Config(#[from] crate::ConfigError),
    /// 分配失败；保留分配器提供的底层来源。
    #[error("capacity allocation failed: {0}")]
    Allocation(#[from] std::collections::TryReserveError),
}

#[derive(Clone, Copy)]
enum Kind {
    Replace,
    Activate,
    Remove,
    Split,
    Merge,
}

impl Kind {
    const fn retired(self) -> usize {
        match self {
            Self::Activate => 0,
            Self::Remove | Self::Split | Self::Replace => 1,
            Self::Merge => 8,
        }
    }
}

#[derive(Clone, Copy)]
struct Pending {
    token: PatchToken,
    kind: Kind,
    children: [Option<Handle>; 8],
}

struct Retired<R> {
    resource: R,
    after: u64,
}

/// 按 LOD 独立预留的区块状态与资源唯一所有者，调整几何配置时可在帧外增长。
///
/// 构造时预留全部槽和队列。资源不要求 `Clone`；取消过期请求、发布覆盖和
/// 延迟释放都通过显式转换完成。节点释放只处理一个无子节点的离散节点。
/// 析构直接销毁剩余资源，不等待外部任务或 GPU；宿主销毁状态前须结束这些访问。
pub struct State<R> {
    config: Config,
    slots: Vec<Slot<R>>,
    occupied: Vec<Handle>,
    pools: Vec<LevelPool>,
    pub(crate) free_lods: u32,
    generation: u64,
    retired: Vec<Option<Retired<R>>>,
    retired_head: usize,
    retired_len: usize,
    retired_reserved: usize,
    pub(crate) presented_leaves: Vec<Handle>,
    pending_requests: usize,
    pending_patches: usize,
    pub(crate) coverage_version: u64,
    pub(crate) prepared_version: u64,
    pub(crate) target: Option<Target>,
    pub(crate) schedule: Schedule,
}

impl<R> State<R> {
    /// 按几何配置预分配各级节点、调度和退役缓冲。容量无法分配时 panic。
    /// 可用 [`Self::try_new`] 处理超大配置及分配失败。
    pub fn new(config: Config) -> Self {
        Self::try_new(config).expect("chunk state allocation failed")
    }

    /// 计算每层容量并预分配全部槽，时间和空间均为 O(C)，C 是合计槽数。
    /// 空间调度索引随就绪页按需分配。池满时等待旧任务释放对应层的槽。
    pub fn try_new(config: Config) -> Result<Self, GrowthError> {
        let limits = config.pool_limits()?;
        Self::with_pool_limits(config, &limits[..usize::from(config.lod_count())])
    }

    fn with_pool_limits(config: Config, limits: &[usize]) -> Result<Self, GrowthError> {
        let pools = limits
            .iter()
            .map(|_| LevelPool {
                free: Vec::new(),
                index: Index::with_capacity(0),
            })
            .collect();
        let mut state = Self {
            config,
            slots: Vec::new(),
            occupied: Vec::new(),
            pools,
            free_lods: 0,
            generation: 0,
            retired: Vec::new(),
            retired_head: 0,
            retired_len: 0,
            retired_reserved: 0,
            presented_leaves: Vec::new(),
            pending_requests: 0,
            pending_patches: 0,
            coverage_version: 0,
            prepared_version: 0,
            target: None,
            schedule: Schedule::new(0),
        };
        state.grow_pools(limits)?;
        Ok(state)
    }

    /// 当前几何配置，O(1)。
    pub const fn config(&self) -> &Config {
        &self.config
    }

    /// 当前各级合计的槽数，O(1)。宿主可用它预留按 [`Handle::slot`] 索引的缓冲。
    pub const fn capacity(&self) -> usize {
        self.slots.len()
    }

    fn grow_pools(&mut self, limits: &[usize]) -> Result<(), GrowthError> {
        debug_assert_eq!(limits.len(), self.pools.len());
        let capacity = self
            .pools
            .iter()
            .zip(limits)
            .try_fold(0usize, |total, (pool, limit)| {
                total
                    .checked_add(pool.capacity().max(*limit))
                    .ok_or(crate::ConfigError::Capacity)
            })?;
        if capacity == self.capacity() {
            return Ok(());
        }
        // 所有预留先于逻辑变更，失败时既有句柄、退役顺序和队列可继续使用。
        self.slots.try_reserve_exact(capacity - self.slots.len())?;
        self.occupied
            .try_reserve_exact(capacity - self.occupied.len())?;
        self.retired
            .try_reserve_exact(capacity - self.retired.len())?;
        self.presented_leaves
            .try_reserve_exact(capacity - self.presented_leaves.len())?;
        self.schedule.reserve_capacity(capacity)?;
        for (pool, &limit) in self.pools.iter_mut().zip(limits) {
            if limit > pool.capacity() {
                pool.free.try_reserve_exact(limit - pool.free.len())?;
                pool.index.reserve_capacity(limit)?;
            }
        }
        for (lod, (pool, &limit)) in self.pools.iter_mut().zip(limits).enumerate() {
            if limit > pool.capacity() {
                let start = self.slots.len();
                let end = start + (limit - pool.capacity());
                self.slots.resize_with(end, || Slot {
                    generation: 0,
                    occupied_index: 0,
                    node: None,
                });
                pool.free.extend((start..end).rev());
                pool.index.grow_capacity(limit);
                self.free_lods |= 1 << lod;
            }
        }
        self.retired.rotate_left(self.retired_head);
        self.retired_head = 0;
        self.retired.resize_with(capacity, || None);
        self.schedule.grow_capacity(capacity);
        Ok(())
    }

    /// 帧外调整半径或有限边界。层数固定，既有资源、句柄和在途任务保留。
    /// 配置相同耗时 O(1)，几何改变且容量足够时 O(L)。需要更多空间时一次性补足对应层，
    /// 最坏 O(C)，C 为增长后的总槽数；失败时仍可用旧配置继续规划。
    pub fn reconfigure(&mut self, config: Config) -> Result<(), GrowthError> {
        if config.lod_count() != self.config.lod_count() {
            return Err(crate::ConfigError::Storage.into());
        }
        if config != self.config {
            let limits = config.pool_limits()?;
            self.grow_pools(&limits[..self.pools.len()])?;
            self.schedule.reconfigure(self.config);
            self.config = config;
        }
        Ok(())
    }

    /// 在帧外更新有效半径，代价和错误同 [`Self::reconfigure`]。
    pub fn set_radius(&mut self, radius: u32) -> Result<(), GrowthError> {
        self.reconfigure(self.config.with_radius(radius)?)
    }

    /// 逐槽查看已保留节点，不扫描其他槽；空槽返回 `None`。
    pub fn handle_at(&self, index: usize) -> Option<Handle> {
        self.visit_handle(index)
    }

    /// 标记指定句柄的编辑失效，直接登记刷新时花 O(log(2+M)) 页查询（M 为就绪页数）；刷新请求与替换由后续规划预算控制。
    ///
    /// 在途旧结果不会覆盖较新的编辑；已准备家族的任一父/子节点失效，整项变化都须
    /// 撤销后重新准备，旧可见覆盖不变。同一事务的后续编辑合并到首次失效。
    /// 宿主须对编辑影响的各LOD节点分别标记。
    /// 本方法不推断资源内部的源版本或传播到尚未被标记的其他节点。
    pub fn invalidate(&mut self, handle: Handle) -> Result<(), StateError> {
        let node = self.node(handle).ok_or(StateError::StaleHandle)?;
        if let Some(token) = node.pending {
            let was_dirty = node.invalidated;
            if !self
                .node(token.handle)
                .expect("已锁定节点")
                .patch_invalidated
            {
                self.prepared_version = self.next_generation()?;
                self.node_mut(token.handle)?.patch_invalidated = true;
            }
            if !was_dirty {
                self.node_mut(handle)?.invalidated = true;
            }
            // 锁定期间无法推进节点；发布或撤销将唤醒家族。
            return Ok(());
        }
        if node.invalidated {
            return Ok(());
        }
        let stable = self.target.is_some_and(|target| {
            matches!(node.phase, ResourcePhase::Visible(_))
                && node.children.iter().all(Option::is_none)
                && !self.outside_target_root(node.chunk)
                && !self.config.should_split(node.chunk, target)
                && node.parent.is_none_or(|p| {
                    self.node(p).is_some_and(|n| {
                        n.topology == Topology::Branch
                            && n.pending.is_none()
                            && self.config.should_split(n.chunk, target)
                    })
                })
        });
        let chunk = node.chunk;
        self.node_mut(handle)?.invalidated = true;
        if stable {
            self.schedule
                .frontier
                .insert(handle, chunk, crate::frontier::Job::Refresh);
        } else {
            self.wake(handle);
        }
        Ok(())
    }

    /// 标记与 LOD0 半开影响盒相交的所有已占用区块，包括在途和未发布资源。
    ///
    /// 宿主应先按采样依赖扩张此盒。返回命中的区块数，已失效的命中项也计入。
    /// 重复标记同一批节点会合并尚未处理的失效，并使已准备家族遵循
    /// [`Self::invalidate`] 的事务规则。
    /// 小盒按层查索引，大盒扫描一次已占用节点。在固定键宽下耗时 O(L + min(G, N))，
    /// L 是层数，G 是各层候选数之和，N 是占用节点数。另计各命中节点的标记成本。
    ///
    /// # 错误
    ///
    /// 若标记待确认家族时耗尽代号，返回 [`StateError::GenerationExhausted`]。
    /// 已标记的节点保留失效状态；遇到错误的节点及后续节点未执行本次标记。
    pub fn invalidate_region(&mut self, bounds: Bounds) -> Result<usize, StateError> {
        let lods = 0..self.config.lod_count();
        let occupied = self.occupied.len();
        let mut candidates = 0_u128;
        let mut matched = 0;

        for lod in lods.clone() {
            let (low, high) = region_chunks(bounds, lod);
            let count = (0..3).fold(1_u128, |count, axis| {
                count.saturating_mul(u128::from(high[axis].abs_diff(low[axis])) + 1)
            });
            candidates = candidates.saturating_add(count);
            if candidates >= occupied as u128 {
                for index in 0..occupied {
                    let handle = self.occupied[index];
                    if bounds.intersects(self.chunk(handle).expect("占用表中的句柄有效")) {
                        self.invalidate(handle)?;
                        matched += 1;
                    }
                }
                return Ok(matched);
            }
        }

        for lod in lods {
            let (low, high) = region_chunks(bounds, lod);
            for z in low[2]..=high[2] {
                for y in low[1]..=high[1] {
                    for x in low[0]..=high[0] {
                        if let Some(handle) = self.find(Chunk::new([x, y, z], lod)) {
                            self.invalidate(handle)?;
                            matched += 1;
                        }
                    }
                }
            }
        }
        Ok(matched)
    }

    /// O(L) 汇总状态本身及全部预留缓冲的字节数，包含节点、索引、调度和退役容量。
    ///
    /// 按实际保留容量和 `R` 的内联大小计算；不包含分配器开销、`R` 自己的间接分配、
    /// 宿主在途构建或 [`crate::Plan`] 缓冲。计入当前空间索引的有效页与缓存，目录分配器开销除外。
    pub fn reserved_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.slots.capacity() * std::mem::size_of::<Slot<R>>()
            + self.pools.capacity() * std::mem::size_of::<LevelPool>()
            + self.occupied.capacity() * std::mem::size_of::<Handle>()
            + self.presented_leaves.capacity() * size_of::<Handle>()
            + self.retired.capacity() * std::mem::size_of::<Option<Retired<R>>>()
            + self
                .pools
                .iter()
                .map(|pool| pool.index.reserved_bytes() + pool.free.capacity() * size_of::<usize>())
                .sum::<usize>()
            + self.schedule.reserved_bytes()
    }

    /// 返回已占用的节点槽数，包含预取与等待释放的节点。
    pub const fn len(&self) -> usize {
        self.occupied.len()
    }

    /// 是否没有占用的节点槽。
    pub const fn is_empty(&self) -> bool {
        self.occupied.is_empty()
    }

    /// 在指定层的 Patricia 索引中查找句柄，时间为 O(h)，h 是该键的路径深度，上限 256；不分配。
    pub fn find(&self, chunk: Chunk) -> Option<Handle> {
        self.pools
            .get(usize::from(chunk.lod))?
            .index
            .get(&chunk)
            .copied()
    }

    /// 借用全部已占用节点的身份，成本为 `O(len)`，不扫描空槽、不持有资源镜像。
    pub fn occupied(&self) -> impl ExactSizeIterator<Item = (Handle, Chunk)> + '_ {
        self.occupied
            .iter()
            .map(|&handle| (handle, self.node(handle).expect("占用表句柄有效").chunk))
    }

    pub(crate) fn occupied_handle(&self, index: usize) -> Option<Handle> {
        self.occupied.get(index).copied()
    }

    pub(crate) fn root_arena_len(&self) -> usize {
        self.pools[usize::from(self.config.max_lod())]
            .index
            .arena_len()
    }

    pub(crate) fn root_arena_handle(&self, slot: usize) -> Option<Handle> {
        self.pools[usize::from(self.config.max_lod())]
            .index
            .leaf_handle(slot)
    }

    /// O(1) 返回各级空闲槽数之和。每个槽只可分配给所属 LOD。
    pub const fn available_nodes(&self) -> usize {
        self.slots.len() - self.occupied.len()
    }

    pub(crate) fn available_retirements(&self) -> usize {
        self.retired.len() - self.retired_len - self.retired_reserved
    }

    /// 已发布覆盖的单调版本；仅成功发布时改变。
    pub const fn coverage_version(&self) -> u64 {
        self.coverage_version
    }

    /// 待发布投影的单调版本；准备、撤销、锁定家族失效或发布时改变。
    pub const fn prepared_version(&self) -> u64 {
        self.prepared_version
    }

    /// 返回句柄对应的区块；过期句柄返回 `None`。
    pub fn chunk(&self, handle: Handle) -> Option<Chunk> {
        self.node(handle).map(|node| node.chunk)
    }

    /// 借用已完成或可见的资源，所有权仍属于状态。
    pub fn resource(&self, handle: Handle) -> Option<&R> {
        match &self.node(handle)?.phase {
            ResourcePhase::Ready(resource) | ResourcePhase::Visible(resource) => Some(resource),
            ResourcePhase::Refreshing { current, .. }
            | ResourcePhase::Replacement { current, .. } => Some(current),
            ResourcePhase::Empty | ResourcePhase::Requested(_) => None,
        }
    }

    /// 独占借用当前资源以更新宿主元数据。与 resource 选择同一版本；
    /// 已发布的几何、设备地址及覆盖须保持有效，换代应走构建与发布协议。
    pub fn resource_mut(&mut self, handle: Handle) -> Option<&mut R> {
        match &mut self.node_mut(handle).ok()?.phase {
            ResourcePhase::Ready(resource) | ResourcePhase::Visible(resource) => Some(resource),
            ResourcePhase::Refreshing { current, .. }
            | ResourcePhase::Replacement { current, .. } => Some(current),
            ResourcePhase::Empty | ResourcePhase::Requested(_) => None,
        }
    }

    /// 借用待发布的编辑结果；旧资源仍由 [`Self::resource`] 和 [`Self::visible`] 返回。
    pub fn replacement(&self, handle: Handle) -> Option<&R> {
        match &self.node(handle)?.phase {
            ResourcePhase::Replacement { next, .. } => Some(next),
            _ => None,
        }
    }

    /// 取回尚未发布的候选所有权，供宿主复用其中未受编辑影响的部分。
    ///
    /// `Ready` 恢复为空；编辑候选只取走 `next`，旧 `current` 继续可见并标记待刷新。
    /// 返回资源不进入退役队列，也不被复制或销毁。宿主调用前须结束对此未发布资源的
    /// 接缝/GPU准备访问；取回后负责重用或释放，并可为同句柄发起新请求。
    /// 无候选时返回 `None`，不取消在途 ticket；锁定家族返回 [`StateError::PendingPatch`]，
    /// 过期句柄返回 [`StateError::StaleHandle`]，失败保持资源与覆盖不变。
    pub fn take_unpublished(&mut self, handle: Handle) -> Result<Option<R>, StateError> {
        let node = self.node_mut(handle)?;
        if node.pending.is_some() {
            return Err(StateError::PendingPatch);
        }
        if !matches!(
            node.phase,
            ResourcePhase::Ready(_) | ResourcePhase::Replacement { .. }
        ) {
            return Ok(None);
        }
        let resource = match std::mem::replace(&mut node.phase, ResourcePhase::Empty) {
            ResourcePhase::Ready(resource) => resource,
            ResourcePhase::Replacement { current, next } => {
                node.phase = ResourcePhase::Visible(current);
                node.invalidated = true;
                next
            }
            _ => unreachable!("已验证未发布候选"),
        };
        self.wake(handle);
        Ok(Some(resource))
    }

    /// 借用全部待确认变化发布后的资源；编辑替换返回新资源。
    pub fn prepared_resource(&self, handle: Handle) -> Option<&R> {
        let node = self.node(handle)?;
        if matches!(node.patch, Some(Kind::Replace)) {
            self.replacement(handle)
        } else {
            self.resource(handle)
        }
    }

    /// 节点在全部待确认变化共同发布后的视图中是否为叶。
    pub fn is_prepared_visible(&self, handle: Handle) -> bool {
        self.view_topology(handle, true) == Some(Topology::Leaf)
    }

    pub(crate) fn view_topology(&self, handle: Handle, prepared: bool) -> Option<Topology> {
        let node = self.node(handle)?;
        if !prepared {
            return Some(node.topology);
        }
        let Some(token) = node.pending else {
            return Some(node.topology);
        };
        let owner = self.node(token.handle)?;
        let Some(kind) = owner.patch else {
            return Some(node.topology);
        };
        Some(if token.handle == handle {
            match kind {
                Kind::Activate | Kind::Merge | Kind::Replace => Topology::Leaf,
                Kind::Remove => Topology::Detached,
                Kind::Split => Topology::Branch,
            }
        } else {
            match kind {
                Kind::Split => Topology::Leaf,
                Kind::Merge => Topology::Detached,
                _ => node.topology,
            }
        })
    }

    /// 全部待确认变化共同发布后的候选叶资源；完整遍历为 `O(len)`。
    ///
    /// 这是准备投影，不代表源/GPU已就绪或可提前撤旧覆盖；使用前须通过
    /// [`Self::validate_patch`] 检查全部待提交变化，最后由 [`Self::publish`] 交换当前视图。
    pub fn prepared_visible(&self) -> impl Iterator<Item = (Handle, Chunk, &R)> {
        self.occupied.iter().filter_map(|&handle| {
            let node = self.node(handle)?;
            if !self.is_prepared_visible(handle) {
                return None;
            }
            Some((handle, node.chunk, self.prepared_resource(handle)?))
        })
    }

    /// 该节点当前是否属于可见覆盖 cut。
    pub fn is_visible(&self, handle: Handle) -> bool {
        self.node(handle)
            .is_some_and(|node| node.topology == Topology::Leaf)
    }

    /// 尚未交回宿主销毁的资源数，不包含已预留的提交容量。
    pub const fn retired_len(&self) -> usize {
        self.retired_len
    }

    /// 尚未完成或取消的构建请求数；常数时间读取。
    pub const fn pending_requests(&self) -> usize {
        self.pending_requests
    }

    /// 已准备但尚未发布或撤销的覆盖变化数；常数时间读取。
    pub const fn pending_patches(&self) -> usize {
        self.pending_patches
    }

    /// 借用当前可见资源，依次扫描已占用节点。
    ///
    /// 完整遍历成本为 `O(len)`；增量消费者优先使用 [`Self::patch_resources`]。
    pub fn visible(&self) -> impl Iterator<Item = (Handle, Chunk, &R)> {
        self.occupied.iter().filter_map(|&handle| {
            let node = self.node(handle)?;
            let resource = match &node.phase {
                ResourcePhase::Visible(resource) => resource,
                ResourcePhase::Refreshing { current, .. }
                | ResourcePhase::Replacement { current, .. } => current,
                _ => return None,
            };
            Some((handle, node.chunk, resource))
        })
    }

    pub(crate) fn node(&self, handle: Handle) -> Option<&Node<R>> {
        let slot = self.slots.get(handle.index)?;
        (slot.generation == handle.generation.get())
            .then_some(slot.node.as_ref())
            .flatten()
    }

    pub(crate) fn visit_handle(&self, index: usize) -> Option<Handle> {
        let slot = self.slots.get(index)?;
        slot.node.as_ref()?;
        Some(Handle {
            index,
            generation: NonZeroU64::new(slot.generation).expect("occupied slot has a generation"),
        })
    }

    pub(crate) fn node_mut(&mut self, handle: Handle) -> Result<&mut Node<R>, StateError> {
        let slot = self
            .slots
            .get_mut(handle.index)
            .ok_or(StateError::StaleHandle)?;
        if slot.generation != handle.generation.get() {
            return Err(StateError::StaleHandle);
        }
        slot.node.as_mut().ok_or(StateError::StaleHandle)
    }

    fn next_generation(&mut self) -> Result<u64, StateError> {
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(StateError::GenerationExhausted)?;
        Ok(self.generation)
    }

    /// 宿主呈现当前覆盖后调用，开放这些新叶的后继 LOD 交换。
    /// 同一呈现边界间可以重复规划和提交互不重叠的家族。代价与新呈现叶数成正比。
    pub fn presented(&mut self) {
        while let Some(h) = self.presented_leaves.pop() {
            if let Ok(n) = self.node_mut(h) {
                n.presentation_index = None;
                let children = n.children;
                self.wake(h);
                for child in children.into_iter().flatten() {
                    self.wake_one(child);
                }
            }
        }
    }

    fn wake(&mut self, handle: Handle) {
        let parent = self.node(handle).and_then(|node| node.parent);
        for current in [Some(handle), parent].into_iter().flatten() {
            self.wake_one(current);
        }
    }

    pub(crate) fn wake_one(&mut self, handle: Handle) {
        if self.node(handle).is_some() {
            self.schedule.wake(handle, 0);
        }
    }

    fn reserve(&mut self, chunk: Chunk, parent: Option<Handle>) -> Result<Handle, StateError> {
        if let Some(handle) = self.find(chunk) {
            return if self.node(handle).is_some_and(|node| node.parent == parent) {
                Ok(handle)
            } else {
                Err(StateError::Hierarchy)
            };
        }
        let lod = usize::from(chunk.lod);
        let index = *self.pools[lod].free.last().ok_or(StateError::Capacity)?;
        let generation = self.next_generation()?;
        let pool = &mut self.pools[lod];
        pool.free.pop();
        if pool.free.is_empty() {
            self.free_lods &= !(1 << lod);
        }
        let handle = Handle {
            index,
            generation: NonZeroU64::new(generation).expect("new generation is positive"),
        };
        self.slots[index] = Slot {
            generation,
            occupied_index: self.occupied.len(),
            node: Some(Node {
                chunk,
                parent,
                children: [None; 8],
                topology: Topology::Detached,
                phase: ResourcePhase::Empty,
                pending: None,
                invalidated: false,
                patch: None,
                patch_planned: false,
                patch_invalidated: false,
                presentation_index: None,
                publication_checked: false,
            }),
        };
        self.occupied.push(handle);
        pool.index.insert(chunk, handle);
        self.wake_one(handle);
        Ok(handle)
    }

    pub(crate) fn reserve_root(&mut self, chunk: Chunk) -> Result<Handle, StateError> {
        if chunk.lod != self.config.max_lod() {
            return Err(StateError::Hierarchy);
        }
        self.reserve(chunk, None)
    }

    pub(crate) fn reserve_child(
        &mut self,
        parent: Handle,
        octant: usize,
    ) -> Result<Handle, StateError> {
        let node = self.node(parent).ok_or(StateError::StaleHandle)?;
        if node.pending.is_some() {
            return Err(StateError::PendingPatch);
        }
        if node.chunk.lod == 0 || octant >= 8 {
            return Err(StateError::Hierarchy);
        }
        if let Some(handle) = node.children[octant] {
            return Ok(handle);
        }
        let mut coord = node.chunk.coord;
        for (axis, value) in coord.iter_mut().enumerate() {
            *value = value
                .checked_mul(2)
                .and_then(|value| value.checked_add(((octant >> axis) & 1) as i64))
                .ok_or(StateError::Hierarchy)?;
        }
        let chunk = Chunk {
            coord,
            lod: node.chunk.lod - 1,
        };
        let handle = self.reserve(chunk, Some(parent))?;
        self.node_mut(parent)?.children[octant] = Some(handle);
        self.wake_one(parent);
        Ok(handle)
    }

    fn push_retired(&mut self, resource: R, after: u64) {
        let tail =
            crate::retirement::ring_index(self.retired_head, self.retired_len, self.retired.len());
        debug_assert!(self.retired[tail].is_none());
        self.retired[tail] = Some(Retired { resource, after });
        self.retired_len += 1;
    }

    pub(crate) fn retire_ready(&mut self, handle: Handle, outside: bool) -> Result<(), StateError> {
        let node = self.node(handle).ok_or(StateError::StaleHandle)?;
        if node.pending.is_some() {
            return Err(StateError::PendingPatch);
        }
        if !matches!(node.phase, ResourcePhase::Ready(_)) {
            return Err(StateError::Transition);
        }
        if self.retired_len + self.retired_reserved == self.retired.len() {
            return Err(StateError::RetirementFull);
        }
        let node = self.node_mut(handle)?;
        let ResourcePhase::Ready(resource) =
            std::mem::replace(&mut node.phase, ResourcePhase::Empty)
        else {
            unreachable!("已验证资源状态")
        };
        self.push_retired(resource, 0);
        self.wake_cleanup(handle, outside);
        Ok(())
    }

    pub(crate) fn discard_replacement(
        &mut self,
        handle: Handle,
        outside: bool,
    ) -> Result<(), StateError> {
        let node = self.node(handle).ok_or(StateError::StaleHandle)?;
        if node.pending.is_some() {
            return Err(StateError::PendingPatch);
        }
        if !matches!(node.phase, ResourcePhase::Replacement { .. }) {
            return Err(StateError::Transition);
        }
        if self.retired_len + self.retired_reserved == self.retired.len() {
            return Err(StateError::RetirementFull);
        }
        let node = self.node_mut(handle)?;
        let ResourcePhase::Replacement { current, next } =
            std::mem::replace(&mut node.phase, ResourcePhase::Empty)
        else {
            unreachable!("已验证替换资源")
        };
        node.phase = ResourcePhase::Visible(current);
        self.push_retired(next, 0);
        self.wake_cleanup(handle, outside);
        Ok(())
    }

    fn wake_cleanup(&mut self, handle: Handle, outside: bool) {
        if outside {
            self.wake_one(handle);
        } else {
            self.wake(handle);
        }
    }

    pub(crate) fn remove_empty(&mut self, handle: Handle) -> Result<(), StateError> {
        self.remove_empty_impl(handle, false)
    }

    pub(crate) fn remove_outside_empty(&mut self, handle: Handle) -> Result<(), StateError> {
        self.remove_empty_impl(handle, true)
    }

    fn remove_empty_impl(&mut self, handle: Handle, outside: bool) -> Result<(), StateError> {
        let node = self.node(handle).ok_or(StateError::StaleHandle)?;
        if node.pending.is_some() {
            return Err(StateError::PendingPatch);
        }
        let can_remove = if outside {
            self.outside_target_root(node.chunk) && node.topology != Topology::Leaf
        } else {
            node.topology == Topology::Detached
        };
        if !can_remove
            || !matches!(node.phase, ResourcePhase::Empty)
            || node.children.iter().any(Option::is_some)
        {
            return Err(StateError::Transition);
        }
        let parent = node.parent;
        let chunk = node.chunk;
        if let Some(parent) = parent {
            let node = self.node_mut(parent)?;
            if node.pending.is_some() {
                return Err(StateError::PendingPatch);
            }
            let child = node
                .children
                .iter_mut()
                .find(|child| **child == Some(handle))
                .ok_or(StateError::Hierarchy)?;
            *child = None;
        }
        self.pools[usize::from(chunk.lod)].index.remove(&chunk);
        let position = self.slots[handle.index].occupied_index;
        let wake_moved = self
            .schedule
            .scan_would_skip_swap(position, self.occupied.len());
        self.occupied.swap_remove(position);
        if let Some(&moved) = self.occupied.get(position) {
            self.slots[moved.index].occupied_index = position;
            if wake_moved {
                self.wake_one(moved);
            }
        }
        self.schedule.removed_occupied(self.occupied.len());
        self.schedule.discard(handle);
        if let Some(index) = self.node(handle).unwrap().presentation_index {
            self.presented_leaves.swap_remove(index);
            if let Some(&moved) = self.presented_leaves.get(index) {
                self.node_mut(moved)?.presentation_index = Some(index);
            }
        }
        self.slots[handle.index].node = None;
        self.pools[usize::from(chunk.lod)].free.push(handle.index);
        self.free_lods |= 1 << chunk.lod;
        if let Some(parent) = parent.filter(|&parent| {
            !outside
                || self
                    .node(parent)
                    .is_some_and(|node| node.children.iter().all(Option::is_none))
        }) {
            self.wake_one(parent);
        }
        Ok(())
    }

    /// 按释放队列顺序交回至多一个已完成使用的资源。
    ///
    /// 单次只检查队首。`completed` 及之前的提交须已全部结束；宿主负责销毁
    /// 返回的资源。队首未就绪时返回 `None`，不会扫描后续项目。
    pub fn take_retired(&mut self, completed: u64) -> Option<R> {
        let retired = self.retired[self.retired_head].as_ref()?;
        if retired.after > completed {
            return None;
        }
        let retired = self.retired[self.retired_head].take().expect("已检查队首");
        self.retired_head = crate::retirement::ring_index(self.retired_head, 1, self.retired.len());
        self.retired_len -= 1;
        Some(retired.resource)
    }
}

fn region_chunks(bounds: Bounds, lod: u8) -> ([i64; 3], [i64; 3]) {
    // 整数右移向负无穷取整，最大端点先减一得到最后包含的 LOD0 单元。
    (
        bounds.minimum().map(|edge| edge >> lod),
        bounds.maximum().map(|edge| (edge - 1) >> lod),
    )
}

#[cfg(test)]
mod coverage_tests {
    //! 真实State的覆盖交换与完成值退役；不复制其转换算法。
    use super::*;
    use crate::{Bounds, Budget, Plan, plan};

    fn ready(state: &mut State<u32>, handle: Handle, id: u32) {
        let build = state.request(handle).unwrap();
        state.complete(build.ticket, id).unwrap();
    }
    fn family(capacity: usize) -> (State<u32>, Handle, [Handle; 8]) {
        let config = Config::new(2, 4)
            .unwrap()
            .with_bounds(Some(Bounds::new([0; 3], [2; 3]).unwrap()));
        let mut state = State::with_pool_limits(config, &[capacity - 1, 1]).unwrap();
        let parent = state.reserve_root(Chunk::new([0; 3], 1)).unwrap();
        ready(&mut state, parent, 100);
        let patch = state.prepare_activate(parent).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        let children = std::array::from_fn(|octant| state.reserve_child(parent, octant).unwrap());
        (state, parent, children)
    }
    #[test]
    fn all_async_child_snapshots_reach_split_with_only_missing_requests() {
        let target = Target::new([0; 3]).unwrap();
        let budget = Budget { requests: 8 };
        // 每个子资源独立取未请求、在途、就绪，共 3^8 个真实状态。
        for snapshot in 0u32..3u32.pow(8) {
            let (mut state, parent, children) = family(16);
            let mut digits = snapshot;
            let mut tickets = Vec::new();
            let mut missing = 0;
            for child in children {
                match digits % 3 {
                    0 => missing += 1,
                    1 => tickets.push(state.request(child).unwrap().ticket),
                    _ => ready(&mut state, child, 3),
                }
                digits /= 3;
            }
            state.invalidate(parent).unwrap();
            let mut batch = Plan::with_capacity(8, 1);
            plan(&mut state, target, budget, &mut batch).unwrap();
            assert_eq!(batch.builds.requests().len(), missing);
            assert!(
                batch
                    .builds
                    .requests()
                    .iter()
                    .all(|b| children.contains(&b.ticket.handle))
            );
            assert!(batch.coverage.cancellations().is_empty());
            tickets.extend(batch.builds.requests().iter().map(|b| b.ticket));
            if !tickets.is_empty() {
                assert!(batch.coverage.patches().is_empty());
                batch.clear();
                plan(&mut state, target, budget, &mut batch).unwrap();
                assert!(batch.is_empty());
                for t in tickets {
                    state.complete(t, 3).unwrap();
                }
                plan(&mut state, target, budget, &mut batch).unwrap();
            }
            let [patch] = batch.coverage.patches() else {
                panic!("split missing")
            };
            assert!(matches!(patch.change, Change::Split { .. }));
            state.publish(patch.token, 0).unwrap();
            state.presented();
            complete_cover(&state);
        }
    }

    fn finish_children(state: &mut State<u32>, children: [Handle; 8]) {
        for (id, child) in children.into_iter().enumerate() {
            ready(state, child, id as u32);
        }
    }
    fn split(state: &mut State<u32>, parent: Handle) {
        let patch = state.prepare_split(parent).unwrap();
        state.publish(patch.token, 7).unwrap();
        state.presented();
    }
    fn ids(state: &State<u32>, prepared: bool) -> Vec<u32> {
        let mut result = if prepared {
            state
                .prepared_visible()
                .map(|(_, _, &id)| id)
                .collect::<Vec<_>>()
        } else {
            state.visible().map(|(_, _, &id)| id).collect::<Vec<_>>()
        };
        result.sort_unstable();
        result
    }
    fn complete_cover(state: &State<u32>) {
        // 每个LOD0单元应恰有一块可见资源覆盖；独立检查空间结果而非phase字段。
        for z in 0..2 {
            for y in 0..2 {
                for x in 0..2 {
                    let point = [x, y, z];
                    let count = state
                        .visible()
                        .filter(|(_, chunk, _)| {
                            let edge = 1i64 << chunk.lod;
                            (0..3).all(|a| {
                                chunk.coord[a] * edge <= point[a]
                                    && point[a] < (chunk.coord[a] + 1) * edge
                            })
                        })
                        .count();
                    assert_eq!(count, 1, "单元{point:?}覆盖必须完整且不重叠");
                }
            }
        }
    }

    #[test]
    fn growth_keeps_a_locked_family_and_wrapped_retirement_order() {
        let (mut state, parent, children) = family(12);
        finish_children(&mut state, children);
        split(&mut state, parent);
        assert_eq!(state.take_retired(7), Some(100));
        // 移动队首后再填充队列，确保扩容必须保留环形顺序和完成值。
        for (index, child) in children.into_iter().enumerate() {
            let ticket = state.request_refresh(child).unwrap().ticket;
            state.complete(ticket, 200 + index as u32).unwrap();
            let patch = state.prepare_replace(child).unwrap();
            state.publish(patch.token, 20 + index as u64).unwrap();
            state.presented();
        }
        for value in 400..404 {
            let ticket = state.request_refresh(children[0]).unwrap().ticket;
            state.complete(ticket, value).unwrap();
            let patch = state.prepare_replace(children[0]).unwrap();
            state.publish(patch.token, 40 + value as u64 - 400).unwrap();
            state.presented();
        }
        ready(&mut state, parent, 300);
        let patch = state.prepare_merge(parent).unwrap_err();
        assert_eq!(patch, StateError::RetirementFull);
        for value in 0..8 {
            assert_eq!(state.take_retired(27), Some(value));
        }
        let pending = state.prepare_merge(parent).unwrap();
        state.grow_pools(&[31, 1]).unwrap();
        assert_eq!(state.patch_resources(pending.token).unwrap().len(), 9);
        let mut expected = (201..208).collect::<Vec<_>>();
        expected.push(403);
        assert_eq!(ids(&state, false), expected);
        state.publish(pending.token, 100).unwrap();
        state.presented();
        for value in [200, 400, 401, 402] {
            assert_eq!(state.take_retired(43), Some(value));
        }
        assert_eq!(state.take_retired(99), None);
        for value in [403, 201, 202, 203, 204, 205, 206, 207] {
            assert_eq!(state.take_retired(100), Some(value));
        }
        assert_eq!(state.take_retired(100), None);
        assert_eq!(ids(&state, false), [300]);
    }

    #[test]
    fn retirement_capacity_blocks_removal_until_the_last_use_finishes() {
        let mut state = State::with_pool_limits(Config::new(1, 4).unwrap(), &[1]).unwrap();
        let mut output = Plan::with_capacity(1, 1);
        let budget = Budget { requests: 1 };
        let mut target = Target::new([0; 3]).unwrap();
        let mut activations = 0;
        for _ in 0..30_000 {
            plan(&mut state, target, budget, &mut output).unwrap();
            for build in output.builds.requests() {
                state.complete(build.ticket, build.chunk).unwrap();
            }
            for patch in output.coverage.patches() {
                state.publish(patch.token, 100).unwrap();
                state.presented();
                if matches!(patch.change, Change::Activate(_)) {
                    activations += 1;
                }
            }
            output.clear();
            if activations == 1 {
                target = Target::new([1_000; 3]).unwrap();
            }
            if activations == 2 {
                break;
            }
        }
        assert_eq!(activations, 2);
        plan(
            &mut state,
            Target::new([2_000; 3]).unwrap(),
            Budget::default(),
            &mut output,
        )
        .unwrap();
        let (handle, _, _) = state.visible().next().unwrap();
        assert_eq!(
            state.prepare_remove(handle),
            Err(StateError::RetirementFull)
        );
        assert!(state.is_visible(handle));
        assert!(state.take_retired(99).is_none());
        assert!(state.take_retired(100).is_some());
        let patch = state.prepare_remove(handle).unwrap();
        state.publish(patch.token, 100).unwrap();
        state.presented();
        assert!(!state.is_visible(handle));
    }

    #[test]
    fn adding_finite_bounds_replaces_an_unfinished_unbounded_scan() {
        let config = Config::new(1, u32::MAX).unwrap();
        let mut state = State::with_pool_limits(config, &[8]).unwrap();
        let mut output = Plan::with_capacity(8, 8);
        let budget = Budget { requests: 8 };
        let target = Target::new([0; 3]).unwrap();
        assert!(
            plan(&mut state, target, Budget::default(), &mut output)
                .unwrap()
                .pending
        );
        state
            .reconfigure(config.with_bounds(Some(Bounds::new([-1; 3], [0; 3]).unwrap())))
            .unwrap();

        for _ in 0..10 {
            state.presented();
            let stats = plan(&mut state, target, budget, &mut output).unwrap();
            for build in output.builds.requests() {
                state.complete(build.ticket, build.chunk).unwrap();
            }
            for patch in output.coverage.patches() {
                state.publish(patch.token, 0).unwrap();
                state.presented();
            }
            output.clear();
            if !stats.pending {
                assert_eq!(
                    state
                        .visible()
                        .map(|(_, chunk, _)| chunk)
                        .collect::<Vec<_>>(),
                    [Chunk::new([-1; 3], 0)]
                );
                return;
            }
        }
        panic!("finite bounds did not replace the active unbounded search");
    }

    #[test]
    fn taking_an_unpublished_edit_keeps_the_old_cover_and_returns_candidate_ownership() {
        let (mut state, parent, _) = family(16);
        let ticket = state.request_refresh(parent).unwrap().ticket;
        state.complete(ticket, 900).unwrap();
        assert_eq!(state.take_unpublished(parent).unwrap(), Some(900));
        assert_eq!(state.resource(parent), Some(&100));
        assert_eq!(state.replacement(parent), None);
        assert_eq!(state.retired_len(), 0);
        complete_cover(&state);
        let next = state.request_refresh(parent).unwrap().ticket;
        assert_ne!(next, ticket);
        assert_eq!(state.take_unpublished(parent).unwrap(), None);
        state.complete(next, 901).unwrap();
        let patch = state.prepare_replace(parent).unwrap();
        assert_eq!(
            state.take_unpublished(parent),
            Err(StateError::PendingPatch)
        );
        assert_eq!(state.replacement(parent), Some(&901));
        state.publish(patch.token, 15).unwrap();
        state.presented();
        assert_eq!(state.resource(parent), Some(&901));
        assert_eq!(state.take_retired(14), None);
        assert_eq!(state.take_retired(15), Some(100));
    }

    #[test]
    fn taking_a_ready_resource_keeps_its_slot_for_a_new_request() {
        let mut state = State::new(Config::new(1, 4).unwrap());
        let handle = state.reserve_root(Chunk::new([0; 3], 0)).unwrap();
        let resource = vec![1, 2, 3];
        let allocation = resource.as_ptr();
        let old = state.request(handle).unwrap().ticket;
        state.complete(old, resource).unwrap();
        let returned = state.take_unpublished(handle).unwrap().unwrap();
        assert_eq!(returned.as_ptr(), allocation);
        assert_eq!(state.resource(handle), None);
        assert_eq!(state.find(Chunk::new([0; 3], 0)), Some(handle));
        assert_eq!(state.retired_len(), 0);
        let current = state.request(handle).unwrap().ticket;
        state.complete(current, returned).unwrap();
        assert_eq!(state.resource(handle).unwrap().as_ptr(), allocation);
    }

    #[test]
    fn prepared_split_rejects_an_edit_of_the_outgoing_parent() {
        let (mut state, parent, children) = family(16);
        finish_children(&mut state, children);
        let patch = state.prepare_split(parent).unwrap();
        state.invalidate(parent).unwrap();
        assert_eq!(
            state.validate_patch(patch.token),
            Err(StateError::Transition)
        );
        assert_eq!(state.publish(patch.token, 20), Err(StateError::Transition));
        assert_eq!(ids(&state, false), [100]);
        complete_cover(&state);
        assert_eq!(state.retired_len(), 0);
        state.reject_patch(patch.token).unwrap();
        assert_eq!(ids(&state, true), [100]);
    }

    #[test]
    fn prepared_merge_rejects_an_edit_of_an_outgoing_child() {
        let (mut state, parent, children) = family(16);
        finish_children(&mut state, children);
        split(&mut state, parent);
        assert_eq!(state.take_retired(7), Some(100));
        ready(&mut state, parent, 200);
        let patch = state.prepare_merge(parent).unwrap();
        state.invalidate(children[3]).unwrap();
        assert_eq!(
            state.validate_patch(patch.token),
            Err(StateError::Transition)
        );
        assert_eq!(state.publish(patch.token, 20), Err(StateError::Transition));
        assert_eq!(ids(&state, false), (0..8).collect::<Vec<_>>());
        complete_cover(&state);
        assert_eq!(state.retired_len(), 0);
        state.reject_patch(patch.token).unwrap();
        assert_eq!(ids(&state, true), (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn dirty_children_keep_their_cover_until_the_incoming_parent_is_ready() {
        for completes_immediately in [true, false] {
            let (mut state, parent, children) = family(16);
            finish_children(&mut state, children);
            split(&mut state, parent);
            assert_eq!(state.take_retired(7), Some(100));
            for child in children {
                state.invalidate(child).unwrap();
            }
            let target = Target::new([12, 0, 0]).unwrap();
            let budget = Budget { requests: 64 };
            let mut output = Plan::with_capacity(64, 64);
            plan(&mut state, target, budget, &mut output).unwrap();
            let incoming = output
                .builds
                .requests()
                .iter()
                .find(|build| build.ticket.handle == parent)
                .unwrap()
                .ticket;
            assert!(
                !output
                    .builds
                    .requests()
                    .iter()
                    .any(|build| children.contains(&build.ticket.handle))
            );
            if completes_immediately {
                state.complete(incoming, 200).unwrap();
            }
            output.clear();
            plan(&mut state, target, budget, &mut output).unwrap();
            if completes_immediately {
                let merge = output
                    .coverage
                    .patches()
                    .iter()
                    .find(|patch| patch.token.handle == parent)
                    .unwrap();
                assert!(matches!(merge.change, Change::Merge { .. }));
                assert!(
                    !output
                        .builds
                        .requests()
                        .iter()
                        .any(|build| children.contains(&build.ticket.handle))
                );
                let version = state.prepared_version();
                state.invalidate(children[0]).unwrap();
                let invalidated = state.prepared_version();
                assert_ne!(version, invalidated);
                state.invalidate(children[0]).unwrap();
                state.invalidate(children[1]).unwrap();
                assert_eq!(state.prepared_version(), invalidated);
                assert_eq!(
                    state.validate_patch(merge.token),
                    Err(StateError::Transition)
                );
                state.reject_patch(merge.token).unwrap();
            } else {
                assert!(
                    !output
                        .builds
                        .requests()
                        .iter()
                        .any(|build| children.contains(&build.ticket.handle))
                );
                assert_eq!(ids(&state, false), (0..8).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn dirty_parent_waits_for_ready_children_then_rechecks_the_target() {
        let (mut state, parent, children) = family(16);
        state.invalidate(parent).unwrap();
        let near = Target::new([0; 3]).unwrap();
        let far = Target::new([12, 0, 0]).unwrap();
        let budget = Budget { requests: 64 };
        let mut output = Plan::with_capacity(64, 64);
        plan(&mut state, near, budget, &mut output).unwrap();
        assert!(
            !output
                .builds
                .requests()
                .iter()
                .any(|build| build.ticket.handle == parent)
        );
        let mut completed = 0;
        for build in output.builds.requests() {
            if children.contains(&build.ticket.handle) {
                state.complete(build.ticket, 200).unwrap();
                completed += 1;
            }
        }
        assert_eq!(completed, 8);
        output.clear();
        plan(&mut state, near, budget, &mut output).unwrap();
        let patch = *output
            .coverage
            .patches()
            .iter()
            .find(|patch| patch.token.handle == parent)
            .unwrap();
        assert!(matches!(patch.change, Change::Split { .. }));
        assert!(
            !output
                .builds
                .requests()
                .iter()
                .any(|build| build.ticket.handle == parent)
        );
        output.clear();
        plan(&mut state, far, budget, &mut output).unwrap();
        assert_eq!(
            state.validate_patch(patch.token),
            Err(StateError::Transition)
        );
        state.reject_patch(patch.token).unwrap();
        output.clear();
        plan(&mut state, far, budget, &mut output).unwrap();
        assert!(
            output
                .builds
                .requests()
                .iter()
                .any(|build| build.ticket.handle == parent)
        );
        assert!(state.is_visible(parent));
    }

    #[test]
    fn planner_cancels_an_outgoing_refresh_and_merges_with_zero_build_budget() {
        let (mut state, parent, children) = family(16);
        finish_children(&mut state, children);
        split(&mut state, parent);
        assert_eq!(state.take_retired(7), Some(100));
        ready(&mut state, parent, 200);
        let refresh = state.request_refresh(children[0]).unwrap();
        let target = Target::new([12, 0, 0]).unwrap();
        assert!(
            state
                .config()
                .contains_root(state.chunk(parent).unwrap(), target)
        );
        assert!(
            !state
                .config()
                .should_split(state.chunk(parent).unwrap(), target)
        );
        let budget = Budget { requests: 0 };
        let mut output = Plan::with_capacity(0, 8);
        plan(&mut state, target, budget, &mut output).unwrap();
        assert!(output.builds.requests().is_empty());
        assert_eq!(output.coverage.cancellations(), &[refresh]);
        assert_eq!(
            state.complete(refresh.ticket, 300).unwrap_err().error,
            StateError::StaleTicket
        );
        assert_eq!(ids(&state, false), (0..8).collect::<Vec<_>>());
        assert_eq!(output.coverage.patches().len(), 1);
        assert!(matches!(
            output.coverage.patches()[0].change,
            Change::Merge { .. }
        ));
        complete_cover(&state);
        state
            .publish(output.coverage.patches()[0].token, 30)
            .unwrap();
        state.presented();
        assert_eq!(ids(&state, false), [200]);
        complete_cover(&state);
    }

    #[test]
    fn failed_or_cancelled_refresh_and_its_late_completion_preserve_the_old_cover() {
        for cancel in [false, true] {
            let (mut state, parent, _) = family(16);
            let refresh = state.request_refresh(parent).unwrap();
            if cancel {
                state.cancel(refresh.ticket).unwrap();
            } else {
                state.fail(refresh.ticket).unwrap();
            }
            let rejected = state.complete(refresh.ticket, 999).unwrap_err();
            assert_eq!(rejected.error, StateError::StaleTicket);
            assert_eq!(rejected.resource, 999);
            assert_eq!(ids(&state, false), [100]);
            assert!(state.take_retired(u64::MAX).is_none());
            complete_cover(&state);
            let next = state.request_refresh(parent).unwrap();
            assert_ne!(next.ticket, refresh.ticket);
            state.complete(next.ticket, 200).unwrap();
            let patch = state.prepare_replace(parent).unwrap();
            assert_eq!(ids(&state, false), [100]);
            assert_eq!(ids(&state, true), [200]);
            complete_cover(&state);
            state.reject_patch(patch.token).unwrap();
            assert_eq!(ids(&state, false), [100]);
            assert_eq!(ids(&state, true), [100]);
            let retry = state.prepare_replace(parent).unwrap();
            state.publish(retry.token, 41).unwrap();
            state.presented();
            assert_eq!(ids(&state, false), [200]);
            assert_eq!(state.take_retired(40), None);
            assert_eq!(state.take_retired(41), Some(100));
        }
    }

    #[test]
    fn split_waits_for_every_child_and_only_retires_the_parent_after_publication() {
        let (mut state, parent, children) = family(16);
        for (id, child) in children[..7].iter().copied().enumerate() {
            ready(&mut state, child, id as u32);
            assert_eq!(state.prepare_split(parent), Err(StateError::Transition));
            complete_cover(&state);
        }
        let last = state.request(children[7]).unwrap();
        state.fail(last.ticket).unwrap();
        assert_eq!(state.prepare_split(parent), Err(StateError::Transition));
        assert_eq!(ids(&state, false), [100]);
        let retry = state.request(children[7]).unwrap();
        assert_eq!(state.complete(last.ticket, 999).unwrap_err().resource, 999);
        state.complete(retry.ticket, 7).unwrap();
        let patch = state.prepare_split(parent).unwrap();
        assert_eq!(ids(&state, false), [100]);
        assert_eq!(ids(&state, true), (0..8).collect::<Vec<_>>());
        assert_eq!(state.retired_len(), 0);
        state.reject_patch(patch.token).unwrap();
        assert_eq!(ids(&state, false), [100]);
        complete_cover(&state);
        let patch = state.prepare_split(parent).unwrap();
        state.publish(patch.token, 51).unwrap();
        state.presented();
        complete_cover(&state);
        assert_eq!(ids(&state, false), (0..8).collect::<Vec<_>>());
        assert_eq!(state.take_retired(50), None);
        assert_eq!(state.take_retired(51), Some(100));
    }

    #[test]
    fn merge_waits_for_the_parent_and_defers_all_eight_children_until_last_use() {
        let (mut state, parent, children) = family(16);
        finish_children(&mut state, children);
        split(&mut state, parent);
        assert_eq!(state.take_retired(7), Some(100));
        let build = state.request(parent).unwrap();
        assert_eq!(state.prepare_merge(parent), Err(StateError::Transition));
        state.fail(build.ticket).unwrap();
        assert_eq!(state.prepare_merge(parent), Err(StateError::Transition));
        complete_cover(&state);
        let retry = state.request(parent).unwrap();
        assert_eq!(state.complete(build.ticket, 999).unwrap_err().resource, 999);
        state.complete(retry.ticket, 200).unwrap();
        let patch = state.prepare_merge(parent).unwrap();
        assert_eq!(ids(&state, false), (0..8).collect::<Vec<_>>());
        assert_eq!(ids(&state, true), [200]);
        assert_eq!(state.retired_len(), 0);
        state.reject_patch(patch.token).unwrap();
        complete_cover(&state);
        assert_eq!(ids(&state, true), (0..8).collect::<Vec<_>>());
        let patch = state.prepare_merge(parent).unwrap();
        state.publish(patch.token, 61).unwrap();
        state.presented();
        assert_eq!(ids(&state, false), [200]);
        complete_cover(&state);
        assert_eq!(state.retired_len(), 8);
        assert_eq!(state.take_retired(60), None);
        let mut retired = (0..8)
            .map(|_| state.take_retired(61).unwrap())
            .collect::<Vec<_>>();
        retired.sort_unstable();
        assert_eq!(retired, (0..8).collect::<Vec<_>>());
        assert_eq!(state.take_retired(61), None);
    }

    #[test]
    fn a_full_retirement_queue_blocks_merge_without_removing_old_children() {
        let (mut state, parent, children) = family(9);
        finish_children(&mut state, children);
        split(&mut state, parent);
        let refresh = state.request_refresh(children[0]).unwrap();
        state.complete(refresh.ticket, 300).unwrap();
        let patch = state.prepare_replace(children[0]).unwrap();
        state.publish(patch.token, 8).unwrap();
        state.presented();
        ready(&mut state, parent, 200);
        assert_eq!(state.prepare_merge(parent), Err(StateError::RetirementFull));
        complete_cover(&state);
        assert_eq!(state.visible().count(), 8);
        assert_eq!(state.take_retired(6), None);
        assert_eq!(state.take_retired(7), Some(100));
        let patch = state.prepare_merge(parent).unwrap();
        complete_cover(&state);
        state.publish(patch.token, 9).unwrap();
        state.presented();
        assert_eq!(ids(&state, false), [200]);
        assert_eq!(state.take_retired(7), None);
        assert_eq!(state.take_retired(8), Some(0));
        assert_eq!(state.take_retired(8), None);
        let mut retired = (0..8)
            .map(|_| state.take_retired(9).unwrap())
            .collect::<Vec<_>>();
        retired.sort_unstable();
        assert_eq!(retired, [1, 2, 3, 4, 5, 6, 7, 300]);
    }

    #[test]
    fn unchanged_refresh_keeps_the_visible_resource_and_later_invalidations() {
        let mut state = State::new(Config::new(1, 4).unwrap());
        let handle = state.reserve_root(Chunk::new([0; 3], 0)).unwrap();
        let first = state.request(handle).unwrap().ticket;
        assert_eq!(
            state.complete_unchanged(first),
            Err(StateError::StaleTicket)
        );
        state.complete(first, 17).unwrap();
        let patch = state.prepare_activate(handle).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();

        let old = state.request_refresh(handle).unwrap().ticket;
        state.invalidate(handle).unwrap();
        assert_eq!(state.complete_unchanged(old), Ok(false));
        assert_eq!(state.pending_requests(), 0);
        let latest = state.request_refresh(handle).unwrap().ticket;
        assert_eq!(state.complete_unchanged(old), Err(StateError::StaleTicket));
        assert_eq!(state.pending_requests(), 1);
        assert_eq!(state.complete_unchanged(latest), Ok(true));
        assert_eq!(
            state.complete_unchanged(latest),
            Err(StateError::StaleTicket)
        );
        assert_eq!(state.pending_requests(), 0);
        assert_eq!(state.resource(handle), Some(&17));
        assert_eq!(state.take_retired(u64::MAX), None);
    }

    #[test]
    fn late_refresh_completion_after_an_edit_cannot_publish_the_stale_candidate() {
        let (mut state, parent, _) = family(16);
        let old = state.request_refresh(parent).unwrap();
        state.invalidate(parent).unwrap();
        state.complete(old.ticket, 200).unwrap();
        assert_eq!(state.prepare_replace(parent), Err(StateError::Transition));
        assert_eq!(ids(&state, false), [100]);
        complete_cover(&state);
        state.discard_replacement(parent, false).unwrap();
        assert_eq!(state.take_retired(0), Some(200));
        assert_eq!(ids(&state, false), [100]);
        let current = state.request_refresh(parent).unwrap();
        assert_ne!(current.ticket, old.ticket);
        state.complete(current.ticket, 300).unwrap();
        let patch = state.prepare_replace(parent).unwrap();
        state.publish(patch.token, 67).unwrap();
        state.presented();
        assert_eq!(ids(&state, false), [300]);
        assert_eq!(state.take_retired(66), None);
        assert_eq!(state.take_retired(67), Some(100));
    }

    #[test]
    fn old_resource_destruction_requires_both_completion_and_explicit_owner_return() {
        #[derive(Debug)]
        struct Probe<'a> {
            id: usize,
            drops: &'a mut u32,
        }
        impl Drop for Probe<'_> {
            fn drop(&mut self) {
                *self.drops += 1;
            }
        }
        let mut old_drops = 0;
        let mut new_drops = 0;
        let mut state = State::new(Config::new(1, 4).unwrap());
        let handle = state.reserve_root(Chunk::new([0; 3], 0)).unwrap();
        let build = state.request(handle).unwrap();
        state
            .complete(
                build.ticket,
                Probe {
                    id: 0,
                    drops: &mut old_drops,
                },
            )
            .unwrap();
        let patch = state.prepare_activate(handle).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        let build = state.request_refresh(handle).unwrap();
        state
            .complete(
                build.ticket,
                Probe {
                    id: 1,
                    drops: &mut new_drops,
                },
            )
            .unwrap();
        let patch = state.prepare_replace(handle).unwrap();
        state.publish(patch.token, 73).unwrap();
        state.presented();
        assert!(state.take_retired(72).is_none());
        let old = state.take_retired(73).unwrap();
        assert_eq!(old.id, 0);
        assert_eq!(*old.drops, 0);
        drop(old);
        let current = state.resource(handle).unwrap();
        assert_eq!(current.id, 1);
        assert_eq!(*current.drops, 0);
        drop(state);
        assert_eq!((old_drops, new_drops), (1, 1));
    }

    #[test]
    fn planning_capacity_pressure_cannot_remove_a_parent_needed_by_the_target() {
        let config = Config::new(2, 4)
            .unwrap()
            .with_bounds(Some(Bounds::new([0; 3], [2; 3]).unwrap()));
        let mut state = State::with_pool_limits(config, &[7, 1]).unwrap();
        let parent = state.reserve_root(Chunk::new([0; 3], 1)).unwrap();
        ready(&mut state, parent, 100);
        let patch = state.prepare_activate(parent).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        let mut output = Plan::with_capacity(16, 16);
        let mut blocked = false;
        for _ in 0..16 {
            let stats = plan(
                &mut state,
                Target::new([0; 3]).unwrap(),
                Budget { requests: 16 },
                &mut output,
            )
            .unwrap();
            blocked |= stats.blocked != 0;
            for build in output.builds.requests() {
                state.complete(build.ticket, 200).unwrap();
            }
            assert!(output.coverage.patches().is_empty());
            assert_eq!(ids(&state, false), [100]);
            complete_cover(&state);
            assert_eq!(state.retired_len(), 0);
            output.clear();
        }
        assert!(blocked);
        assert_eq!(state.len(), 8);
        assert_eq!(state.pending_requests(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(limits: &[usize; 2]) -> State<u32> {
        State::with_pool_limits(Config::new(2, 4).unwrap(), limits).unwrap()
    }

    fn ready(state: &mut State<u32>, handle: Handle, resource: u32) {
        let build = state.request(handle).unwrap();
        state.complete(build.ticket, resource).unwrap();
    }

    #[test]
    fn region_invalidation_finds_only_intersecting_levels_and_unpublished_nodes() {
        let mut state = state(&[8, 8]);
        let root = state.reserve_root(Chunk::new([-1; 3], 1)).unwrap();
        let child = state.reserve_child(root, 7).unwrap();
        let neighbor = state.reserve_child(root, 6).unwrap();
        let edge = state.reserve_root(Chunk::new([0, -1, -1], 1)).unwrap();
        let old = state.request(child).unwrap();
        ready(&mut state, root, 1);
        let patch = state.prepare_activate(root).unwrap();
        let version = state.prepared_version();

        // 两个候选少于占用数，覆盖负坐标索引路径。
        let bounds = Bounds::new([-1; 3], [0; 3]).unwrap();
        assert_eq!(state.invalidate_region(bounds), Ok(2));
        assert_ne!(state.prepared_version(), version);
        let version = state.prepared_version();
        assert_eq!(state.invalidate_region(bounds), Ok(2));
        assert_eq!(state.prepared_version(), version);
        assert!(state.node(child).unwrap().invalidated);
        assert!(!state.node(neighbor).unwrap().invalidated);
        assert!(!state.node(edge).unwrap().invalidated);
        state.complete(old.ticket, 2).unwrap();
        assert_eq!(state.publish(patch.token, 0), Err(StateError::Transition));

        let everything = Bounds::new([i64::MIN; 3], [i64::MAX; 3]).unwrap();
        assert_eq!(state.invalidate_region(everything), Ok(4));
        assert!(
            state
                .occupied()
                .all(|(handle, _)| state.node(handle).unwrap().invalidated)
        );
    }

    #[test]
    fn region_invalidation_preserves_completed_marks_on_generation_exhaustion() {
        let mut state = state(&[0, 3]);
        let first = state.reserve_root(Chunk::new([0, 0, 0], 1)).unwrap();
        let locked = state.reserve_root(Chunk::new([1, 0, 0], 1)).unwrap();
        let later = state.reserve_root(Chunk::new([2, 0, 0], 1)).unwrap();
        ready(&mut state, locked, 1);
        state.prepare_activate(locked).unwrap();
        state.generation = u64::MAX;

        let bounds = Bounds::new([0; 3], [6, 2, 2]).unwrap();
        assert_eq!(
            state.invalidate_region(bounds),
            Err(StateError::GenerationExhausted)
        );
        assert!(state.node(first).unwrap().invalidated);
        assert!(!state.node(locked).unwrap().invalidated);
        assert!(!state.node(later).unwrap().invalidated);
    }

    #[test]
    fn stale_completion_returns_ownership() {
        let mut state = state(&[8, 8]);
        let handle = state
            .reserve_root(Chunk {
                coord: [0; 3],
                lod: 1,
            })
            .unwrap();
        let old = state.request(handle).unwrap();
        state.cancel(old.ticket).unwrap();
        let current = state.request(handle).unwrap();
        let rejected = state.complete(old.ticket, 7).unwrap_err();
        assert_eq!(rejected.resource, 7);
        state.complete(current.ticket, 8).unwrap();
        assert_eq!(state.resource(handle), Some(&8));
    }

    #[test]
    fn split_publishes_the_whole_cover() {
        let mut state = state(&[8, 8]);
        let parent = state
            .reserve_root(Chunk {
                coord: [0; 3],
                lod: 1,
            })
            .unwrap();
        ready(&mut state, parent, 10);
        let patch = state.prepare_activate(parent).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        let children = std::array::from_fn::<_, 8, _>(|octant| {
            let child = state.reserve_child(parent, octant).unwrap();
            ready(&mut state, child, octant as u32);
            child
        });
        let patch = state.prepare_split(parent).unwrap();
        assert!(state.is_visible(parent));
        assert!(children.iter().all(|child| !state.is_visible(*child)));
        assert_eq!(state.prepare_split(parent), Err(StateError::PendingPatch));
        state.publish(patch.token, 3).unwrap();
        state.presented();
        assert!(!state.is_visible(parent));
        assert!(children.iter().all(|child| state.is_visible(*child)));
        assert_eq!(state.take_retired(2), None);
        assert_eq!(state.take_retired(3), Some(10));
    }

    #[test]
    fn rejected_patch_keeps_resources_and_unlocks_nodes() {
        let mut state = state(&[8, 8]);
        let handle = state
            .reserve_root(Chunk {
                coord: [0; 3],
                lod: 1,
            })
            .unwrap();
        ready(&mut state, handle, 5);
        let patch = state.prepare_activate(handle).unwrap();
        state.reject_patch(patch.token).unwrap();
        assert!(!state.is_visible(handle));
        assert_eq!(state.resource(handle), Some(&5));
        assert!(state.prepare_activate(handle).is_ok());
        assert_eq!(state.publish(patch.token, 0), Err(StateError::StalePatch));
    }

    #[test]
    fn reused_slot_does_not_accept_an_old_handle() {
        let mut state = state(&[8, 8]);
        let chunk = Chunk {
            coord: [0; 3],
            lod: 1,
        };
        let old = state.reserve_root(chunk).unwrap();
        state.remove_empty(old).unwrap();
        let current = state.reserve_root(chunk).unwrap();
        assert_ne!(old, current);
        assert_eq!(state.chunk(old), None);
        assert_eq!(state.chunk(current), Some(chunk));
    }

    #[test]
    fn retirement_backpressure_keeps_the_visible_cover() {
        let mut state = state(&[0, 1]);
        let root = state
            .reserve_root(Chunk {
                coord: [0; 3],
                lod: 1,
            })
            .unwrap();
        ready(&mut state, root, 1);
        let patch = state.prepare_activate(root).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        let patch = state.prepare_remove(root).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        ready(&mut state, root, 2);
        let patch = state.prepare_activate(root).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        assert_eq!(state.prepare_remove(root), Err(StateError::RetirementFull));
        assert!(state.is_visible(root));
    }

    #[test]
    fn obsolete_branch_is_reclaimed_without_rebuilding_parent() {
        let mut state = state(&[8, 8]);
        let root = state
            .reserve_root(Chunk {
                coord: [0; 3],
                lod: 1,
            })
            .unwrap();
        ready(&mut state, root, 1);
        let patch = state.prepare_activate(root).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        let children = std::array::from_fn::<_, 8, _>(|octant| {
            let child = state.reserve_child(root, octant).unwrap();
            ready(&mut state, child, octant as u32);
            child
        });
        let patch = state.prepare_split(root).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        state.target = Some(Target::new([1000; 3]).unwrap());
        for child in children {
            let patch = state.prepare_remove(child).unwrap();
            state.publish(patch.token, 0).unwrap();
            state.presented();
            state.remove_outside_empty(child).unwrap();
        }
        state.remove_outside_empty(root).unwrap();
        assert!(state.is_empty());
    }

    #[test]
    fn replacement_keeps_the_old_resource_until_publish_and_fence() {
        let mut state = state(&[8, 8]);
        let handle = state.reserve_root(Chunk::new([0; 3], 1)).unwrap();
        ready(&mut state, handle, 1);
        let patch = state.prepare_activate(handle).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        let build = state.request_refresh(handle).unwrap();
        assert_eq!(state.resource(handle), Some(&1));
        state.complete(build.ticket, 2).unwrap();
        let patch = state.prepare_replace(handle).unwrap();
        assert_eq!(state.resource(handle), Some(&1));
        assert_eq!(state.prepared_resource(handle), Some(&2));
        state.publish(patch.token, 10).unwrap();
        state.presented();
        assert_eq!(state.resource(handle), Some(&2));
        assert_eq!(state.take_retired(9), None);
        assert_eq!(state.take_retired(10), Some(1));
    }

    #[test]
    fn invalidation_rejects_an_already_prepared_replacement() {
        let mut state = state(&[8, 8]);
        let handle = state.reserve_root(Chunk::new([0; 3], 1)).unwrap();
        ready(&mut state, handle, 1);
        let patch = state.prepare_activate(handle).unwrap();
        state.publish(patch.token, 0).unwrap();
        state.presented();
        let build = state.request_refresh(handle).unwrap();
        state.complete(build.ticket, 2).unwrap();
        let patch = state.prepare_replace(handle).unwrap();
        state.invalidate(handle).unwrap();
        assert_eq!(
            state.validate_patch(patch.token),
            Err(StateError::Transition)
        );
        assert_eq!(state.publish(patch.token, 0), Err(StateError::Transition));
        assert_eq!(state.resource(handle), Some(&1));
        state.reject_patch(patch.token).unwrap();
        state.discard_replacement(handle, false).unwrap();
        assert_eq!(state.take_retired(0), Some(2));
    }
}
