pub use color::{
    Coverage, DisplayLinearBt709, LinearBt709, Opacity, PremulLinearBt709 as Color, Srgb8,
    Transmittance,
};
use geometry2d::*;
use std::ops::Range;

/// GPU renderer 签发的图片身份，含所属 renderer 与槽代次，不能跨 renderer 使用。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ImageKey {
    pub(crate) owner: u64,
    pub(crate) slot: u32,
    pub(crate) generation: u32,
}

/// 矩形或圆角边框实例；圆角半径由渲染阶段限制到短边的一半。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    /// 平行四边形的原点与两条边，存在时 rect 为包围盒。
    pub basis: Option<[Point; 3]>,
    /// 外轮廓的逻辑像素范围。
    pub rect: Rect,
    /// 非负圆角半径。
    pub radius: f32,
    /// 向内的边框宽度；零表示填充。
    pub border: f32,
    /// 预乘线性颜色。
    pub color: Color,
}

/// 纹理矩形实例；采样与颜色约定由 GPU 边界维护。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Image {
    /// 仍有效的 renderer 图片键。
    pub key: ImageKey,
    /// 目标逻辑范围。
    pub rect: Rect,
    /// 归一化纹理坐标范围，可超出 `0..=1`，寻址由 sampler 决定。
    pub uv: Rect,
    /// 与采样结果逐分量相乘的预乘线性颜色。
    pub tint: Color,
}

#[cfg(feature = "text")]
/// 待栅格化的 glyph；缓存键必须与生成它的文字系统一同解释。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphRequest {
    /// 包含字体、大小和 subpixel bin 的局部栅格键。
    pub cache_key: crate::text::CacheKey,
    /// 签发缓存键的文字系统身份。
    pub font_set: crate::text::TextSystemId,
    /// 每逻辑像素对应的栅格密度，必须有限且为正。
    pub scale: f32,
    /// 逻辑基线位置，字形轮廓以它为原点。
    pub origin: Point,
    /// 字形的预乘线性颜色。
    pub color: Color,
}

/// 闭合路径的内部判定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillRule {
    /// 绕数非零。反向内环产生孔洞。
    NonZero,
    /// 绕数为奇数。同向内环也产生孔洞。
    EvenOdd,
}
/// 路径着色方式。宽度采用逻辑像素。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathStyle {
    /// 填充显式闭合的轮廓。
    Fill(FillRule),
    /// 圆头圆角等宽描边，允许开放路径。
    Stroke(f32),
}

/// 引用对应连续实例数组的有序批次；range 以实例索引计，右端不含。
#[derive(Clone, Debug, PartialEq)]
pub enum DrawOp {
    /// 不重叠的相邻色块。积分后整体与背景合成一次。
    Partition {
        /// [DrawList::faces] 中的范围。
        range: Range<usize>,
        /// 公共裁剪。
        clip: Bounds,
    },
    /// 同裁剪的形状批次。
    Shapes {
        /// [`DrawList::shapes`] 中的实例范围。
        range: Range<u32>,
        /// 逻辑像素裁剪区域。
        clip: Bounds,
    },
    /// 一组共同着色的轮廓。
    Path {
        /// [DrawList::segments] 中的有向边范围。
        range: Range<usize>,
        /// 填充规则或描边参数。
        style: PathStyle,
        /// 预乘填充色。
        color: Color,
        /// 逻辑像素裁剪区域。
        clip: Bounds,
    },
    /// 同图片与裁剪的纹理批次。
    Images {
        /// [`DrawList::images`] 中的实例范围。
        range: Range<u32>,
        /// 此批次共用的图片身份。
        image: ImageKey,
        /// 逻辑像素裁剪区域。
        clip: Bounds,
    },
    #[cfg(feature = "text")]
    /// 同裁剪的文字请求。
    Glyphs {
        /// [`DrawList::glyphs`] 中的请求范围。
        range: Range<u32>,
        /// 逻辑像素裁剪区域。
        clip: Bounds,
    },
}

/// 透明绘制保持登记顺序，仅合并相邻兼容状态。
#[derive(Default, Clone, PartialEq)]
pub struct DrawList {
    ops: Vec<DrawOp>,
    shapes: Vec<Shape>,
    segments: Vec<OutlineSegment>,
    faces: Vec<(Range<usize>, Color)>,
    images: Vec<Image>,
    #[cfg(feature = "text")]
    glyphs: Vec<GlyphRequest>,
}

