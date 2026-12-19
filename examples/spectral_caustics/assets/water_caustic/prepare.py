"""将 Bitterli 的 PBRT v4 Water Caustic 转成示例内嵌的小端索引网格。"""

import argparse
import re
import struct
from pathlib import Path

MATERIALS = {
    "Floor": 0,
    "Ceiling": 0,
    "BackWall": 0,
    "ShortBox": 0,
    "TallBox": 0,
    "LeftWall": 1,
    "RightWall": 2,
    "Light": 3,
    "Water": 4,
}


def read_ply(path):
    with path.open("rb") as file:
        header = []
        for line in file:
            if line.strip() == b"end_header":
                break
            header.append(line.decode("ascii").strip())
        if header[:2] != ["ply", "format binary_little_endian 1.0"]:
            raise ValueError(f"unexpected PLY encoding: {path}")
        vertex_count = int(next(s for s in header if s.startswith("element vertex ")).split()[-1])
        face_count = int(next(s for s in header if s.startswith("element face ")).split()[-1])
        has_normals = "property float nx" in header
        layout = struct.Struct("<8f" if has_normals else "<5f")
        vertices = []
        for x, y, z, nx, ny, nz, *_ in (
            values if has_normals else (*values[:3], 0, 0, 0)
            for values in layout.iter_unpack(file.read(vertex_count * layout.size))
        ):
            # 来源场景在 Y 方向拉伸 1.5 倍，法线乘逆转置。
            vertices.append((x, 1.5 * y, z, nx, ny / 1.5, nz))
        faces = []
        for count, a, b, c in struct.iter_unpack("<Biii", file.read()):
            if count != 3:
                raise ValueError(f"non-triangular face: {path}")
            faces.append((a, b, c))
        if len(vertices) != vertex_count or len(faces) != face_count:
            raise ValueError(f"incomplete PLY: {path}")
        return vertices, faces


def read_scene(source):
    parts = re.split(r'^[ \t]*NamedMaterial "([^"]+)"[ \t]*$', source.read_text(), flags=re.MULTILINE)
    for material, block in zip(parts[1::2], parts[2::2]):
        if material == "Water":
            paths = re.findall(r'"string filename"\s*\[\s*"([^"]+\.ply)"\s*\]', block)
            if len(paths) != 2:
                raise ValueError("expected the water surface and front interface")
            for path in paths:
                vertices, faces = read_ply(source.parent / path)
                yield MATERIALS[material], vertices, faces
        else:
            points = re.search(r'"point3 P"\s*\[(.*?)\]', block, flags=re.DOTALL)
            indices = re.search(r'"integer indices"\s*\[(.*?)\]', block, flags=re.DOTALL)
            vertices = [
                (x, y, z, 0, 0, 0)
                for x, y, z in zip(*[iter(map(float, points[1].split()))] * 3, strict=True)
            ]
            faces = list(zip(*[iter(map(int, indices[1].split()))] * 3, strict=True))
            yield MATERIALS[material], vertices, faces


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scene", type=Path)
    args = parser.parse_args()
    vertices = []
    faces = []
    for material, mesh_vertices, mesh_faces in read_scene(args.scene):
        offset = len(vertices)
        vertices.extend(mesh_vertices)
        faces.extend((a + offset, b + offset, c + offset, material) for a, b, c in mesh_faces)
    if len(vertices) > 65536 or len(faces) != 103487:
        raise ValueError(f"unexpected mesh size: {len(vertices)} vertices, {len(faces)} faces")
    data = bytearray(struct.pack("<I", len(vertices)))
    for vertex in vertices:
        data.extend(struct.pack("<6f", *vertex))
    for face in faces:
        data.extend(struct.pack("<4H", *face))
    Path(__file__).with_name("water.mesh").write_bytes(data)
    print(f"{len(vertices)} vertices, {len(faces)} triangles")


if __name__ == "__main__":
    main()
