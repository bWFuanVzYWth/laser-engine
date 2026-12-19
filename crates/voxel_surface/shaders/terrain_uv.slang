module terrain_uv;
import legacy_random;

// 右/上边界归入最后一格，格内坐标可以恰好为 1。底图和贴层共用这次定位。
public struct Tile {
    public uint2 cell;
    public float2 uv;
};
public func tile_position(uint2 extent, uint primitive, float2 bary) -> Tile {
    let diagonal = bary.x + bary.y;
    let uv =
        select(bool2((primitive & 1u) == 0), float2(diagonal, bary.y), float2(bary.x, diagonal));
    let p = saturate(uv) * extent;
    let cell = min(uint2(p), extent - 1);
    return {cell, p - float2(cell)};
}

public func locate_tile(rect : uint *, primitive : uint, bary : float2) -> Tile {
    return tile_position(loadAligned<4>((uint2 *)(rect + 1)), primitive, bary);
}

// 规则由 terrain::rectangle 按先序编码，multipart 的每个子模型从同一个 nextLong 开始。
static const uint FIXED_UV = 0, MULTIPART = 2;
public static const uint UV_RECTANGLE = 4u;
public struct UvRules {
    public bool weighted;
    public bool multipart;
    public bool rectangle;
    public bool quad;
    public static func from_mask(uint mask) -> UvRules {
        return {(mask & 1u) != 0, (mask & 2u) != 0, (mask & UV_RECTANGLE) != 0, (mask & 8u) != 0};
    }
};
public static const UvRules ALL_UV_RULES = {true, true, true, true};
public func select_uv(uint *rules, uint offset, uint *rect, uint2 cell, UvRules supported) -> uint {
    var node = rules + offset;
    if ((!supported.weighted && !supported.multipart) || node[0] == FIXED_UV)
        return offset;
    let axes = loadAligned<4>((uint2 *)(rect + 3));
    var pos = asint(loadAligned<4>((uint3 *)(rect + 5)));
    pos[axes.x & 3u] += int(cell.x);
    pos[axes.y] += int(cell.y);
    var state = position_seed(pos);
    while (node[0] != FIXED_UV) {
        if (supported.multipart && (!supported.weighted || node[0] == MULTIPART)) {
            let hi = next_word(state);
            let lo = next_word(state);
            state = uint2(lo, hi - (lo >> 31)) ^ LCG_MULTIPLIER;
            offset += 1;
        } else {
            let choice = next_bounded(state, node[1]);
            uint i = 2;
            while (choice >= node[i])
                i += 2;
            offset += node[i + 1];
        }
        node = rules + offset;
    }
    return offset;
}

// 轴向 sprite 的两个端点各占一个字。保留原三角形的插值方向，避免旋转后的边界舍入差异。
public func rectangle_texel(mapping : uint, first : uint, last : uint, uv : float2) -> int2 {
    let a = int2(first & 0xffffu, first >> 16);
    let c = int2(last & 0xffffu, last >> 16);
    let origin = min(a, c);
    let span = c - a;
    let f = select(bool2((mapping & 4) != 0), uv.yx, uv);
    let from_c = bool2((mapping & 1) != 0 && uv.x + uv.y > 1);
    let start = select(from_c, c, a) - origin;
    let step = select(from_c, f - 1., f);
    let local = float2(start) + span * step;
    return min(origin + int2(local), max(a, c) - 1);
}

// 非矩形或亚像素 UV 保留四个局部纹素坐标与采样边界。
public func leaf_texel(node : uint *, tile : Tile, supported : UvRules) -> int2 {
    let mapping = node[1];
    let first = loadAligned<4>((uint2 *)(node + 2));
    if (!supported.quad || (supported.rectangle && (mapping & 2) != 0))
        return rectangle_texel(mapping, first.x, first.y, tile.uv);
    let origin = int2(first);
    let last = asint(loadAligned<4>((uint2 *)(node + 4)));
    let ab = asfloat(loadAligned<4>((uint4 *)(node + 6)));
    let cd = asfloat(loadAligned<4>((uint4 *)(node + 10)));
    float2 a = ab.xy, b = ab.zw, c = cd.xy, d = cd.zw;
    let f = tile.uv;
    float2 local;
    if (mapping == 0)
        local = f.x >= f.y ? a + (b - a) * f.x + (c - b) * f.y : a + (c - d) * f.x + (d - a) * f.y;
    else
        local = f.x + f.y <= 1 ? a + (b - a) * f.x + (d - a) * f.y
                               : c + (d - c) * (1 - f.x) + (b - c) * (1 - f.y);
    return clamp(origin + max(int2(floor(local)), 0), 0, last);
}

// 返回格内两个轴在纹理空间的导数，保留旋转、镜像和原三角形对角线。
public func mapping_axes(uint mapping, uint *coords, Tile tile, out float2 du, out float2 dv,
                         UvRules shape) {
    if (!shape.quad || (shape.rectangle && (mapping & 2) != 0)) {
        let ends = loadAligned<4>((uint2 *)coords);
        let span =
            float2(int2(ends.y & 65535u, ends.y >> 16) - int2(ends.x & 65535u, ends.x >> 16));
        let swap = (mapping & 4) != 0;
        du = swap ? float2(0, span.y) : float2(span.x, 0);
        dv = swap ? float2(span.x, 0) : float2(0, span.y);
        return;
    }
    let ab = asfloat(loadAligned<4>((uint4 *)(coords + 4)));
    let cd = asfloat(loadAligned<4>((uint4 *)(coords + 8)));
    float2 a = ab.xy, b = ab.zw, c = cd.xy, d = cd.zw;
    if ((mapping & 1) == 0) {
        du = tile.uv.x >= tile.uv.y ? b - a : c - d;
        dv = tile.uv.x >= tile.uv.y ? c - b : d - a;
    } else {
        du = tile.uv.x + tile.uv.y <= 1 ? b - a : c - d;
        dv = tile.uv.x + tile.uv.y <= 1 ? d - a : c - b;
    }
}
