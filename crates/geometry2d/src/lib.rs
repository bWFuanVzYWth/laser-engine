/// 逻辑像素坐标；x 向右，y 向下。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    /// 水平位置。
    pub x: f32,
    /// 垂直位置。
    pub y: f32,
}

impl Point {
    /// 直接保存坐标，不校验有限性。
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// 逻辑像素矩形；内部几何须有限且尺寸非负，外部输入使用 [`Self::checked`]。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// 左边界。
    pub x: f32,
    /// 上边界。
    pub y: f32,
    /// 水平跨度，可为零。
    pub width: f32,
    /// 垂直跨度，可为零。
    pub height: f32,
}

impl Rect {
    /// 直接保存几何，不校验有限性或尺寸。
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// 拒绝非有限的边界、负尺寸及相加溢出的右／下边界。
    pub fn checked(x: f32, y: f32, width: f32, height: f32) -> Result<Self, SceneError> {
        let rect = Self::new(x, y, width, height);
        if rect.valid() {
            Ok(rect)
        } else {
            Err(SceneError::InvalidGeometry)
        }
    }

    /// 检查有限边界与非负尺寸，允许空矩形。
    pub fn valid(self) -> bool {
        [
            self.x,
            self.y,
            self.width,
            self.height,
            self.right(),
            self.bottom(),
        ]
        .into_iter()
        .all(f32::is_finite)
            && self.width >= 0.0
            && self.height >= 0.0
    }

    /// 右边界，不执行溢出校验。
    pub const fn right(self) -> f32 {
        self.x + self.width
    }
    /// 下边界，不执行溢出校验。
    pub const fn bottom(self) -> f32 {
        self.y + self.height
    }
    /// 任一尺寸不为正时无面积。
    pub const fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    /// 半开区域，避免相邻控件共边同时命中。
    pub fn contains(self, point: Point) -> bool {
        Bounds::from(self).contains(point)
    }

    /// 返回半开交集的端点。继续裁剪时保留端点，避免从宽高重建右下界。
    pub fn intersection(self, other: impl Into<Bounds>) -> Bounds {
        Bounds::from(self).intersection(other)
    }

    /// 向内收缩，正值最多收至中心；负值向外扩张。
    pub fn inset(self, amount: f32) -> Self {
        let x = amount.min(self.width * 0.5);
        let y = amount.min(self.height * 0.5);
        Self::new(
            self.x + x,
            self.y + y,
            (self.width - 2.0 * x).max(0.0),
            (self.height - 2.0 * y).max(0.0),
        )
    }

    /// 左上角逻辑位置。
    pub const fn origin(self) -> Point {
        Point::new(self.x, self.y)
    }
}

/// 逻辑坐标下的半开裁剪范围。有效端点有限且按轴有序，允许空集。
/// 布局使用 [`Rect`]，裁剪、命中与提交共用同一对端点。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    /// 包含的左上界。
    pub min: Point,
    /// 不包含的右下界。
    pub max: Point,
}

impl From<Rect> for Bounds {
    fn from(rect: Rect) -> Self {
        Self {
            min: rect.origin(),
            max: Point::new(rect.right(), rect.bottom()),
        }
    }
}

impl Bounds {
    /// 检查端点有限且未反转。
    pub fn valid(self) -> bool {
        [self.min.x, self.min.y, self.max.x, self.max.y]
            .into_iter()
            .all(f32::is_finite)
            && self.min.x <= self.max.x
            && self.min.y <= self.max.y
    }

    /// 任一轴无跨度即为空集。
    pub fn is_empty(self) -> bool {
        self.min.x >= self.max.x || self.min.y >= self.max.y
    }

    /// 与布局矩形使用相同的半开命中规则。
    pub fn contains(self, p: Point) -> bool {
        self.min.x <= p.x && p.x < self.max.x && self.min.y <= p.y && p.y < self.max.y
    }

    /// 仅选择已有端点。未重叠的轴折叠到零宽度。
    pub fn intersection(self, other: impl Into<Self>) -> Self {
        let other = other.into();
        let min = Point::new(self.min.x.max(other.min.x), self.min.y.max(other.min.y));
        let max = Point::new(
            self.max.x.min(other.max.x).max(min.x),
            self.max.y.min(other.max.y).max(min.y),
        );
        Self { min, max }
    }

    /// 转回布局尺寸时宽高可能舍入。后续裁剪应继续使用原端点。
    pub fn to_rect(self) -> Rect {
        Rect::new(
            self.min.x,
            self.min.y,
            self.max.x - self.min.x,
            self.max.y - self.min.y,
        )
    }
}

/// CPU 场景校验失败，不包含外部图片或 GPU 资源错误。
#[derive(Debug, thiserror::Error)]
pub enum SceneError {
    /// 非有限几何、负尺寸／半径／边宽、无效 alpha 或非正 glyph 密度。
    #[error("2D 几何或颜色超出有效范围")]
    InvalidGeometry,
}

/// 有向路径段，按参数递增排列控制点。坐标单位由调用方指定。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OutlineSegment {
    /// 两端点。
    Line([[f32; 2]; 2]),
    /// 起点、控制点、终点。
    Quadratic([[f32; 2]; 3]),
    /// 起点、两个控制点、终点。
    Cubic([[f32; 2]; 4]),
}

impl OutlineSegment {
    /// 两端点和全部中间控制点。
    pub fn points(&self) -> &[[f32; 2]] {
        match self {
            Self::Line(p) => p,
            Self::Quadratic(p) => p,
            Self::Cubic(p) => p,
        }
    }
}
