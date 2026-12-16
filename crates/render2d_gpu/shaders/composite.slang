// 矩形专用管线在编译期移除曲线求交和路径遮罩比较，保留同一套合成规则。
#ifdef RECT_ONLY
static const bool rectanglesOnly = true;
#else
static const bool rectanglesOnly = false;
#endif
// 只在像素内部使用局部坐标。覆盖率按当前子区域归一化，材质透明度与之独立。
struct Coverage {
    float fraction;
};
struct Opacity {
    float alpha;
};
struct Transmittance {
    float remaining;
};
struct Layer {
    float4 premul;
    bool varyingColor;
    bool outer;
    uint edge;
    Transmittance through;
    float2 cut;
};

func transmission(Opacity opacity, Coverage coverage) -> Transmittance {
    return {1.0 - opacity.alpha * coverage.fraction};
}

func boundary(float2 lo, float2 hi, float4 cell) -> float2 {
    return select((lo > cell.xy) & (lo < cell.zw), lo, hi);
}

func evaluate(Instance item, float2 origin, float4 cell, float4 clip, float invArea) -> Layer {
    let lo = max(clip.xy, cell.xy);
    let hi = min(clip.zw, cell.zw);
    let pixel = hi - lo;
    let empty = Layer(float4(0.0), false, false, 0u, Transmittance(1.), float2(0.0));
    if (any(pixel <= 0.0))
        return empty;
    let a = mad(item.rect.xy, view.scale, -origin) - lo;
    let size = item.rect.zw * view.scale;
    let kind = rectanglesOnly ? 0.0 : item.params.x;
    if (kind != 2.0 && (any(a >= pixel) || any(a + size <= 0.0)))
        return empty;
    var area = 0.0;
    var outerOnly = true;
    uint edge = 0;
    var cut = boundary(lo, hi, cell);
    if (kind == 0.0) {
        let radius = min(item.params.y * view.scale.x, min(size.x, size.y) * 0.5);
        let width = item.params.z * view.scale.x;
        area = boxArea(a, a + size, radius, pixel);
        if (width > 0.0) {
            let hole = boxArea(a + width, a + size - width, max(radius - width, 0.0), pixel);
            area -= hole;
            outerOnly = hole == 0.0;
        }
        let outer = boundary(max(lo, lo + a), min(hi, lo + a + size), cell);
        let inner = boundary(lo + a + width, lo + a + size - width, cell);
        cut = select((outer > cell.xy) & (outer < cell.zw), outer, inner);
    } else if (kind == 2.0) {
        let b = a + size;
        let d = a + item.params.yz * view.scale;
        let c = b + item.params.yz * view.scale;
        area = abs(lineArea(a, b, pixel) + lineArea(b, c, pixel) + lineArea(c, d, pixel) +
                   lineArea(d, a, pixel));
    } else if (kind == 3.0) {
        var sum = float4(0.0);
        var varies = false;
        for (var i = uint(item.params.y); i < uint(item.params.z); i += 10u) {
            let offset = control(i + 2, -origin, view.scale) - lo;
            let extent = control(i + 4, float2(0.0), view.scale);
            if (any(offset >= pixel) || any(offset + extent <= 0.0))
                continue;
            uint unused;
            let value = pathCoverage(offset, extent, pixel, view.outlines[i], view.outlines[i + 1],
                                     0u, uint2(0), unused);
            let weight = saturate(min(value, pixel.x * pixel.y) * invArea);
            let color = asfloat(uint4(view.outlines[i + 6], view.outlines[i + 7],
                                      view.outlines[i + 8], view.outlines[i + 9]));
            sum += color * weight;
            varies = varies || (weight > 0.0 && weight < 1.0);
        }
        return {sum, varies, false, 0u, Transmittance(1.0 - saturate(sum.a)), cut};
    } else {
        area = pathCoverage(
            a, size, pixel, uint(item.params.y), uint(item.params.z),
            all(pixel == 0.25) && all(lo == 0.0) ? uint(item.params.w) : 0u,
            uint2(origin * 4.0) - asuint(int2(floor(item.rect.xy * view.scale * 4.0))), edge);
        if (any(lo != cell.xy) || any(hi != cell.zw))
            edge = 0;
    }
    let coverage = Coverage(saturate(clamp(area, 0.0, pixel.x * pixel.y) * invArea));
    let opacity = Opacity(item.color.a);
    let through = transmission(opacity, coverage);
    return {item.color * coverage.fraction,
            coverage.fraction > 0.000001 && coverage.fraction < 0.999999,
            outerOnly,
            edge,
            through,
            cut};
}

