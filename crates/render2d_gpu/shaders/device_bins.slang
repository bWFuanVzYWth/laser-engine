// grid 以 uint2 为单位。0..5 是两条计算和一条绘制命令，其后是两列任务号、
// 各区间局部秩、每组前缀、密集区间的子行目录。所有前缀都按原始区间顺序。
groupshared uint2 ranks[256];
func inclusive(uint2 value, uint lane) -> uint2 {
    ranks[lane] = value;
    GroupMemoryBarrierWithGroupSync();
    for (uint i = 1; i < 256; i *= 2) {
        let left = ranks[lane >= i ? lane - i : lane];
        if (lane >= i)
            value += left;
        GroupMemoryBarrierWithGroupSync();
        ranks[lane] = value;
        GroupMemoryBarrierWithGroupSync();
    }
    return value;
}
[shader("compute")][numthreads(256, 1, 1)] func bin_count(uint3 group : SV_GroupID,
                                                          uint lane : SV_GroupIndex) {
    let id = group.x * 256u + lane;
    let n = view.dirtyCount;
    var flag = uint2(0);
    if (id < n) {
        let item = view.instances[id];
        // 与重建的常量路径完全相同，四通道全部存为零才省略绘制。
        let empty = all(item.params.zw != 0.) &&
                    all(packColor(float4(item.color.rgb, saturate(item.color.a))) == uint2(0));
        flag = uint2(empty ? 0u : 1u, asuint(item.rect.w) != 0u ? 1u : 0u);
    }
    let sum = inclusive(flag, lane);
    if (id < n)
        view.grid[6u + 2u * n + id] = ((sum - flag) << 1u) | flag;
    if (lane == 255u)
        view.grid[6u + 3u * n + group.x] = sum;
}[shader("compute")][numthreads(256, 1, 1)] func bin_scan(uint lane : SV_GroupIndex) {
    let n = view.dirtyCount;
    let groups = (n + 255u) / 256u;
    var carry = uint2(0);
    for (uint i = 0u; i < groups; i += 256u) {
        let slot = 6u + n * 3u + i + lane;
        var v = uint2(0);
        if (i + lane < groups)
            v = view.grid[slot];
        let sum = inclusive(v, lane);
        if (i + lane < groups)
            view.grid[slot] = carry + sum - v;
        carry += ranks[255];
        GroupMemoryBarrierWithGroupSync();
    }
    if (lane == 0u) {
        // 直接排列的前缀不会被压缩，余下工作由间接调度消费。
        let jobs = carry.x - view.dirtyStart;
        view.grid[0] = uint2(min(jobs, 65535u), 4u);
        view.grid[1] = uint2((jobs + 65534u) / 65535u, carry.x);
        view.grid[2] = uint2(6u, carry.x);
        view.grid[3] = uint2(0);
        view.grid[4] = uint2(min(carry.y, 65535u), (carry.y + 65534u) / 65535u);
        view.grid[5] = uint2(1u, carry.y);
    }
}
[shader("compute")][numthreads(256, 1, 1)] func bin_scatter(uint3 group : SV_GroupID,
                                                            uint lane : SV_GroupIndex) {
    let n = view.dirtyCount;
    let id = group.x * 256u + lane;
    if (id >= n)
        return;
    let entry = view.grid[6u + 2u * n + id];
    let offset = view.grid[6u + n * 3u + group.x] + (entry >> 1u);
    if ((entry.x & 1u) != 0u)
        view.grid[6u + offset.x] = uint2(id, 0);
    if ((entry.y & 1u) != 0u)
        view.grid[6u + n + offset.y] = uint2(id, 0);
}
// 各子行按序保留非空的 32 边掩码。每轮读取 128 条记录，组内共享纵向范围。
groupshared float2 intervals[128];
[shader("compute")][numthreads(128, 1, 1)] func bin_rows(uint3 group : SV_GroupID,
                                                         uint lane : SV_GroupIndex) {
    let work = group.x + 65535u * group.y;
    if (work >= view.grid[5].y)
        return;
    let item = view.instances[view.grid[6u + view.dirtyCount + work].x];
    let table = asuint(item.params.y);
    let tag = view.outlines[table];
    let lines = (tag & 0x40000000u) != 0u;
    let count = tag & 0x3fffffffu;
    let n = view.dirtyCount;
    let start = 6u + 3u * n + (n + 255u) / 256u + asuint(item.rect.w) - 1u +
                lane * (1u + (count + 31u) / 32u);
    let y = float(lane) * 0.25 - 1.5;
    var used = 0u;
    var total = 0u;
    for (uint base = 0u; base < count; base += 128u) {
        let id = base + lane;
        var ab = float2(0.);
        if (id < count) {
            let addr = table + 2u + id * (lines ? 8u : 13u);
            if (lines) {
                ab = float2(asfloat(view.outlines[addr + 1]), asfloat(view.outlines[addr + 3]));
            } else {
                let degree = view.outlines[addr];
                ab = degree == 0u ? float2(asfloat(view.outlines[addr + 5]),
                                           asfloat(view.outlines[addr + 6]))
                                  : float2(asfloat(view.outlines[addr + 2]),
                                           asfloat(view.outlines[addr + 2 + 2 * degree]));
            }
        }
        intervals[lane] = ab;
        GroupMemoryBarrierWithGroupSync();
        if (lane < 76u) {
            for (uint j = 0; j < 128u && base + j < count; j += 32u) {
                var mask = 0u;
                [unroll] for (uint k = 0; k < 32u; ++k) {
                    let extent = intervals[j + k];
                    if (extent.x < y + 0.25 && extent.y > y)
                        mask |= 1u << k;
                }
                if (mask != 0u) {
                    view.grid[start + 1u + used++] = uint2(mask, base + j);
                    total += countbits(mask);
                }
            }
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (lane < 76u)
        view.grid[start] = uint2(total, used);
}
