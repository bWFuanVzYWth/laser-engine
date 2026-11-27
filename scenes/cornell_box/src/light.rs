use super::{LIGHT, Quad, quad};

/// 矩形光源的采样原点，单位为毫米。
pub const LIGHT_CORNER: [f32; 3] = [343.0, 548.8, 227.0];
/// 光源第一条边，和 V 一起确定单面法线方向。
pub const LIGHT_EDGE_U: [f32; 3] = [0.0, 0.0, 105.0];
/// 光源第二条边，单位为毫米。
pub const LIGHT_EDGE_V: [f32; 3] = [-130.0, 0.0, 0.0];

const fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(super) const LIGHT_B: [f32; 3] = add(LIGHT_CORNER, LIGHT_EDGE_U);
pub(super) const LIGHT_C: [f32; 3] = add(LIGHT_B, LIGHT_EDGE_V);
pub(super) const LIGHT_D: [f32; 3] = add(LIGHT_CORNER, LIGHT_EDGE_V);

pub(super) const FACE: Quad = quad(LIGHT, [LIGHT_CORNER, LIGHT_B, LIGHT_C, LIGHT_D]);
