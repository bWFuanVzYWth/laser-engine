#[path = "planner_discovery.rs"]
mod discovery;
#[path = "planner_node.rs"]
mod node;
use crate::{
    Build, Chunk, Config, CursorStep, Handle, LevelDiffCursor, Patch, RootChange, RootCursor,
    State, StateError, Target,
    bounds_diff::BoundsDiff,
    frontier::{Frontier, Job, Location},
    queue::WorkQueue,
    state::{ResourcePhase, Topology},
};
use discovery::{advance_diff, advance_roots, advance_scan, update_target};
use node::advance_node;
use std::{collections::VecDeque, task::Poll, time::Instant};

const GEOMETRY_HISTORY: usize = 8;

#[derive(Clone, Copy)]
struct GeometryChange {
    previous: (Config, Target),
    current: (Config, Target),
}

/// 本次规划可新发的异步构建数。取零时仍可取消旧请求并准备全部就绪的覆盖变化。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    /// 最多新发起的构建或刷新请求。
    pub requests: usize,
}

/// 单次规划实际消耗，不扫描状态计算剩余差分数量。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// 已执行的管理步骤，包含无输出的检查。
    pub visits: usize,
    /// 本批新请求数。
    pub requests: usize,
    /// 本批已取消的在途请求数；宿主可据此停止外部建网。
    pub cancellations: usize,
    /// 本批待确认的覆盖替换数。
    pub switches: usize,
    /// 遇到容量或本批输出额度限制的步骤数；已经暂停的等待项不重复计步。
    pub blocked: usize,
    /// 是否存在节点或退役容量阻塞；不包含构建额度不足。
    ///
    /// 对应层释放节点槽或宿主取回退役资源后，等待项可继续运行。
    pub capacity_pressure: bool,
    /// 本次因达到宿主给出的截止时间而暂停。已发行操作仍须处理。
    pub deadline_reached: bool,
    /// 是否还有游标、协调工作、在途请求或待确认替换。
    ///
    /// 不包含等待 GPU 完成的退役资源；使用 [`State::retired_len`] 单独查询。
    pub pending: bool,
}

