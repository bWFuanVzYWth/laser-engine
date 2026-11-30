//! 发行域由作用域生命周期区分，同域的 DAG 由已验证的单调编号区分。
use crate::identity::Counter;
use crate::{
    BuiltRegion, Child, DagView, DenseRegion, Error, HashDag, HitBehavior, NodeAddress, NodeDiff,
    NodeIdx, Ray, RaySample, RaycastResult, RootId, SetCell, SubtreeState, UniformFill, ZOrder20x3,
};
use std::marker::PhantomData;

type Brand<'id> = PhantomData<fn(&'id ()) -> &'id ()>;

/// 独占发行器。应用在启动时进入一次 scope，可在作用域内分别移动和销毁任意 DAG。
/// 根及缓存身份可比所属 DAG 活得更久，最多保留到发行域结束。
///
/// ```compile_fail
/// use svdag::DagOwners;
/// DagOwners::scope(|mut a| {
///     let root = a.create().unwrap().root();
///     DagOwners::scope(|mut b| b.create().unwrap().root_child(root));
/// });
/// ```
pub struct DagOwners<'id> {
    counter: Counter,
    brand: Brand<'id>,
}

impl DagOwners<'_> {
    /// 建立一个新域；闭包的返回值可以带出与本域身份无关的数据。
    pub fn scope<T>(run: impl for<'id> FnOnce(DagOwners<'id>) -> T) -> T {
        run(DagOwners {
            counter: Counter::new(),
            brand: PhantomData,
        })
    }
}
impl<'id> DagOwners<'id> {
    /// 发行一个默认根为空值 0 的 DAG。编号或分配耗尽时返回错误；已消费编号永久保留。
    pub fn create(&mut self) -> Result<Dag<'id>, Error> {
        Ok(Dag {
            core: HashDag::new(&mut self.counter)?,
            brand: self.brand,
        })
    }
}

/// 十层 64 叉持久化 DAG，独占编辑，发布的根可并行借用读取。
pub struct Dag<'id> {
    core: HashDag,
    brand: Brand<'id>,
}

/// 快照句柄。复制只复制键，独立持有必须 fork，非默认根可显式释放。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Root<'id>(RootId, Brand<'id>);

/// 与层级和槽号一起作为缓存键，身份不保活节点。
///
/// ```compile_fail
/// use svdag::{DagOwners, NodeIdx};
/// DagOwners::scope(|mut a| a.create().unwrap().node_identity(0, NodeIdx::ZERO).ok());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeIdentity<'id>(crate::read::NodeIdentity, Brand<'id>);

impl<'id> Dag<'id> {
    /// 原生层数。
    pub const DEPTH: u8 = HashDag::DEPTH;
    /// 每轴坐标位数。
    pub const AXIS_BITS: u8 = HashDag::AXIS_BITS;
    /// 每节点子槽数。
    pub const FANOUT: usize = HashDag::FANOUT;

    /// 返回根与各层可上传的连续数组。十层借用的建立成本固定，不复制节点数据。
    pub fn view(&self, root: Root<'id>) -> Result<DagView<'_>, Error> {
        self.core.view(root.0)
    }

    /// 返回由实例保活且不能单独释放的默认 root；初始值为零。
    pub const fn root(&self) -> Root<'id> {
        Root(self.core.root(), self.brand)
    }

    /// 读取 root 的直接子节点。
    ///
    /// # Errors
    ///
    /// root 属于其他实例或句柄已失效时返回错误。
    pub fn root_child(&self, root: Root<'id>) -> Result<Child, Error> {
        self.core.root_child(root.0)
    }

    /// 当前保留的堆后备字节数，按池、root 和 scratch 的实际容量合计。
    ///
    /// 包含去重表控制区和对齐，释放节点后保留的空槽仍计入；
    /// 不含实例自身、allocator 元数据、进程栈和设备内存。
    pub fn retained_bytes(&self) -> usize {
        self.core.retained_bytes()
    }

