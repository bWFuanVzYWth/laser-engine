// B=C=1/3，半径 2。对每个宽 1/4 的区间积分，左右对称，权重之和为 1。
// 0..1 上的原函数为 7x^4/24-2x^3/3+8x/9；1..2 上令 t=2-x，
// 原函数为 1/2-7t^4/72+t^3/9。保留负瓣，SDR 输出时才裁剪。
static const float weights[8] = {3925., 3067., 1813., 667., 41., -153., -119., -25.};

func packColor(float4 c) -> uint2 {
    return uint2(packHalf2x16(c.xy), packHalf2x16(c.zw));
}
func unpackColor(uint2 v) -> float4 {
    return float4(unpackHalf2x16ToFloat(v.x), unpackHalf2x16ToFloat(v.y));
}

// 一个工作组负责 8×8 个输出。每轴 32 个子区域和两端各 6 个相邻子区域。
// 复用组内 15488 字节，避免创建全屏 4× 附件。
groupshared uint2 samples[44 * 44];

func convolve(uint start, uint stride) -> float4 {
    var sum = float4(0.);
    [unroll] for (uint i = 0; i < 8; ++i) {
        let left = unpackColor(samples[start + (7u - i) * stride]);
        let right = unpackColor(samples[start + (8u + i) * stride]);
        sum += (left + right) * (weights[i] / 18432.);
    }
    return sum;
}

[shader("compute")][numthreads(128, 1, 1)] func mitchell_main(uint3 group : SV_GroupID,
                                                              uint lane : SV_GroupIndex) {
    let tile = group.x + group.z * 65535u;
    if (tile >= view.filteredCount)
        return;
    let header = tile * 4u;
    let offset = uint2(group.y % 2u, group.y / 2u) * 8u;
    let corner = uint2(view.tiles[header], view.tiles[header + 1]) + offset;
    let range = uint2(view.tiles[header + 2], view.tiles[header + 3]);
    for (var i = lane; i < 44u * 44u; i += 128u) {
        let local = float2(i % 44u, i / 44u) * 0.25 - 1.5;
        // 视口边缘延拓最外侧子区域，内部裁剪框仍参与几何积分。
        let origin = clamp(float2(corner) + local, 0.0, float2(view.extent) - 0.25);
        samples[i] = packColor(resolvePixel(range, origin, 0.25));
    }
    GroupMemoryBarrierWithGroupSync();
    uint2 rows[3];
    [unroll] for (uint k = 0; k < 3; ++k) {
        let i = lane + 128u * k;
        if (i < 44u * 8u)
            rows[k] = packColor(convolve((i / 8u) * 44u + (i % 8u) * 4u, 1u));
    }
    GroupMemoryBarrierWithGroupSync();
    [unroll] for (uint k = 0; k < 3; ++k) {
        let i = lane + 128u * k;
        if (i < 44u * 8u)
            samples[i] = rows[k];
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane < 64u) {
        let x = lane % 8u;
        let y = lane / 8u;
        let value = convolve(y * 32u + x, 8u);
        view.filtered[tile * 256u + (offset.y + y) * 16u + offset.x + x] = packColor(value);
    }
}