/// 规划的可恢复错误。
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    /// 上一批元数据尚未消费；状态没有变化。
    #[error("previous plan has not been cleared")]
    NotEmpty,
    /// 状态无法继续转换；已经生成的本批请求仍须消费。
    #[error("chunk state transition failed: {0}")]
    State(#[from] StateError),
    /// 保留原有空间索引错误的转换接口。当前就绪位图不产生此错误。
    #[error("spatial planning index: {0}")]
    Spatial(#[from] svdag::Error),
}

/// 按距离优先级交给宿主的异步构建和刷新请求。
#[derive(Default)]
pub struct BuildPlan {
    requests: Vec<Build>,
}

impl BuildPlan {
    /// 每个请求持有独立 ticket，待宿主完成、失败或取消。
    pub fn requests(&self) -> &[Build] {
        &self.requests
    }
}

/// 同一状态快照中可以立即处理的撤销、卸载和覆盖交换。
#[derive(Default)]
pub struct CoveragePlan {
    cancellations: Vec<Build>,
    patches: Vec<Patch>,
}

impl CoveragePlan {
    /// 已取消的请求。区块和 ticket 可用于移除宿主队列中的同一次构建。
    pub fn cancellations(&self) -> &[Build] {
        &self.cancellations
    }

    /// 本轮已准备的覆盖事务，可用一次 [`State::prepare_publication`] 整批发布。
    pub fn patches(&self) -> &[Patch] {
        &self.patches
    }
}

/// 一次几何发现同时生成两份计划。缓冲按需增长，规划前须先消费并清空上一批。
#[derive(Default)]
pub struct Plan {
    /// 受 [`Budget::requests`] 限制的构建计划。
    pub builds: BuildPlan,
    /// 就绪覆盖及清退计划，受家族锁、呈现与退役槽约束。
    pub coverage: CoveragePlan,
}

impl Plan {
    /// 为构建与覆盖补丁预留初始空间。实际输出可以超过预留量。
    pub fn with_capacity(requests: usize, patches: usize) -> Self {
        Self {
            builds: BuildPlan {
                requests: Vec::with_capacity(requests),
            },
            coverage: CoveragePlan {
                cancellations: Vec::new(),
                patches: Vec::with_capacity(patches),
            },
        }
    }

    /// 回收两份计划的缓冲。宿主仍须交回 ticket 并发布或拒绝每个补丁。
    pub fn clear(&mut self) {
        self.builds.requests.clear();
        self.coverage.cancellations.clear();
        self.coverage.patches.clear();
    }

    /// 两份计划是否都已清空。
    pub fn is_empty(&self) -> bool {
        self.builds.requests.is_empty()
            && self.coverage.cancellations.is_empty()
            && self.coverage.patches.is_empty()
    }

    /// 两份计划与保留缓冲的总字节数。
    pub fn reserved_bytes(&self) -> usize {
        size_of::<Self>()
            + (self.builds.requests.capacity() + self.coverage.cancellations.capacity())
                * size_of::<Build>()
            + self.coverage.patches.capacity() * size_of::<Patch>()
    }
}

// 只记录未完成的协调工作；资源、可见性与请求代号始终由 State 的节点维护。
pub(crate) struct Schedule {
    pub(crate) frontier: Frontier,
    queue: WorkQueue,
    retry: WorkQueue,
    roots: Option<RootCursor>,
    roots_again: bool,
    root_pending: Option<Chunk>,
    capacity_checked: bool,
    config_before: Option<Config>,
    geometry_history: VecDeque<GeometryChange>,
    bounds_diff: Option<BoundsDiff>,
    root_diff: Option<LevelDiffCursor>,
    diffs: [Option<LevelDiffCursor>; 31],
    diff_mask: u32,
    diff_turn: u8,
    diff_root_turn: bool,
    wake_stack: Vec<Handle>,
    root_scan: std::ops::Range<usize>,
    scan_index: usize,
    scan_remaining: usize,
}

impl Schedule {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            frontier: Frontier::default(),
            queue: WorkQueue::new(capacity),
            retry: WorkQueue::new(capacity),
            roots: None,
            roots_again: false,
            root_pending: None,
            capacity_checked: false,
            config_before: None,
            geometry_history: VecDeque::with_capacity(GEOMETRY_HISTORY),
            bounds_diff: None,
            root_diff: None,
            diffs: std::array::from_fn(|_| None),
            diff_mask: 0,
            diff_turn: 0,
            diff_root_turn: true,
            wake_stack: Vec::with_capacity(1 + 7 * 30),
            root_scan: 0..0,
            scan_index: 0,
            scan_remaining: 0,
        }
    }

    pub(crate) fn wake(&mut self, handle: Handle, bucket: u8) {
        self.retry.discard(handle);
        self.queue.insert(handle, bucket);
    }

    pub(crate) fn discard(&mut self, handle: Handle) {
        self.frontier.clear(handle);
        self.queue.discard(handle);
        self.retry.discard(handle);
    }

    pub(crate) fn scan_would_skip_swap(&self, position: usize, old_len: usize) -> bool {
        if self.scan_remaining == 0 || position >= self.scan_index {
            return false;
        }
        // 换位使扫描早一步绕回开头，只有绕回后仍够不到的新位置需要唤醒。
        let to_end = old_len - self.scan_index;
        self.scan_remaining >= to_end && position > self.scan_remaining - to_end
    }

    pub(crate) fn removed_occupied(&mut self, len: usize) {
        self.scan_remaining = self.scan_remaining.min(len);
        if self.scan_index >= len {
            self.scan_index = 0;
        }
    }

    pub(crate) fn reserve_capacity(
        &mut self,
        capacity: usize,
    ) -> Result<(), std::collections::TryReserveError> {
        self.frontier.reserve(capacity)?;
        self.queue.reserve_capacity(capacity)?;
        self.retry.reserve_capacity(capacity)
    }

    pub(crate) fn grow_capacity(&mut self, capacity: usize) {
        self.frontier.grow(capacity);
        self.queue.grow_capacity(capacity);
        self.retry.grow_capacity(capacity);
    }

    pub(crate) fn reserved_bytes(&self) -> usize {
        self.frontier.bytes()
            + self.queue.reserved_bytes()
            + self.retry.reserved_bytes()
            + self.wake_stack.capacity() * size_of::<Handle>()
            + self.geometry_history.capacity() * std::mem::size_of::<GeometryChange>()
    }

    pub(crate) fn fallback(&mut self, occupied: usize) {
        self.roots = None;
        self.root_pending = None;
        self.root_diff = None;
        self.bounds_diff = None;
        self.geometry_history.clear();
        self.diffs.fill(None);
        self.diff_mask = 0;
        self.wake_stack.clear();
        self.root_scan = 0..0;
        self.scan_remaining = occupied;
        self.roots_again = true;
    }

    pub(crate) fn reconfigure(&mut self, previous: Config) {
        self.config_before.get_or_insert(previous);
    }

    fn reset_geometry(&mut self, occupied: usize) {
        self.fallback(occupied);
    }

    fn pending(&self) -> bool {
        self.frontier.pending()
            || !self.queue.is_empty()
            || !self.retry.is_empty()
            || self.roots.is_some()
            || self.roots_again
            || self.root_pending.is_some()
            || self.config_before.is_some()
            || self.bounds_diff.is_some()
            || !self.geometry_history.is_empty()
            || self.root_diff.is_some()
            || self.diff_mask != 0
            || !self.wake_stack.is_empty()
            || !self.root_scan.is_empty()
            || self.scan_remaining != 0
    }
}