    /// 复制 root 引用，返回新的 root 句柄。
    ///
    /// # Errors
    ///
    /// root 属于其他实例、失效、节点缺失、引用溢出或容量申请失败时返回错误。
    /// 先准备 root 槽与回收容量；失败不会增加节点引用。
    pub fn fork_root(&mut self, root: Root<'id>) -> Result<Root<'id>, Error> {
        self.core.fork_root(root.0).map(|key| Root(key, self.brand))
    }

    /// 释放非默认 root。
    ///
    /// # Errors
    ///
    /// root 属于其他实例、默认 root、失效、版本饱和或内部节点缺失时返回错误。
    /// 版本饱和时保留 root 及其全部节点引用，调用方仍可读取或写入该 root。
    pub fn release_root(&mut self, root: Root<'id>) -> Result<(), Error> {
        self.core.release_root(root.0)
    }

    /// 查询存活节点的稳定内容身份，用于跨编辑的派生缓存。
    ///
    /// 相同内容在仍存活时复用原身份；释放后重新插入允许获得新身份。
    /// 不遍历子树、不分配内存，缓存应另行限制容量。
    ///
    /// # Errors
    ///
    /// 原生层越界或节点已失活时返回错误。
    pub fn node_identity(&self, level: u8, index: NodeIdx) -> Result<NodeIdentity<'id>, Error> {
        self.core
            .node_identity(level, index)
            .map(|key| NodeIdentity(key, self.brand))
    }

    /// 读取 `pools[lod][idx]` 节点的 64 个子槽位；lod 是树层级而非空间边长指数。
    ///
    /// 子节点为 `Ptr(i)` 时，`i` 指向 pools[lod-1]。
    ///
    /// # Errors
    ///
    /// LOD 越界或节点不存在时返回错误。
    pub fn children_of(&self, lod: u8, idx: NodeIdx) -> Result<[Child; 64], Error> {
        self.core.children_of(lod, idx)
    }

    /// 读取指定 root 的单点数据。
    ///
    /// # Errors
    ///
    /// root 失效或 DAG 内部 Ptr 指向缺失节点时返回错误。
    pub fn value_at(&self, root: Root<'id>, path: ZOrder20x3) -> Result<u32, Error> {
        self.core.value_at(root.0, path)
    }

    /// 按非降序 Morton 路径读取到等长输出；内核不分配、不调度。
    ///
    /// 复用共享空间前缀的祖先，重复路径广播同一结果；栈空间与 DAG 深度成正比。
    /// 顺序、长度和 root 错误在写输出前返回；内部结构错误可能留下部分输出，
    /// 只有整体成功后才能消费。空批仍验证 root 和输出长度。
    pub fn values_at(
        &self,
        root: Root<'id>,
        paths: &[ZOrder20x3],
        output: &mut [u32],
    ) -> Result<(), Error> {
        self.core.values_at(root.0, paths, output)
    }

    /// 分类同一空间 LOD 的有序区域，输出形状与失败语义同 [`Self::values_at`]。
    ///
    /// `lod` 为边长指数 `0..=20`；每个 path 向下对齐到所属区域，重复区域只分类一次。
    /// 奇数 LOD 借用节点检查对应八槽，沿用同值叶折叠的 canonical 约束。
    /// 空批仍验证 root、LOD 和输出长度。
    pub fn subtrees_at(
        &self,
        root: Root<'id>,
        paths: &[ZOrder20x3],
        lod: u8,
        output: &mut [SubtreeState],
    ) -> Result<(), Error> {
        self.core.subtrees_at(root.0, paths, lod, output)
    }

    /// 查询指定 root 中指定子树。
    ///
    /// # Errors
    ///
    /// root 失效、LOD 越界或 DAG 内部 Ptr 指向缺失节点时返回错误。
    pub fn subtree_at(
        &self,
        root: Root<'id>,
        path: ZOrder20x3,
        lod: u8,
    ) -> Result<SubtreeState, Error> {
        self.core.subtree_at(root.0, path, lod)
    }

    /// 读取指定 root 中指定子树的原始 child。
    /// `lod` 是空间边长的二进制指数；原生子树只接受 0..20 的偶数。
    ///
    /// 这是给上层只读快照与 GPU 打包使用的结构性接口。`Leaf(value)` 的含义仍完全由
    /// 上层解释，SVDAG 不保留空、空气、材质或渲染语义。
    ///
    /// # Errors
    ///
    /// root 失效、LOD 越界或 DAG 内部 Ptr 指向缺失节点时返回错误。
    pub fn subtree_child(
        &self,
        root: Root<'id>,
        path: ZOrder20x3,
        lod: u8,
    ) -> Result<Child, Error> {
        self.core.subtree_child(root.0, path, lod)
    }

