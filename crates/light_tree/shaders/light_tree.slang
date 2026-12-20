module light_tree;
namespace light_tree {
// 分支占 32 B，两个质心外的两字分别保存有符号的相对功率和分支附加量。
// 上层保存左子树灯数，下层在叶分支保存半径。根摘要仍保存总功率。
public struct Tree {
    public float4 *metrics;
    public uint2 *lookup;
    public uint *records;
    public uint count, leavesAndLookup;
    public uint leaves() {
        return leavesAndLookup & 0x3fffffff;
    }
    public uint lookupKind() {
        return leavesAndLookup >> 30;
    }
    public uint firstID() {
        return lookupKind() == 2 ? 0 : lookup[0].x;
    }

    // 局部树每个面占四个 float4。前三个 w 分量存面号、材质附加量和半径平方。
    public float4 *vertices(uint rank) {
        return (float4 *)records + 4 * rank;
    }
    public float radius2(uint rank) {
        return vertices(rank)[2].w;
    }
    // 最深层只有双叶分支需要槽位。之前各段长度为 1 或 2，
    // begin 减去此前段数恰好等于此前双叶分支数。
    /// 构建时按树的叶数求末层宽度。逐层遍历在循环外只求一次。
    public uint branch(uint heap, uint begin) {
        return branch(heap, begin, 1u << firstbithigh(count));
    }
    /// width 必须是小于等于 count 的最大二次幂。
    public uint branch(uint heap, uint begin, uint width) {
        return select(heap < width, heap - 1u, width - 1u + begin - (heap - width));
    }
    public float4 *pair(uint packet) {
        return metrics + 2 + 2 * packet;
    }
};
public struct Quad {
    public float xyz[12];
    public uint quad;
    public float power;
    public uint userData;
    public float3 vertex(uint i) {
        return float3(xyz[3 * i], xyz[3 * i + 1], xyz[3 * i + 2]);
    }
};
public struct Placement {
    public Tree local;
    public float4 rows[3];
    public uint instanceAndTransform;
    public float emission, areaScale, winding;
    public uint instanceID() {
        return instanceAndTransform & 0xffffff;
    }
    public uint transformKind() {
        return instanceAndTransform >> 24;
    }
    public float3 offset() {
        return float3(rows[0].w, rows[1].w, rows[2].w);
    }
    public float3 apply(float3 p) {
        let v = float4(p, 1);
        return float3(dot(rows[0], v), dot(rows[1], v), dot(rows[2], v));
    }
};

[[vk::binding(9, 0)]] StructuredBuffer<Tree> world;
public bool has_lights() {
    return (world[0].count | world[1].count) != 0;
}
public struct LightSample {
    public uint instance, quad, userData;
    public float pmf, winding;
    public float3 a, b, c, d;
};
static const uint SELECTOR_BITS = 24;
static const uint SELECTORS = 1u << SELECTOR_BITS;

// 24 位选择器在两个子树之间划分，给每个正功率叶至少一个格点。
// 最后一级继续使用实例分得的区间，因此一个随机数及最终区间长度足以描述整条路径。
uint split(float2 distance2, float2 power, uint2 leaves, uint count) {
    let scale = max(distance2.x, distance2.y);
    // 两个质心都在接收点时只按功率分配。归一化避免极端距离使乘积溢出。
    let relative = distance2.yx / select(scale > 0., scale, 1.);
    let score = select(bool2(scale > 0.), power * relative, power);
    let total = score.x + score.y;
    let probability = score.x / select(total > 0., total, 1.);
    let scaled = float(count) * clamp(probability, 1e-6, 1. - 1e-6);
    return clamp(uint(round(scaled)), leaves.x, count - leaves.y);
}
struct Interval {
    uint rank, selector, count, other_count;
};
func walk<let local : bool, let reverse : bool, let paired : bool>(Tree tree, Placement transform,
                                                                   float3 p, uint rank,
                                                                   uint selector, uint count,
                                                                   float3 other, uint other_count)
    -> Interval {
    uint heap = 1, begin = 0, n = tree.count, descendants = tree.leaves();
    let width = 1u << firstbithigh(n);
    // 只有一般仿射需逐层变换质心。共用取数和区间更新，避免为两类局部树各展开整段循环。
    let affine = local && transform.transformKind() == 2;
    let radius_scale = select(affine, transform.areaScale, 1.);
    [loop] while (n > 1) {
        let half = n / 2;
        let pair = tree.pair(tree.branch(heap, begin, width));
        let a = loadAligned<16>(pair);
        let b = loadAligned<16>(pair + 1);
        float3 da = a.xyz, db = b.xyz;
        if (affine) {
            da = transform.apply(da);
            db = transform.apply(db);
        }
        float2 other_distance2 = 0.;
        if (paired) {
            let oa = da - other;
            let ob = db - other;
            other_distance2 = float2(dot(oa, oa), dot(ob, ob));
        }
        da -= p;
        db -= p;
        var distance2 = float2(dot(da, da), dot(db, db));
        uint2 leaves;
        if (local) {
            leaves = uint2(half, n - half);
            if (half == 1) {
                // 一对等半径叶直接共享精确半径。异半径叶保留完整 f32。
                float2 radii = b.ww;
                if (n == 2 && b.w < 0)
                    radii = float2(tree.radius2(begin), tree.radius2(begin + 1));
                let r2 = radius_scale * float2(radii.x, select(n == 2, radii.y, 0.));
                distance2 += r2;
                if (paired)
                    other_distance2 += r2;
            }
        } else {
            let left = asuint(b.w);
            leaves = uint2(left, descendants - left);
        }
        let power = select(bool2(asint(a.w) < 0), float2(abs(a.w), 1.), float2(1., a.w));
        let l = split(distance2, power, leaves, count);
        let right = reverse ? rank >= begin + half : selector >= l;
        if (paired) {
            let other_left = split(other_distance2, power, leaves, other_count);
            other_count = select(right, other_count - other_left, other_left);
        }
        if (!local)
            descendants = select(right, leaves.y, leaves.x);
        begin += select(right, half, 0u);
        if (!reverse)
            selector -= select(right, l, 0u);
        count = select(right, count - l, l);
        heap = (heap << 1) | uint(right);
        n = select(right, n - half, half);
    }
    return {begin, selector, count, other_count};
}
// 平移和相似变换下两子距离具有共同尺度，变换一次接收点即可在局部空间划分区间。
func local_receiver(Placement placement, float3 receiver) -> float3 {
    let kind = placement.transformKind();
    var p = kind == 2 ? receiver : receiver - placement.offset();
    if (kind == 1)
        p = (p.x * placement.rows[0].xyz + p.y * placement.rows[1].xyz +
             p.z * placement.rows[2].xyz) /
            placement.areaScale;
    return p;
}
// 静态覆盖和动态实例独立构建；混合根在接收点处按同一评分合并两段选择区间。
uint static_slots(float3 receiver, Tree fixedTree, Tree movingTree) {
    if (movingTree.count == 0)
        return SELECTORS;
    if (fixedTree.count == 0)
        return 0;
    let a = loadAligned<16>(fixedTree.metrics);
    let b = loadAligned<16>(movingTree.metrics);
    let da = receiver - a.xyz;
    let db = receiver - b.xyz;
    return split(float2(dot(da, da), dot(db, db)), float2(a.w, b.w) / max(a.w, b.w),
                 uint2(fixedTree.leaves(), movingTree.leaves()), SELECTORS);
}
LightSample decode_light(Placement placement, uint rank, float pmf) {
    LightSample result = {};
    let vertices = placement.local.vertices(rank);
    let a = loadAligned<16>(vertices);
    let b = loadAligned<16>(vertices + 1);
    let c = loadAligned<16>(vertices + 2);
    let d = loadAligned<16>(vertices + 3);
    result.instance = placement.instanceID();
    result.quad = asuint(a.w);
    result.userData = asuint(b.w);
    result.pmf = pmf;
    // 正背面在 BLAS 坐标中判定；镜像仿射会翻转世界空间两条边的叉积。
    result.winding = placement.winding;
    if (placement.transformKind() == 0) {
        let offset = placement.offset();
        result.a = a.xyz + offset;
        result.b = b.xyz + offset;
        result.c = c.xyz + offset;
        result.d = d.xyz + offset;
    } else {
        result.a = placement.apply(a.xyz);
        result.b = placement.apply(b.xyz);
        result.c = placement.apply(c.xyz);
        result.d = placement.apply(d.xyz);
    }
    return result;
}
func select_light<let paired : bool>(float3 receiver, uint bits, float3 other, out float other_pmf)
    -> LightSample {
    other_pmf = 0.;
    LightSample result = {};
    let fixedTree = world[0];
    let movingTree = world[1];
    let slots = static_slots(receiver, fixedTree, movingTree);
    uint selector = bits >> (32u - SELECTOR_BITS);
    let fixed = selector < slots;
    let top = fixed ? fixedTree : movingTree;
    if (top.count == 0)
        return result;
    selector -= select(fixed, 0u, slots);
    // 上层质心已在世界空间，忽略变换字段，不读取任意实例作为占位。
    Placement identity = {top};
    uint other_count = 0;
    if (paired) {
        let other_slots = static_slots(other, fixedTree, movingTree);
        other_count = select(fixed, other_slots, SELECTORS - other_slots);
    }
    let upper =
        walk<false, false, paired>(top, identity, receiver, 0, selector,
                                   select(fixed, slots, SELECTORS - slots), other, other_count);
    let placement = ((Placement *)top.records)[upper.rank];
    let lower = walk<true, false, paired>(
        placement.local, placement, local_receiver(placement, receiver), 0, upper.selector,
        upper.count, paired ? local_receiver(placement, other) : float3(0.), upper.other_count);
    other_pmf = float(lower.other_count) / SELECTORS;
    return decode_light(placement, lower.rank, float(lower.count) / SELECTORS);
}
/// 使用原始 32 位样本的高 24 位，所有选择槽各有 256 个原像。
public LightSample select_light_bits(float3 receiver, uint bits) {
    float unused;
    return select_light<false>(receiver, bits, 0., unused);
}
/// 仅由 receiver 选灯，同时返回同一灯面在 other 处的选择概率。空树两者均为零。
public LightSample select_light_bits(float3 receiver, uint bits, float3 other,
                                     out float other_pmf) {
    return select_light<true>(receiver, bits, other, other_pmf);
}
uint find_rank(Tree tree, uint id) {
    // 连续零基编号直接索引；带少量空洞的范围用零哨兵。稀疏目录按 ID 二分。
    if (tree.lookupKind() == 2)
        return id < tree.count ? ((uint *)tree.lookup)[id] : tree.count;
    if (tree.lookupKind() == 1) {
        let bounds = tree.lookup[0];
        let offset = id - bounds.x;
        if (offset >= bounds.y)
            return tree.count;
        return min(((uint *)(tree.lookup + 1))[offset] - 1, tree.count);
    }
    uint lo = 0, hi = tree.count;
    while (lo < hi) {
        let mid = lo + (hi - lo) / 2;
        let entry = tree.lookup[mid];
        if (entry.x == id)
            return entry.y;
        if (entry.x < id)
            lo = mid + 1;
        else
            hi = mid;
    }
    return tree.count;
}
LightSample resolve<let with_vertices : bool>(float3 receiver, uint instance, uint quad) {
    LightSample result = {};
    let fixedTree = world[0];
    let movingTree = world[1];
    let fixed = movingTree.count == 0 || instance < movingTree.firstID();
    let top = fixed ? fixedTree : movingTree;
    if (top.count == 0)
        return result;
    let region = find_rank(top, instance);
    if (region == top.count)
        return result;
    let placement = ((Placement *)top.records)[region];
    let tree = placement.local;
    let leaf = find_rank(tree, quad);
    if (leaf == tree.count)
        return result;
    let slots = static_slots(receiver, fixedTree, movingTree);
    let upper = walk<false, true, false>(top, placement, receiver, region, 0,
                                         select(fixed, slots, SELECTORS - slots), 0., 0);
    let lower = walk<true, true, false>(tree, placement, local_receiver(placement, receiver), leaf,
                                        0, upper.count, 0., 0);
    result.pmf = float(lower.count) / SELECTORS;
    if (with_vertices && result.pmf > 0.)
        return decode_light(placement, leaf, result.pmf);
    return result;
}
public float light_pmf(float3 receiver, uint instance, uint quad) {
    return resolve<false>(receiver, instance, quad).pmf;
}
/// 只从当前光树解析命中编号；实例或面已撤下时返回零概率。
public LightSample resolve_light(float3 receiver, uint instance, uint quad) {
    return resolve<true>(receiver, instance, quad);
}
} // namespace light_tree