/// 将唯一状态推进一段，输出预算内的构建计划和当前可执行的整批覆盖变化。
///
/// 算法没有第二份资源或覆盖所有者；目标、游标和距离队列也归 `state`。
/// 同配置的单格移动在 O(1) 时间识别变化层，至多启动三个粗层差分。
/// 多格移动或配置变更在 O(L) 时间逐层比较锚点和裁剪范围。两条路径共用扫描线差分游标。
/// 暂停的差分保留进度，后续最多暂存八次端点变化。大跳使根球包围盒分离、配置变更使
/// 根区显著缩小，或历史填满时，启用占用节点核对与最新根枚举。保底核对沿原有扫描位置继续。
/// 根池容量不足时单独核对顶层索引，域外根进入节点队列后沿层级关系清理后代。
/// LOD0球完整包含有限边界时直接枚举窗口对称差；真实窗口不变时不启动几何工作。
///
/// 几何和受影响家族同步后，按当前观察点到 AABB 的精确平方距离发出最接近的可执行操作。
/// 同距按 (LOD, x, y, z, 操作类别) 排序。新发布的家族需经 [`State::presented`] 开放下一级。
/// 静止且无工作时 O(1)。稀疏搜索按实际访问的 SVDAG 空间前缀付费，一次调用会处理全部就绪的撤销和覆盖变化。瞬移清退 K 个可见叶至少需要 O(K) 时间与补丁空间。
///
/// # 错误
///
/// 输出尚未清空时返回 [`PlanError::NotEmpty`] 且不修改状态；代号耗尽等状态错误
/// 返回 [`PlanError::State`]，此时本批已有输出仍有效，必须处理后才能重用缓冲。
pub fn plan<R>(
    state: &mut State<R>,
    target: Target,
    budget: Budget,
    output: &mut Plan,
) -> Result<Stats, PlanError> {
    plan_while(state, target, budget, output, true, || true)
}