    /// 已初始化的物理节点数组，包括不可达的空闲槽。借用期间禁止编辑；两数组同长。
    /// 数据采用共享读取 ABI，不含 RC、去重表或日志；调用方负责设备复制和版本交接。
    /// # Errors
    /// level 不在 0..10 时返回错误。
    pub fn node_arrays(
        &self,
        level: u8,
    ) -> Result<(&[crate::NodeValues], &[crate::NodeMask]), Error> {
        self.core.node_arrays(level)
    }

    /// 读取存活节点中的一个子槽位，level 为 0..10 的 64 叉池层级。
    /// # Errors
    /// 层级、槽位越界或节点不存活时返回错误。
    pub fn child_of(&self, level: u8, index: NodeIdx, slot: u8) -> Result<Child, Error> {
        self.core.child_of(level, index, slot)
    }

    /// 展开对齐区域到 x 最快、其次 y 和 z 的完整密集输出；不分配、不调度。
    ///
    /// `lod` 为边长指数 `0..=20`，每轴起点须按边长对齐，输出恰好 `2^(3lod)` 项。
    /// 输入形状和 root 错误在写输出前返回；内部结构错误可能留下部分结果。
    pub fn decode_region(
        &self,
        root: Root<'id>,
        path: ZOrder20x3,
        lod: u8,
        output: &mut [u32],
    ) -> Result<(), Error> {
        self.core.decode_region(root.0, path, lod, output)
    }

    /// 展开对齐区域内的一张材料平面；形状和失败语义同 [`Self::decode_region`]。
    ///
    /// `axis` 为法线轴 `0..3`，`plane` 为区域内该轴的坐标；输出恰好 `2^(2lod)` 项，
    /// 列沿 `(axis + 1) % 3`，行沿 `(axis + 2) % 3`。仅遍历与平面相交的子区域。
    pub fn decode_plane(
        &self,
        root: Root<'id>,
        path: ZOrder20x3,
        lod: u8,
        axis: u8,
        plane: usize,
        output: &mut [u32],
    ) -> Result<(), Error> {
        self.core
            .decode_plane(root.0, path, lod, axis, plane, output)
    }

    /// 同步修改单点数据。`cells` 须按 `path` 非降序，同坐标采用最后一项。
    /// 空批次保持原值；所有输入和值在调用结束后均不保留借用。
    ///
    /// # Errors
    ///
    /// root 失效或属于其他实例、输入未排序、节点缺失、容量或引用计数耗尽、
    /// 分配失败时返回错误；失败保持原 root。
    pub fn set_cells(&mut self, root: Root<'id>, cells: &[SetCell]) -> Result<(), Error> {
        self.core.set_cells(root.0, cells)
    }

    /// 同步填充均匀区域。`fills` 按对齐后的 `path` 升序且互不重叠。
    /// `path` 按各项 `lod` 向下对齐；空批次保持原值。
    /// 奇数空间 LOD 按序展开八个原生子树，复用实例持有的深度有界候选缓冲。
    /// root 身份与输入约束在资源准备前检查，输入错误不增加保留容量。
    ///
    /// # Errors
    ///
    /// root 失效或属于其他实例、LOD 越界、区域重叠或未排序、节点缺失、
    /// 容量或引用计数耗尽、分配失败时返回错误；失败保持原 root。
    pub fn fill_uniform(&mut self, root: Root<'id>, fills: &[UniformFill]) -> Result<(), Error> {
        self.core.fill_uniform(root.0, fills)
    }

