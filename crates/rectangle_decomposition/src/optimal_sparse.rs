//! 六个入口共用选线和扫描，借用输出、外部 packed 输出与 sink 的所有权彼此独立。

use super::fixed::FixedVec;
use super::kernel::{Chord, ChordBuffer, MatchingScratch};
use super::types::{PackedRectangles64, RangeU8, Rectangle};
pub use crate::error::SparseQuadError;
use crate::{AREA, SIDE};
use core::num::NonZeroU16;

#[path = "optimal_dense.rs"]
mod dense;
#[path = "optimal_scan.rs"]
mod scan;
pub use dense::DenseLabels64;

type Plane = [u64; SIDE];
type Chords = ChordBuffer<Chord>;
type Output = FixedVec<Rectangle, AREA>;
const EMPTY: Rectangle = Rectangle {
    value: 0,
    x: RangeU8::new(0, 0),
    y: RangeU8::new(0, 0),
};

/// 64×64 切面上的非零正方形叶子。
///
/// `lod` 表示正方形边长的 log2，`size = 1 << lod`。`value` 为非零 label，
/// 0 始终表示隐式 background。
///
/// 规范输入域：`lod <= 6`，`u`、`v` 均为 `size` 的倍数，
/// `u + size <= 64`、`v + size <= 64`（按数学整数计算）。叶子覆盖的单元集合两两不交，
/// 相同标签也不能重叠；允许任意排列和空列表。覆盖处的标签为 `value`，其余单元为 0。
/// 公共字段不建立这些不变量，分解入口须在执行期校验。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct QuadLeaf64 {
    /// 正方形左边界；须按 `1 << lod` 对齐。
    pub u: u8,
    /// 正方形上边界；须按 `1 << lod` 对齐。
    pub v: u8,
    /// 边长的 log2，合法范围为 `0..=6`。
    pub lod: u8,
    /// 由调用方映射的非零合并标签。
    pub value: NonZeroU16,
}

/// 固定容量的最优矩形分解工作区。
///
/// 可以放在 worker 栈上复用；对象较大，调用时传递 `&mut`，避免按值传递。
///
/// # 契约
///
/// 全部入口共用 [`crate::optimal`] 的 `Partition` 与 `Opt` 规范。
/// 任意 `DenseLabels64` 和满足 [`QuadLeaf64`] 输入域的列表，在 sink 均成功时成功，
/// 内核的 `CapacityOverflow` 对这些输入不可达；sink 可原样返回任意错误变体。
/// 非法列表返回对应输入错误，不调用 sink；同时违反多项约束时不约定错误优先级。
/// 输入不变，成功及任意错误返回后均可直接再次调用任何分解入口，无需 reset。
/// 借用结果只在当前 scratch 借用期内有效；不承诺保留失败前的内部结果。
/// 相同输入及相同 sink 行为在任意正常返回历史之后产生相同序列与错误，不依赖残留缓存。
/// 固定数组只允许读取本次已写入或由有效长度／占用位明确保留的内容。
pub struct SparseOptimalScratch64 {
    input: LeafRaster,
    solver: Solver,
    rectangles: Output,
}

/// 叶子转换为两轴占用位图或通用标签图。每次加载都重写即将发布的表示。
struct LeafRaster {
    rows: Plane,
    columns: Plane,
    labels: DenseLabels64,
}

/// 扫描前持有本次输入的只读借用。单标签叶子只需为非空段保留一个标签。
#[derive(Clone, Copy)]
enum Source<'a> {
    Single {
        rows: &'a Plane,
        columns: &'a Plane,
        value: u16,
    },
    Dense(&'a DenseLabels64),
}

struct Solver {
    horizontal: Chords,
    vertical: Chords,
    matching: MatchingScratch,
    layout: Layout,
}

/// 行分段和横切线是直接掩码，竖切线只标记开始和结束的行。
/// changed 必须包含标签变化、横切和竖切事件所在的全部行。
struct Layout {
    breaks: Plane,
    blocked: Plane,
    toggles: Plane,
    changed: u64,
}

/// 只在布局和标签图对应且本次选线完成后创建。扫描期间不再修改两者。
struct Scan<'a> {
    source: Source<'a>,
    layout: &'a Layout,
}

impl Default for SparseOptimalScratch64 {
    fn default() -> Self {
        Self::new()
    }
}