/// 规划捕获和撤销请求，把就绪覆盖留给随后的 `plan` 整批发布。
/// 可在同一展示帧中重复调用。即使构建额度耗尽或提前无请求，也应调用一次常规规划。
pub fn plan_builds<R>(
    state: &mut State<R>,
    target: Target,
    budget: Budget,
    output: &mut Plan,
) -> Result<Stats, PlanError> {
    plan_while(state, target, budget, output, false, || true)
}

/// 在截止时间前按同一套优先级规划。到期时保留发现与搜索进度，返回本次已有的输出。
/// 到期时 [`Stats::deadline_reached`] 为真。若尚在确认全局最近项，本次输出可以为空。
/// 下次调用可使用新的目标与截止时间。单个管理步骤、索引写入及内存分配可能越过截止时间。
/// `deadline` 是宿主用单调时钟指定的绝对时刻，适合与同一帧的其它任务共用。
pub fn plan_until<R>(
    state: &mut State<R>,
    target: Target,
    budget: Budget,
    deadline: Instant,
    output: &mut Plan,
) -> Result<Stats, PlanError> {
    plan_while(state, target, budget, output, true, || {
        Instant::now() < deadline
    })
}

fn plan_while<R>(
    state: &mut State<R>,
    target: Target,
    budget: Budget,
    output: &mut Plan,
    publish: bool,
    mut has_time: impl FnMut() -> bool,
) -> Result<Stats, PlanError> {
    if !output.is_empty() {
        return Err(PlanError::NotEmpty);
    }
    if state.target == Some(target) && !state.schedule.pending() {
        return Ok(Stats {
            pending: !state.presented_leaves.is_empty()
                || state.pending_requests() != 0
                || state.pending_patches() != 0,
            ..Stats::default()
        });
    }
    state.schedule.frontier.move_to(target);
    update_target(state, target);
    let mut stats = Stats::default();
    loop {
        if !has_time() {
            stats.deadline_reached = true;
            break;
        }
        let retry = retry_mask(state, budget, output);
        let work = [Work::Diff, Work::Root, Work::Scan, Work::Retry, Work::Node]
            .into_iter()
            .find(|work| has_work(state, *work, retry));
        let result = match work {
            Some(Work::Root) => advance_roots(state),
            Some(Work::Diff) => advance_diff(state),
            Some(Work::Scan) => {
                advance_scan(state);
                Ok(())
            }
            Some(Work::Node | Work::Retry) => {
                let (h, _) = if matches!(work, Some(Work::Node)) {
                    state.schedule.queue.pop().unwrap()
                } else {
                    state.schedule.retry.pop_mask(retry).unwrap()
                };
                advance_node(state, h, budget, output, &mut stats)
            }
            None => {
                let allowed = available_jobs(state, budget, output, publish);
                let (location, job) =
                    match state
                        .schedule
                        .frontier
                        .nearest(target, allowed, &mut has_time)
                    {
                        Poll::Ready(Some(candidate)) => candidate,
                        Poll::Ready(None) => break,
                        Poll::Pending => {
                            stats.deadline_reached = true;
                            break;
                        }
                    };
                let handle = match location {
                    Location::Slot(slot) => state.handle_at(slot),
                    Location::Spatial(chunk) => state.find(chunk),
                };
                let Some(handle) = handle else {
                    continue;
                };
                if state.schedule.frontier.job(handle) != Some(job) {
                    continue;
                }
                state.schedule.frontier.clear(handle);
                match issue(state, handle, job, output) {
                    Ok(()) => Ok(()),
                    Err(error) => {
                        state.wake_one(handle);
                        Err(error)
                    }
                }
            }
        };
        stats.visits += 1;
        match result {
            Ok(()) => {}
            Err(StateError::Capacity | StateError::RetirementFull | StateError::PendingPatch) => {
                stats.blocked += 1
            }
            Err(e) => return Err(e.into()),
        }
    }
    stats.requests = output.builds.requests.len();
    stats.cancellations = output.coverage.cancellations.len();
    stats.switches = output.coverage.patches.len();
    stats.pending = !state.presented_leaves.is_empty()
        || state.schedule.pending()
        || state.pending_requests() != 0
        || state.pending_patches() != 0;
    stats.capacity_pressure = (state.available_retirements() < 8
        && state.schedule.frontier.has(Job::Merge))
        || (state.available_retirements() == 0
            && [Job::Split, Job::Replace, Job::Remove]
                .into_iter()
                .any(|j| state.schedule.frontier.has(j)))
        || state.schedule.root_pending.is_some()
        || state.schedule.retry.has_mask(
            Wait::NODE_MASK | (1 << Wait::RetireOne as u8) | (1 << Wait::RetireFamily as u8),
        );
    Ok(stats)
}

