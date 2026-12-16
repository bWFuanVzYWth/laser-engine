// B=C=1/3，半径 2。对每个宽 1/4 的区间积分，左右对称，权重之和为 1。
// 0..1 上的原函数为 7x^4/24-2x^3/3+8x/9；1..2 上令 t=2-x，
// 原函数为 1/2-7t^4/72+t^3/9。保留负瓣，SDR 输出时才裁剪。
static const float weights[8] = {3925., 3067., 1813., 667., 41., -153., -119., -25.};

func packColor(float4 c) -> uint2 {
    // 只限制存储格式可表示的范围，保留有符号负瓣和超白值。
    c = clamp(c, -65504., 65504.);
    return uint2(packHalf2x16(c.xy), packHalf2x16(c.zw));
}
func unpackColor(uint2 v) -> float4 {
    return float4(unpackHalf2x16ToFloat(v.x), unpackHalf2x16ToFloat(v.y));
}

// 一个工作组负责 8×8 个输出。每轴 32 个子区域和两端各 6 个相邻子区域。
// 复用组内 15488 字节，避免创建全屏 4× 附件。
groupshared uint2 samples[44 * 44];

func convolve(uint start, uint stride) -> float4 {
    var sum = float4(0.);
    [unroll] for (uint i = 0; i < 8; ++i) {
        let left = unpackColor(samples[start + (7u - i) * stride]);
        let right = unpackColor(samples[start + (8u + i) * stride]);
        sum += (left + right) * (weights[i] / 18432.);
    }
    return sum;
}

// 从右向左扫描。整组内路径按 x 或 y 严格分离时，每个子区域最多命中一个实例。
// 仅处理不受裁剪影响的常规文字。相邻外框间保留一个完整子区域作为余量。
func separatedPaths(uint2 range, uint2 corner) -> bool {
    if (view.scale.x != 1.0)
        return false;
    let lo = max(float2(corner) - 1.5, 0.0);
    let hi = min(float2(corner) + 9.5, float2(view.extent));
    var limit = float2(1.e8);
    var separated = bool2(true);
    for (var i = range.y; i > range.x;) {
        i -= view.refStride;
        let item = view.instances[instanceAt(i)];
        if (item.params.x != 1.0)
            return false;
        let clip = clipAt(i, lo);
        if (any(clip.xy > 0.0) || any(clip.zw < hi - lo))
            return false;
        let a = item.rect.xy;
        let b = a + item.rect.zw;
        separated = separated & (b + 0.5 <= limit);
        if (!any(separated) || any(abs(item.rect) > 65536.0))
            return false;
        limit = a;
    }
    return true;
}

// 每个绘制实例使用一个 16 位块号。块号从 1 开始，面积数据的字偏移可以为零。
func areaBlock(uint id) -> uint {
    let pair = view.tiles[view.areaLookup + id / 2u];
    return (pair >> ((id & 1u) * 16u)) & 65535u;
}
func areaAddress(uint block) -> uint {
    return view.areaBase + (block - 1u) * 128u;
}

// 代表实例只提供局部相位和几何。两个实例相差整数个子格时共享未着色的面积。
[shader("compute")][numthreads(128, 1, 1)] func area_main(uint3 group : SV_GroupID,
                                                          uint lane : SV_GroupIndex) {
    let job = view.gridStart + 2u * group.x;
    let id = view.tiles[job];
    let item = view.instances[id];
    let pitch = uint2(ceil(item.rect.zw * 4.0)) + 1u;
    let i = view.tiles[job + 1] + lane;
    if (i >= pitch.x * pitch.y)
        return;
    let cell = uint2(i % pitch.x, i / pitch.x);
    let a = (frac(item.rect.xy * 4.0) - float2(cell)) * 0.25;
    uint unused;
    let area = pathCoverage(a, item.rect.zw, float2(0.25), uint(item.params.y), uint(item.params.z),
                            uint(item.params.w), cell, unused);
    ((float *)view.grid)[areaAddress(areaBlock(id)) + i] = area;
}