impl DrawList {
    /// 创建未预留容量的空列表。
    pub fn new() -> Self {
        Self::default()
    }
    /// 在预算内保存独立场景快照并复用已有容量。空间不足时清空快照，原场景不变。
    pub fn try_snapshot(&mut self, source: &Self, budget: usize) -> bool {
        fn copy<T: Clone>(dst: &mut Vec<T>, src: &[T], left: &mut usize) -> bool {
            if std::mem::size_of_val(src) > *left {
                return false;
            }
            dst.clear();
            if dst.try_reserve_exact(src.len()).is_err() {
                return false;
            }
            let Some(rest) = left.checked_sub(dst.capacity() * size_of::<T>()) else {
                return false;
            };
            *left = rest;
            dst.extend_from_slice(src);
            true
        }
        let mut left = budget;
        let ok = copy(&mut self.ops, &source.ops, &mut left)
            && copy(&mut self.shapes, &source.shapes, &mut left)
            && copy(&mut self.faces, &source.faces, &mut left)
            && copy(&mut self.segments, &source.segments, &mut left)
            && copy(&mut self.images, &source.images, &mut left);
        #[cfg(feature = "text")]
        let ok = ok && copy(&mut self.glyphs, &source.glyphs, &mut left);
        if !ok {
            *self = Self::default();
        }
        ok
    }
    #[cfg(feature = "text")]
    /// 仅字形请求变化且各批次索引保持不变时，返回涵盖变化的最小连续区间。
    pub fn glyph_changes(&self, next: &Self) -> Option<Range<usize>> {
        if self.ops != next.ops
            || self.glyphs.len() != next.glyphs.len()
            || self.shapes != next.shapes
            || self.faces != next.faces
            || self.segments != next.segments
            || self.images != next.images
        {
            return None;
        }
        let mut diff = self.glyphs.iter().zip(&next.glyphs);
        let first = diff.position(|(a, b)| a != b)?;
        // 大范围变动直接交给完整编译。
        let last = diff
            .rposition(|(a, b)| a != b)
            .map_or(first, |i| first + i + 1);
        Some(first..last + 1)
    }

    /// 最后一个非形状操作之后的批次起点。尾部只依赖形状数组和操作自身的裁剪。
    pub fn shape_tail(&self) -> usize {
        self.ops
            .iter()
            .rposition(|op| !matches!(op, DrawOp::Shapes { .. }))
            .map_or(0, |i| i + 1)
    }