#[derive(Clone, Copy)]
enum Work {
    Root,
    Diff,
    Scan,
    Node,
    Retry,
}

fn has_work<R>(state: &State<R>, work: Work, retry_mask: u128) -> bool {
    match work {
        Work::Root => {
            if let Some(chunk) = state.schedule.root_pending {
                state.free_lods & (1 << chunk.lod) != 0
                    || !state
                        .config()
                        .contains_root(chunk, state.target.expect("已有目标"))
            } else {
                state.schedule.roots.is_some() || state.schedule.roots_again
            }
        }
        Work::Diff => {
            !state.schedule.wake_stack.is_empty()
                || (state.schedule.root_pending.is_none()
                    && (state.schedule.root_diff.is_some()
                        || state.schedule.bounds_diff.is_some()
                        || !state.schedule.geometry_history.is_empty()))
                || state.schedule.diff_mask != 0
        }
        Work::Scan => state.schedule.scan_remaining != 0 || !state.schedule.root_scan.is_empty(),
        Work::Node => !state.schedule.queue.is_empty(),
        Work::Retry => state.schedule.retry.has_mask(retry_mask),
    }
}

#[derive(Clone, Copy)]
enum Wait {
    Request,
    RetireOne,
    RetireFamily,
    NodeSlots,
}
impl Wait {
    const NODE_MASK: u128 = ((1u128 << 31) - 1) << Self::NodeSlots as u8;
}

fn retry_mask<R>(state: &State<R>, budget: Budget, output: &Plan) -> u128 {
    let request = request_available(budget, output);
    ((request as u128) << Wait::Request as u8)
        | ((u128::from(state.available_retirements() != 0)) << Wait::RetireOne as u8)
        | ((u128::from(state.available_retirements() >= 8)) << Wait::RetireFamily as u8)
        | (if request {
            u128::from(state.free_lods) << Wait::NodeSlots as u8
        } else {
            0
        })
}
fn available_jobs<R>(state: &State<R>, budget: Budget, output: &Plan, publish: bool) -> u8 {
    let build = request_available(budget, output);
    let retire = state.available_retirements();
    let mut mask = 0;
    for job in Job::ALL {
        let ok = match job {
            Job::Build | Job::Refresh => build,
            Job::Cancel => true,
            Job::Activate => publish,
            Job::Replace | Job::Split | Job::Remove => publish && retire != 0,
            Job::Merge => publish && retire >= 8,
        };
        mask |= u8::from(ok) << (job as u8);
    }
    mask
}

