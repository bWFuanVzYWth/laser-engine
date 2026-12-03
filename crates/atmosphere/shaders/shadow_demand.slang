// 先投影本帧参与积分的极线，再按级联和行独占写入需求位图。
import atmosphere_terrain_frame;
import atmosphere_epipolar;
import atmosphere_shadow_math;
using namespace atmosphere;
[[vk::binding(0, 0)]] var frames : StructuredBuffer<TerrainFrame>;
[[vk::binding(1, 0)]] var segments : RWStructuredBuffer<float4>;
[[vk::binding(2, 0)]] var demand : RWStructuredBuffer<uint>;

[shader("compute")][numthreads(64, 1, 1)] func shadow_segments(uint3 id : SV_DispatchThreadID)
    -> void {
        let f = frames[0];
        let count = TERRAIN_SLICES / f.source.update_stride;
        if (id.x >= count)
            return;
        let ray = terrain_ray(f, TERRAIN_RADIAL - 1, terrain_slice_index(f, id.x));
        let projected = float2(dot(ray, f.source.basis_u), dot(ray, f.source.basis_v));
        let n = length(projected);
        let dir = n > 1e-6 ? projected / n : float2(1, 0);
        let major = max(abs(dir.x), abs(dir.y));
        let size = shadow_texel_size(int(id.y));
        let end = min(254.0 * size / major, TERRAIN_RANGE_M);
        let start = id.y == 0 ? 0.0 : min(127.0 * size / major, TERRAIN_RANGE_M);
        let origin = frac(f.source.wrapped_grid / size) + 256;
        segments[id.y * TERRAIN_SLICES + id.x] =
            float4(origin + dir * (start / size), origin + dir * (end / size));
    }

// 每条极线穿过的格子及 3x3 邻域在给定行上是一个连续区间。
// 边界预留半格覆盖浮点 DDA 的取整误差。额外请求只更新缓存，不参与剖面积分。
groupshared var row_masks : uint[32][16];
[shader("compute")][numthreads(32, 1, 1)] func shadow_demand(uint3 group : SV_GroupID,
                                                             uint lane : SV_GroupIndex) -> void {
    for (var w = 0; w < 16; ++w)
        row_masks[lane][w] = 0;
    let count = TERRAIN_SLICES / frames[0].source.update_stride;
    let y = float(group.y);
    for (var i = lane; i < count; i += 32) {
        let s = segments[group.z * TERRAIN_SLICES + i];
        let d = s.zw - s.xy;
        let bottom = y - 1.5;
        let top = y + 2.5;
        if (max(s.y, s.w) < bottom || min(s.y, s.w) > top)
            continue;
        var t = float2(0, 1);
        if (abs(d.y) > 1e-6) {
            let v = (float2(bottom, top) - s.y) / d.y;
            t = saturate(float2(min(v.x, v.y), max(v.x, v.y)));
        }
        let x = s.x + d.x * t;
        let left = uint(clamp(floor(min(x.x, x.y) - 1.5), 0., 511.));
        let right = uint(clamp(floor(max(x.x, x.y) + 1.5), 0., 511.));
        for (var w = left / 32; w <= right / 32; ++w) {
            let lo = w == left / 32 ? left % 32 : 0;
            let hi = w == right / 32 ? right % 32 : 31;
            row_masks[lane][w] |= (0xffffffffu << lo) & (0xffffffffu >> (31u - hi));
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane < 16) {
        var word = 0u;
        for (var i = 0; i < 32; ++i)
            word |= row_masks[i][lane];
        demand[(group.z * 512 + group.y) * 16 + lane] = word;
    }
}
