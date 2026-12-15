// 每段的两个槽保存首子区域坐标、参数表偏移和两轴容量。任意未覆盖区域
// 保留直接求根，避免依赖 CPU 和着色器浮点取整完全一致。
func gridInterval(uint slot, uint2 cell, out float2 tx, out float2 ty) -> bool {
    tx = ty = float2(0.0);
    if (slot == 0u)
        return false;
    let local = cell - view.grid[slot];
    let layoutInfo = view.grid[slot + 1u];
    let pitch = uint2(layoutInfo.y & 65535u, layoutInfo.y >> 16);
    if (any(local >= pitch))
        return false;
    tx = asfloat(view.grid[layoutInfo.x + local.x]);
    ty = asfloat(view.grid[layoutInfo.x + pitch.x + local.y]);
    return true;
}

// 与 pathCoverage 保持相同局部浮点运算顺序。同一网格线在两侧子区域中的
// 相对原点不同，分别保存左右根，避免因重结合丢掉低位。
func axisRoots(uint addr, uint degree, bool reverse, uint axis, float origin, float size)
    -> float2 {
    let a = mad(size, asfloat(view.outlines[addr + axis]), origin);
    let d = mad(size, asfloat(view.outlines[addr + 2u * degree + axis]), origin);
    let b = mad(size, asfloat(view.outlines[addr + 2u + axis]), origin);
    let c = mad(size, asfloat(view.outlines[addr + 4u + axis]), origin);
    var p = reverse ? float4(d, c, b, a) : float4(a, b, c, d);
    if (degree == 2u)
        p.yz = lerp(p.xw, float2(b), 2.0 / 3.0);
    return float2(root(p, 0.0), root(p, 0.25));
}

// 每包八条曲线，每条由十六个线程处理至多 64 个子区域。长段拆为多个独立任务。
[shader("compute")][numthreads(128, 1, 1)] func grid_main(uint3 group : SV_GroupID,
                                                          uint lane : SV_GroupIndex) {
    let job = group.x + group.y * 65535u;
    if (job >= view.gridCount)
        return;
    let start = view.gridStart + 6u * job;
    let edges = view.tiles[start + 1u];
    let k = lane / 16u;
    if (k >= (edges >> 24))
        return;
    let item = view.instances[view.tiles[start]];
    let tag = view.outlines[(edges & 0xffffffu) + k];
    let degree = tag >> 30;
    let addr = tag & 0xffffffu;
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
        let base = uint(item.params.y) + 2u * uint(item.params.z);
        let header = uint(item.params.w) + (addr - base) / 4u;
        // 相对于实例所在的子区域，允许不同位置共享相同参数表。
        view.grid[header] = asuint(first - int2(floor(pos * 4.0)));
        view.grid[header + 1u] = uint2(dst, packed);
    }
    for (uint i = offset + lane % 16u; i < min(offset + 64u, stride); i += 16u) {
        let axis = i < sx ? 0u : 1u;
        let n = first[axis] + int(i < sx ? i : i - sx);
        let local = mad(item.rect[axis], view.scale[axis], -float(n) * 0.25);
        let roots = axisRoots(addr, degree, a.y > d.y, axis, local, size[axis]);
        view.grid[dst + i] = asuint(roots);
    }
}
