// 表中坐标相对块原点。颜色差可以为负，整格求和之前不能钳位。
func jumpColor(uint at) -> float4 {
    return asfloat(uint4(view.outlines[at], view.outlines[at + 1], view.outlines[at + 2],
                         view.outlines[at + 3]));
}
// 已证明不相交或形成包含链。将颜色差直接乘各自的覆盖面积，保留有符号系数。
func directPixel(uint2 range, float2 origin, float side) -> float4 {
    var sum = float4(0.);
    for (uint i = range.x; i < range.y; i += view.refStride) {
        let it = view.instances[instanceAt(i)];
        let clip = clipAt(i, origin);
        let lo = max(clip.xy, 0.);
        let pixel = min(clip.zw, side) - lo;
        let a = it.rect.xy - origin - lo;
        let size = it.rect.zw;
        if (any(pixel <= 0.) || any(a >= pixel) || any(a + size <= 0.))
            continue;
        var area = 0.;
        if (it.params.x == 0.) {
            let r = min(it.params.y, min(size.x, size.y) * 0.5);
            let d = it.params.z;
            area = boxArea(a, a + size, r, pixel);
            if (d > 0.)
                area -= boxArea(a + d, a + size - d, max(r - d, 0.), pixel);
        } else {
            uint unused;
            area = pathCoverage(a, size, pixel, asuint(it.params.y), uint(it.params.z), 0u,
                                uint2(0), unused);
        }
        sum += it.color * (clamp(area, 0., pixel.x * pixel.y) / (side * side));
    }
    return float4(sum.rgb, saturate(sum.a));
}
#ifdef DEVICE_BINS
func nextEdge(uint j, uint slot, inout uint cursor, inout uint mask, inout uint first) -> uint {
    if (slot == 0u)
        return j;
    if (mask == 0u) {
        let entry = view.grid[cursor++];
        mask = entry.x;
        first = entry.y;
    }
    let index = first + firstbitlow(mask);
    mask &= mask - 1u;
    return index;
}
#endif
func jumpPixel(uint2 range, float2 origin, float side) -> float4 {
#ifdef DEVICE_BINS
    let item = view.instances[range.x];
#else
    let item = view.instances[instanceAt(range.x)];
    if (item.params.x != 4.)
        return directPixel(range, origin, side);
#endif
    let p = origin - item.rect.xy;
    let table = asuint(item.params.y);
    let tag = view.outlines[table];
#ifdef DEVICE_BINS
    let indexed = false;
#else
    let indexed = (tag >> 31) != 0u;
#endif
    let lines = (tag & 0x40000000u) != 0u;
    let payload = tag & 0x3fffffffu;
    let background = view.outlines[table + 1];
    let row = uint(max(0., (p.y + (side == 1. ? 0. : 1.5)) / side));
    var color = item.color;
    if (background != 0xffffffffu)
        color = jumpColor(background + 4 * row);
    var correction = float4(0.);
    let base = table + 2;
    var startRef = 0u;
    var endRef = payload;
    if (indexed) {
        let i = payload + row;
        startRef = view.outlines[i];
        endRef = view.outlines[i + 1];
    }
#ifdef DEVICE_BINS
    let slot = asuint(item.rect.w);
    let blocks = (payload + 31u) / 32u;
    var cursor = 6u + view.dirtyCount * 3u + (view.dirtyCount + 255u) / 256u + slot - 1u +
                 row * (blocks + 1u);
    var mask = 0u;
    var first = 0u;
    if (slot != 0u) {
        endRef = view.grid[cursor++].x;
    }
#endif
    // 块内统一分支，直线循环不需要加载阶数与额外控制点。
    if (lines) {
        for (uint j = startRef; j < endRef; ++j) {
            var index = j;
#ifdef DEVICE_BINS
            index = nextEdge(j, slot, cursor, mask, first);
#endif
            var addr = base + 8u * index;
            if (indexed)
                addr = view.outlines[j];
            let ab = jumpColor(addr);
            let a = ab.xy - p;
            let d = ab.zw - p;
            if (a.y >= side || d.y <= 0. || max(a.x, d.x) <= 0.)
                continue;
            let area = lineArea(a, d, float2(side));
            let v = jumpColor(addr + 4) * (area / (side * side)) - correction;
            precise float4 sum = color + v;
            correction = (sum - color) - v;
            color = sum;
        }
        return float4(color.rgb, saturate(color.a));
    }
    for (uint j = startRef; j < endRef; ++j) {
        var index = j;
#ifdef DEVICE_BINS
        index = nextEdge(j, slot, cursor, mask, first);
#endif
        var addr = base + 13u * index;
        if (indexed)
            addr = view.outlines[j];
        let degree = view.outlines[addr];
        let ab = jumpColor(addr + 1);
        let cd = jumpColor(addr + 5);
        let a = ab.xy - p;
        var area = 0.;
        if (degree == 0u) {
            let lo = max(0., cd.x - p.y);
            let hi = min(side, cd.y - p.y);
            if (lo >= hi)
                continue;
            let right = ab.z > 0.;
            let base = right ? -a.x : a.x - side;
            let y = ab.w > 0. ? lo - a.y : a.y - hi;
            let loss = cornerLoss(float2(base, y), float2(base + side, y + hi - lo), abs(ab.z));
            area = right ? side * (hi - lo) - loss : loss;
        } else {
            let d = (degree == 1u ? ab.zw : (degree == 2u ? cd.xy : cd.zw)) - p;
            if (a.y >= side || d.y <= 0. || max(a.x, d.x) <= 0.)
                continue;
            if (min(a.x, d.x) >= side)
                area = side * (min(d.y, side) - max(a.y, 0.));
            else
                area = partialArea(a, d, -p, float2(1.), float2(side), addr + 1, degree, 0u, 0u, 0u,
                                   uint2(0));
        }
        let v = jumpColor(addr + 9) * (area / (side * side)) - correction;
        precise float4 sum = color + v;
        correction = (sum - color) - v;
        color = sum;
    }
    return float4(color.rgb, saturate(color.a));
}
[shader("fragment")] float4 jump_box_main(VertexOutput input) : SV_Target0 {
    return jumpPixel(input.range, input.position.xy - 0.5, 1.);
}
