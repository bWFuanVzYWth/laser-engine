use geometry2d::*;
use std::ops::Range;
/// linear sRGB、premultiplied alpha；HDR 策略由调用者决定。
///
/// 构造函数不裁剪颜色；场景校验要求各分量有限、alpha 位于 `0..=1`，RGB 可超出 SDR 范围。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Color(
    /// 已预乘的 `[r, g, b, a]`。
    pub [f32; 4],
);

impl Color {
    /// 不透明线性白。
    pub const WHITE: Self = Self([1.0; 4]);
    /// 全零透明色。
    pub const TRANSPARENT: Self = Self([0.0; 4]);

    /// 从未预乘的线性 RGB 与 alpha 构造，在线性域预乘。
    pub const fn linear(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self([r * a, g * a, b * a, a])
    }

    /// 从未预乘的 8 位 sRGB 与线性 alpha 解码，再在线性域预乘。
    pub fn srgb8(r: u8, g: u8, b: u8, a: u8) -> Self {
        let [r, g, b] = [r, g, b].map(color::srgb8::decode);
        Self::linear(r, g, b, a as f32 / 255.)
    }

    /// 同时缩放 RGB 与 alpha；乘数不裁剪，调用者维持有效 alpha。
    pub fn opacity(self, alpha: f32) -> Self {
        Self(self.0.map(|v| v * alpha))
    }

    fn valid(self) -> bool {
        self.0.into_iter().all(f32::is_finite) && (0.0..=1.0).contains(&self.0[3])
    }
}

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
#[derive(Clone, Copy, Debug)]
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

/// 引用对应连续实例数组的有序批次；range 以实例索引计，右端不含。
#[derive(Clone, Debug, PartialEq)]
pub enum DrawOp {
    /// 同裁剪的形状批次。
    Shapes {
        /// [`DrawList::shapes`] 中的实例范围。
        range: Range<u32>,
        /// 逻辑像素裁剪区域。
        clip: Rect,
    },
    /// 一组共同填充的闭合轮廓。
    Path {
        /// [DrawList::segments] 中的有向边范围。
        range: Range<usize>,
        /// 预乘填充色。
        color: Color,
        /// 逻辑像素裁剪区域。
        clip: Rect,
    },
    /// 同图片与裁剪的纹理批次。
    Images {
        /// [`DrawList::images`] 中的实例范围。
        range: Range<u32>,
        /// 此批次共用的图片身份。
        image: ImageKey,
        /// 逻辑像素裁剪区域。
        clip: Rect,
    },
    #[cfg(feature = "text")]
    /// 同裁剪的文字请求；GPU 准备时可因 atlas 页而拆批。
    Glyphs {
        /// [`DrawList::glyphs`] 中的请求范围。
        range: Range<u32>,
        /// 逻辑像素裁剪区域。
        clip: Rect,
    },
}

/// 透明绘制保持登记顺序，仅合并相邻兼容状态。
#[derive(Default)]
pub struct DrawList {
    ops: Vec<DrawOp>,
    shapes: Vec<Shape>,
    segments: Vec<OutlineSegment>,
    images: Vec<Image>,
    #[cfg(feature = "text")]
    glyphs: Vec<GlyphRequest>,
}

impl DrawList {
    /// 创建未预留容量的空列表。
    pub fn new() -> Self {
        Self::default()
    }
    /// 清空本帧内容并保留各数组容量。
    pub fn clear(&mut self) {
        self.ops.clear();
        self.shapes.clear();
        self.segments.clear();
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
    pub fn canvas(&mut self, clip: Rect) -> Canvas<'_> {
        Canvas { list: self, clip }
    }

    /// 校验几何、颜色和 glyph 密度；不解析图片键、字体键或 GPU 兼容性。
    pub fn validate(&self) -> Result<(), SceneError> {
        for op in &self.ops {
            let clip = match op {
                DrawOp::Path { range, color, clip } => {
                    if !color.valid() || !closed(&self.segments[range.clone()]) {
                        return Err(SceneError::InvalidGeometry);
                    }
                    clip
                }
                DrawOp::Shapes { clip, .. } | DrawOp::Images { clip, .. } => clip,
                #[cfg(feature = "text")]
                DrawOp::Glyphs { clip, .. } => clip,
            };
            if !clip.valid() {
                return Err(SceneError::InvalidGeometry);
            }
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

fn closed(segments: &[OutlineSegment]) -> bool {
    let mut contour = None;
    for segment in segments {
        let points = segment.points();
        if points.iter().flatten().any(|x| !x.is_finite()) {
            return false;
        }
        let (start, prev) = contour.unwrap_or((points[0], points[0]));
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
    clip: Rect,
}

impl<'a> Canvas<'a> {
    /// 填充逻辑像素路径。每个轮廓须连续并显式闭合，端点精确相等。
    /// 外轮廓方向一致，孔洞反向。调用方保证轮廓无自交或相互交叉。
    /// [DrawList::validate] 校验闭合与有限性，不计算拓扑。
    pub fn fill_path(&mut self, segments: &[OutlineSegment], color: Color) {
        if segments.is_empty() || self.clip.is_empty() {
            return;
        }
        let start = self.list.segments.len();
        self.list.segments.extend_from_slice(segments);
        self.list.ops.push(DrawOp::Path {
            range: start..self.list.segments.len(),
            color,
            clip: self.clip,
        });
    }
    /// 使用 `[-2²⁴, 2²⁴]` 的有限逻辑裁剪；大坐标场景可用 [`DrawList::canvas`] 指定范围。
    pub fn new(list: &'a mut DrawList) -> Self {
        Self {
            list,
            clip: Rect::new(-16_777_216.0, -16_777_216.0, 33_554_432.0, 33_554_432.0),
        }
    }

    /// 借用一个与父裁剪求交的子画布，结束借用后父裁剪仍有效。
    pub fn clipped(&mut self, rect: Rect) -> Canvas<'_> {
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

    /// 填充平行四边形。传入原点和两条有向边，顶点由 GPU 展开。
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
