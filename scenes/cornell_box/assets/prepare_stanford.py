"""封闭 Stanford 原始 PLY 扫描，再导出供玻璃示例内嵌的小端索引网格。"""

import argparse
import struct
from pathlib import Path

import manifold3d
import mapbox_earcut
import numpy as np
from scipy.sparse import coo_matrix, csgraph


def load_scan(path):
    with path.open() as file:
        for line in file:
            if line.startswith("element vertex "):
                vertices = int(line.split()[-1])
            elif line.strip() == "end_header":
                break
        points = np.loadtxt(file, max_rows=vertices, usecols=(0, 1, 2))
        faces = np.loadtxt(file, dtype=np.int32)
        if not np.all(faces[:, 0] == 3):
            raise ValueError("expected triangular Stanford scan")
    return points, faces[:, 1:]


def edges_of(faces):
    return faces[:, [0, 1, 1, 2, 2, 0]].reshape(-1, 2)


def largest_component(points, faces):
    u, v = edges_of(faces).T
    graph = coo_matrix(
        (np.ones(len(u), dtype=np.uint8), (u, v)), shape=(len(points), len(points))
    ).tocsr()
    count, components = csgraph.connected_components(graph, directed=False)
    ids = components[faces[:, 0]]
    faces = faces[ids == np.bincount(ids, minlength=count).argmax()]
    used, inverse = np.unique(faces, return_inverse=True)
    return points[used], inverse.reshape(-1, 3)


def seal_boundaries(points, faces):
    edges = edges_of(faces)
    unique, indices, counts = np.unique(
        np.sort(edges, axis=1), axis=0, return_index=True, return_counts=True
    )
    boundary = {int(a): int(b) for a, b in edges[indices[counts == 1]]}
    if len(boundary) != np.count_nonzero(counts == 1) or np.any(counts > 2):
        raise ValueError("scan has a non-manifold edge or boundary")
    ring_edges = np.isin(unique, list(boundary)).all(axis=1)
    occupied = set(map(tuple, unique[ring_edges & (counts == 2)]))

    patches = []
    added_points = []
    while boundary:
        start = next(iter(boundary))
        ring = [start]
        while (vertex := boundary.pop(ring[-1])) != start:
            ring.append(vertex)
        ring.reverse()
        positions = points[ring]
        centered = positions - positions.mean(axis=0)
        _, _, basis = np.linalg.svd(centered, full_matrices=False)
        projected = centered @ basis[:2].T
        local = mapbox_earcut.triangulate_float64(
            projected, np.array([len(ring)], dtype=np.uint32)
        ).reshape(-1, 3)
        # 投影后的绕序与环一致，补片与原始边界的绕序相反。
        x, y = projected.T
        if np.dot(x, np.roll(y, -1)) - np.dot(y, np.roll(x, -1)) < 0:
            local = local[:, [0, 2, 1]]
        patch = np.asarray(ring)[local]
        overlaps = any(tuple(edge) in occupied for edge in np.sort(edges_of(patch), axis=1))
        if len(local) == len(ring) - 2 and not overlaps:
            patches.extend(patch)
        else:
            # 投影重叠或对角线已被占用时，另加孔中心，保留每条边。
            center = len(points) + len(added_points)
            added_points.append(positions.mean(axis=0) + basis[2] * 1e-8)
            patches.extend((a, b, center) for a, b in zip(ring, ring[1:] + ring[:1]))
    points = np.concatenate((points, np.asarray(added_points).reshape(-1, 3)))
    faces = np.concatenate((faces, np.asarray(patches).reshape(-1, 3)))
    return points, faces


def validate(points, faces):
    edges = edges_of(faces)
    _, counts = np.unique(np.sort(edges, axis=1), axis=0, return_counts=True)
    if not np.all(counts == 2) or len(np.unique(edges, axis=0)) != len(edges):
        raise ValueError("mesh must have closed, consistently oriented edges")
    a, b, c = points[faces].transpose(1, 0, 2)
    if not np.all(np.sum(np.cross(b - a, c - a) ** 2, axis=1) > 0):
        raise ValueError("mesh has a degenerate face")
    if np.einsum("ij,ij->", a, np.cross(b, c)) <= 0:
        raise ValueError("mesh winding must face outward")


def convert(path, output, tolerance=None):
    points, faces = largest_component(*load_scan(path))
    points, faces = seal_boundaries(points, faces)
    if tolerance is not None:
        mesh = manifold3d.Mesh(
            np.ascontiguousarray(points, dtype=np.float32),
            np.ascontiguousarray(faces, dtype=np.uint32),
        )
        volume = manifold3d.Manifold(mesh).simplify(tolerance)
        if volume.status() != manifold3d.Error.NoError:
            raise ValueError(f"cannot simplify closed scan: {volume.status()}")
        mesh = volume.to_mesh()
        points, faces = mesh.vert_properties[:, :3], mesh.tri_verts
    validate(points, faces)
    if len(points) > 65536:
        raise ValueError("vertex count exceeds the u16 index limit")
    output.write_bytes(
        struct.pack("<I", len(points))
        + points.astype("<f4").tobytes()
        + faces.astype("<u2").tobytes()
    )
    print(f"{output.name}: {len(points)} vertices, {len(faces)} triangles")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bunny", type=Path)
    parser.add_argument("dragon", type=Path)
    args = parser.parse_args()
    assets = Path(__file__).resolve().parent
    convert(args.bunny, assets / "bunny.mesh")
    convert(args.dragon, assets / "dragon.mesh", tolerance=0.00015)


if __name__ == "__main__":
    main()