// 仅在整个滤波支撑域内无相互遮挡时，线性滤波才可交换到着色之前。
// 字形左上角位于 floor(rect.xy)-2。两个负瓣方向均不裁剪。
groupshared float stampRows[44 * 8];
[shader("compute")][numthreads(128, 1, 1)] func stamp_main(uint3 group : SV_GroupID,
                                                           uint lane : SV_GroupIndex) {
    let job = view.tiles[view.gridStart + group.x];
    let id = job & 0xfffffu;
    let item = view.instances[id];
    let pitch = uint2(ceil(item.rect.zw * 4.0)) + 1u;
    let block = uint2((job >> 20u) & 15u, job >> 24u);
    let origin = int2(block * 32u) - 14 - int2(frac(item.rect.xy) * 4.0);
    let base = areaAddress(areaBlock(id));
    for (var i = lane; i < 352u; i += 128u) {
        let p = origin + int2((i % 8u) * 4u, i / 8u);
        var sum = 0.0;
        if (uint(p.y) < pitch.y) {
            [unroll] for (uint j = 0; j < 16; ++j) {
                let x = uint(p.x) + j;
                if (x < pitch.x) {
                    let a = ((float *)view.grid)[base + uint(p.y) * pitch.x + x];
                    sum += saturate(a * 16.0) * (weights[max(j, 15u - j) - 8u] / 18432.);
                }
            }
        }
        stampRows[i] = sum;
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane < 64u) {
        let start = (lane / 8u) * 32u + lane % 8u;
        var sum = 0.0;
        [unroll] for (uint k = 0; k < 8; ++k) sum +=
            (stampRows[start + (7u - k) * 8u] + stampRows[start + (8u + k) * 8u]) *
            (weights[k] / 18432.);
        ((float *)view.grid)[view.stampBase + group.x * 64u + lane] = sum;
    }
}

// 每组只计算一个小字形的实际覆盖区域。每次处理 8 行，水平方向补零，
// 保留 FP32 水平结果供垂直滤波。组共享存储 15744 字节。
groupshared float strip[8 * 132];
groupshared float horizontal[96 * 28];
groupshared uint2 rowMasks[96];

// 行带中的引用连续存放。记录首地址和跨带去重后的有效边位集，按原顺序访问。
// 先检查整个范围，过长时不做预扫描，整行退回原遍历。
func glyphRowMask(Instance item, float y) -> uint2 {
    let table = uint(item.params.y);
    let bands = uint(item.params.z);

    let rows =
        min(uint2(saturate((float2(0., 0.25) - y) / item.rect.w) * float(bands)), bands - 1u);
    let start = view.outlines[table + rows.x * 2u];
    var mask = uint2(start, 0u);
    if (view.outlines[table + rows.y * 2u + 1u] - start > 32u)
        return uint2(0xffffffffu, 0u);
    for (var row = rows.x; row <= rows.y; ++row) {
        let slot = table + 2 * row;
        let end = view.outlines[slot + 1u];
        for (var i = view.outlines[slot]; i < end; ++i) {
            let tag = view.outlines[i];
            if (row > rows.x && ((tag >> 24) & 15u) < row)
                continue;
            let addr = tag & 0xffffffu;
            let degree = tag >> 30;
            let a = mad(item.rect.w, asfloat(view.outlines[addr + 1u]), y);
            let d = mad(item.rect.w, asfloat(view.outlines[addr + 2u * degree + 1u]), y);
            if (min(a, d) >= 0.25 || max(a, d) <= 0. || a == d)
                continue;

            mask.y |= 1u << (i - start);
        }
    }
    return mask;
}

