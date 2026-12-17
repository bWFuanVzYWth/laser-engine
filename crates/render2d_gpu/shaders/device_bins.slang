// grid 以 uint2 为单位。0..5 是两条计算和一条绘制命令，其后是两列任务号、
// 各区间局部秩、每组前缀、密集区间的子行目录。所有前缀都按原始区间顺序。
groupshared uint2 ranks[512];
func inclusive(uint2 value, uint lane) -> uint2 {
    ranks[lane] = value;
    GroupMemoryBarrierWithGroupSync();
    // 每轮只读上一页，交替写入另一页。八轮后回到第一页。
    var page = 0u;
    for (uint i = 1; i < 256; i *= 2) {
        let left = ranks[page + (lane >= i ? lane - i : lane)];
        if (lane >= i)
            value += left;
        page ^= 256u;
        ranks[page + lane] = value;
        GroupMemoryBarrierWithGroupSync();
    }
    return value;
}
[shader("compute")][numthreads(256, 1, 1)] func bin_count(uint3 group : SV_GroupID,
                                                          uint lane : SV_GroupIndex) {
    let block = group.x + 65535u * group.y;
    let id = block * 256u + lane;
    let n = view.dirtyCount;
    // 最后一行可能补齐整个空组，必须在同步前整组退出。
    if (block * 256u >= n)
        return;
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
        view.grid[6u + 3u * n + block] = sum;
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
    let block = group.x + 65535u * group.y;
    let id = block * 256u + lane;
    if (id >= n)
        return;
    let entry = view.grid[6u + 2u * n + id];
    let offset = view.grid[6u + n * 3u + block] + (entry >> 1u);
    if ((entry.x & 1u) != 0u)
        view.grid[6u + offset.x] = uint2(id, 0);
    if ((entry.y & 1u) != 0u)
        view.grid[6u + n + offset.y] = uint2(id, 0);
}

// bin_rows 的两种任务分别暂存跳变边的纵向区间和矩形边界。
groupshared float2 intervals[128];
groupshared float4 rectangles[128];
// 每个输出块的四组各占 16 个子区。每 32 个图层产生至多一条有序掩码记录。
// 记录用原始字地址指向第一条矩形，与积分核共享同一份局部坐标。
func binRectangles(Instance item, uint lane, uint root, uint count, uint base) {
    let batch = lane / 16u;
    let part = lane % 16u;
    let offset = uint2(batch % 2u, batch / 2u) * 8u;
    let xy = uint2(part % 4u, part / 4u) * 11u;
    let p = item.rect.xy + float2(offset) + float2(xy) * 0.25 - 1.5;
    let lo = clamp(p, 0., float2(view.extent) - 0.25) - item.rect.xy;
    let hi = clamp(p + 2.5, 0., float2(view.extent) - 0.25) - item.rect.xy + 0.25;
    let slot = base + lane * (1u + (count + 31u) / 32u);
    var used = 0u;
    for (uint start = 0u; start < count; start += 128u) {
        let i = start + lane;
        if (i < count)
            rectangles[lane] = jumpColor(root + 1u + 8u * i);
        GroupMemoryBarrierWithGroupSync();
        if (lane < 64u) {
            for (uint j = 0u; j < 128u && start + j < count; j += 32u) {
                var mask = 0u;
                for (uint k = 0u; k < min(32u, count - start - j); ++k) {
                    let r = rectangles[j + k];
                    if (all(r.xy < hi) && all(r.zw > lo))
                        mask |= 1u << k;
                }
                if (mask != 0u)
                    view.grid[slot + 1u + used++] = uint2(mask, root + 1u + 8u * (start + j));
            }
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (lane < 64u)
        view.grid[slot] = uint2(used, 0u);
}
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
    let baseSlot = 6u + 3u * n + (n + 255u) / 256u + asuint(item.rect.w) - 1u;
    if (item.params.x == 5.) {
        binRectangles(item, lane, table, count, baseSlot);
        return;
    }
    // 跳变子行按序保留非空的 32 边掩码，每轮共享 128 个纵向范围。
    let start = baseSlot + lane * (1u + (count + 31u) / 32u);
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
