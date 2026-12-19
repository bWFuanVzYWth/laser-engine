//! 固定布局工具面板。绘制和命中共享逻辑坐标、裁剪与顺序。
//! 调用方在呈现后发布命中表，拖动期间保留按下时的区域，不保存业务回调。
use render2d::{
    Bounds, Color, DrawList, Point, Rect,
    text::{TextStyle, TextSystem},
};

/// 不透明的中性 sRGB 灰阶。
pub fn gray(v: u8) -> Color {
    Color::srgb8(v, v, v, 255)
}

/// 命中区域，携带业务命令及拖动起始几何。
#[derive(Clone, Copy, Debug)]
pub struct Hit<A> {
    pub action: A,
    pub rect: Rect,
    clip: Bounds,
    range: [f32; 2],
}
impl<A> Hit<A> {
    /// 在已发布的快照中由前往后查找。
    pub fn at(hits: &[Self], p: Point) -> Option<&Self> {
        hits.iter().rev().find(|h| h.clip.contains(p))
    }
    /// 允许指针移出，端点饱和。
    pub fn value(&self, p: Point) -> f32 {
        let [a, b] = self.range;
        a + (b - a) * ((p.x - self.rect.x) / self.rect.width.max(0.001)).clamp(0., 1.)
    }
}

/// 滑杆数值编辑缓冲。输入尚未确认时不修改业务值。
#[derive(Debug)]
pub struct NumberEdit<A> {
    pub key: A,
    pub buffer: String,
    replace: bool,
    range: [f32; 2],
}
impl<A> NumberEdit<A> {
    /// 初始值视为全选，首次键入时替换。
    pub fn new(key: A, value: f32, range: [f32; 2]) -> Self {
        Self {
            key,
            buffer: value.to_string(),
            replace: true,
            range,
        }
    }
    /// 只接受十进制数值字符，允许中间态。
    pub fn input(&mut self, c: char) {
        if !c.is_ascii_digit() && !matches!(c, '-' | '+' | '.' | 'e' | 'E') {
            return;
        }
        if self.replace {
            self.clear();
        }
        if self.buffer.len() < 14 {
            self.buffer.push(c);
        }
    }
    fn clear(&mut self) {
        self.replace = false;
        self.buffer.clear();
    }
    /// 删除一个字符或清空选区。
    pub fn backspace(&mut self) {
        if self.replace {
            self.clear();
        } else {
            self.buffer.pop();
        }
    }
    /// 拒绝非有限数，确认时才将值限定至业务范围。
    pub fn value(&self) -> Option<f32> {
        self.buffer
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(self.range[0], self.range[1]))
    }
}