    /// 比较去掉末尾形状批次的场景。比较所有被引用数组，不能只比较操作中的范围。
    pub fn same_before_shapes(&self, other: &Self) -> bool {
        fn prefix(list: &DrawList) -> (&[DrawOp], &[Shape]) {
            let end = list.shape_tail();
            let count = match list.ops.get(end) {
                Some(DrawOp::Shapes { range, .. }) => range.start as usize,
                _ => list.shapes.len(),
            };
            (&list.ops[..end], &list.shapes[..count])
        }
        #[cfg(feature = "text")]
        if self.glyphs != other.glyphs {
            return false;
        }
        prefix(self) == prefix(other)
            && self.faces == other.faces
            && self.segments == other.segments
            && self.images == other.images
    }
    /// 清空本帧内容并保留各数组容量。
    pub fn clear(&mut self) {
        self.ops.clear();
        self.shapes.clear();
        self.segments.clear();
        self.faces.clear();
        self.images.clear();
        #[cfg(feature = "text")]
        self.glyphs.clear();
    }
    /// 按登记顺序读取批次，不可按材质全局重排。
    pub fn ops(&self) -> &[DrawOp] {
        &self.ops
    }
    /// 连续形状数组，顺序由 [`Self::ops`] 引用。
    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }
    /// 每项为简单闭合面的边范围及预乘色。
    pub fn faces(&self) -> &[(Range<usize>, Color)] {
        &self.faces
    }
    /// 所有路径的逻辑像素坐标，保留原始曲线阶数。
    pub fn segments(&self) -> &[OutlineSegment] {
        &self.segments
    }
    /// 连续图片数组，顺序由 [`Self::ops`] 引用。
    pub fn images(&self) -> &[Image] {
        &self.images
    }
    /// 数组保留容量的字节数，不含分配器开销及外部资源。
    pub fn retained_bytes(&self) -> usize {
        let bytes = self.ops.capacity() * size_of::<DrawOp>()
            + self.faces.capacity() * size_of::<(Range<usize>, Color)>()
            + self.segments.capacity() * size_of::<OutlineSegment>()
            + self.shapes.capacity() * size_of::<Shape>()
            + self.images.capacity() * size_of::<Image>();
        #[cfg(feature = "text")]
        let bytes = bytes + self.glyphs.capacity() * size_of::<GlyphRequest>();
        bytes
    }
    #[cfg(feature = "text")]
    /// 连续 glyph 请求数组，顺序由 [`Self::ops`] 引用。
    pub fn glyphs(&self) -> &[GlyphRequest] {
        &self.glyphs
    }

    /// 借用列表并设置初始逻辑裁剪；不在此处校验几何。
    pub fn canvas(&mut self, clip: impl Into<Bounds>) -> Canvas<'_> {
        Canvas {
            list: self,
            clip: clip.into(),
        }
    }

    /// 校验几何、颜色和 glyph 密度；不解析图片键、字体键或 GPU 兼容性。
    pub fn validate(&self) -> Result<(), SceneError> {
        for op in &self.ops {
            let clip = match op {
                DrawOp::Path {
                    range,
                    style,
                    color,
                    clip,
                } => {
                    if !color.valid() || !valid_path(&self.segments[range.clone()], *style) {
                        return Err(SceneError::InvalidGeometry);
                    }
                    clip
                }
                DrawOp::Partition { clip, .. }
                | DrawOp::Shapes { clip, .. }
                | DrawOp::Images { clip, .. } => clip,
                #[cfg(feature = "text")]
                DrawOp::Glyphs { clip, .. } => clip,
            };
            if !clip.valid() {
                return Err(SceneError::InvalidGeometry);
            }
        }
        if self.faces.iter().any(|(range, color)| {
            !color.valid()
                || !valid_path(
                    &self.segments[range.clone()],
                    PathStyle::Fill(FillRule::NonZero),
                )
        }) {
            return Err(SceneError::InvalidGeometry);
        }
        if self.shapes.iter().any(|s| {
            !s.rect.valid()
                || !s.radius.is_finite()
                || s.radius < 0.0
                || !s.border.is_finite()
                || s.border < 0.0
                || !s.color.valid()
        }) || self
            .images
            .iter()
            .any(|i| !i.rect.valid() || !i.uv.valid() || !i.tint.valid())
        {
            return Err(SceneError::InvalidGeometry);
        }
        #[cfg(feature = "text")]
        if self.glyphs.iter().any(|g| {
            !g.origin.x.is_finite()
                || !g.origin.y.is_finite()
                || !g.color.valid()
                || !g.scale.is_finite()
                || g.scale <= 0.0
        }) {
            return Err(SceneError::InvalidGeometry);
        }
        Ok(())
    }
}

fn valid_path(segments: &[OutlineSegment], style: PathStyle) -> bool {
    let stroke = matches!(style, PathStyle::Stroke(_));
    if let PathStyle::Stroke(width) = style
        && (!width.is_finite() || width <= 0.)
    {
        return false;
    }
    let mut contour = None;
    for segment in segments {
        let points = segment.points();
        if points.iter().flatten().any(|x| !x.is_finite()) {
            return false;
        }
        let (start, prev) = contour.unwrap_or((points[0], points[0]));
        if stroke {
            continue;
        }
        if prev != points[0] {
            return false;
        }
        let end = points[points.len() - 1];
        contour = (end != start).then_some((start, end));
    }
    contour.is_none()
}

/// 向借用列表追加操作；子画布的裁剪只在该借用期间生效。
///
/// 完全位于裁剪外的形状和图片不登记；文字保留到 GPU 准备再按墨迹边界剔除。
/// 几何与颜色的完整有效性由 [`DrawList::validate`] 在输入边界检查。
pub struct Canvas<'a> {
    list: &'a mut DrawList,
    clip: Bounds,
}

