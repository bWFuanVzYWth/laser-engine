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
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }

    /// 求交；无交集时返回零尺寸，调用者须提供有效矩形。
    pub fn intersection(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        Self::new(
            x,
            y,
            (self.right().min(other.right()) - x).max(0.0),
            (self.bottom().min(other.bottom()) - y).max(0.0),
        )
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