fn issue<R>(state: &mut State<R>, h: Handle, j: Job, out: &mut Plan) -> Result<(), StateError> {
    match j {
        Job::Build => out.builds.requests.push(state.request_planned(h)?),
        Job::Refresh => out.builds.requests.push(state.request_refresh_planned(h)?),
        Job::Activate => out
            .coverage
            .patches
            .push(state.prepare_activate_planned(h)?),
        Job::Replace => out.coverage.patches.push(state.prepare_replace_planned(h)?),
        Job::Split => out.coverage.patches.push(state.prepare_split_planned(h)?),
        Job::Merge => out.coverage.patches.push(state.prepare_merge_planned(h)?),
        Job::Remove => out.coverage.patches.push(state.prepare_remove(h)?),
        Job::Cancel => {
            let ticket = match &state.node(h).ok_or(StateError::StaleHandle)?.phase {
                ResourcePhase::Refreshing { ticket, .. } | ResourcePhase::Requested(ticket) => {
                    *ticket
                }
                _ => return Err(StateError::Transition),
            };
            let chunk = state.chunk(h).ok_or(StateError::StaleHandle)?;
            if state.outside_target_root(chunk) {
                state.cancel_outside(ticket)?;
            } else {
                state.cancel(ticket)?;
            }
            out.coverage.cancellations.push(Build { chunk, ticket });
        }
    }
    Ok(())
}

fn request_available(budget: Budget, output: &Plan) -> bool {
    output.builds.requests.len() < budget.requests
}

fn queue_handle<R>(state: &mut State<R>, handle: Handle) {
    state.wake_one(handle);
}

fn retry_handle<R>(state: &mut State<R>, handle: Handle, reason: Wait) {
    debug_assert!(!state.schedule.queue.contains(handle, u128::MAX));
    state.schedule.retry.insert(handle, reason as u8);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teleport_during_paused_discovery_emits_the_same_order_as_a_fresh_plan() {
        let config = Config::new(1, 4).unwrap();
        let budget = Budget { requests: 1024 };
        let mut output = Plan::with_capacity(1024, 0);
        let old = Target::new([0; 3]).unwrap();
        let target = Target::new([1280, 0, 0]).unwrap();
        let mut state = State::<()>::new(config);
        let expired = plan_until(&mut state, old, budget, Instant::now(), &mut output).unwrap();
        assert!(expired.deadline_reached && expired.pending && output.is_empty());
        let mut ticks = 0..20;
        let partial = plan_while(&mut state, old, budget, &mut output, true, || {
            ticks.next().is_some()
        })
        .unwrap();
        assert!(partial.deadline_reached && partial.visits == 20 && output.is_empty());

        let mut reference = State::<()>::new(config);
        let mut expected = Vec::new();
        loop {
            plan(&mut reference, target, budget, &mut output).unwrap();
            if output.is_empty() {
                break;
            }
            expected.extend(output.builds.requests().iter().map(|b| b.chunk));
            output.clear();
        }
        assert!(expected.len() > 7);

        let mut issued = Vec::new();
        for _ in 0..10000 {
            let mut ticks = 0..7;
            let stats = plan_while(&mut state, target, budget, &mut output, true, || {
                ticks.next().is_some()
            })
            .unwrap();
            issued.extend(output.builds.requests().iter().map(|b| b.chunk));
            output.clear();
            if !stats.deadline_reached {
                assert_eq!(issued.len(), expected.len());
                for (actual, wanted) in issued.iter().zip(expected) {
                    assert_eq!(*actual, wanted);
                }
                return;
            }
        }
        panic!("sliced planner did not finish discovery");
    }

    #[test]
    fn swap_wakes_only_the_moved_slot_missed_by_an_active_scan() {
        let mut schedule = Schedule::new(8);
        for old_len in 2..=8 {
            for start in 0..old_len {
                for remaining in 0..=old_len {
                    schedule.scan_index = start;
                    schedule.scan_remaining = remaining;
                    let new_len = old_len - 1;
                    let tail_pending =
                        (0..remaining).any(|offset| (start + offset) % old_len == new_len);
                    for position in 0..new_len {
                        let visited_after_swap = (0..remaining.min(new_len))
                            .any(|offset| (start + offset) % new_len == position);
                        assert_eq!(
                            schedule.scan_would_skip_swap(position, old_len),
                            tail_pending && !visited_after_swap,
                        );
                    }
                }
            }
        }
    }
}
