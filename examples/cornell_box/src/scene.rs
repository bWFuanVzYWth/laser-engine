/// 针孔位置，单位为毫米。
pub const CAMERA_ORIGIN: [f32; 3] = [278.0, 273.0, -800.0];
/// 相机前向单位向量。
pub const CAMERA_FORWARD: [f32; 3] = [0.0, 0.0, 1.0];
/// 传感器右向半宽/焦距，含 Cornell 图像 X 轴方向。
pub const CAMERA_RIGHT: [f32; 3] = [-0.025 / (2.0 * 0.035), 0.0, 0.0];
/// 传感器上向半高/焦距。
pub const CAMERA_UP: [f32; 3] = [0.0, 0.025 / (2.0 * 0.035), 0.0];
/// 矩形光源的采样原点，单位为毫米。
pub const LIGHT_CORNER: [f32; 3] = [343.0, 548.8, 227.0];
/// 光源第一条边，和 V 一起确定单面法线方向。
pub const LIGHT_EDGE_U: [f32; 3] = [0.0, 0.0, 105.0];
/// 光源第二条边，单位为毫米。
pub const LIGHT_EDGE_V: [f32; 3] = [-130.0, 0.0, 0.0];
/// 按四边形顺序各拆两个三角形后的 primitive 数量。
pub const TRIANGLE_COUNT: usize = QUADS.len() * 2;
/// shader 材质表长度，索引与三角形载荷一致。
pub const MATERIAL_COUNT: usize = MATERIALS.len();

const WHITE: u32 = 0;
const RED: u32 = 1;
const GREEN: u32 = 2;
/// 既发光又漫反射的灯面材质索引。
pub const LIGHT: u32 = 3;

const MATERIALS: [[[f32; 4]; 2]; 4] = [
    [[0.73, 0.73, 0.73, 0.0], [0.0; 4]],
    [[0.65, 0.05, 0.05, 0.0], [0.0; 4]],
    [[0.12, 0.45, 0.15, 0.0], [0.0; 4]],
    [[0.78, 0.78, 0.78, 0.0], [15.0, 15.0, 15.0, 0.0]],
];

const fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

const LIGHT_B: [f32; 3] = add(LIGHT_CORNER, LIGHT_EDGE_U);
const LIGHT_C: [f32; 3] = add(LIGHT_B, LIGHT_EDGE_V);
const LIGHT_D: [f32; 3] = add(LIGHT_CORNER, LIGHT_EDGE_V);
pub const LIGHT_EMISSION: [f32; 4] = MATERIALS[LIGHT as usize][1];

struct Quad {
    points: [[f32; 3]; 4],
    material: u32,
}

const fn quad(material: u32, points: [[f32; 3]; 4]) -> Quad {
    Quad { points, material }
}