    /// 导入已并行构建的局部结果并一次发布；不重新扫描 dense，也不隐藏调度。
    ///
    /// 每个区域内的局部唯一节点自底向上翻译一次；同一 LocalTree 用于多个区域时分别翻译。
    /// 全局完整内容去重、折叠和 RC 规则与其他写入一致。
    /// 有序区域共用祖先路由。旧 root／快照保持存活到候选完成；失败不改变原 root，已增长
    /// 的容量不回滚。导入翻译 scratch 归 HashDag 所有，并计入 retained_bytes。
    /// # Errors
    /// root 无效、局部结果未成功构建、输入顺序／对齐／重叠不合法，或节点、容量／引用计数
    /// 耗尽和分配失败时返回对应 Error。root 与全部输入约束在资源准备前检查。
    pub fn set_built_regions(
        &mut self,
        root: Root<'id>,
        regions: &[BuiltRegion<'_>],
    ) -> Result<(), Error> {
        self.core.set_built_regions(root.0, regions)
    }

    /// 同步写入完整 Z-order 稠密区域；输入约束见 [`DenseRegion`]。
    ///
    /// 空批次保持原值。每个原生层保留一个 64 槽累积器和相邻节点缓存，
    /// 更高奇数空间 LOD 的八个原生子树按序构建，不保留整层子节点或展开描述。
    /// 同一原生叶内的 LOD0/1 条目合并修改一次，未覆盖的槽保持原值。
    /// 构造引用、池增长和去重存储仍与新唯一节点数量有关。
    /// root 身份与输入约束在资源准备前检查，输入错误不增加保留容量。
    ///
    /// # Errors
    ///
    /// root 失效或属于其他实例、LOD 越界、值数量不匹配、区域不合法、
    /// 节点缺失、容量或引用计数耗尽、分配失败时返回错误；失败保持原 root。
    pub fn set_dense_regions(
        &mut self,
        root: Root<'id>,
        regions: &[DenseRegion<'_>],
    ) -> Result<(), Error> {
        self.core.set_dense_regions(root.0, regions)
    }

    /// 沿 root 遍历一条射线，使用与 [`Self::raycast_batch`] 相同的内核。
    ///
    /// 方向在校验后归一化，体素坐标范围为每轴 `0..2^20`。均匀叶只回调一次；
    /// 返回 [`HitBehavior::Pass`] 跳过整个叶。root 内的方向与距离量化为 40 bit 小数，
    /// 边界时间相等时按 X、Y、Z 顺序推进；极小非零方向保留一个量化单位。
    /// 单条最多访问 8192 个均匀叶，之后仍需继续则返回 [`crate::AbortReason::SafetyExhausted`]。
    /// 非有限、负射程及无效方向由 [`RaycastResult::InvalidInput`] 表达；
    /// 射程还须满足 [`Ray::max_t`] 的数值支持域。
    ///
    /// # Errors
    ///
    /// root 属于其他实例或已失效时返回错误，且不调用 predicate；节点损坏由
    /// [`RaycastResult::Aborted`] 表达，不与 root 生命周期错误混用。
    pub fn raycast<F>(
        &self,
        root: Root<'id>,
        ray: Ray,
        predicate: F,
    ) -> Result<RaycastResult, Error>
    where
        F: FnMut(RaySample) -> HitBehavior,
    {
        self.core.raycast(root.0, ray, predicate)
    }

    /// 按输入顺序完整遍历每条射线，将结果写入调用者持有的等长 output。
    ///
    /// 先校验 root 与长度；失败时不修改 output、不调用 predicate。单条非法输入写入
    /// [`RaycastResult::InvalidInput`] 后继续后续射线。回调携带输入下标，同一条射线完成后
    /// 才处理下一条；不分配、不调度，不重排有状态回调。每条射线只保留深度有界的祖先缓存。
    /// DDA 的均匀叶跳过、距离与轴序约定见 [`Self::raycast`]。
    ///
    /// # Errors
    ///
    /// root 属于其他实例、已失效或 output 长度不等于 rays 长度时返回错误。
    pub fn raycast_batch<F>(
        &self,
        root: Root<'id>,
        rays: &[Ray],
        output: &mut [RaycastResult],
        predicate: F,
    ) -> Result<(), Error>
    where
        F: FnMut(usize, RaySample) -> HitBehavior,
    {
        self.core.raycast_batch(root.0, rays, output, predicate)
    }
}
impl NodeDiff {
    /// 计算两个保活根的物理可达节点集合差。已在旧根任意位置出现的节点均可跳过上传。
    pub fn between<'id>(
        &mut self,
        dag: &Dag<'id>,
        before: Root<'id>,
        after: Root<'id>,
    ) -> Result<&[NodeAddress], Error> {
        self.between_raw(&dag.core, before.0, after.0)
    }
}

/// 单一默认根的独占体素页。根和槽身份始终由页自身持有，可直接嵌入其它所有者。
pub struct DagPage {
    core: HashDag,
}

impl DagPage {
    /// 创建全零页。
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            core: HashDag::new(&mut Counter::new())?,
        })
    }

    /// 借用页内的物理布局，写入前必须结束借用。
    pub fn view(&self) -> DagView<'_> {
        self.core
            .view(self.core.root())
            .expect("default root is live")
    }

    /// 按非降序 Morton 路径写入，失败时保留原值。
    pub fn set_cells(&mut self, cells: &[SetCell]) -> Result<(), Error> {
        self.core.set_cells(self.core.root(), cells)
    }

    /// 节点池、去重表和写入缓存保留的堆空间。
    pub fn retained_bytes(&self) -> usize {
        self.core.retained_bytes()
    }
}
