import vcm;
using namespace vcm;

[[vk::binding(5, 0)]] ConstantBuffer<Iteration> iteration;
[[vk::binding(10, 0)]] RWByteAddressBuffer workspace;

struct Step {
    uint slots;
    uint width;
    uint stride;
    uint row_width;
};
[[vk::push_constant]] ConstantBuffer<Step> step;

static const uint TILE = 256u;
groupshared uint2 tile[TILE];

func build_vcm_bounds(uint index, uint sorted, uint slots) {
    let leaves = sorted / VCM_LEAF_WIDTH;
    if (index >= leaves)
        return;
    let base = vcm_bounds_base(sorted, slots);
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
    float radius = 0.;
    if (any(low > high))
        low = high = asfloat(0x7fc00000u);
    else
        radius = RadiusField(iteration).bounds_padding(low, high);
    workspace.Store3(address, asuint(low - radius));
    workspace.Store3(address + 12u, asuint(high + radius));
}

func index_vcm_cache(uint index) {
    let slots = step.slots;
    let sorted = step.width;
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
    if (stride == 0xffffffffu) {
        index_vcm_cache(index);
        return;
    }
    if (stride == 0xfffffffeu) {
        build_vcm_bounds(index, width, step.slots);
        return;
    }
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
    tile[local] =
        stride == 0u && index >= step.slots ? uint2(0xffffffffu) : workspace.Load2(8u * index);
    GroupMemoryBarrierWithGroupSync();
    if (stride == 0u) {
        for (uint k = 2u; k <= TILE; k <<= 1u)
            local_merge(index, local, k, k >> 1u);
    } else {
        local_merge(index, local, width, stride);
    }
    workspace.Store2(8u * index, tile[local]);
}