const QUADS: [Quad; 19] = [
    quad(
        WHITE,
        [
            [552.8, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 559.2],
            [549.6, 0.0, 559.2],
        ],
    ),
    quad(
        WHITE,
        [
            [556.0, 548.8, 0.0],
            [556.0, 548.8, 559.2],
            LIGHT_B,
            LIGHT_CORNER,
        ],
    ),
    quad(
        WHITE,
        [[556.0, 548.8, 559.2], [0.0, 548.8, 559.2], LIGHT_C, LIGHT_B],
    ),
    quad(
        WHITE,
        [[0.0, 548.8, 559.2], [0.0, 548.8, 0.0], LIGHT_D, LIGHT_C],
    ),
    quad(
        WHITE,
        [
            [0.0, 548.8, 0.0],
            [556.0, 548.8, 0.0],
            LIGHT_CORNER,
            LIGHT_D,
        ],
    ),
    quad(
        WHITE,
        [
            [549.6, 0.0, 559.2],
            [0.0, 0.0, 559.2],
            [0.0, 548.8, 559.2],
            [556.0, 548.8, 559.2],
        ],
    ),
    quad(
        GREEN,
        [
            [0.0, 0.0, 559.2],
            [0.0, 0.0, 0.0],
            [0.0, 548.8, 0.0],
            [0.0, 548.8, 559.2],
        ],
    ),
    quad(
        RED,
        [
            [552.8, 0.0, 0.0],
            [549.6, 0.0, 559.2],
            [556.0, 548.8, 559.2],
            [556.0, 548.8, 0.0],
        ],
    ),
    quad(LIGHT, [LIGHT_CORNER, LIGHT_B, LIGHT_C, LIGHT_D]),
    quad(
        WHITE,
        [
            [130.0, 165.0, 65.0],
            [82.0, 165.0, 225.0],
            [240.0, 165.0, 272.0],
            [290.0, 165.0, 114.0],
        ],
    ),
    quad(
        WHITE,
        [
            [290.0, 0.0, 114.0],
            [290.0, 165.0, 114.0],
            [240.0, 165.0, 272.0],
            [240.0, 0.0, 272.0],
        ],
    ),
    quad(
        WHITE,
        [
            [130.0, 0.0, 65.0],
            [130.0, 165.0, 65.0],
            [290.0, 165.0, 114.0],
            [290.0, 0.0, 114.0],
        ],
    ),
    quad(
        WHITE,
        [
            [82.0, 0.0, 225.0],
            [82.0, 165.0, 225.0],
            [130.0, 165.0, 65.0],
            [130.0, 0.0, 65.0],
        ],
    ),
    quad(
        WHITE,
        [
            [240.0, 0.0, 272.0],
            [240.0, 165.0, 272.0],
            [82.0, 165.0, 225.0],
            [82.0, 0.0, 225.0],
        ],
    ),
    quad(
        WHITE,
        [
            [423.0, 330.0, 247.0],
            [265.0, 330.0, 296.0],
            [314.0, 330.0, 456.0],
            [472.0, 330.0, 406.0],
        ],
    ),
    quad(
        WHITE,
        [
            [423.0, 0.0, 247.0],
            [423.0, 330.0, 247.0],
            [472.0, 330.0, 406.0],
            [472.0, 0.0, 406.0],
        ],
    ),
    quad(
        WHITE,
        [
            [472.0, 0.0, 406.0],
            [472.0, 330.0, 406.0],
            [314.0, 330.0, 456.0],
            [314.0, 0.0, 456.0],
        ],
    ),
    quad(
        WHITE,
        [
            [314.0, 0.0, 456.0],
            [314.0, 330.0, 456.0],
            [265.0, 330.0, 296.0],
            [265.0, 0.0, 296.0],
        ],
    ),
    quad(
        WHITE,
        [
            [265.0, 0.0, 296.0],
            [265.0, 330.0, 296.0],
            [423.0, 330.0, 247.0],
            [423.0, 0.0, 247.0],
        ],
    ),
];

/// 按场景顺序拆分 CCW 三角形；各三角形首顶点 w 保存材质索引的 f32 值，其余为零。
pub fn triangles() -> impl Iterator<Item = [[f32; 4]; 3]> {
    QUADS.iter().flat_map(|quad| {
        [[0, 1, 2], [0, 2, 3]].map(|indices| {
            indices.map(|i| {
                let [x, y, z] = quad.points[i];
                [x, y, z, if i == 0 { quad.material as f32 } else { 0.0 }]
            })
        })
    })
}

/// 将三角形顶点按 little-endian float4 顺序打包，和 primitive index 一一对应。
pub fn triangles_bytes() -> Vec<u8> {
    bytes(triangles().flatten(), TRIANGLE_COUNT * 3)
}

/// 每材质两个 little-endian float4：反射率与发射辐射，第四分量为零。
pub fn materials_bytes() -> Vec<u8> {
    bytes(MATERIALS.into_iter().flatten(), MATERIAL_COUNT * 2)
}

fn bytes(vectors: impl IntoIterator<Item = [f32; 4]>, count: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(count * 16);
    for vector in vectors {
        for value in vector {
            bytes.extend(value.to_le_bytes());
        }
    }
    bytes
}
