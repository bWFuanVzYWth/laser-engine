// 每段的两个槽保存首子区域坐标、参数表偏移和两轴容量。任意未覆盖区域
// 保留直接求根，避免依赖 CPU 和着色器浮点取整完全一致。
func gridInterval(uint slot, uint2 cell, out float2 tx, out float2 ty) -> bool {
    tx = ty = float2(0.0);
    if (slot == 0u)
        return false;
#ifdef GLYPH_GRID
    // 每个槽为一个字。两轴起点偏移加一，保留前置保护格的 -1；
    // 两轴容量也各占一个字节。无效头或缺少右侧根时整格直接求交。
    let table = (uint *)view.grid;
    let header = table[slot];
    let local = cell + 1u - uint2(header & 255u, (header >> 8u) & 255u);
    let pitch = uint2((header >> 16u) & 255u, header >> 24u);
    if (any(pitch < 2u) || any(local >= pitch - 1u))
        return false;
    let base = table[slot + 1u];
    let x = base + local.x;
    let y = base + pitch.x + local.y;
    tx = asfloat(uint2(table[x], table[x + 1u]));
    ty = asfloat(uint2(table[y], table[y + 1u]));
#else
    let local = cell - view.grid[slot];
    let layoutInfo = view.grid[slot + 1u];
    let pitch = uint2(layoutInfo.y & 65535u, layoutInfo.y >> 16);
    if (any(local >= pitch))
        return false;
    tx = asfloat(view.grid[layoutInfo.x + local.x]);
    ty = asfloat(view.grid[layoutInfo.x + pitch.x + local.y]);
#endif
    return true;
}

// 通用路径与直接积分一样从子格原点求左右根。独立小字形以网格线
// 自身为原点，只保存一个 FP32 根。两种坐标计算允许有舍入差异。
func axisRoots(uint addr, uint degree, bool reverse, uint axis, float origin, float size)
    -> float2 {
    let a = mad(size, asfloat(view.outlines[addr + axis]), origin);
    let d = mad(size, asfloat(view.outlines[addr + 2u * degree + axis]), origin);
    let b = mad(size, asfloat(view.outlines[addr + 2u + axis]), origin);
    let c = mad(size, asfloat(view.outlines[addr + 4u + axis]), origin);
    var p = reverse ? float4(d, c, b, a) : float4(a, b, c, d);
    if (degree == 2u)
        p.yz = float2(b);
#ifdef GLYPH_GRID
    return float2(root(p, 0.0, degree), 0.0);
#else
    return float2(root(p, 0.0, degree), root(p, 0.25, degree));
#endif
}

#ifdef GLYPH_GRID
#define grid_main glyph_grid_main
#endif
// 每包八条曲线，每条由十六个线程处理至多 64 个子区域。长段拆为多个独立任务。
[shader("compute")][numthreads(128, 1, 1)] func grid_main(uint3 group : SV_GroupID,
                                                          uint lane : SV_GroupIndex) {
    let job = group.x + group.y * 65535u;
    if (job >= view.gridCount)
        return;
    let start = view.gridStart + 6u * job;
    let edges = view.tiles[start + 1u];
    let k = lane / 16u;
    if (k > (edges >> 29))
        return;
    let item = view.instances[view.tiles[start]];
    let tag = view.outlines[(edges & 0x1fffffffu) + k];
    let degree = tag >> 30;
    let addr = curveAddress(tag);
    let pos = item.rect.xy * view.scale;
    let size = item.rect.zw * view.scale;
    let a = control(addr, float2(0.), size);
    let d = control(addr + 2u * degree, float2(0.), size);
    let clip = view.tiles[start + 5u];
    let lower = int2(clip & 65535u, clip >> 16) * 4;
    let first = max(lower, int2(floor((pos + min(a, d)) * 4.0)) - 1);
    let packed = view.tiles[start + 2u];
    let sx = packed & 65535u;
    let stride = sx + (packed >> 16);
    let dst = view.tiles[start + 3u] + k * stride;
    let offset = view.tiles[start + 4u];
    if (lane % 16u == 0u && offset == 0u) {
        let base = asuint(item.params.y) + 2u * uint(item.params.z);
        let header = asuint(item.params.w) + (addr - base) / 4u;
        // 相对于实例所在的子区域，允许不同位置共享相同参数表。
#ifdef GLYPH_GRID
        let rel = asuint(first - int2(floor(pos * 4.0)) + 1);
        let sy = packed >> 16u;
        let valid = all(rel <= 255u) && sx <= 255u && sy <= 255u;
        ((uint *)view.grid)[header] =
            valid ? rel.x | (rel.y << 8u) | (sx << 16u) | (sy << 24u) : 0u;
        ((uint *)view.grid)[header + 1u] = dst;
#else
        view.grid[header] = asuint(first - int2(floor(pos * 4.0)));
        view.grid[header + 1u] = uint2(dst, packed);
#endif
    }
    for (uint i = offset + lane % 16u; i < min(offset + 64u, stride); i += 16u) {
        let axis = i < sx ? 0u : 1u;
        let n = first[axis] + int(i < sx ? i : i - sx);
        let local = mad(item.rect[axis], view.scale[axis], -float(n) * 0.25);
        let roots = axisRoots(addr, degree, a.y > d.y, axis, local, size[axis]);
#ifdef GLYPH_GRID
        ((uint *)view.grid)[dst + i] = asuint(roots.x);
#else
        view.grid[dst + i] = asuint(roots);
#endif
    }
}
