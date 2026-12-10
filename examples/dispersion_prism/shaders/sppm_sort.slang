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
