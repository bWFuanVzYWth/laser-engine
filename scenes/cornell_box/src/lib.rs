//! Cornell Box 的几何、相机、灯具与材质测量值。原始相机用七个窄带滤镜，本项目使用 CIE 标准观察者。
//! [Cornell 原始数据页存档](https://web.archive.org/web/20221201223530id_/https://www.graphics.cornell.edu/online/box/data.html)

mod blocks;
#[cfg(feature = "glass")]
pub mod glass;
mod light;
mod room;
pub mod spectra;

pub use light::{LIGHT_CORNER, LIGHT_EDGE_U, LIGHT_EDGE_V};

/// 针孔位置，单位为毫米。
pub const CAMERA_ORIGIN: [f32; 3] = [278.0, 273.0, -800.0];
/// 相机前向单位向量。
pub const CAMERA_FORWARD: [f32; 3] = [0.0, 0.0, 1.0];
/// 传感器右向半宽/焦距，含 Cornell 图像 X 轴方向。
pub const CAMERA_RIGHT: [f32; 3] = [-0.025 / (2.0 * 0.035), 0.0, 0.0];
/// 传感器上向半高/焦距。
pub const CAMERA_UP: [f32; 3] = [0.0, 0.025 / (2.0 * 0.035), 0.0];
/// shader 材质表长度，索引与三角形载荷一致。
pub const MATERIAL_COUNT: usize = 4;

const WHITE: u32 = 0;
const RED: u32 = 1;
const GREEN: u32 = 2;
/// 既发光又漫反射的灯面材质索引。
pub const LIGHT: u32 = 3;

#[derive(Clone, Copy)]
struct Quad {
    points: [[f32; 3]; 4],
    material: u32,
}

const fn quad(material: u32, points: [[f32; 3]; 4]) -> Quad {
    Quad { points, material }
}

fn triangulate(quad: Quad) -> [[[f32; 4]; 3]; 2] {
    [[0, 1, 2], [0, 2, 3]].map(|indices| {
        indices.map(|i| {
            let [x, y, z] = quad.points[i];
            [x, y, z, if i == 0 { quad.material as f32 } else { 0.0 }]
        })
    })
}

/// 返回房间和顶灯的三角形，坐标和材质编号与完整 Cornell Box 一致。
pub fn room_triangles() -> impl Iterator<Item = [[f32; 4]; 3]> {
    room::QUADS
        .into_iter()
        .chain([light::FACE])
        .flat_map(triangulate)
}

/// 按场景顺序拆分 CCW 三角形；各三角形首顶点 w 保存材质索引的 f32 值，其余为零。
pub fn triangles() -> impl Iterator<Item = [[f32; 4]; 3]> {
    room_triangles().chain(blocks::faces().flat_map(triangulate))
}

// 旧版沿用 Ray Tracing: The Rest of Your Life 的 Cornell 场景 RGB 参数。
// https://raytracing.github.io/books/RayTracingTheRestOfYourLife.html
/// RGB 材质的反射率和发射值，顺序与几何的材质索引一致。
pub const LEGACY_MATERIALS: [[[f32; 4]; 2]; 4] = [
    [[0.73, 0.73, 0.73, 0.0], [0.0; 4]],
    [[0.65, 0.05, 0.05, 0.0], [0.0; 4]],
    [[0.12, 0.45, 0.15, 0.0], [0.0; 4]],
    [[0.78, 0.78, 0.78, 0.0], [15.0, 15.0, 15.0, 0.0]],
];
