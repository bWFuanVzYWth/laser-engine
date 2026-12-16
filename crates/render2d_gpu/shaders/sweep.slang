// 单元坐标归一化到 [0,1]²。每条边表示 ax + by + c >= 0，w 是所属图层的位。
static const uint maxPlanes = 16;
#ifdef BOX_SWEEP
static const float cellScale = 1.;
#else
static const float cellScale = 4.;
#endif
struct Planes {
    float4 edges[maxPlanes];
    uint count;
};

// 常量约束直接消去。整层在外侧时由调用者撤销该层已经追加的约束。
func constrain(inout Planes lines, float3 eq, uint bit) -> bool {
    let lo = min(eq.xy, 0.);
    let hi = max(eq.xy, 0.);
    if (eq.z + hi.x + hi.y <= 0.)
        return false;
    if (eq.z + lo.x + lo.y < 0.) {
        if (lines.count < maxPlanes)
            lines.edges[lines.count] = float4(eq, float(bit));
        lines.count++;
    }
    return true;
}

func stripMask(inout Planes lines, float2 n, float2 a, float2 opposite, uint bit) -> bool {
    return constrain(lines, float3(n, -dot(n, a)), bit) &&
           constrain(lines, float3(-n, dot(n, opposite)), bit);
}

func addMask(inout Planes lines, Instance item, float2 origin, float4 clip, uint bit) -> bool {
    let a = (item.rect.xy * view.scale - origin) * cellScale;
    let u = item.rect.zw * view.scale * cellScale;
    var rect = clip * cellScale;
    if (item.params.x == 0.)
        rect = float4(max(rect.xy, a), min(rect.zw, a + u));
    if (any(rect.xy >= rect.zw) || any(rect.xy >= 1.) || any(rect.zw <= 0.))
        return false;
    if (!stripMask(lines, float2(1., 0.), rect.xy, rect.zw, bit) ||
        !stripMask(lines, float2(0., 1.), rect.xy, rect.zw, bit))
        return false;
    if (item.params.x == 0.)
        return true;
    let v = item.params.yz * view.scale * cellScale;
    let signUV = sign(u.x * v.y - u.y * v.x);
    if (signUV == 0.)
        return false;
    let nu = float2(-u.y, u.x) * signUV / max(abs(u.x), abs(u.y));
    let nv = float2(v.y, -v.x) * signUV / max(abs(v.x), abs(v.y));
    return stripMask(lines, nu, a, a + v, bit) && stripMask(lines, nv, a, a + u, bit);
}

// 条带边界来自直线与两侧格壁、其他直线的交点。平行线永远不交换顺序。
func nextBand(Planes lines, float bottom) -> float {
    var top = 1.;
    for (uint i = 0; i < lines.count; ++i) {
        let a = lines.edges[i].xyz;
        if (a.y != 0.) {
            let y = -float2(a.z, a.z + a.x) / a.y;
            if (y.x > bottom)
                top = min(top, y.x);
            if (y.y > bottom)
                top = min(top, y.y);
        }
        for (uint j = 0; j < i; ++j) {
            let b = lines.edges[j].xyz;
            let det = a.x * b.y - a.y * b.x;
            if (det == 0.)
                continue;
            let y = (a.z * b.x - a.x * b.z) / det;
            if (y > bottom && y < top) {
                let x = (a.y * b.z - a.z * b.y) / det;
                if (x > 0. && x < 1.)
                    top = y;
            }
        }
    }
    return top;
}

func blendMask(uint start, uint mask) -> float4 {
    var sum = float4(0.);
    while (mask != 0) {
        let i = uint(firstbitlow(mask));
        let color = view.instances[instanceAt(start + i * view.refStride)].color;
        sum = color + (1. - color.a) * sum;
        mask &= mask - 1;
    }
    return sum;
}

func collectPlanes(uint2 range, float2 origin, out Planes lines, out uint active) -> bool {
    lines.count = 0;
    active = 0u;
    if (range.y - range.x > 32 * view.refStride)
        return false;
    var hasQuad = false;
    var bit = 1u;
    for (uint i = range.x; i < range.y; i += view.refStride) {
        let item = view.instances[instanceAt(i)];
        if (item.params.x != 2. && any(item.params.xyz != 0.))
            return false;
        hasQuad = hasQuad || item.params.x == 2.;
        let old = lines.count;
        if (addMask(lines, item, origin, clipAt(i, origin), bit))
            active |= bit;
        else
            lines.count = old;
        if (lines.count > maxPlanes)
            return false;
        bit <<= 1;
    }
    return hasQuad;
}

// 相邻事件之间，截线宽度是 y 的仿射函数，中点宽度乘高即精确面积。
// 每个区间用原图层顺序合成，重合边只产生一个分界。
func sweepCell(uint2 range, float2 origin) -> float4 {
    Planes lines;
    uint active;
    if (!collectPlanes(range, origin, lines, active))
        return resolvePixel(range, origin, 1. / cellScale);
    if (lines.count == 0)
        return blendMask(range.x, active);
    // 高密度同形族在顶点附近会产生大量相交事件，优先尝试按位移归并。
    if (view.nested != 0 && lines.count > 8 && range.y - range.x > 8u * view.refStride) {
        float4 ranked;
        if (rankedMasks(range, origin, 1. / cellScale, ranked))
            return ranked;
    }
    var total = float4(0.);
    var bottom = 0.;
    while (bottom < 1.) {
        let top = nextBand(lines, bottom);
        let y = (bottom + top) * .5;
        var left = 0.;
        while (left < 1.) {
            var right = 1.;
            var mask = active;
            for (uint k = 0; k < lines.count; ++k) {
                let e = lines.edges[k];
                let c = mad(e.y, y, e.z);
                let x = e.x == 0. ? 1. : -c / e.x;
                if (x > left)
                    right = min(right, x);
                // 在左端点的右极限测试半平面，避免零宽片段和重复边。
                if (e.x == 0. ? c < 0. : (e.x > 0. ? left < x : left >= x))
                    mask &= ~uint(e.w);
            }
            total += ((right - left) * (top - bottom)) * blendMask(range.x, mask);
            left = right;
        }
        bottom = top;
    }
    return float4(total.rgb, saturate(total.a));
}