func instanceAt(uint index) -> uint {
    return view.tiles[index] & (view.refStride == 1u ? 0xfffffu : 0xffffffffu);
}
func clipAt(uint index, float2 origin) -> float4 {
    var addr = view.clipBase + 4u * (view.tiles[index] >> 20u);
    if (view.refStride != 1u)
        addr = view.tiles[index + 1u];
    return asfloat(uint4(view.tiles[addr], view.tiles[addr + 1], view.tiles[addr + 2],
                         view.tiles[addr + 3])) -
           origin.xyxy;
}

// 仅比较能影响当前子区域的边界。滑块的轨道和填充可以共享同一端的圆弧。
func localBox(Instance item, float2 origin, float4 cell) -> float4 {
    let a = item.rect.xy * view.scale - origin;
    let size = item.rect.zw * view.scale;
    let radius = min(item.params.y * view.scale.x, min(size.x, size.y) * 0.5);
    return float4(max(a, cell.xy - radius), min(a + size, cell.zw + radius));
}
func sameMask(Instance first, Instance item, float4 a, float4 b, float2 origin, float4 cell,
              bool outer) -> bool {
    if (any(max(a.xy, cell.xy) != max(b.xy, cell.xy)) ||
        any(min(a.zw, cell.zw) != min(b.zw, cell.zw)))
        return false;
    // 路径的 w 是本帧交点表地址，不参与几何身份比较。
    if (all(first.rect == item.rect) && all(first.params.xyz == item.params.xyz))
        return true;
    if (!outer || first.params.x != 0.0 || item.params.x != 0.0)
        return false;
    let ra = min(first.params.y, min(first.rect.z, first.rect.w) * 0.5);
    let rb = min(item.params.y, min(item.rect.z, item.rect.w) * 0.5);
    return ra == rb && all(localBox(first, origin, cell) == localBox(item, origin, cell));
}

// 整个单元内只剩同一条变动边时，两个二值遮罩必然相同或互补。
// 比较实际控制点，不能仅凭相同面积推断几何关系。
func edgeRelation(Instance a, uint u, Instance b, uint v, float2 origin) -> int {
    if (u == 0u || v == 0u || (u >> 30) != (v >> 30))
        return 0;
    let degree = u >> 30;
    let flipU = (u & 0x01000000u) != 0;
    let flipV = (v & 0x01000000u) != 0;
    for (uint k = 0; k <= degree; ++k) {
        let ia = (u & 0xffffffu) + 2 * (flipU ? degree - k : k);
        let ib = (v & 0xffffffu) + 2 * (flipV ? degree - k : k);
        let p = control(ia, a.rect.xy * view.scale - origin, a.rect.zw * view.scale);
        let q = control(ib, b.rect.xy * view.scale - origin, b.rect.zw * view.scale);
        if (any(p != q))
            return 0;
    }
    let signFlip = ((u ^ v) & 0x02000000u) != 0;
    return (flipU != flipV) == signFlip ? 1 : -1;
}

#include "nested.slang"

