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

// 整个滤波支撑域都在直边之间时，沿该轴的所有子区域相同。
// 逐层求交，包含裁剪、圆角和边框内缘。曲线与斜边保留完整二维计算。
func invariantAxes(uint2 range, uint2 corner) -> bool2 {
    let lo = max(float2(corner) - 1.5, 0.0);
    let hi = min(float2(corner) + 9.5, float2(view.extent));
    var same = bool2(true);
    for (var i = range.x; i < range.y; i += 2u) {
        let item = view.instances[view.tiles[i]];
        if (item.params.x != 0.0)
            return bool2(false);
        let clip = clipAt(i, lo);
        let a = item.rect.xy * view.scale - lo;
        let b = a + item.rect.zw * view.scale;
        let inset = max(item.params.y, item.params.z) * view.scale.x;
        same = same & (max(a + inset, clip.xy) <= 0.0) & (min(b - inset, clip.zw) >= hi - lo);
        if (!any(same))
            break;
    }
    return same;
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
    let same = invariantAxes(range, corner);
    let width = same.x ? 1u : 44u;
    let height = same.y ? 1u : 44u;
    let columns = same.x ? 1u : 8u;
    for (var i = lane; i < width * height; i += 128u) {
        // 相邻线程处理同一像素的 4×4 子区域，减少字形边界的分支分歧。
        let block = i / 16u;
        let xy = same.x   ? uint2(0u, i)
                 : same.y ? uint2(i, 0u)
                          : uint2(block % 11u, block / 11u) * 4u + uint2(i % 4u, (i / 4u) % 4u);
        let local = float2(xy) * 0.25 - 1.5;
        // 视口边缘延拓最外侧子区域，内部裁剪框仍参与几何积分。
        let origin = clamp(float2(corner) + local, 0.0, float2(view.extent) - 0.25);
        samples[xy.y * width + xy.x] = packColor(resolvePixel(range, origin, 0.25));
    }
    GroupMemoryBarrierWithGroupSync();
    uint2 rows[3];
    [unroll] for (uint k = 0; k < 3; ++k) {
        let i = lane + 128u * k;
        if (i < height * columns)
            rows[k] =
                packColor(convolve(same.x ? i : (i / 8u) * 44u + (i % 8u) * 4u, same.x ? 0u : 1u));
    }
    GroupMemoryBarrierWithGroupSync();
    [unroll] for (uint k = 0; k < 3; ++k) {
        let i = lane + 128u * k;
        if (i < height * columns)
            samples[i] = rows[k];
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane < 64u) {
        let x = lane % 8u;
        let y = lane / 8u;
        let value =
            convolve((same.y ? 0u : y * 4u * columns) + (same.x ? 0u : x), same.y ? 0u : columns);
        view.filtered[tile * 256u + (offset.y + y) * 16u + offset.x + x] = packColor(value);
    }
}
