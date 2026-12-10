//! Bitterli 的 Water Caustic，几何与光源来自 PBRT v4 场景。

use crate::{Result, prism_scene};
use color::rgb_spectrum;

const MESH: &[u8] = include_bytes!("../assets/water_caustic/water.mesh");
pub(super) const IOR: f32 = 1.8;
// 原始场景只有固定 IOR。手动启用色散时，为这个示例介质指定一条 Cauchy 曲线。
pub(super) const ABBE: f32 = 55.8;

pub(super) const LAMP: prism_scene::Lamp = prism_scene::Lamp {
    corner: [-0.0025, 1.98, -0.028],
    u: [-0.005, 0., 0.],
    v: [0., 0., -0.004],
    emission: [0., 1., 1., 0.],
};

pub(super) struct Geometry {
    pub triangles: Vec<prism_scene::Triangle>,
    // 每 nm 一对反射率和 XYZ/发射，随后按 PrimitiveIndex 存储三个角点法线。
    pub storage: Vec<[f32; 4]>,
}

/// 将上游世界到相机矩阵还原为针孔相机，保留 19.5° 的正方形画幅。
pub(super) fn camera() -> prism_scene::Camera {
    let half_fov = (19.5_f32.to_radians() * 0.5).tan();
    prism_scene::Camera {
        origin: [0., 0.990944, 6.83879],
        forward: [0., 0., -1.],
        right: [half_fov, 0., 0.],
        up: [0., half_fov, 0.],
        fit_aspect: 0.,
    }
}

fn rec2020([r, g, b]: [f32; 3]) -> [f32; 3] {
    [
        0.6274039 * r + 0.32928303 * g + 0.043313067 * b,
        0.06909729 * r + 0.9195404 * g + 0.011362316 * b,
        0.01639144 * r + 0.08801331 * g + 0.89559525 * b,
    ]
}

/// 解包顶点和三角形，并构建着色器使用的光谱及角点法线表。
pub(super) fn geometry() -> Result<Geometry> {
    let (count, data) = MESH.split_first_chunk::<4>().expect("water mesh header");
    let count = u32::from_le_bytes(*count) as usize;
    let (vertices, faces) = data.split_at(count * 24);
    let vertices: Vec<[f32; 6]> = vertices
        .as_chunks::<24>()
        .0
        .iter()
        .map(|vertex| {
            std::array::from_fn(|i| {
                f32::from_le_bytes(
                    vertex[4 * i..4 * (i + 1)]
                        .try_into()
                        .expect("vertex component"),
                )
            })
        })
        .collect();
    let (faces, trailing) = faces.as_chunks::<8>();
    assert!(trailing.is_empty(), "incomplete water mesh face");

    let albedo = [
        rgb_spectrum::reflectance(rec2020([0.725, 0.71, 0.68]))?,
        rgb_spectrum::reflectance(rec2020([0.63, 0.065, 0.05]))?,
        rgb_spectrum::reflectance(rec2020([0.14, 0.45, 0.091]))?,
    ];
    let emission = rgb_spectrum::emission(rec2020([541126.75, 381971.8, 127323.94]))?;
    let mut storage = Vec::with_capacity(2 * color::CIE_1931_2_DEG.len() + 3 * faces.len());
    for (index, &[x, y, z]) in color::CIE_1931_2_DEG.iter().enumerate() {
        let nm = 360. + index as f32;
        storage.push([
            albedo[0].sample(nm),
            albedo[1].sample(nm),
            albedo[2].sample(nm),
            0.,
        ]);
        storage.push([x as f32, y as f32, z as f32, emission.sample(nm)]);
    }
    let mut triangles = Vec::with_capacity(faces.len());
    for face in faces {
        let index = |i: usize| usize::from(u16::from_le_bytes([face[2 * i], face[2 * i + 1]]));
        let corners = [index(0), index(1), index(2)].map(|i| vertices[i]);
        let mut triangle = corners.map(|[x, y, z, ..]| [x, y, z, 0.]);
        triangle[0][3] = index(3) as f32;
        triangles.push(triangle);
        storage.extend(corners.map(|[_, _, _, nx, ny, nz]| [nx, ny, nz, 0.]));
    }
    Ok(Geometry { triangles, storage })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn water_scene_preserves_meshes_and_rectangular_emitter() {
        let geometry = geometry().unwrap();
        assert_eq!(geometry.triangles.len(), 103487);
        assert_eq!(geometry.storage.len(), 942 + 3 * geometry.triangles.len());
        let light: Vec<_> = geometry
            .triangles
            .iter()
            .filter(|triangle| triangle[0][3] == 3.)
            .collect();
        assert_eq!(light.len(), 2);
        let corners = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]].map(|[u, v]| {
            std::array::from_fn::<_, 3, _>(|axis| {
                LAMP.corner[axis] + u * LAMP.u[axis] + v * LAMP.v[axis]
            })
        });
        for (triangle, indices) in light.into_iter().zip([[0, 1, 2], [0, 2, 3]]) {
            for (corner, index) in triangle.iter().zip(indices) {
                for (actual, expected) in corner.iter().zip(corners[index]) {
                    assert!((*actual - expected).abs() < 1e-7);
                }
            }
        }
    }
}
