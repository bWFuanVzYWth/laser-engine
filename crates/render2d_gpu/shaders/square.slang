// 完全二叉树。子树包围盒只负责剔除，先序遍历决定透明合成顺序。
[shader("compute")][numthreads(128, 1, 1)] func bounds(uint id : SV_DispatchThreadID) {
    if (id >= view.gridStart)
        return;
    let i = id + view.gridStart;
    let a = nodes()[i].box;
    let b = nodes()[2 * i].box;
    let c = nodes()[2 * i + 1].box;
    nodes()[i].box = float4(min(a.xy, min(b.xy, c.xy)), max(a.zw, max(b.zw, c.zw)));
} func touches(float4 b, float2 lo, float width) -> bool {
    return all(b.xy < lo + width) && all(b.zw > lo);
}
func corner(uint job) -> uint2 {
    let tiles = (view.extent.x + 15u) / 16u;
    let i = job / 4u;
    return uint2(i % tiles, i / tiles) * 16u + uint2(job % 2u, (job / 2u) % 2u) * 8u;
}
groupshared uint maxima[128];
// 每块最多 64 个 16 位堆号，越界只报告本次优化不可用，不提交截断的列表。
func collectBins(uint id, uint lane, bool dense) {
    var count = 0u;
    if (id < view.dirtyCount) {
        let width = dense ? float(view.gridStart) : 11.;
        var origin = corner(id);
        if ((id & 3u) == 0 && (!dense || id < view.filteredCount * 4u)) {
            view.tiles[id] = origin.x;
            view.tiles[id + 1] = origin.y;
        }
        var lo = float2(origin) - 1.5;
        if (dense) {
            let pitch = view.gridCount;
            let bin = uint2(id % pitch, id / pitch) * view.gridStart;
            // 视口延拓可能使末桶的所有子格都落到最后一个有效格。
            lo = min(float2(bin) - 1.5, float2(view.extent) - 0.25);
        }
        var i = 1u;
        var pair = 0u;
        let dst = ((uint *)view.grid) + id * 33u;
        var steps = 0u;
        while (i != 0) {
            if (++steps > 2048) {
                count = 65;
                break;
            }
            let n = nodes()[i];
            if (touches(n.box, lo, width)) {
                let o = n.geometry.xy;
                let u = n.geometry.zw;
                let v = float2(u.y, -u.x);
                let r = (lo - o) + width * 0.5;
                let a = float2(dot(r, u), dot(r, v));
                let h = (abs(u.x) + abs(u.y)) * (width * 0.5);
                if (all(a > -h) && all(a < dot(u, u) + h) &&
                    touches(float4(min(min(o, o + u), min(o + v, o + u + v)),
                                   max(max(o, o + u), max(o + v, o + u + v))),
                            lo, width)) {
                    if (++count > 64u)
                        break;
                    if (count % 2u == 1u)
                        pair = i;
                    else
                        dst[count / 2u] = pair | (i << 16u);
                }
                if (i < (1u << params().depth)) {
                    i *= 2u;
                    continue;
                }
            }
            while ((i & 1u) != 0)
                i >>= 1u;
            if (i != 0u)
                ++i;
        }
        if (count <= 64u && (count & 1u) != 0u)
            dst[1u + count / 2u] = pair;
        dst[0] = count;
    }
    maxima[lane] = count;
    GroupMemoryBarrierWithGroupSync();
    for (uint w = 64; w != 0; w /= 2) {
        if (lane < w)
            maxima[lane] = max(maxima[lane], maxima[lane + w]);
        GroupMemoryBarrierWithGroupSync();
    }
    if (lane == 0)
        ((uint *)view.filtered)[id / 128u] = maxima[0];
}

