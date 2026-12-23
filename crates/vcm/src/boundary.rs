//! 连续接收面及其有向边界。每个面的边界树按先序排列，节点包含遍历跳转位置。

type Triangle = [[f32; 4]; 3];
const MIN_NORMAL_COSINE: f32 = 0.9;

#[derive(Clone, Copy)]
struct Edge {
    corners: [[u32; 3]; 2],
    triangle: usize,
}

impl Edge {
    fn key(&self) -> [[u32; 3]; 2] {
        let [a, b] = self.corners;
        [a.min(b), a.max(b)]
    }
}

fn position(vertex: [f32; 4]) -> [f32; 3] {
    [vertex[0], vertex[1], vertex[2]]
}

fn unit_normal(triangle: &Triangle) -> [f32; 3] {
    let [a, b, c] = triangle.map(position);
    let u: [f32; 3] = std::array::from_fn(|i| b[i] - a[i]);
    let v: [f32; 3] = std::array::from_fn(|i| c[i] - a[i]);
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let length = n.iter().map(|x| x * x).sum::<f32>().sqrt();
    n.map(|x| x / length)
}

fn root(parents: &mut [usize], mut index: usize) -> usize {
    while parents[index] != index {
        parents[index] = parents[parents[index]];
        index = parents[index];
    }
    index
}

fn append_tree(edges: &mut [[[f32; 3]; 2]], rows: &mut Vec<[f32; 4]>) {
    // 二叉树 n 个叶恰好占 2n-1 个节点，每节点两行。可直接写入子树结束地址。
    let mut pending = vec![edges];
    while let Some(edges) = pending.pop() {
        let index = rows.len();
        if let [[a, b]] = edges {
            rows.push([a[0], a[1], a[2], 0.]);
            rows.push([b[0], b[1], b[2], 1.]);
            continue;
        }

        let mut low = [f32::INFINITY; 3];
        let mut high = [f32::NEG_INFINITY; 3];
        for p in edges.iter().flatten() {
            for axis in 0..3 {
                low[axis] = low[axis].min(p[axis]);
                high[axis] = high[axis].max(p[axis]);
            }
        }
        let axis = (0..3)
            .max_by(|&a, &b| (high[a] - low[a]).total_cmp(&(high[b] - low[b])))
            .expect("three axes");
        let middle = edges.len() / 2;
        edges.select_nth_unstable_by(middle, |[a, b], [c, d]| {
            (a[axis] + b[axis]).total_cmp(&(c[axis] + d[axis]))
        });
        rows.extend([[0.; 4]; 2]);
        let end = index + 4 * edges.len() - 2;
        let (left, right) = edges.split_at_mut(middle);
        pending.push(right);
        pending.push(left);
        rows[index] = [low[0], low[1], low[2], f32::from_bits(end as u32)];
        rows[index + 1] = [high[0], high[1], high[2], 0.];
    }
}