// 只有同一行内的子格共享纵向裁剪，横向裁剪和积分仍逐格进行。
func maskedArea(Instance item, float2 origin, uint2 cell, uint2 heads) -> float {
    let table = uint(item.params.y);
    let bands = uint(item.params.z);
    let size = item.rect.zw;
    var mask = rowMasks[cell.y];
    if (mask.x == 0xffffffffu) {
        uint unused;
        return pathCoverage(origin, size, float2(0.25), table, bands,
#ifdef AXIS
                            0u,
#else
                            uint(item.params.w),
#endif
                            cell, unused);
    }
    var area = 0.;
    while (mask.y != 0u) {
        let tag = view.outlines[mask.x + firstbitlow(mask.y)];
        mask.y &= mask.y - 1u;
        let addr = tag & 0xffffffu;
        let degree = tag >> 30u;
        let a = control(addr, origin, size);
        let d = control(addr + 2u * degree, origin, size);
        if (max(a.x, d.x) <= 0.)
            continue;
        if (min(a.x, d.x) >= 0.25)
            area += (clamp(d.y, 0., 0.25) - clamp(a.y, 0., 0.25)) * 0.25;
        else
#ifdef AXIS
            area += axisPartial(addr, degree, a, d, origin, size,
                                heads + (addr - table - 2 * bands) / 4, cell);
#else
            area += partialArea(a, d, origin, size, float2(0.25), addr, degree, table, bands,
                                uint(item.params.w), cell);
#endif
    }
    return abs(area);
}
#ifdef AXIS
#define glyph_main axis_cell_main
#endif
[shader("compute")][numthreads(256, 1, 1)] func glyph_main(uint3 group : SV_GroupID,
                                                           uint lane : SV_GroupIndex) {
#ifdef AXIS
    let job = view.gridStart + group.x * 4;
    let id = view.tiles[job];
    let heads = uint2(view.tiles[job + 1], view.tiles[job + 2]);
#else
    let id = group.x;
    let heads = uint2(0);
#endif
    let item = view.instances[id];
    if (item.params.x != 1.)
        return;
    let pitch = uint2(ceil(item.rect.zw * 4.0)) + 1u;
    let size = uint2(ceil(item.rect.zw)) + 5u;
    let pad = 14u + uint2(frac(item.rect.xy) * 4.0);
    let phase = frac(item.rect.xy * 4.0);
    if (lane < pitch.y)
        rowMasks[lane] = glyphRowMask(item, (phase.y - float(lane)) * 0.25);
    GroupMemoryBarrierWithGroupSync();
    let col = lane % 32u;
    // 每行中间 96 格逐条带覆盖，其余 32 格只需清零一次。
    strip[(lane / 32u) * 132u + ((col + pad.x + 96u) & 127u)] = 0.0;
    for (var row = 0u; row < pitch.y; row += 8u) {
        for (var i = lane; i < 768u; i += 256u) {
            // 相邻 32 个线程覆盖 8×4 个子格，行距额外填充四个字。
            let x = (i / 64u) * 8u + (i % 8u);
            let y = (i / 8u) % 8u;
            let cell = uint2(x, row + y);
            var coverage = 0.0;
            if (all(cell < pitch)) {
                let a = (phase - float2(cell)) * 0.25;
                coverage = saturate(16.0 * maskedArea(item, a, cell, heads));
            }
            strip[y * 132u + x + pad.x] = coverage;
        }
        GroupMemoryBarrierWithGroupSync();
        let x = lane % 32u;
        let y = lane / 32u;
        if (x < size.x) {
            let start = y * 132u + x * 4u;
            var sum = 0.0;
            [unroll] for (uint k = 0; k < 8; ++k) sum +=
                (strip[start + 7u - k] + strip[start + 8u + k]) * (weights[k] / 18432.);
            horizontal[(row + y) * 28u + x] = sum;
        }
        GroupMemoryBarrierWithGroupSync();
    }
    let dst = view.stampBase + view.tiles[view.stampLookup + id];
    for (var i = lane; i < size.x * size.y; i += 256u) {
        let x = i % size.x;
        let y = (i / size.x) * 4u - pad.y;
        var sum = 0.0;
        [unroll] for (uint k = 0; k < 16; ++k) {
            let row = y + k;
            if (row < pitch.y)
                sum += horizontal[row * 28u + x] * (weights[max(k, 15u - k) - 8u] / 18432.);
        }
        ((float *)view.grid)[dst + i] = sum;
    }
}
#ifdef GLYPH_GATHER
#define gather_main glyph_gather_main
#endif
    // 每组写入唯一的 8×8 区域。仅在全部实例查表成功时派发。
    [shader("compute")][numthreads(64, 1, 1)] func
    gather_main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex) {
    let work = group.x + group.z * 65535u;
    if (work >= view.dirtyCount)
        return;
    let tile = view.dirtyStart == 0u ? work : view.tiles[view.dirtyStart + work];
    let h = tile * 4u;
    let local = uint2(group.y % 2u, group.y / 2u) * 8u + uint2(lane % 8u, lane / 8u);
    let pixel = uint2(view.tiles[h], view.tiles[h + 1]) + local;
    var color = float4(0.0);
    for (var i = view.tiles[h + 2]; i < view.tiles[h + 3]; i += view.refStride) {
        let id = instanceAt(i);
        let item = view.instances[id];
        let p = pixel + 2u - uint2(item.rect.xy);
        let size = uint2(ceil(item.rect.zw)) + 5u;
        if (all(p < size)) {
#ifdef GLYPH_GATHER
            let first = view.tiles[view.stampLookup + id];
            let value = ((float *)view.grid)[view.stampBase + first + p.y * size.x + p.x];
#else
            let pair = view.tiles[view.stampLookup + id / 2u];
            let first = ((pair >> ((id & 1u) * 16u)) & 65535u) - 1u;
            let block = first + (p.y / 8u) * ((size.x + 7u) / 8u) + p.x / 8u;
            let value =
                ((float *)view.grid)[view.stampBase + block * 64u + (p.y % 8u) * 8u + p.x % 8u];
#endif
            color += item.color * value;
        }
    }
    view.filtered[tile * 256u + local.y * 16u + local.x] = packColor(color);
}