// 前向遍历。只有两层在区域内部同时变化时，面积平均值才不足以描述遮挡。
func resolveCell(uint2 range, float2 origin, float side, bool probe) -> float4 {
    var cell = float4(0., 0., side, side);
    var total = float4(0.);
    // 深度优先，每层只保存待处理的另一半。先按直边切分，其余沿长轴二分。
    const uint maxDepth = 16;
    float4 pending[maxDepth];
    uint levels = 0;
    uint depth = 0;
    var visited = 0u;
    var depthLimit = maxDepth;
    for (;;) {
        ++visited;
        if (probe && visited > 32u)
            return float4(0., 0., 0., -1.);
        // 支出超过 4095 个节点时整格重算，避免先访问的半边耗尽另一半的精度。
        // 第二遍最多 2^12-1 个节点，叶上仍逐层计算解析面积。
        if (view.boundedCells != 0 && visited == 4096u) {
            depthLimit = 11u;
            depth = 0u;
            levels = 0u;
            cell = float4(0., 0., side, side);
            total = float4(0.);
        }
        let size = cell.zw - cell.xy;
        let area = size.x * size.y;
        var sum = float4(0.);
        var through = Transmittance(1.);
        var changes = false;
        var first = 0u;
        var firstOuter = false;
        var inside = 1.0;
        var outside = 1.0;
        var firstEdge = 0u;
        var order = 0;
        var split = false;
        var cut = cell.xy;
        for (var i = range.y; i > range.x;) {
            i -= view.refStride;
            let clip = clipAt(i, origin);
            let item = view.instances[instanceAt(i)];
            let layer = evaluate(item, origin, cell, clip, 1.0 / area);
            if (layer.premul.a <= 0.0)
                continue;
            if (layer.varyingColor) {
                cut = select((layer.cut > cell.xy) & (layer.cut < cell.zw), layer.cut, cut);
                // 相同遮罩的内部和外部分别保留透射率。圆角边框的外边与底色共享。
                if (changes && item.params.x != 3.0) {
                    let prev = view.instances[instanceAt(first)];
                    let relation = rectanglesOnly
                                       ? 0
                                       : edgeRelation(prev, firstEdge, item, layer.edge, origin);
                    let prevClip = clipAt(first, origin);
                    let equal = relation > 0 || sameMask(prev, item, prevClip, clip, origin, cell,
                                                         firstOuter && layer.outer);
                    if (order == 0 || order == 2) {
                        if (equal || relation < 0) {
                            let weight = relation < 0 ? outside : inside;
                            sum += weight * layer.premul;
                            through.remaining =
                                max(0.0, through.remaining - weight * layer.premul.a);
                            if (relation < 0) {
                                outside *= 1.0 - item.color.a;
                                order = 2;
                            } else
                                inside *= 1.0 - item.color.a;
                            continue;
                        }
                    }
                    if (view.nested != 0 && order != 2 && relation >= 0 && all(prevClip == clip)) {
                        let dir =
                            equal ? order
                                  : nestedOrder(prev, item, origin, cell, firstEdge, layer.edge);
                        if (dir != 0 && (order == 0 || order == dir)) {
                            // 收缩链的交集内透射率为 inside；扩张链的并集外为 outside。
                            let coverage = saturate(layer.premul.a / item.color.a);
                            let visible = dir < 0
                                              ? inside * coverage
                                              : clamp(through.remaining - outside * (1. - coverage),
                                                      0., through.remaining);
                            sum += visible * item.color;
                            through.remaining = max(0., through.remaining - visible * item.color.a);
                            inside *= 1. - item.color.a;
                            first = i;
                            firstEdge = layer.edge;
                            firstOuter = layer.outer;
                            order = dir;
                            continue;
                        }
                    }
                }
                if (changes && depth < depthLimit && max(size.x, size.y) > 1e-6) {
                    split = true;
                    break;
                }
                first = i;
                order = 0;
                firstEdge = layer.edge;
                outside = through.remaining;
                firstOuter = layer.outer;
                changes = true;
                inside = through.remaining * (1.0 - item.color.a);
            }
            sum += through.remaining * layer.premul;
            through.remaining *= layer.through.remaining;
            if (!layer.varyingColor) {
                inside *= layer.through.remaining;
                outside *= layer.through.remaining;
            }
            if (through.remaining == 0.0)
                break;
        }
        if (split) {
            if (view.nested != 0 && depth == 0 &&
                (order == 1 || order == -1 ||
                 (range.y - range.x > 16u * view.refStride && !rectanglesOnly)) &&
                range.y - range.x <= 64u * view.refStride) {
                float4 ranked;
                if (rankedMasks(range, origin, side, ranked))
                    return ranked;
            }
#if defined(BOX_SWEEP) || defined(LINE_SWEEP)
            if (view.nested != 0 && depth == 0 && range.y - range.x <= 128u * view.refStride) {
                float4 projected;
                if (parallelMasks(range, origin, side, projected))
                    return projected;
            }
#endif
            let x = cut.x > cell.x;
            let y = cut.y > cell.y;
            let axis =
                size.x <= 1e-6
                    ? 1
                    : (size.y <= 1e-6 ? 0 : (x == y ? (size.x >= size.y ? 0 : 1) : (x ? 0 : 1)));
            let pivot = cut[axis] > cell[axis] ? cut[axis] : (cell[axis] + cell[axis + 2]) * 0.5;
            if (pivot > cell[axis] && pivot < cell[axis + 2]) {
                var other = cell;
                other[axis] = pivot;
                pending[depth] = other;
                levels |= 1u << depth;
                cell[axis + 2] = pivot;
                depth++;
                continue;
            }
        }
        total += sum * area;
        if (levels == 0)
            break;
        let next = uint(firstbithigh(levels));
        levels ^= 1u << next;
        cell = pending[next];
        depth = next + 1;
    }
    total /= side * side;
    return float4(total.rgb, saturate(total.a));
}

func resolvePixel(uint2 range, float2 origin, float side) -> float4 {
    return resolveCell(range, origin, side, false);
}
