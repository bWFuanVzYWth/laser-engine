[[vk::binding(10, 0)]] RWByteAddressBuffer workspace;

struct Step {
    uint photon_count;
    uint width;
    uint stride;
    uint row_width;
};
[[vk::push_constant]] ConstantBuffer<Step> step;

static const uint TILE = 256u;
groupshared uint2 tile[TILE];

#if defined(VCM_INDEX)
#include "vcm_cache_layout.inc.slang"
#if defined(VCM_RTNN)
#include "prism_params.inc.slang"
#endif

#if defined(VCM_RTNN)
func build_vcm_bounds(uint index, uint sorted, uint slots) {
    if (index >= sorted / VCM_LEAF_WIDTH)
        return;
    let base = vcm_directory_base(sorted, slots);
    float3 low = 1e30;
    float3 high = -1e30;
    let query = vcm_query_base(sorted, slots);
    [unroll] for (uint item = 0u; item < VCM_LEAF_WIDTH; ++item) {
        let i = index * VCM_LEAF_WIDTH + item;
        if (i < slots && workspace.Load(8u * i) < VCM_KEY_LIMIT) {
            let position = asfloat(workspace.Load3(query + VCM_QUERY_BYTES * i));
            low = min(low, position);
            high = max(high, position);
        }
    }
    // 加速结构按叶容量重建。以 NaN 标识没有有效光子的 AABB。
    let address = base + VCM_BOUNDS_BYTES * index;
    let radius = vcm_radius(params.frame, params.sppm);
    if (any(low > high))
        low = high = asfloat(0x7fc00000u);
    workspace.Store3(address, asuint(low - radius));
    workspace.Store3(address + 12u, asuint(high + radius));
}
#endif

func index_vcm_cache(uint index) {
    let slots = step.photon_count;
    let sorted = step.width;
#if !defined(VCM_RTNN)
    // 按键前缀建立查询目录。末项指向第一个空槽。
    if (index < VCM_DIRECTORY_ENTRIES) {
        let key = index << VCM_DIRECTORY_SHIFT;
        var lo = 0u;
        var hi = sorted;
        [loop] while (lo < hi) {
            let mid = (lo + hi) >> 1u;
            if (workspace.Load(8u * mid) < key)
                lo = mid + 1u;
            else
                hi = mid;
        }
        workspace.Store(vcm_directory_base(sorted, slots) + 4u * index, lo);
    }
#endif
    // 合并先线性读取位置与通量，命中圆核后才访问原始顶点。
    if (index < slots) {
        let entry = workspace.Load2(8u * index);
        if (entry.x < VCM_KEY_LIMIT) {
            let position_beta = workspace.Load4(vcm_address(sorted, entry.y));
            workspace.Store4(vcm_query_base(sorted, slots) + VCM_QUERY_BYTES * index,
                             position_beta);
        }
    }
}
#endif

func less(uint2 a, uint2 b) -> bool {
    return a.x < b.x || (a.x == b.x && a.y < b.y);
}

func local_merge(uint index, uint local, uint width, uint first_stride) {
    for (uint stride = first_stride; stride > 0u; stride >>= 1u) {
        let a = tile[local];
        let b = tile[local ^ stride];
        let low = ((index & width) == 0u) == ((local & stride) == 0u);
        let result = less(a, b) == low ? a : b;
        GroupMemoryBarrierWithGroupSync();
        tile[local] = result;
        GroupMemoryBarrierWithGroupSync();
    }
}

[shader("compute")][numthreads(256, 1, 1)] void compute_main(uint3 global : SV_DispatchThreadID,
                                                             uint3 lane : SV_GroupThreadID) {
    let index = global.x + global.y * step.row_width;
    let local = lane.x;
    let width = step.width;
    let stride = step.stride;
#if defined(VCM_INDEX)
    if (stride == 0xffffffffu) {
        index_vcm_cache(index);
        return;
    }
#if defined(VCM_RTNN)
    if (stride == 0xfffffffeu) {
        build_vcm_bounds(index, width, step.photon_count);
        return;
    }
#endif
#endif
    if (stride >= TILE) {
        // 每对全局位置只有低地址线程读写，所有对互不相交。
        if ((index & stride) == 0u) {
            let other = index | stride;
            let a = workspace.Load2(8u * index);
            let b = workspace.Load2(8u * other);
            if (less(b, a) == ((index & width) == 0u)) {
                workspace.Store2(8u * index, b);
                workspace.Store2(8u * other, a);
            }
        }
        return;
    }
    tile[local] = stride == 0u && index >= step.photon_count ? uint2(0xffffffffu)
                                                             : workspace.Load2(8u * index);
    GroupMemoryBarrierWithGroupSync();
    if (stride == 0u) {
        for (uint k = 2u; k <= TILE; k <<= 1u)
            local_merge(index, local, k, k >> 1u);
    } else {
        local_merge(index, local, width, stride);
    }
    workspace.Store2(8u * index, tile[local]);
}
