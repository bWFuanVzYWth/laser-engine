// 稀疏块直接按两轴求交，位序就是绘制顺序。稠密块使用 bin_rows 输出的分段掩码。
groupshared uint axisMasks[176];
func rectLoad(uint addr) -> float4 {
    return asfloat(uint4(view.outlines[addr], view.outlines[addr + 1], view.outlines[addr + 2],
                         view.outlines[addr + 3]));
}
func rectMasks(uint root, uint2 corner, float2 origin, uint lane, uint halfRow) {
    for (uint j = lane; j < 176u; j += 128u) {
        let part = j / 22u + 8u * halfRow;
        let axis = (j / 11u) % 2u;
        let pos = (j % 11u) + 11u * ((part >> (2u * axis)) & 3u);
        let p = clamp(float(corner[axis]) + float(pos) * 0.25 - 1.5, 0.,
                      float(view.extent[axis]) - 0.25) -
                origin[axis];

        var mask = 0u;
        let n = view.outlines[root];
        for (uint i = 0; i < n; i++) {
            let a = root + 1u + 8u * i + axis;
            if (asfloat(view.outlines[a]) < p + 0.25 && asfloat(view.outlines[a + 2]) > p)
                mask |= 1u << i;
        }
        axisMasks[j] = mask;
    }
    GroupMemoryBarrierWithGroupSync();
}
// 沿实际边界划分常色区域。只有跨越当前子格内部的边才产生下一段。
func rectIntegral(uint root, uint mask, float2 p, float4 bg) -> float4 {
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
            let r = rectLoad(root + 1u + 8u * i);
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
                let addr = root + 1u + 8u * firstbitlow(bits);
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

// 密集区间的切分上界已在打包前检查。一次有序遍历同时求下一个边界和当前区域颜色。
func deepRect(uint slot, float2 p, float4 bg) -> float4 {
    let n = view.grid[slot].x;
    if (n == 0u)
        return bg;
    let end = p + 0.25;
    var sum = float4(0.);
    var y = p.y;
    while (y < end.y) {
        var bottom = end.y;
        var x = p.x;
        while (x < end.x) {
            var right = end.x;
            var c = bg;
            for (uint i = 0u; i < n; ++i) {
                let entry = view.grid[slot + 1u + i];
                for (var bits = entry.x; bits != 0u; bits &= bits - 1u) {
                    let a = entry.y + 8u * firstbitlow(bits);
                    let r = rectLoad(a);
                    if (r.x >= end.x || r.z <= p.x || r.w <= y)
                        continue;
                    if (r.y > y) {
                        bottom = min(bottom, r.y);
                        continue;
                    }
                    bottom = min(bottom, r.w);
                    if (r.x > x)
                        right = min(right, r.x);
                    else if (r.z > x) {
                        right = min(right, r.z);
                        let fg = rectLoad(a + 4u);
                        c = fg + (1. - fg.a) * c;
                    }
                }
            }
            sum += c * ((right - x) * (bottom - y) * 16.);
            x = right;
        }
        y = bottom;
    }
    return float4(sum.rgb, saturate(sum.a));
}

// 一个工作组只处理一个 11×11 子区。四个输出象限的支撑域有交集，
// 交叠部分交给右方或下方的组，76×76 个有效样本各写一次。
[shader("compute")][numthreads(128, 1, 1)] func split_main(uint3 group : SV_GroupID,
                                                           uint lane : SV_GroupIndex) {
    let tile = group.y + group.z * 65535u;
    if (tile >= view.gridCount || lane >= 121u)
        return;
    let batch = group.x / 16u;
    let offset = uint2(batch % 2u, batch / 2u) * 32u;
    let part = group.x % 16u;
    let xy = offset + uint2(part % 4u, part / 4u) * 11u + uint2(lane % 11u, lane / 11u);
    if (any((xy >= offset + 32u) & (offset == 0u)))
        return;
    let item = view.instances[tile];
    let n = view.dirtyCount;
    let base = 6u + 3u * n + (n + 255u) / 256u + asuint(item.rect.w) - 1u;
    let stride = 1u + (view.outlines[asuint(item.params.y)] + 31u) / 32u;
    let p = clamp(item.rect.xy + float2(xy) * 0.25 - 1.5, 0., float2(view.extent) - 0.25) -
            item.rect.xy;
    view.grid[base + 64u * stride + xy.y * 76u + xy.x] =
        packColor(deepRect(base + group.x * stride, p, item.color));
}
