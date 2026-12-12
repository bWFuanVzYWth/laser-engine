//! 64×64 非零标签区域的最少同标签矩形划分，允许孔洞、多个分量和 T 形接缝。
//!
//! 标签为 `u16`，零值为空；需要保留完整 `u32` 材料的应用须在上层建立标签映射。
//! [`DenseLabels64`] 提供行主序输入，[`QuadLeaf64`] 提供无重叠、按边长对齐的
//! dyadic 正方形输入。输出矩形不受输入 LOD 限制，每个非零像素恰覆盖一次。
//!
//! 提取连接同色凹角的水平、竖直弦，以闭端点相交定义二分冲突图。
//! 不同标签的弦不相交，可在同一图上求最大独立集，再将选中切线扫描为矩形。
//! 数字区域归约见 [Ferrari 等（1984）](https://doi.org/10.1016/0734-189X(84)90139-7)。
//! 支持域为有限网格像素集合，不包含零宽障碍或任意实数坐标多边形。
//!
//! 若端点子图足以饱和非孤立竖弦，直接选取全部横弦和孤立竖弦。否则一次扫线
//! 构造双向邻接，固定度一规约的结果，再从剩余非孤立顶点较少的一侧贪心配对。
//! 分阶段搜索从同一侧出发，自由根在轮内共享访问标记。超出线性预算后从当前匹配
//! 接续最短增广路算法。
//! 最后一轮无增广时按交替可达性取最大独立集。匹配与规约参见
//! [Hopcroft、Karp（1973）](https://doi.org/10.1137/0202019)、
//! [Duff、Kaya、Uçar（2011）](https://doi.org/10.1145/2049673.2049677) 和
//! [度一与度二规约](https://doi.org/10.1007/s00453-020-00736-0)。
//!
//! 单标签叶子用行列占用位图直接提弦。其余叶子栅格化后与连续输入共用
//! 标签变化掩码，按 512-bit 逻辑块比较，无需 AVX-512。选中的弦直接标记横切
//! 范围和竖切事件。三个输出入口共用逐行合并，只访问发生变化的行。
//! 推广到边长 `n` 时，弦和相交格点均为 `O(n²)`，
//! 因而最坏时间上界仍为 `O(n³)`，工作空间为 `O(n²)`。
//!
//! 每个 worker 独占 [`SparseOptimalScratch64`]，内部不分配、不调度；所有数组
//! 已初始化并保留到所有者销毁。x86_64 上 scratch 约 119 KiB，按引用复用，
//! 核算 worker 栈、输入、输出和并发数量；移到堆上也需考虑构造时的栈临时值。
//! [`PackedRectangles64`] 是调用方持有的 SoA 输出；借用切片保留原内核的 AoS
//! 输出路径，供已有消费者及布局基准使用。输出顺序确定；不承诺跨版本保留具体最优切法。
//!
//! # 验证规范
//!
//! 以下是稀疏／连续输入的 borrowed、packed 与 sink 六个入口的验证目标。
//! 新的输入、选线和扫描尚未接入 Verus。旧实现的专用证明和反例需要重新装配。
//! 旧 CSR 与 HKDW 实现保留作差分测试和原有局部证明的参考。
//! 正式入口为 `cargo test -p rectangle_decomposition --test formal -- --ignored`。
//! 普通 Cargo 测试不运行证明器。
//!
//! ## 结果规范
//!
//! 记 `G = {0,...,63}²`，标签图为 `L: G -> u16`，背景为 0。
//! 矩形 `r` 表示整数闭开区域 `[x0,x1) × [y0,y1)`，记其单元集合为 `cells(r)`。
//! `Partition(L,R)` 定义为有限矩形序列 `R` 同时满足：
//!
//! - 每个 `r` 有 `0 <= x0 < x1 <= 64`、`0 <= y0 < y1 <= 64` 和非零 `value`。
//! - `p ∈ cells(r)` 蕴含 `r.value = L(p)`。
//! - 对每个 `p ∈ G`，`|{i | p ∈ cells(R[i])}| = if L(p) != 0 { 1 } else { 0 }`。
//!
//! 定义 `Opt(L) = min {|Q| | Partition(L,Q)}`；逐非零单元分解保证该最小值存在。
//! 所有成功入口应满足 `Partition(L,R) ∧ |R| = Opt(L)`；比较对象允许任意整数边界、
//! 孔洞、多个分量及 T 形接缝，不要求矩形保留输入 dyadic 分块。
//! 等价的最优性结论为 `∀Q, Partition(L,Q) ⇒ |R| <= |Q|`。
//! 推论为 `|R| <= |{p | L(p) != 0}| <= 4096`，空图当且仅当结果为空。
//!
//! ## 证明范围与优先级
//!
//! 1. **精确覆盖与输入边界**：两种输入须从同一 `L` 导出等价行区间与两轴弦；
//!    chord 与切线不改变标签域，扫描分区既不遗漏也不重叠。非法叶子在交付输出前拒绝。
//! 2. **容量、安全与终止**：全部合法输入都成功，不能以 `CapacityOverflow`、panic 或
//!    `invariant_failed` 退出；sink 返回错误除外。全部输入路径均应有界、无越界、
//!    算术溢出或非法移位。尤其须证明无检查的固定缓冲写入不会触及 abort 路径。
//! 3. **全局最优性**：完整提取同标签凹角间的内部轴向 chord；冲突图恰表示闭端点相交，
//!    端点饱和证书或最大匹配与等大覆盖给出最大独立集。还须证明离散几何归约的下界，
//!    以及实际扫描分区达到该下界；只证明独立集最大不能推出输出最优。
//!    归约直接按每个顶点的同色象限计数，不假设 Euler 公式、孔数或连通性。
//! 4. **表示与复用**：同一输入的 borrowed、成功 sink 与 packed 解码得到相同序列；
//!    按格线与起点排序的弦序列确定选线和实际扫描序列；
//!    相同 `L` 的叶子排列、合法分块和连续输入也得到相同序列。历史 scratch 内容不影响结果或错误。
//!
//! 证明应装配生产同源实现；独立 oracle、现有穷举测试及文献不是生产代码证明。
//! 特别不能将像素域到几何图的归约作为未说明的假设。
//! 生产路径通过 `verus_std_ext::compare32` 比较 32 个 u16，
//! 后续需验证调用方切片的长度、移位及边界 32 的拼接。
//! Rust 借用、标准库／编译器与足够的宿主栈空间属于可信边界；
//! 交付驱动需按实际调用顺序记录回调参数和返回事件。
//! 调用方标签映射、sink 自身及其分配行为不在内核结论中。sink 须逐次终止并正常返回，
//! panic／进程退出不属于错误返回或复用保证。性能和无堆分配约束需另行审查及实测。
//!
//! ## 待重新装配的证明
//!
//! 占用位图进位与相邻标签边界提弦等价，分段只读本次有效的表示。闭端点扫线保持
//! 双向邻接一致。端点判定及度一规约保留最优值。搜索预算只在完整增广之间
//! 退出，接续时匹配仍对称。两种搜索都需要证明终止及最后一轮的可达闭包。
//! 选线只需满足最大性和确定性，旧实现的规范极值覆盖不再是中间契约。
//! 重新装配还需连接几何下界、实际扫描、六个入口的输出与失败后复用。
//!
//! ```
//! use rectangle_decomposition::{DenseLabels64, PackedRectangles64, SparseOptimalScratch64};
//! let mut labels = DenseLabels64::new();
//! labels.rows_mut()[0][0] = 7;
//! let mut scratch = SparseOptimalScratch64::new();
//! let mut output = PackedRectangles64::new();
//! scratch.decompose_labels_packed(&labels, &mut output)?;
//! assert_eq!(output.labels(), &[7]);
//! # Ok::<(), rectangle_decomposition::SparseQuadError>(())
//! ```

#[path = "optimal_fixed.rs"]
mod fixed;
#[cfg(any(test, verus_only))]
#[path = "optimal_graph.rs"]
mod graph;
#[cfg(any(test, verus_only))]
#[path = "optimal_greedy.rs"]
mod greedy;
#[cfg(any(test, verus_only))]
#[path = "optimal_hk.rs"]
mod hk;
#[path = "optimal_kernel.rs"]
mod kernel;
#[cfg(any(test, verus_only))]
#[path = "optimal_matching.rs"]
mod matching;
#[cfg(any(test, verus_only))]
#[path = "optimal_search.rs"]
mod search;
#[path = "optimal_sparse.rs"]
mod sparse;
#[path = "optimal_types.rs"]
mod types;

pub use sparse::{DenseLabels64, QuadLeaf64, SparseOptimalScratch64, SparseQuadError};
pub use types::{PackedRectangles64, RangeU8, Rectangle};

pub(crate) use crate::index::*;