func isolatedPath(uint2 range, float2 origin) -> float4 {
    for (var i = range.y; i > range.x;) {
        i -= view.refStride;
        let item = view.instances[instanceAt(i)];
        let a = item.rect.xy - origin;
        let size = item.rect.zw;
        if (any(a >= 0.25) || any(a + size <= 0.0))
            continue;
        uint unused;
        let cell = uint2(origin * 4.0) - asuint(int2(floor(item.rect.xy * 4.0)));
        float area;
#ifdef REUSE_AREA
        let block = areaBlock(instanceAt(i));
        let pitch = uint2(ceil(size * 4.0)) + 1u;
        if (block != 0u && all(cell < pitch))
            area = ((float *)view.grid)[areaAddress(block) + cell.y * pitch.x + cell.x];
        else
#endif
            area = pathCoverage(a, size, float2(0.25), uint(item.params.y), uint(item.params.z),
                                uint(item.params.w), cell, unused);
        let color = item.color * saturate(area * 16.0);
        if (color.a <= 0.0)
            return float4(0.0);
        return float4(color.rgb, saturate(color.a));
    }
    return float4(0.0);
}

// 整个滤波支撑域都在直边之间时，沿该轴的所有子区域相同。
// 逐层求交，包含裁剪、圆角和边框内缘。曲线与斜边保留完整二维计算。
func invariantAxes(uint2 range, uint2 corner, out float4 solid, out bool isolated) -> bool2 {
    isolated = false;
    solid = float4(0.0);
    var through = 1.0;
    let lo = max(float2(corner) - 1.5, 0.0);
    let hi = min(float2(corner) + 9.5, float2(view.extent));
    var same = bool2(true);
    for (var i = range.y; i > range.x;) {
        i -= view.refStride;
        let item = view.instances[instanceAt(i)];
#ifdef JUMP
        // 已扫描的块仅有一个实例。空边表沿 x 恒定，贯穿整行的竖边沿 y 恒定。
        if (item.params.x == 4.) {
            solid = item.color;
            return item.params.zw != 0.;
        }
#endif
        if (!rectanglesOnly && item.params.x != 0.0) {
            if (i + view.refStride == range.y && item.params.x == 1.0)
                isolated = separatedPaths(range, corner);
            return bool2(false);
        }
        let clip = clipAt(i, lo);
        let a = mad(item.rect.xy, view.scale, -lo);
        let b = a + item.rect.zw * view.scale;
        // 用首尾两个子区域原点做与 evaluate 一致的排除测试。
        if (any(mad(item.rect.xy, view.scale, -(hi - 0.25)) >= 0.25) || any(b <= 0.0))
            continue;
        let inset = max(item.params.y, item.params.z) * view.scale.x;
        same = same & (max(a + inset, clip.xy) <= 0.0) & (min(b - inset, clip.zw) >= hi - lo);
        // 两轴均恒定时整组位于填充内部或描边的孔洞内。
        if (all(same) && item.params.z == 0.0) {
#ifdef JUMP
            solid += item.color;
#else
            solid += through * item.color;
            through *= 1.0 - item.color.a;
            if (through == 0.0)
                break;
#endif
        }
        if (!any(same))
            break;
    }
    return same;
}

#ifdef SPATIAL
// 两个 64 位掩码分别标志边界和实心。子节点按边界位的秩顺序紧凑存放。
func cellState(uint addr, uint2 p) -> uint {
    let i = (p.y >> 3u) * 8u + (p.x >> 3u);
    let word = i >> 5u;
    let bit = 1u << (i & 31u);
    let mask = view.outlines[addr + word];
    if ((mask & bit) == 0u)
        return (view.outlines[addr + 2u + word] & bit) == 0u ? 1u : 2u;
    let rank = countbits(mask & (bit - 1u)) + (word == 0u ? 0u : countbits(view.outlines[addr]));
    let leaf = addr + 4u + 4u * rank + ((p.y >> 2u) & 1u);
    let b = 1u << ((p.y & 3u) * 8u + (p.x & 7u));
    if ((view.outlines[leaf] & b) != 0u)
        return 0u;
    return (view.outlines[leaf + 2u] & b) == 0u ? 1u : 2u;
}

