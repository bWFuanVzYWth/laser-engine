import light_tree;
using namespace light_tree;

struct Build {
    Tree tree;
    uint *source;
    uint4 *sorted, *destination;
    uint upper, mode, width, first;
};
[[vk::push_constant]] ConstantBuffer<Build> p;
groupshared uint4 tile[64];

uint interleave(uint v) {
    v &= 1023;
    v = (v | v << 16) & 0x30000ff;
    v = (v | v << 8) & 0x300f00f;
    v = (v | v << 4) & 0x30c30c3;
    return (v | v << 2) & 0x9249249;
}
uint morton(uint3 p) {
    return interleave(p.x) | interleave(p.y) << 1 | interleave(p.z) << 2;
}
bool before(uint4 a, uint4 b) {
    return a.x != b.x ? a.x < b.x : a.y != b.y ? a.y < b.y : a.z != b.z ? a.z < b.z : a.w < b.w;
}
struct Summary {
    float4 metric;
    uint leaves;
    float radius2;
};
Summary leaf(uint rank) {
    Summary n = {};
    if (p.upper != 0) {
        let place = ((Placement *)p.source)[rank];
        let root = place.local.metrics[0];
        n.metric = float4(place.apply(root.xyz), root.w * place.emission * place.areaScale);
        n.leaves = place.local.count;
    } else {
        let q = ((Quad *)p.source)[rank];
        let a = q.vertex(0);
        let b = q.vertex(1);
        let c = q.vertex(2);
        let d = q.vertex(3);
        let area0 = length(cross(b - a, c - a));
        let area1 = length(cross(c - a, d - a));
        n.metric = float4((a + c + lerp(d, b, area0 / (area0 + area1))) / 3., q.power);
        n.leaves = 1;
        n.radius2 = 0.25 * (dot(b - a, b - a) + dot(d - a, d - a));
    }
    return n;
}
[shader("compute")][numthreads(64, 1, 1)] void build_lights(uint3 tid : SV_DispatchThreadID,
                                                            uint lane : SV_GroupIndex) {
    let i = tid.x + p.first;
    let count = p.tree.count;
    if (p.mode == 0) {
        uint4 k = uint4(0xffffffff);
        if (i < count) {
            let c = leaf(i).metric.xyz;
            uint3 v = asuint(c);
            v ^= asuint(asint(v) >> 31) | 0x80000000;
            k = uint4(morton(v >> 22), morton(v >> 12), morton(v >> 2), i);
        }
        tile[lane] = k;
        GroupMemoryBarrierWithGroupSync();
        [unroll] for (uint width = 2; width <= 64; width *= 2) {
            [unroll] for (uint stride = width / 2; stride != 0; stride /= 2) {
                let peer = lane ^ stride;
                if (lane < peer) {
                    let a = tile[lane];
                    let b = tile[peer];
                    if ((lane & width) == 0 ? before(b, a) : before(a, b)) {
                        tile[lane] = b;
                        tile[peer] = a;
                    }
                }
                GroupMemoryBarrierWithGroupSync();
            }
        }
        if (i < count)
            p.destination[i] = tile[lane];
        return;
    }
    if (p.mode == 1) {
        if (i >= count)
            return;
        let width = p.width;
        let base = i / (2 * width) * (2 * width);
        let right = i - base >= width;
        let other = right ? base : base + width;
        uint lo = min(other, count), hi = min(other + width, count);
        let key = p.sorted[i];
        while (lo < hi) {
            let mid = (lo + hi) / 2;
            if (before(p.sorted[mid], key))
                lo = mid + 1;
            else
                hi = mid;
        }
        p.destination[base + (i - (right ? base + width : base)) + (lo - min(other, count))] = key;
        return;
    }
    let level = p.width;
    if (i >= (1u << level))
        return;
    uint heap = 1, parent = 0, side = 0, n = count, begin = 0;
    for (uint depth = level; depth > 0; --depth) {
        if (n == 1)
            return;
        let half = n / 2;
        parent = p.tree.branch(heap, begin);
        side = (i >> (depth - 1)) & 1;
        if (side != 0) {
            heap = 2 * heap + 1;
            begin += half;
            n -= half;
        } else {
            heap = 2 * heap;
            n = half;
        }
    }
    // 最后一次排序的另一半临时缓冲在归约期间保存上层后代数。
    let counts = (uint2 *)p.destination;
    Summary node = {};
    if (n == 1) {
        let rank = count == 1 ? 0 : p.sorted[begin].w;
        node = leaf(rank);
        uint id;
        if (p.upper != 0) {
            let placement = ((Placement *)p.source)[rank];
            ((Placement *)p.tree.records)[begin] = placement;
            id = placement.instanceID();
        } else {
            let q = ((Quad *)p.source)[rank];
            let vertices = p.tree.vertices(begin);
            vertices[0] = float4(q.vertex(0), asfloat(q.quad));
            vertices[1] = float4(q.vertex(1), asfloat(q.userData));
            vertices[2] = float4(q.vertex(2), node.radius2);
            vertices[3] = float4(q.vertex(3), 0.);
            id = q.quad;
        }
        if (p.tree.lookupKind() == 2)
            ((uint *)p.tree.lookup)[id] = begin;
        else if (p.tree.lookupKind() == 1)
            ((uint *)(p.tree.lookup + 1))[id - p.tree.lookup[0].x] = begin + 1;
        else
            p.tree.lookup[rank] = uint2(id, begin);
    } else {
        let packet = p.tree.branch(heap, begin);
        let pair = p.tree.pair(packet);
        let a = pair[0];
        let b = pair[1];
        let power = a.w + b.w;
        node.metric = float4(lerp(a.xyz, b.xyz, b.w / power), power);
        float aux = 0.;
        if (p.upper != 0) {
            let childCounts = counts[packet];
            node.leaves = childCounts.x + childCounts.y;
            aux = asfloat(childCounts.x);
        } else if (n <= 3) {
            aux = p.tree.radius2(begin);
            if (n == 2 && aux != p.tree.radius2(begin + 1))
                aux = -1.;
        }
        // 先汇总给父分支的原始功率，再把该分支改写为查询格式。
        pair[0].w = a.w >= b.w ? b.w / a.w : -(a.w / b.w);
        pair[1].w = aux;
    }
    if (level == 0) {
        p.tree.metrics[0] = node.metric;
    } else {
        p.tree.pair(parent)[side] = node.metric;
        if (p.upper != 0)
            ((uint *)counts)[2 * parent + side] = node.leaves;
    }
}
