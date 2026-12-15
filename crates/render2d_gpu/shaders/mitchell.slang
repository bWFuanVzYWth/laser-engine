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

// 从右向左扫描。整组内路径按 x 或 y 严格分离时，每个子区域最多命中一个实例。
// 仅处理不受裁剪影响的常规文字。相邻外框间保留一个完整子区域作为余量。
func separatedPaths(uint2 range, uint2 corner) -> bool {
    if (view.scale.x != 1.0)
        return false;
    let lo = max(float2(corner) - 1.5, 0.0);
    let hi = min(float2(corner) + 9.5, float2(view.extent));
    var limit = float2(1.e8);
    var separated = bool2(true);
    for (var i = range.y; i > range.x;) {
        i -= view.refStride;
        let item = view.instances[instanceAt(i)];
        if (item.params.x != 1.0)
            return false;
        let clip = clipAt(i, lo);
        if (any(clip.xy > 0.0) || any(clip.zw < hi - lo))
            return false;
        let a = item.rect.xy;
        let b = a + item.rect.zw;
        separated = separated & (b + 0.5 <= limit);
        if (!any(separated) || any(abs(item.rect) > 65536.0))
            return false;
        limit = a;
    }
    return true;
}

func isolatedPath(uint2 range, float2 origin) -> float4 {
    for (var i = range.y; i > range.x;) {
        i -= view.refStride;
        let item = view.instances[instanceAt(i)];
        let a = item.rect.xy - origin;
        let size = item.rect.zw;
        if (any(a >= 0.25) || any(a + size <= 0.0))
            continue;
        uint unused;
        let area = pathCoverage(
            a, size, float2(0.25), uint(item.params.y), uint(item.params.z), uint(item.params.w),
            uint2(origin * 4.0) - asuint(int2(floor(item.rect.xy * 4.0))), unused);
        let color = item.color * saturate(area * 16.0);
        if (color.a <= 0.0)
            return float4(0.0);
        return float4(color.rgb, saturate(color.a));
    }
    return float4(0.0);
}

// 整个滤波支撑域都在直边之间时，沿该轴的所有子区域相同。
// 逐层求交，包含裁剪、圆角和边框内缘。曲线与斜边保留完整二维计算。
func invariantAxes(uint2 range, uint2 corner, out float4 solid, out bool isolated) -> bool2 {
    isolated = false;
    solid = float4(0.0);
    var through = 1.0;
    let lo = max(float2(corner) - 1.5, 0.0);
    let hi = min(float2(corner) + 9.5, float2(view.extent));
    var same = bool2(true);
    for (var i = range.y; i > range.x;) {
        i -= view.refStride;
        let item = view.instances[instanceAt(i)];
        if (!rectanglesOnly && item.params.x != 0.0) {
            if (i + view.refStride == range.y && item.params.x == 1.0)
                isolated = separatedPaths(range, corner);
            return bool2(false);
        }
        let clip = clipAt(i, lo);
        let a = mad(item.rect.xy, view.scale, -lo);
        let b = a + item.rect.zw * view.scale;
        // 用首尾两个子区域原点做与 evaluate 一致的排除测试。
        if (any(mad(item.rect.xy, view.scale, -(hi - 0.25)) >= 0.25) || any(b <= 0.0))
            continue;
        let inset = max(item.params.y, item.params.z) * view.scale.x;
        same = same & (max(a + inset, clip.xy) <= 0.0) & (min(b - inset, clip.zw) >= hi - lo);
        // 两轴均恒定时整组位于填充内部或描边的孔洞内。
        if (all(same) && item.params.z == 0.0) {
            solid += through * item.color;
            through *= 1.0 - item.color.a;
            if (through == 0.0)
                break;
        }
        if (!any(same))
            break;
    }
    return same;
}

[shader("compute")][numthreads(128, 1, 1)] func mitchell_main(uint3 group : SV_GroupID,
                                                              uint lane : SV_GroupIndex) {
    let work = group.x + group.z * 65535u;
    if (work >= view.dirtyCount)
        return;
    let tile = view.dirtyStart == 0u ? work : view.tiles[view.dirtyStart + work];
    let header = tile * 4u;
    let offset = uint2(group.y % 2u, group.y / 2u) * 8u;
    let corner = uint2(view.tiles[header], view.tiles[header + 1]) + offset;
    let range = uint2(view.tiles[header + 2], view.tiles[header + 3]);
    float4 solid;
    bool isolated;
    let same = invariantAxes(range, corner, solid, isolated);
    let x = lane % 8u;
    let y = lane / 8u;
    let dst = tile * 256u + (offset.y + y) * 16u + offset.x + x;
    // 单位增益的卷积不改变已量化的常量，恒定组不需要共享存储和组同步。
    if (all(same)) {
        if (lane < 64u)
            view.filtered[dst] = packColor(float4(solid.rgb, saturate(solid.a)));
        return;
    }

    let width = same.x ? 1u : 44u;
    let height = same.y ? 1u : 44u;

    for (var i = lane; i < width * height; i += 128u) {
        // 相邻线程处理同一像素的 4×4 子区域，减少字形边界的分支分歧。
        let block = i / 16u;
        let xy = same.x   ? uint2(0u, i)
                 : same.y ? uint2(i, 0u)
                          : uint2(block % 11u, block / 11u) * 4u + uint2(i % 4u, (i / 4u) % 4u);
        let local = float2(xy) * 0.25 - 1.5;
        // 视口边缘延拓最外侧子区域，内部裁剪框仍参与几何积分。
        let origin = clamp(float2(corner) + local, 0.0, float2(view.extent) - 0.25);
        if (!rectanglesOnly && isolated)
            samples[xy.y * width + xy.x] = packColor(isolatedPath(range, origin));
        else
            samples[xy.y * width + xy.x] = packColor(resolvePixel(range, origin, 0.25));
    }
    GroupMemoryBarrierWithGroupSync();
    if (any(same)) {
        // 仅变化轴需要重建。组内复用 44 个子区域，保留水平和垂直结果的 FP16 舍入。
        if (lane < 64u)
            view.filtered[dst] = packColor(convolve((same.x ? y : x) * 4u, 1u));
        return;
    }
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
    if (lane < 64u)
        view.filtered[dst] = packColor(convolve(y * 32u + x, 8u));
}