impl<'a> Canvas<'a> {
    /// 相邻色块共用一个合成步骤。每个面是简单闭合路径，调用方保证面内部互不重叠。
    /// 面之间允许共享直线或曲线。需要透明叠放的路径应分别调用 fill_path。
    pub fn fill_partition(&mut self, faces: &[(&[OutlineSegment], Color)]) {
        if self.clip.is_empty() {
            return;
        }
        let start = self.list.faces.len();
        for &(edges, color) in faces {
            if edges.is_empty() {
                continue;
            }
            let first = self.list.segments.len();
            self.list.segments.extend_from_slice(edges);
            self.list
                .faces
                .push((first..self.list.segments.len(), color));
        }
        if self.list.faces.len() > start {
            self.list.ops.push(DrawOp::Partition {
                range: start..self.list.faces.len(),
                clip: self.clip,
            });
        }
    }
    /// 使用非零绕数填充。各轮廓须连续且显式闭合。
    pub fn fill_path(&mut self, segments: &[OutlineSegment], color: Color) {
        self.fill_path_with_rule(segments, FillRule::NonZero, color);
    }
    /// 按指定规则填充，允许自交和重叠。每个轮廓的末端须与起点精确相等。
    pub fn fill_path_with_rule(
        &mut self,
        segments: &[OutlineSegment],
        rule: FillRule,
        color: Color,
    ) {
        self.path(segments, PathStyle::Fill(rule), color);
    }
    /// 以正的逻辑宽度描边。端点不连续处另起子路径，回到起点时闭合。
    pub fn stroke_path(&mut self, segments: &[OutlineSegment], width: f32, color: Color) {
        self.path(segments, PathStyle::Stroke(width), color);
    }
    fn path(&mut self, segments: &[OutlineSegment], style: PathStyle, color: Color) {
        if segments.is_empty() || self.clip.is_empty() {
            return;
        }
        let start = self.list.segments.len();
        self.list.segments.extend_from_slice(segments);
        self.list.ops.push(DrawOp::Path {
            range: start..self.list.segments.len(),
            style,
            color,
            clip: self.clip,
        });
    }
    /// 使用 `[-2²⁴, 2²⁴]` 的有限逻辑裁剪；大坐标场景可用 [`DrawList::canvas`] 指定范围。
    pub fn new(list: &'a mut DrawList) -> Self {
        Self {
            list,
            clip: Rect::new(-16_777_216.0, -16_777_216.0, 33_554_432.0, 33_554_432.0).into(),
        }
    }