/// 将 VCM 几何记录追加到场景只读缓冲，返回按 float4 寻址的首行。
/// 同材质、共边且法线连续的三角形共享一个面编号。非流形边视为边界。
/// 每个顶点的 w 为材质标识。只为调用方判定可接收合并的三角形构建边界。
pub fn append_merge_boundaries(
    triangles: &[Triangle],
    rows: &mut Vec<[f32; 4]>,
    can_merge: impl Fn(f32) -> bool,
) -> u32 {
    let base = rows.len();
    rows.resize(base + triangles.len(), [0.; 4]);
    let mut edges = Vec::new();
    for (triangle, face) in triangles.iter().enumerate() {
        if !can_merge(face[0][3]) {
            continue;
        }
        let corners = face.map(|v| position(v).map(|x| if x == 0. { 0 } else { x.to_bits() }));
        for i in 0..3 {
            edges.push(Edge {
                corners: [corners[i], corners[(i + 1) % 3]],
                triangle,
            });
        }
    }
    edges.sort_unstable_by_key(Edge::key);

    let mut parents: Vec<_> = (0..triangles.len()).collect();
    let mut boundaries = Vec::new();
    for same_edge in edges.chunk_by(|a, b| a.key() == b.key()) {
        if let [a, b] = same_edge
            && a.corners == [b.corners[1], b.corners[0]]
            && a.triangle != b.triangle
            && triangles[a.triangle][0][3] == triangles[b.triangle][0][3]
        {
            let n = unit_normal(&triangles[a.triangle]);
            let m = unit_normal(&triangles[b.triangle]);
            let cosine = n.into_iter().zip(m).map(|(x, y)| x * y).sum::<f32>();
            if cosine > MIN_NORMAL_COSINE {
                let a = root(&mut parents, a.triangle);
                let b = root(&mut parents, b.triangle);
                parents[a] = b;
                continue;
            }
        }
        boundaries.extend_from_slice(same_edge);
    }
    for triangle in 0..parents.len() {
        parents[triangle] = root(&mut parents, triangle);
    }
    boundaries.sort_unstable_by_key(|edge| parents[edge.triangle]);

    let mut ranges = vec![[0u32; 2]; triangles.len()];
    let mut segments = Vec::new();
    for surface in boundaries.chunk_by(|a, b| parents[a.triangle] == parents[b.triangle]) {
        let first = rows.len() as u32;
        segments.clear();
        segments.extend(
            surface
                .iter()
                .map(|e| e.corners.map(|p| p.map(f32::from_bits))),
        );
        append_tree(&mut segments, rows);
        ranges[parents[surface[0].triangle]] = [first, rows.len() as u32];
    }
    for (triangle, patch) in parents.into_iter().enumerate() {
        let [first, end] = ranges[patch];
        rows[base + triangle] = [patch as u32, first, end, 0].map(f32::from_bits);
    }
    base as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_diagonal_is_internal_and_hard_edges_keep_separate_surfaces() {
        let a = [0., 0., 0., 0.];
        let b = [1., 0., 0., 0.];
        let c = [1., 1., 0., 0.];
        let d = [0., 1., 0., 0.];
        let e = [0., 0., 1., 0.];
        let f = [1., 0., 1., 0.];
        let mut rows = vec![[1.; 4]];
        let base = append_merge_boundaries(
            &[[a, b, c], [a, c, d], [b, a, e], [b, e, f]],
            &mut rows,
            |_| true,
        ) as usize;
        let row = |triangle: usize| rows[base + triangle].map(f32::to_bits);
        assert_eq!(rows[0], [1.; 4]);
        assert_eq!(row(0), row(1));
        assert_eq!(row(2), row(3));
        assert_ne!(row(0)[0], row(2)[0]);

        let [_, first, end, _] = row(0);
        let tree = &rows[first as usize..end as usize];
        assert_eq!(tree[0][3].to_bits(), end);
        let mut leaves: Vec<_> = tree
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|pair| pair[1][3] == 1.)
            .map(|pair| pair.map(position).map(|p| p.map(f32::to_bits)))
            .collect();
        leaves.sort_unstable();
        let mut outline = [[a, b], [b, c], [c, d], [d, a]]
            .map(|pair| pair.map(position).map(|p| p.map(f32::to_bits)));
        outline.sort_unstable();
        assert_eq!(leaves, outline);
    }

    #[test]
    fn material_seams_and_disconnected_parallel_faces_do_not_merge() {
        let a = [0., 0., 0., 0.];
        let b = [1., 0., 0., 0.];
        let c = [1., 1., 0., 0.];
        let different_material = [[0., 0., 0., 1.], c, [0., 1., 0., 0.]];
        let nearby = [a, b, c].map(|[x, y, _, material]| [x, y, 0.001, material]);
        let mut rows = Vec::new();
        append_merge_boundaries(&[[a, b, c], different_material, nearby], &mut rows, |_| {
            true
        });
        for (triangle, row) in rows[..3].iter().enumerate() {
            assert_eq!(row[0].to_bits(), triangle as u32);
            assert_eq!(row[2].to_bits() - row[1].to_bits(), 10);
        }
    }
}