// 支撑域宽 11 像素，限制每轴覆盖至多两个细格，四角即可穷尽所有相交格。
func groupState(Instance item, uint2 corner) -> uint {
    let table = uint(item.params.y);
    if (table >= view.spatialEnd || any(item.rect.zw <= 352.0))
        return 0u;
    let addr = view.outlines[table - 1u];
    if (addr == 0u)
        return 0u;
    let scale = 64.0 / item.rect.zw;
    let lo = (float2(corner) - item.rect.xy - 1.5) * scale;
    let hi = lo + 11.0 * scale;
    if (any(lo < 0.0) || any(hi >= 64.0))
        return 0u;
    let a = uint2(lo);
    let b = uint2(hi);
    if (any(b - a > 1u))
        return 0u;
    return cellState(addr, a) & cellState(addr, b) & cellState(addr, uint2(a.x, b.y)) &
           cellState(addr, uint2(b.x, a.y));
}
#endif

#ifdef LINE_SWEEP
#include "sweep.slang"
#define mitchell_main sweep_main
#endif
#ifdef SPLIT_CELLS
// 每个线程独占一个掩码，标记最多 16 个超出探测预算的子格。
groupshared uint deferred[128];

func sampleOrigin(uint2 corner, uint i) -> float2 {
    let xy = uint2(i % 44u, i / 44u);
    return clamp(float2(corner) + float2(xy) * 0.25 - 1.5, 0., float2(view.extent) - 0.25);
}

