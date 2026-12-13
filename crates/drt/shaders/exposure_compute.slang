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
        let packed = columns[lane][col];
        totals += (packed >> uint4(0, 8, 16, 24)) & 255u;
    }
    let tiles_x = 1u + (p.extent.x - 1u) / 64;
    let base = (group.y * tiles_x + group.x) * 256u + 4u * lane;
    for (uint channel = 0; channel < 4; ++channel)
        p.histogram[base + channel] = totals[channel];
}

groupshared uint bins[256];
[shader("compute")][numthreads(64, 1, 1)] func update_main(uint lane : SV_GroupIndex) {
    let tiles = 1u + (p.extent - 1u) / 64u;
    let count = tiles.x * tiles.y;
    for (uint bin = lane; bin < 256; bin += 64) {
        uint sum = 0;
        for (uint tile = 0; tile < count; ++tile)
            sum += p.histogram[tile * 256u + bin];
        bins[bin] = sum;
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane != 0)
        return;
    uint valid = 0;
    for (uint i = 0; i < 256; ++i)
        valid += bins[i];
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
    let begin : uint = valid / 200;
    let end = valid - begin;
    var cursor : uint = 0;
    var retained : uint = 0;
    var weighted_bins : float = 0;
    var minimum_bin : uint = 0;
    var maximum_bin : uint = 0;
    for (var bin : uint = 0; bin < 256; ++bin) {
        let next : uint = cursor + bins[bin];
        let low = max(cursor, begin);
        let high = min(next, end);
        if (high > low) {
            if (retained == 0)
                minimum_bin = bin;
            maximum_bin = bin;
            weighted_bins += float(bin) * float(high - low);
            retained += high - low;
        }
        cursor = next;
    }
    if (retained == 0)
        return;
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
