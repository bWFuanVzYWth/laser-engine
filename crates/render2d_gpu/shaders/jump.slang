// 表中坐标相对块原点。颜色差可以为负，整格求和之前不能钳位。
func jumpColor(uint at) -> float4 {
    return asfloat(uint4(view.outlines[at], view.outlines[at + 1], view.outlines[at + 2],
                         view.outlines[at + 3]));
}
func jumpPixel(uint start, float2 origin, float side) -> float4 {
    let item = view.instances[instanceAt(start)];
    let p = origin - item.rect.xy;
    let table = uint(item.params.y);
    let tag = view.outlines[table];
    let indexed = (tag >> 31) != 0u;
    let height = view.outlines[table + 1];
    let row = uint(max(0., (p.y + (side == 1. ? 0. : 1.5)) / side));
    var color = jumpColor(table + 2 + 4 * min(row, height - 1));
    var correction = float4(0.);
    let base = table + 2 + 4 * height;
    var startRef = 0u;
    var endRef = tag;
    if (indexed) {
        let i = (tag & 0x7fffffffu) + row;
        startRef = view.outlines[i];
        endRef = view.outlines[i + 1];
    }
    for (uint j = startRef; j < endRef; ++j) {
        var addr = base + 13 * j;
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
    return jumpPixel(input.range.x, input.position.xy - 0.5, 1.);
}