impl SparseOptimalScratch64 {
    /// 创建可独占复用的内联工作区。构造和分解均不分配堆内存。
    #[must_use]
    pub const fn new() -> Self {
        let empty = Chord {
            line: 0,
            start: 0,
            end: 0,
        };
        Self {
            input: LeafRaster {
                rows: [0; SIDE],
                columns: [0; SIDE],
                labels: DenseLabels64::new(),
            },
            solver: Solver {
                horizontal: FixedVec::new(empty),
                vertical: FixedVec::new(empty),
                matching: MatchingScratch::new(),
                layout: Layout {
                    breaks: [0; SIDE],
                    blocked: [0; SIDE],
                    toggles: [0; SIDE],
                    changed: 0,
                },
            },
            rectangles: FixedVec::new(EMPTY),
        }
    }

    /// 内联工作区的总字节数，不含输入、外部输出和调用栈临时值。
    pub const fn retained_bytes(&self) -> usize {
        size_of::<Self>()
    }

    /// 将无重叠的方形叶子分解为最少的同标签矩形。返回切片借用自工作区。
    ///
    /// # Errors
    /// 越界、未按边长对齐、LOD 超出范围或重叠时返回输入错误。失败后可以直接复用。
    pub fn decompose_borrowed(
        &mut self,
        leaves: &[QuadLeaf64],
    ) -> Result<&[Rectangle], SparseQuadError> {
        let source = self.input.load(leaves)?;
        self.solver.prepare(source).borrowed(&mut self.rectangles)
    }

    /// 直接分解行主序切面，返回切片借用自工作区。任意标签图均合法。
    pub fn decompose_labels_borrowed(
        &mut self,
        labels: &DenseLabels64,
    ) -> Result<&[Rectangle], SparseQuadError> {
        self.solver
            .prepare(Source::Dense(labels))
            .borrowed(&mut self.rectangles)
    }

    /// 直接写入调用方的 packed 输出，先清空旧内容，成功时返回写入数量。
    ///
    /// # Errors
    /// 输入错误同 [`Self::decompose_borrowed`]，失败时输出为空。
    pub fn decompose_packed(
        &mut self,
        leaves: &[QuadLeaf64],
        output: &mut PackedRectangles64,
    ) -> Result<usize, SparseQuadError> {
        output.clear();
        let source = self.input.load(leaves)?;
        self.solver.prepare(source).packed(output)
    }

    /// 清空调用方的 packed 输出，直接写入连续标签切面的分解结果并返回数量。
    pub fn decompose_labels_packed(
        &mut self,
        labels: &DenseLabels64,
        output: &mut PackedRectangles64,
    ) -> Result<usize, SparseQuadError> {
        output.clear();
        self.solver.prepare(Source::Dense(labels)).packed(output)
    }

    /// 按 [`Self::decompose_borrowed`] 的顺序逐个交付矩形，返回成功调用次数。
    /// 不写入内部输出数组，sink 的资源和副作用由调用方管理。
    ///
    /// # Errors
    /// 非法输入不会调用 sink。第 k 次调用出错时立即原样返回错误，只调用到第 k 个
    /// 矩形为止，已发生的副作用不回滚。工作区可以继续复用。
    pub fn decompose_into<F>(
        &mut self,
        leaves: &[QuadLeaf64],
        sink: F,
    ) -> Result<usize, SparseQuadError>
    where
        F: FnMut(Rectangle) -> Result<(), SparseQuadError>,
    {
        let source = self.input.load(leaves)?;
        self.solver.prepare(source).write(sink)
    }

    /// 按 [`Self::decompose_labels_borrowed`] 的顺序逐个交付矩形，返回成功调用次数。
    ///
    /// # Errors
    /// sink 的首错停止、前缀和复用语义同 [`Self::decompose_into`]。
    pub fn decompose_labels_into<F>(
        &mut self,
        labels: &DenseLabels64,
        sink: F,
    ) -> Result<usize, SparseQuadError>
    where
        F: FnMut(Rectangle) -> Result<(), SparseQuadError>,
    {
        self.solver.prepare(Source::Dense(labels)).write(sink)
    }
}

impl Solver {
    fn prepare<'a>(&'a mut self, source: Source<'a>) -> Scan<'a> {
        self.extract(source);
        self.matching
            .select_maximum_independent_set(&self.horizontal, &self.vertical);
        self.layout
            .select(&self.horizontal, &self.vertical, &self.matching);
        Scan {
            source,
            layout: &self.layout,
        }
    }
}
