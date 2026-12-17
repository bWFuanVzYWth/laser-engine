// 每子区最多 32 个矩形，位序就是绘制顺序。按两个轴独立求交，共享半开区间掩码。
groupshared uint axisMasks[176];
func rectLoad(uint addr) -> float4 {
    return asfloat(uint4(view.outlines[addr], view.outlines[addr + 1], view.outlines[addr + 2],
                         view.outlines[addr + 3]));
}
func rectList(uint root, uint group, uint part) -> uint2 {
    let count = view.outlines[root];
    if (count <= 32u)
        return uint2(0, count);
    let base = root + 1u + 8u * count;
    let desc = view.outlines[base + group * 16u + part];
    return uint2(base + (desc & 65535u), desc >> 16u);
}
func rectAddress(uint root, uint list, uint i) -> uint {
    var index = i;
    if (list != 0u)
        index = (view.outlines[list + i / 2u] >> ((i % 2u) * 16u)) & 65535u;
    return root + 1u + index * 8u;
}
func rectMasks(uint root, uint group, uint2 corner, float2 origin, uint lane, uint halfRow) {
    for (uint j = lane; j < 176u; j += 128u) {
        let part = j / 22u + 8u * halfRow;
        let axis = (j / 11u) % 2u;
        let pos = (j % 11u) + 11u * ((part >> (2u * axis)) & 3u);
        let p = clamp(float(corner[axis]) + float(pos) * 0.25 - 1.5, 0.,
                      float(view.extent[axis]) - 0.25) -
                origin[axis];
        let table = rectList(root, group, part);
        var mask = 0u;
        let n = table.y;
        for (uint i = 0; i < n; i++) {
            let a = rectAddress(root, table.x, i) + axis;
            if (asfloat(view.outlines[a]) < p + 0.25 && asfloat(view.outlines[a + 2]) > p)
                mask |= 1u << i;
        }
        axisMasks[j] = mask;
    }
    GroupMemoryBarrierWithGroupSync();
}
// 沿实际边界划分常色区域。只有跨越当前子格内部的边才产生下一段。
func rectIntegral(uint root, uint list, uint mask, float2 p, float4 bg) -> float4 {
    if (mask == 0u)
        return bg;
    let end = p + 0.25;
    var result = float4(0.);
    var y = p.y;
    while (y < end.y) {
        var bottom = end.y;
        var row = 0u;
        for (var bits = mask; bits != 0u; bits &= bits - 1u) {
            let i = firstbitlow(bits);
            let r = rectLoad(rectAddress(root, list, i));
            if (r.y > y)
                bottom = min(bottom, r.y);
            else if (r.w > y) {
                bottom = min(bottom, r.w);
                row |= 1u << i;
            }
        }
        var x = p.x;
        while (x < end.x) {
            var right = end.x;
            var c = bg;
            for (var bits = row; bits != 0u; bits &= bits - 1u) {
                let addr = rectAddress(root, list, firstbitlow(bits));
                let r = rectLoad(addr);
                if (r.x > x)
                    right = min(right, r.x);
                else if (r.z > x) {
                    right = min(right, r.z);
                    let front = rectLoad(addr + 4u);
                    c = front + (1. - front.a) * c;
                }
            }
            result += c * ((right - x) * (bottom - y) * 16.);
            x = right;
        }
        y = bottom;
    }
    return float4(result.rgb, saturate(result.a));
}