func resolveGroup(uint2 range, uint2 corner, uint lane) {
    var mask = 0u;
    for (var i = lane; i < 1936u; i += 128u) {
        let color = resolveCell(range, sampleOrigin(corner, i), 0.25, true);
        if (color.a < 0.)
            mask |= 1u << (i / 128u);
        else
            samples[i] = packColor(color);
    }
    deferred[lane] = mask;
    GroupMemoryBarrierWithGroupSync();
    // 依次处理序号 lane + 128*k 的置位项。先定位再执行，避免在各个掩码内串行等待。
    // 从根重算以保持积分顺序，探测阶段不写这些子格。
    var j = 0u;
    var rank = lane;
    for (;;) {
        while (j < 128u) {
            let count = countbits(deferred[j]);
            if (rank < count)
                break;
            rank -= count;
            j++;
        }
        if (j >= 128u)
            break;
        var bits = deferred[j];
        for (var k = 0u; k < rank; ++k)
            bits &= bits - 1u;
        let i = j + 128u * firstbitlow(bits);
        samples[i] = packColor(resolvePixel(range, sampleOrigin(corner, i), 0.25));
        rank += 128u;
    }
}
#endif
#ifdef JUMP
#define mitchell_main jump_main
#elif defined(EDGE_ROWS)
#include "edge.slang"
#define mitchell_main edge_main
#elif defined(PATH_ONLY)
#define mitchell_main path_main
#endif
[shader("compute")][numthreads(128, 1, 1)] func mitchell_main(uint3 group : SV_GroupID,
                                                              uint lane : SV_GroupIndex) {
    let work = group.x + group.z * 65535u;
    if (work >= view.dirtyCount)
        return;
    let tile = view.dirtyStart == 0u ? work : view.tiles[view.dirtyStart + work];
    let header = tile * 4u;
    let offset = uint2(group.y % 2u, group.y / 2u) * 8u;
    let corner = uint2(view.tiles[header], view.tiles[header + 1]) + offset;
    let range = uint2(view.tiles[header + 2], view.tiles[header + 3]);
#ifdef PATH_ONLY
#ifdef SPATIAL
    if (range.y - range.x == view.refStride) {
        let item = view.instances[instanceAt(range.x)];
        let state = groupState(item, corner);
        if (state != 0u) {
            if (lane < 64u) {
                let dst = tile * 256u + (offset.y + lane / 8u) * 16u + offset.x + lane % 8u;
                view.filtered[dst] = state == 2u ? packColor(item.color) : uint2(0u);
            }
            return;
        }
    }
#endif
    let solid = float4(0.0);
    let isolated = true;
    // 块的候选集可能完全错过当前组的支撑域。使用与子区域相同的求值顺序。
    let lo = max(float2(corner) - 1.5, 0.0);
    let lastOrigin = min(float2(corner) + 9.25, float2(view.extent) - 0.25);
    var empty = true;
    for (var i = range.x; i < range.y; i += view.refStride) {
        let r = view.instances[instanceAt(i)].rect;
        if (!any(r.xy - lastOrigin >= 0.25) && !any((r.xy - lo) + r.zw <= 0.0)) {
            empty = false;
            break;
        }
    }
    let same = bool2(empty);
#else
    float4 solid;
    bool isolated;
#ifdef SPLIT_CELLS
    let same = bool2(false);
    solid = float4(0.);
#else
    let same = invariantAxes(range, corner, solid, isolated);
#endif
#endif
    let x = lane % 8u;
    let y = lane / 8u;
    let dst = tile * 256u + (offset.y + y) * 16u + offset.x + x;
    // 单位增益的卷积不改变已量化的常量，恒定组不需要共享存储和组同步。
    if (all(same)) {
        if (lane < 64u)
            view.filtered[dst] = packColor(float4(solid.rgb, saturate(solid.a)));
        return;
    }

    let width = same.x ? 1u : 44u;
    let height = same.y ? 1u : 44u;

#ifdef SPLIT_CELLS
    resolveGroup(range, corner, lane);
#elif defined(EDGE_ROWS)
    var indexed = false;
#ifdef SPATIAL
    if (range.y - range.x == view.refStride) {
        let single = view.instances[instanceAt(range.x)];
        if (classifyEdges(single, corner, lane)) {
            if ((activeBits[0] | activeBits[1] | activeBits[2] | activeBits[3]) == 0) {
                if (lane < 64)
                    view.filtered[dst] = groupWinding() == 0 ? uint2(0) : packColor(single.color);
                return;
            }
            indexed = true;
        }
    }
#endif
    edgeRows(range, corner, lane, indexed);
#else
    for (var i = lane; i < width * height; i += 128u) {
        // 相邻线程处理同一像素的 4×4 子区域，减少字形边界的分支分歧。
        let block = i / 16u;
        let xy = same.x   ? uint2(0u, i)
                 : same.y ? uint2(i, 0u)
                          : uint2(block % 11u, block / 11u) * 4u + uint2(i % 4u, (i / 4u) % 4u);
        let local = float2(xy) * 0.25 - 1.5;
        // 视口边缘延拓最外侧子区域，内部裁剪框仍参与几何积分。
        let origin = clamp(float2(corner) + local, 0.0, float2(view.extent) - 0.25);
#ifdef JUMP
        samples[xy.y * width + xy.x] = packColor(jumpPixel(range, origin, 0.25));
#elif defined(LINE_SWEEP)
        samples[xy.y * width + xy.x] = packColor(sweepCell(range, origin));
#else
        if (!rectanglesOnly && isolated)
            samples[xy.y * width + xy.x] = packColor(isolatedPath(range, origin));
        else
            samples[xy.y * width + xy.x] = packColor(resolvePixel(range, origin, 0.25));
#endif
    }
#endif
    GroupMemoryBarrierWithGroupSync();
    if (any(same)) {
        // 仅变化轴需要重建。组内复用 44 个子区域，保留水平和垂直结果的 FP16 舍入。
        if (lane < 64u)
            view.filtered[dst] = packColor(convolve((same.x ? y : x) * 4u, 1u));
        return;
    }
    // 水平过冲可能超过半精度上限。原地复用 samples 的前 704 个槽，
    // 避免 FP16 无穷在垂直负瓣与正瓣相加时变为 NaN。
    float4 rows[3];
    [unroll] for (uint k = 0; k < 3; ++k) {
        let i = lane + 128u * k;
        if (i < 44u * 8u)
            rows[k] = convolve((i / 8u) * 44u + (i % 8u) * 4u, 1u);
    }
    GroupMemoryBarrierWithGroupSync();
    [unroll] for (uint k = 0; k < 3; ++k) {
        let i = lane + 128u * k;
        if (i < 44u * 8u) {
            samples[2u * i] = asuint(rows[k].xy);
            samples[2u * i + 1u] = asuint(rows[k].zw);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (lane < 64u) {
        var sum = float4(0.);
        [unroll] for (uint k = 0; k < 8; ++k) {
            let a = 2u * ((y * 4u + 7u - k) * 8u + x);
            let b = 2u * ((y * 4u + 8u + k) * 8u + x);
            let left = asfloat(uint4(samples[a], samples[a + 1u]));
            let right = asfloat(uint4(samples[b], samples[b + 1u]));
            sum += (left + right) * (weights[k] / 18432.);
        }
        view.filtered[dst] = packColor(sum);
    }
}