    /// 借用一个与父裁剪求交的子画布，结束借用后父裁剪仍有效。
    pub fn clipped(&mut self, rect: impl Into<Bounds>) -> Canvas<'_> {
        Canvas {
            list: self.list,
            clip: self.clip.intersection(rect),
        }
    }

    /// 追加填充矩形；无可见面积时不登记。
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        self.rounded_rect(rect, 0.0, color);
    }

    /// 追加圆角填充，半径以逻辑像素计且须非负。
    pub fn rounded_rect(&mut self, rect: Rect, radius: f32, color: Color) {
        self.shape(Shape {
            basis: None,
            rect,
            radius,
            border: 0.0,
            color,
        });
    }

    /// 追加向内圆角边框；宽度为零采用填充语义。
    pub fn border(&mut self, rect: Rect, radius: f32, width: f32, color: Color) {
        self.shape(Shape {
            basis: None,
            rect,
            radius,
            border: width,
            color,
        });
    }

    /// 填充平行四边形。传入原点和两条有向边，由 GPU 积分四条边。
    pub fn parallelogram(&mut self, origin: Point, u: Point, v: Point, color: Color) {
        let rect = Rect::new(
            origin.x + u.x.min(0.) + v.x.min(0.),
            origin.y + u.y.min(0.) + v.y.min(0.),
            u.x.abs() + v.x.abs(),
            u.y.abs() + v.y.abs(),
        );
        self.shape(Shape {
            rect,
            basis: Some([origin, u, v]),
            color,
            radius: 0.,
            border: 0.,
        });
    }
    fn shape(&mut self, shape: Shape) {
        if shape.rect.intersection(self.clip).is_empty() {
            return;
        }
        let start = self.list.shapes.len() as u32;
        self.list.shapes.push(shape);
        if let Some(DrawOp::Shapes { range, clip }) = self.list.ops.last_mut()
            && *clip == self.clip
        {
            range.end = start + 1;
        } else {
            self.list.ops.push(DrawOp::Shapes {
                range: start..start + 1,
                clip: self.clip,
            });
        }
    }

    /// 追加纹理矩形；`uv` 为归一化范围，tint 与采样结果逐分量相乘。
    pub fn image(&mut self, key: ImageKey, rect: Rect, uv: Rect, tint: Color) {
        if rect.intersection(self.clip).is_empty() {
            return;
        }
        let start = self.list.images.len() as u32;
        self.list.images.push(Image {
            key,
            rect,
            uv,
            tint,
        });
        if let Some(DrawOp::Images { range, image, clip }) = self.list.ops.last_mut()
            && *image == key
            && *clip == self.clip
        {
            range.end = start + 1;
        } else {
            self.list.ops.push(DrawOp::Images {
                range: start..start + 1,
                image: key,
                clip: self.clip,
            });
        }
    }

    #[cfg(feature = "text")]
    /// 追加字形，并给每个基线叠加逻辑 `origin`；不在此处栅格化或逐字裁剪。
    pub fn glyphs(&mut self, glyphs: &[crate::text::PositionedGlyph], origin: Point, color: Color) {
        if glyphs.is_empty() || self.clip.is_empty() {
            return;
        }
        let start = self.list.glyphs.len() as u32;
        self.list.glyphs.extend(glyphs.iter().map(|g| GlyphRequest {
            cache_key: g.cache_key,
            font_set: g.font_set,
            scale: g.scale,
            origin: Point::new(origin.x + g.origin.x, origin.y + g.origin.y),
            color,
        }));
        let end = self.list.glyphs.len() as u32;
        if let Some(DrawOp::Glyphs { range, clip }) = self.list.ops.last_mut()
            && *clip == self.clip
        {
            range.end = end;
        } else {
            self.list.ops.push(DrawOp::Glyphs {
                range: start..end,
                clip: self.clip,
            });
        }
    }

    #[cfg(feature = "text")]
    /// 追加布局字形；`origin` 为布局左上角的逻辑位置。
    pub fn text(&mut self, layout: &crate::text::LayoutRef<'_>, origin: Point, color: Color) {
        self.glyphs(layout.glyphs(), origin, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stroke_requires_finite_positive_width_and_accepts_open_curves() {
        let mut list = DrawList::new();
        let edge = OutlineSegment::Quadratic([[0., 0.], [0., 1.], [1., 1.]]);
        for width in [0., -1., f32::INFINITY, f32::NAN, 0.125] {
            list.clear();
            Canvas::new(&mut list).stroke_path(&[edge], width, Color::WHITE);
            assert_eq!(list.validate().is_ok(), width == 0.125);
        }
    }
    #[test]
    fn path_requires_finite_closed_contours() {
        use OutlineSegment::*;
        let mut list = DrawList::new();
        for edge in [
            Line([[0., 0.], [1., 0.]]),
            Quadratic([[0., 0.], [f32::NAN, 0.], [0., 0.]]),
        ] {
            list.clear();
            Canvas::new(&mut list).fill_path(&[edge], Color::WHITE);
            assert!(list.validate().is_err());
        }
        list.clear();
        assert!(list.segments().is_empty());
        assert!(list.validate().is_ok());
    }
    #[test]
    fn touching_rectangles_have_one_hit_owner() {
        let p = Point::new(10.0, 5.0);
        assert!(!Rect::new(0.0, 0.0, 10.0, 10.0).contains(p));
        assert!(Rect::new(10.0, 0.0, 10.0, 10.0).contains(p));
    }

    #[test]
    fn nested_clip_preserves_fractional_endpoints() {
        let outer = Rect::new(0., 0., 99.9, 99.9);
        let inner = Rect::new(16.3, 16.3, 100., 100.);
        let mut list = DrawList::new();
        let mut canvas = list.canvas(outer);
        let mut child = canvas.clipped(inner);
        child.fill_rect(Rect::new(outer.right(), 20., 1., 1.), Color::WHITE);
        child.fill_rect(inner, Color::WHITE);
        assert_eq!(list.shapes.len(), 1);
        let DrawOp::Shapes { clip, .. } = list.ops[0] else {
            panic!()
        };
        assert_eq!(clip.max, Point::new(outer.right(), outer.bottom()));
        assert_eq!(clip.intersection(inner), clip);
        assert!(!clip.contains(Point::new(outer.right(), 20.)));
        assert!(!clip.contains(Point::new(20., outer.bottom())));
        assert!(clip.contains(inner.origin()));
    }

    #[test]
    fn nested_clip_is_scoped() {
        let mut list = DrawList::new();
        let mut canvas = list.canvas(Rect::new(0.0, 0.0, 100.0, 100.0));
        canvas
            .clipped(Rect::new(0.0, 0.0, 10.0, 10.0))
            .fill_rect(Rect::new(20.0, 20.0, 10.0, 10.0), Color::WHITE);
        canvas.fill_rect(Rect::new(20.0, 20.0, 10.0, 10.0), Color::WHITE);
        assert_eq!(list.shapes.len(), 1);
    }

    #[test]
    fn image_splits_shape_batches_without_reordering() {
        let mut list = DrawList::new();
        let mut canvas = Canvas::new(&mut list);
        let rect = Rect::new(0.0, 0.0, 10.0, 10.0);
        canvas.fill_rect(rect, Color::WHITE);
        canvas.image(
            ImageKey {
                owner: 0,
                slot: 0,
                generation: 0,
            },
            rect,
            Rect::new(0.0, 0.0, 1.0, 1.0),
            Color::WHITE,
        );
        canvas.fill_rect(rect, Color::WHITE);
        assert!(matches!(
            list.ops.as_slice(),
            [
                DrawOp::Shapes { .. },
                DrawOp::Images { .. },
                DrawOp::Shapes { .. }
            ]
        ));
    }
}
