//! 只提取矢量轮廓，使用 em 单位、向下的 y 轴。字号和像素相位不参与缓存。
use super::{CacheKey, CacheKeyFlags, TextSystem};
use swash::zeno::{Command, Point};

/// 同一字体系统中的轮廓身份。保留字重、字体编号和合成斜体。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct OutlineKey(CacheKey);
const EM: f32 = 256.;
impl From<CacheKey> for OutlineKey {
    fn from(k: CacheKey) -> Self {
        let flags = (k.flags & CacheKeyFlags::FAKE_ITALIC) | CacheKeyFlags::DISABLE_HINTING;
        Self(CacheKey::new(k.font_id, k.glyph_id, EM, (0., 0.), k.font_weight, flags).0)
    }
}
pub use geometry2d::OutlineSegment;
fn em(p: Point) -> [f32; 2] {
    [p.x / EM, -p.y / EM]
}
fn line(out: &mut Vec<OutlineSegment>, a: Point, b: Point) {
    if a != b {
        out.push(OutlineSegment::Line([em(a), em(b)]));
    }
}
impl TextSystem {
    /// 读取未应用 hinting 的原始轮廓。无轮廓字形不添加任何线段。
    pub fn outline(&mut self, key: OutlineKey, out: &mut Vec<OutlineSegment>) {
        out.clear();
        let Some(path) = self
            .swash
            .get_outline_commands_uncached(&mut self.fonts, key.0)
        else {
            return;
        };
        let mut start = Point::new(0., 0.);
        let mut p = start;
        for cmd in path.iter().copied() {
            p = match cmd {
                Command::MoveTo(a) => {
                    line(out, p, start);
                    start = a;
                    a
                }
                Command::LineTo(a) => {
                    line(out, p, a);
                    a
                }
                Command::QuadTo(b, c) => {
                    out.push(OutlineSegment::Quadratic([p, b, c].map(em)));
                    c
                }
                Command::CurveTo(b, c, d) => {
                    out.push(OutlineSegment::Cubic([p, b, c, d].map(em)));
                    d
                }
                Command::Close => {
                    line(out, p, start);
                    start
                }
            }
        }
        line(out, p, start);
    }
}