[shader("compute")][numthreads(128, 1, 1)] func collect(uint id : SV_DispatchThreadID,
                                                        uint lane : SV_GroupIndex) {
    collectBins(id, lane, false);
}[shader("compute")][numthreads(128, 1, 1)] func
    collect_dense(uint id : SV_DispatchThreadID, uint lane : SV_GroupIndex) {
    collectBins(id, lane, true);
}
groupshared float4 geom[64];
groupshared float4 colors[64];
func popId(inout uint2 mask) -> uint {
    if (mask.x != 0) {
        let k = firstbitlow(mask.x);
        mask.x &= mask.x - 1;
        return k;
    }
    let j = firstbitlow(mask.y);
    mask.y &= mask.y - 1;
    return j + 32;
}
func inside(float a, float b, float w, inout float2 t) -> bool {
    if (b == 0.)
        return a > 0. && a < w;
    let u = -a / b;
    let v = (w - a) / b;
    t.x = max(t.x, min(u, v));
    t.y = min(t.y, max(u, v));
    return t.x < t.y;
}
func clipLayer(float2 r, float2 d, float2 side, float2 axis, float w, inout float2 t) -> bool {
    let a = dot(r, axis);
    let b = dot(d, axis);
    if (b == 0.)
        return dot(side, axis) > 0. ? a >= 0. && a < w : a > 0. && a <= w;
    return inside(a, b, w, t);
}
// 在格内沿有向边积分。右壁封闭裁剪多边形，其余三壁的 x dy 为零。
// 逐段寻找下一处相交，按绘制序在两侧分别合成，避免求逆透射率。
func integrate(float2 a, float2 b, uint owner, uint2 partials, uint2 active, float2 p) -> float4 {
    let d = b - a;
    if (d.y == 0.)
        return float4(0.);
    var t = float2(0., 1.);
    if (owner < 64u && (!inside(a.x, d.x, 0.25, t) || !inside(a.y, d.y, 0.25, t)))
        return float4(0.);
    var total = float4(0.);
    var start = t.x;
    while (start < t.y) {
        var end = t.y;
        var mask = partials;
        var layers = active ^ partials;
        while (any(mask != 0u)) {
            let i = popId(mask);
            if (i == owner)
                continue;
            let q = geom[i];
            let u = q.zw;
            let v = float2(u.y, -u.x);
            let r = (p - q.xy) + a;
            let w = dot(u, u);
            var h = t;
            // 重合边按绘制序逐层翻转。右格壁只取从格内趋近的极限。
            let normal = float2(d.y, -d.x);
            let side = owner == 64u || i > owner ? -normal : normal;
            let x = clipLayer(r, d, side, u, w, h);
            let y = clipLayer(r, d, side, v, w, h);
            if (x && y) {
                if (start < h.x)
                    end = min(end, h.x);
                else if (start < h.y) {
                    end = min(end, h.y);
                    layers[i / 32u] |= 1u << (i % 32u);
                }
            }
        }
        var left = params().background;
        var right = left;
        if (owner < 64u)
            layers[owner / 32u] |= 1u << (owner % 32u);
        while (any(layers != 0u)) {
            let i = popId(layers);
            let c = colors[i];
            if (i != owner)
                left = c + left * (1. - c.a);
            right = c + right * (1. - c.a);
        }
        // 屏幕坐标中的局部基行列式为负，沿边方向内部在右手法线侧。
        let jump = owner == 64u ? right : left - right;
        total += jump * ((a.x + d.x * (0.5 * (start + end))) * d.y * (end - start));
        start = end;
    }
    return total;
}
// 4×4 子格共享一次包围方形测试。完整图层先序合成一次，边界组只传递有序候选掩码。
groupshared uint2 patches[121];
groupshared uint uniformPatch[121];
func classifyPatch(float2 p, uint n, uint patchId) {
    var mask = uint2(0);
    var color = params().background;
    var solid = true;
    for (uint i = 0; i < n; ++i) {
        let g = geom[i];
        let u = g.zw;
        let r = (p - g.xy) + 0.5;
        let a = float2(dot(r, u), dot(r, float2(u.y, -u.x)));
        let h = (abs(u.x) + abs(u.y)) * 0.5;
        let w = dot(u, u);
        if (any(a <= -h) || any(a >= w + h))
            continue;
        mask[i / 32u] |= 1u << (i % 32u);
        if (any(a < h) || any(a > w - h))
            solid = false;
        color = colors[i] + color * (1. - colors[i].a);
    }
    uniformPatch[patchId] = solid ? 1u : 0u;
    patches[patchId] = solid ? packColor(color) : mask;
}
func squareCell(float2 p, uint n, uint2 candidates, bool masked) -> float4 {
    var active = uint2(0);
    var partials = uint2(0);
    var color = params().background;
    for (uint j = 0; masked ? any(candidates != 0u) : j < n; ++j) {
        var i = j;
        if (masked)
            i = popId(candidates);
        let g = geom[i];
        let u = g.zw;
        let r = (p - g.xy) + 0.125;
        let a = float2(dot(r, u), dot(r, float2(u.y, -u.x)));
        let w = dot(u, u);
        let h = (abs(u.x) + abs(u.y)) * 0.125;
        if (any(a <= -h) || any(a >= w + h))
            continue;
        active[i / 32u] |= 1u << (i % 32u);
        if (any(a < h) || any(a > w - h))
            partials[i / 32u] |= 1u << (i % 32u);
        else
            color = colors[i] + color * (1. - colors[i].a);
    }
    if (!any(partials != 0u))
        return color;
    // 只有一个部分覆盖的方形时，其前后的整格图层只做仿射颜色变换。
    if (countbits(partials.x) + countbits(partials.y) == 1u) {
        let id = popId(partials);
        let q = geom[id];
        let a = q.xy - p;
        let u = q.zw;
        let v = float2(u.y, -u.x);
        let c = a + u + v;
        let size = float2(0.25);
        let area = lineArea(a, a + v, size) + lineArea(a + v, c, size) + lineArea(c, a + u, size) +
                   lineArea(a + u, a, size);
        var result = params().background;
        while (any(active != 0u)) {
            let i = popId(active);
            let layer = colors[i] * (i == id ? saturate(area * 16.) : 1.);
            result = layer + result * (1. - layer.a);
        }
        return result;
    }
    var sum = integrate(float2(0.25, 0.), float2(0.25), 64u, partials, active, p);
    var mask = partials;
    while (any(mask != 0u)) {
        let i = popId(mask);
        let g = geom[i];
        let a = g.xy - p;
        let u = g.zw;
        let v = float2(u.y, -u.x);
        let c = a + u + v;
        for (uint k = 0; k < 4; ++k) {
            let from = k == 0 ? a : k == 1 ? a + u : k == 2 ? c : a + v;
            let to = k == 0 ? a + u : k == 1 ? c : k == 2 ? a + v : a;
            sum += integrate(from, to, i, partials, active, p);
        }
    }
    return sum * 16.;
}
func loadCandidates(uint *list, uint n, uint lane) {
    if (lane < n) {
        let i = (list[1 + lane / 2u] >> ((lane % 2u) * 16u)) & 65535u;
        geom[lane] = nodes()[i].geometry;
        colors[lane] = params().palette[firstbithigh(i)];
    }
    GroupMemoryBarrierWithGroupSync();
}
[shader("compute")][numthreads(128, 1, 1)] func resolve(uint3 group : SV_GroupID,
                                                        uint lane : SV_GroupIndex) {
    let job = group.x + group.y * 65535u;
    if (job >= view.dirtyCount)
        return;
    let list = ((uint *)view.grid) + job * 33u;
    let n = list[0];
    let origin = corner(job);
    let x = lane % 8u;
    let y = lane / 8u;
    let dst = (job / 4u) * 256u + ((origin.y % 16u) + y) * 16u + (origin.x % 16u) + x;
    if (n == 0) {
        if (lane < 64)
            view.filtered[dst] = packColor(params().background);
        return;
    }
    loadCandidates(list, n, lane);
    let base = float2(origin) - 1.5;
    if (lane < 121u) {
        // 边缘钳位后 16 个子格仍在此单位方形内。
        let lo = clamp(base + float2(lane % 11u, lane / 11u), 0., float2(view.extent) - 1.);
        classifyPatch(lo, n, lane);
    }
    GroupMemoryBarrierWithGroupSync();
    for (uint i = lane; i < 44 * 44; i += 128u) {
        let patchId = i / 16u;
        let xy = uint2(patchId % 11u, patchId / 11u) * 4u + uint2(i % 4u, (i / 4u) % 4u);
        var value = patches[patchId];
        if (uniformPatch[patchId] == 0) {
            let p = clamp(base + float2(xy) * 0.25, 0., float2(view.extent) - 0.25);
            value = packColor(squareCell(p, n, value, true));
        }
        samples[xy.y * 44u + xy.x] = value;
    }
    GroupMemoryBarrierWithGroupSync();
    finishMitchell(lane, x, y, dst);
}

    // 8×8 输出仍只做一次重建。以支撑域左上角为起点，邻块共用格线对齐的候选表。
    [shader("compute")][numthreads(128, 1, 1)] func
    resolve_dense(uint3 group : SV_GroupID, uint lane : SV_GroupIndex) {
    let job = group.x + group.y * 65535u;
    if (job >= view.dirtyCount)
        return;
    let origin = corner(job);
    let width = view.gridStart;
    let side = width * 4u;
    let pitch = view.gridCount;
    let first = origin.y / width * pitch + origin.x / width;
    let bins = (44u + side - 1u) / side;
    for (uint j = 0; j < bins * bins; ++j) {
        let x = j % bins;
        let y = j / bins;
        let list = ((uint *)view.grid) + (first + y * pitch + x) * 33u;
        let n = list[0];
        loadCandidates(list, n, lane);
        for (uint k = lane; k < side * side; k += 128u) {
            let xy = uint2(x, y) * side + uint2(k % side, k / side);
            if (all(xy < 44u)) {
                let p =
                    clamp(float2(origin) + float2(xy) * 0.25 - 1.5, 0., float2(view.extent) - 0.25);
                samples[xy.y * 44u + xy.x] = packColor(squareCell(p, n, uint2(0), false));
            }
        }
        GroupMemoryBarrierWithGroupSync();
    }
    let x = lane % 8u;
    let y = lane / 8u;
    let dst = (job / 4u) * 256u + ((origin.y % 16u) + y) * 16u + (origin.x % 16u) + x;
    finishMitchell(lane, x, y, dst);
}