/// 单帧工具面板。hot 来自上次发布或当前捕获，弹层不会点亮下层按钮。
pub struct Panel<'a, A> {
    pub draw: &'a mut DrawList,
    pub text: &'a mut TextSystem,
    pub hits: &'a mut Vec<Hit<A>>,
    pub clip: Rect,
    pub scale: f32,
    pub hot: Option<A>,
    pub accent: Color,
}
impl<A: Copy + Eq> Panel<'_, A> {
    /// 注册点击或拖动区域。
    pub fn hit(&mut self, r: Rect, action: A) {
        self.drag_region(action, r, r, [0., 1.]);
    }
    /// 将可按下的手柄与拖动数值对应的整条轨道分开。
    pub fn drag_region(&mut self, action: A, handle: Rect, track: Rect, range: [f32; 2]) {
        self.hits.push(Hit {
            action,
            rect: track,
            clip: handle.intersection(self.clip),
            range,
        });
    }
    /// 绘制面板色块。
    pub fn fill(&mut self, r: Rect, radius: f32, c: Color) {
        self.draw.canvas(self.clip).rounded_rect(r, radius, c);
    }
    /// 单行文本，align 取 0、0.5、1 分别对应左、中、右。
    pub fn label(&mut self, r: Rect, s: &str, size: f32, align: f32, c: Color) {
        let clip = self.clip.intersection(r);
        if clip.is_empty() || s.is_empty() {
            return;
        }
        let line_height = size * 1.45;
        let Ok(layout) = self.text.layout(
            s,
            65536.,
            TextStyle {
                font_size: size,
                line_height,
                raster_scale: self.scale,
                wrap: false,
                hinting: false,
            },
        ) else {
            return;
        };
        let snap = |v: f32| (v * self.scale).round() / self.scale;
        let pos = Point::new(
            snap(r.x + (r.width - layout.size()[0]) * align),
            snap(r.y + (r.height - line_height) * 0.5),
        );
        if let Some(line) = self.text.resolve(&layout) {
            self.draw.canvas(clip).text(&line, pos, c);
        }
    }
    /// 带选中状态的按钮。
    pub fn button(&mut self, r: Rect, s: &str, a: A, on: bool) {
        self.hit(r, a);
        self.fill(
            r,
            5.,
            gray(if self.hot == Some(a) {
                70
            } else if on {
                61
            } else {
                43
            }),
        );
        self.label(r, s, 13., 0.5, if on { self.accent } else { gray(222) });
    }
    /// 下拉框触发器。
    pub fn select(&mut self, r: Rect, s: &str, a: A) {
        self.hit(r, a);
        self.fill(r, 5., gray(if self.hot == Some(a) { 62 } else { 46 }));
        self.draw.canvas(self.clip).border(r, 5., 1., gray(76));
        self.label(
            Rect::new(r.x + 12., r.y, r.width - 40., r.height),
            s,
            14.,
            0.,
            gray(241),
        );
        self.label(
            Rect::new(r.right() - 30., r.y, 25., r.height),
            "∨",
            14.,
            0.5,
            gray(196),
        );
    }
    /// 右对齐的开关，整行可点。
    pub fn toggle(&mut self, r: Rect, s: &str, a: A, on: bool) {
        self.hit(r, a);
        self.label(
            r,
            s,
            14.,
            0.,
            gray(if self.hot == Some(a) { 255 } else { 212 }),
        );
        let y = r.y + r.height * 0.5 - 9.;
        self.fill(
            Rect::new(r.right() - 32., y, 32., 18.),
            9.,
            if on { self.accent } else { gray(83) },
        );
        self.fill(
            Rect::new(r.right() - if on { 16. } else { 30. }, y + 2., 14., 14.),
            7.,
            if on { gray(26) } else { gray(215) },
        );
    }
    /// 覆盖滑杆的读数区域，提供键盘编辑入口。
    pub fn number(&mut self, r: Rect, a: A, buffer: Option<&str>) {
        let field = Rect::new(r.right() - 98., r.y, 98., 22.);
        self.hit(field, a);
        if let Some(s) = buffer {
            self.fill(field, 3., gray(19));
            self.draw
                .canvas(self.clip)
                .border(field, 3., 1., self.accent);
            self.label(field.inset(3.), s, 12., 1., gray(239));
        } else if self.hot == Some(a) {
            self.fill(
                Rect::new(field.x, field.bottom(), field.width, 1.),
                0.,
                self.accent,
            );
        }
    }
    /// 数值滑杆，范围同时用于绘制和捕获。跨零范围从零向两侧填充。
    pub fn slider(
        &mut self,
        r: Rect,
        name: &str,
        a: A,
        value: f32,
        range: [f32; 2],
        readout: &str,
    ) {
        let [l, h] = range;
        let track = Rect::new(r.x + 5., r.bottom() - 20., r.width - 10., 20.);
        let frac = |v: f32| ((v - l) / (h - l).max(f32::EPSILON)).clamp(0., 1.);
        let x = track.x + track.width * frac(value);
        let base = track.x + track.width * frac(0.);
        let y = track.y + 9.;
        let label = Rect::new(r.x, r.y, r.width, 21.);
        self.label(label, name, 13., 0., gray(211));
        self.label(label, readout, 13., 1., self.accent);
        self.fill(Rect::new(track.x, y, track.width, 2.), 1., gray(80));
        if h <= l {
            return;
        }
        self.drag_region(a, Rect::new(r.x, track.y, r.width, 20.), track, range);
        self.fill(
            Rect::new(x.min(base), y, (x - base).abs(), 2.),
            1.,
            self.accent,
        );
        let rad = if self.hot == Some(a) { 6.5 } else { 5. };
        self.fill(
            Rect::new(x - rad, y + 1. - rad, 2. * rad, 2. * rad),
            rad,
            gray(236),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_input_commits_only_finite_values() {
        let mut e = NumberEdit::new((), 0., [-4., 4.]);
        for c in "-2.5".chars() {
            e.input(c);
        }
        assert_eq!(e.value(), Some(-2.5));
        e.input('e');
        assert_eq!(e.value(), None);
        e.input('1');
        assert_eq!(e.value(), Some(-4.));
        e.input('0');
        e.input('0');
        assert_eq!(e.value(), None);
    }
    #[test]
    fn frontmost_clip_and_captured_range() {
        let rect = Rect::new(10., 10., 100., 20.);
        let lower = Hit {
            rect,
            action: 1,
            clip: rect.into(),
            range: [-5., 5.],
        };
        let hits = [
            lower,
            Hit {
                action: 2,
                clip: rect.inset(5.).into(),
                ..lower
            },
        ];
        assert_eq!(Hit::at(&hits, Point::new(11., 15.)).unwrap().action, 1);
        assert_eq!(Hit::at(&hits, Point::new(60., 20.)).unwrap().action, 2);
        assert_eq!(lower.value(Point::new(60., 200.)), 0.);
        assert_eq!(lower.value(Point::new(-10., 200.)), -5.);
    }
}
