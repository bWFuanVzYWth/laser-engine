// SPDX-FileCopyrightText: Copyright (c) 2026 linlin
// SPDX-License-Identifier: GPL-3.0-only

import metered_frame;
import drt_exposure;
[[vk::push_constant]] ConstantBuffer<MeteredFrame> p;
[[vk::binding(1, 0)]]
#if RR_FILM
[[vk::image_format("rgba16f")]]
#else
[[vk::image_format("rgba32f")]]
#endif
RWTexture2D<float4> hdr;

// 每列由一个线程计量至多 64 个像素，计数适合放进一个字节。各线程独占一列，
// 随后每个线程归并四个桶并写入本图块的直方图。组间无需原子更新或清零。
groupshared uint columns[64][64];
[shader("compute")][numthreads(64, 1, 1)] func histogram_main(uint3 group : SV_GroupID,
                                                              uint lane : SV_GroupIndex) {
    for (uint word = 0; word < 64; ++word)
        columns[word][lane] = 0;
    uint x = group.x * 64 + lane;
    if (x < p.extent.x) {
        uint first = group.y * 64;
        uint count = min(64u, p.extent.y - first);
        for (uint i = 0; i < count; ++i) {
            let pixel = hdr[uint2(x, first + i)];
            if (pixel.w < 0)
                continue;
            let bin = drt::exposure_bin(pixel.xyz, p.linear709 != 0);
            if (bin >= 0)
                columns[uint(bin) / 4][lane] += 1u << (8u * (uint(bin) % 4));
        }
    }
    GroupMemoryBarrierWithGroupSync();
    uint4 totals = 0;
    for (uint col = 0; col < 64; ++col) {
        // 每行仍遍历所有列，同一轮不同线程访问不同的共享内存 bank。
        let packed = columns[lane][col ^ lane];
        totals += (packed >> uint4(0, 8, 16, 24)) & 255u;
    }
    let tiles_x = 1u + (p.extent.x - 1u) / 64;
    p.histogram[(group.y * tiles_x + group.x) * 64u + lane] = totals;
}

groupshared uint offsets[2][64];
groupshared float weights[64];
groupshared uint2 limits[64];
[shader("compute")][numthreads(64, 1, 1)] func update_main(uint3 group : SV_GroupID,
                                                           uint lane : SV_GroupIndex) {
    // 大图先按行号模 64 分组。每组独占第一行和后续同余行，归并后可原地写回第一行。
    // 与 Program::record 一致，第二轮只归并前 64 行，单组独占曝光历史。
    let stride = p.histogram_rows > 64u ? 64u : 1u;
    uint4 sum = 0;
    for (uint row = group.x; row < p.histogram_rows; row += stride)
        sum += p.histogram[row * 64u + lane];
    if (stride > 1) {
        p.histogram[group.x * 64u + lane] = sum;
        return;
    }
    // 每线程先求连续四桶的包含式前缀和，再对 64 组总数扫描。每轮只写另一行，
    // 避免依赖子组大小或线程的执行顺序。总像素数已由 Frame 校验可用 uint 表示。
    uint4 counts = sum;
    counts.yzw += counts.xyz;
    counts.zw += counts.xy;
    offsets[0][lane] = counts.w;
    [unroll] for (uint i = 0u; i < 6; ++i) {
        GroupMemoryBarrierWithGroupSync();
        let step = 1u << i;
        let src = i & 1;
        offsets[1 - src][lane] =
            offsets[src][lane] + (lane >= step ? offsets[src][lane - step] : 0u);
    }
    GroupMemoryBarrierWithGroupSync();
    let valid = offsets[0][63];
    let begin = valid / 200u;
    let end = valid - begin;
    let retained = end - begin;
    // 每桶的计数区间与 [begin, end) 求交，左右端都可能只留下部分样本。
    let right = counts + (offsets[0][lane] - counts.w);
    let clipped = clamp(right, begin, end) - clamp(right - sum, begin, end);
    let index = lane * 4u + uint4(0, 1, 2, 3);
    let bits = select(clipped > 0u, uint4(1, 2, 4, 8), uint4(0));
    let mask = bits.x | bits.y | bits.z | bits.w;
    weights[lane] = dot(float4(clipped), float4(index));
    limits[lane] =
        mask == 0 ? uint2(255, 0) : lane * 4u + uint2(firstbitlow(mask), firstbithigh(mask));
    // 空组的 (255, 0) 是 min/max 的单位元。归并结束后只由线程 0 更新曝光。
    [unroll] for (uint step = 32; step != 0; step >>= 1) {
        GroupMemoryBarrierWithGroupSync();
        if (lane < step) {
            weights[lane] += weights[lane + step];
            limits[lane] = uint2(min(limits[lane].x, limits[lane + step].x),
                                 max(limits[lane].y, limits[lane + step].y));
        }
    }
    if (lane != 0)
        return;
    let minimum_bin = limits[0].x;
    let maximum_bin = limits[0].y;
    let weighted_bins = weights[0];
    var state : drt::ExposureState = {};
    if (p.reset == 0)
        state = p.state[0];
    let instant = p.reset != 0 || p.instant != 0 || state.initialized == 0;
    if (valid == 0) {
        if (instant) {
            state = {};
            state.initialized = 1;
            p.state[0] = state;
        }
        return;
    }
    state.measured_log_brightness = drt::exposure_bin_log(weighted_bins / float(retained));
    let minimum = drt::exposure_bin_log(minimum_bin);
    let maximum = drt::exposure_bin_log(maximum_bin);
    state.target_ev = drt::exposure_target_ev(state.measured_log_brightness, minimum, maximum,
                                              p.auto_exposure_strength);
    state.exposure_ev =
        instant ? state.target_ev
                : drt::exposure_adapt(state.exposure_ev, state.target_ev, p.delta_seconds);
    state.initialized = 1;
    p.state[0] = state;
}
