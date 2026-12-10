//! 共用玻璃场景几何，保留 Cornell 房间、顶灯和扫描表面的外向绕序。

type Vec3 = [f32; 3];
type Triangle = [[f32; 4]; 3];

const BUNNY: &[u8] = include_bytes!("../assets/bunny.mesh");
const DRAGON: &[u8] = include_bytes!("../assets/dragon.mesh");
const GLASS: f32 = 4.;

/// 玻璃场景的基准折射率。
pub const IOR: f32 = 1.52;

/// 以固定三角形顺序提交房间、顶灯、兔和龙。
pub struct Geometry {
    /// 位置与材质索引，格式与 `room_triangles` 一致。
    pub triangles: Vec<Triangle>,
    /// 每三角形三个法线槽。几何法线模式下为空。
    pub normals: Vec<[f32; 4]>,
}

struct Mesh {
    positions: Vec<Vec3>,
    faces: Vec<[usize; 3]>,
}

impl Mesh {
    fn from_asset(bytes: &[u8]) -> Self {
        // 两个内嵌网格共用小端格式：u32 顶点数、float32 XYZ 数组、u16 三角形索引数组。
        let (count, data) = bytes.split_first_chunk::<4>().expect("mesh header");
        let count = u32::from_le_bytes(*count) as usize;
        let (positions, faces) = data.split_at(count * 12);
        let (positions, _) = positions.as_chunks::<12>();
        let (faces, trailing) = faces.as_chunks::<6>();
        assert!(trailing.is_empty(), "incomplete mesh triangle");
        Self {
            positions: positions
                .iter()
                .map(|bytes| {
                    bytes
                        .as_chunks::<4>()
                        .0
                        .try_into()
                        .map(|values: &[[u8; 4]; 3]| values.map(f32::from_le_bytes))
                        .expect("mesh position")
                })
                .collect(),
            faces: faces
                .iter()
                .map(|bytes| {
                    std::array::from_fn(|i| {
                        usize::from(u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]))
                    })
                })
                .collect(),
        }
    }

    fn place(&mut self, center: [f32; 2], height: f32, degrees: f32) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for &point in &self.positions {
            for axis in 0..3 {
                lo[axis] = lo[axis].min(point[axis]);
                hi[axis] = hi[axis].max(point[axis]);
            }
        }
        let scale = height / (hi[1] - lo[1]);
        let (sin, cos) = degrees.to_radians().sin_cos();
        for [x, y, z] in &mut self.positions {
            let u = (*x - 0.5 * (lo[0] + hi[0])) * scale;
            let v = (*z - 0.5 * (lo[2] + hi[2])) * scale;
            *x = center[0] + cos * u + sin * v;
            *y = 0.5 + (*y - lo[1]) * scale;
            *z = center[1] - sin * u + cos * v;
        }
    }

    fn vertex_normals(&self) -> Vec<Vec3> {
        let mut normals = vec![[0.; 3]; self.positions.len()];
        for &face in &self.faces {
            let [a, b, c] = face.map(|index| self.positions[index]);
            let n = cross(sub(b, a), sub(c, a));
            for index in face {
                for (component, value) in normals[index].iter_mut().zip(n) {
                    *component += value;
                }
            }
        }
        for n in &mut normals {
            let length = dot(*n, *n).sqrt();
            if length > 0. {
                let inverse_length = length.recip();
                *n = n.map(|component| component * inverse_length);
            }
        }
        normals
    }

    fn append(&self, geometry: &mut Geometry, smooth: bool) {
        let vertex_normals = smooth.then(|| self.vertex_normals());
        for &face in &self.faces {
            let mut triangle = face.map(|index| {
                let [x, y, z] = self.positions[index];
                [x, y, z, 0.]
            });
            triangle[0][3] = GLASS;
            geometry.triangles.push(triangle);
            if let Some(normals) = &vertex_normals {
                geometry.normals.extend(face.map(|index| {
                    let [x, y, z] = normals[index];
                    [x, y, z, 0.]
                }));
            }
        }
    }
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|i| a[i] - b[i])
}

fn cross([x, y, z]: Vec3, [u, v, w]: Vec3) -> Vec3 {
    [y * w - z * v, z * u - x * w, x * v - y * u]
}

fn dot(a: Vec3, b: Vec3) -> f32 {
    a.into_iter().zip(b).map(|(a, b)| a * b).sum()
}

/// 生成相同的闭合玻璃几何，可选按三角形提交顺序生成平滑法线。
pub fn geometry(smooth_normals: bool) -> Geometry {
    let triangles: Vec<_> = crate::room_triangles().collect();
    let normals = if smooth_normals {
        vec![[0.; 4]; 3 * triangles.len()]
    } else {
        Vec::new()
    };
    let mut geometry = Geometry { triangles, normals };
    for (asset, center, height, yaw) in [
        (BUNNY, [143., 143.], 200., 155.),
        (DRAGON, [397., 378.], 224., -27.),
    ] {
        let mut mesh = Mesh::from_asset(asset);
        mesh.place(center, height, yaw);
        mesh.append(&mut geometry, smooth_normals);
    }
    geometry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_meshes_are_closed_and_outward() {
        for asset in [BUNNY, DRAGON] {
            let mesh = Mesh::from_asset(asset);
            let mut edges = Vec::new();
            let mut volume = 0.;
            for [a, b, c] in mesh.faces {
                let [p, q, r] = [a, b, c].map(|index| mesh.positions[index]);
                let normal = cross(sub(q, p), sub(r, p));
                assert!(dot(normal, normal) > 0.);
                volume += dot(p, cross(q, r));
                for (u, v) in [(a, b), (b, c), (c, a)] {
                    edges.push(([u.min(v), u.max(v)], u < v));
                }
            }
            edges.sort_unstable();
            for edge in edges.chunk_by(|a, b| a.0 == b.0) {
                assert_eq!(edge.len(), 2);
                assert_ne!(edge[0].1, edge[1].1);
            }
            assert!(volume > 0.);
        }
    }
}
