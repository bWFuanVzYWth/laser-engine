// 在整组范围内，只有跨完整高度且位于最右端之外的边才能折叠为常量。
// 每个线程处理一个行带引用。合法的 tag 高两位为次数，0、1、2 留给空和正负绕数。
groupshared uint tags[128];
groupshared uint activeBits[4];
groupshared int winding[4];

func classifyEdges(Instance item, uint2 corner, uint lane) -> bool {
    let table = asuint(item.params.y);
    let bands = uint(item.params.z);
    let a = item.rect.xy - max(float2(corner) - 1.5, 0.);
    let b = item.rect.xy - min(float2(corner) + 9.25, float2(view.extent) - 0.25);
    let rows =
        min(uint2(saturate(float2(-a.y, 0.25 - b.y) / item.rect.w) * float(bands)), bands - 1);
    let start = view.outlines[table + 2 * rows.x];
    let end = view.outlines[table + 2 * rows.y + 1];
    if (end - start > 128 || rows.y > rows.x + 1)
        return false;
    var t = 0u;
    if (start + lane < end) {
        let tag = view.outlines[start + lane];
        let addr = curveAddress(tag);
        let degree = tag >> 30;
        let first = asfloat(uint2(view.outlines[addr], view.outlines[addr + 1]));
        let last =
            asfloat(uint2(view.outlines[addr + 2 * degree], view.outlines[addr + 2 * degree + 1]));
        let lo = min(first, last);
        let hi = max(first, last);
        let size = item.rect.zw;
        // 两条相邻带共享的边只取首份。更多带或更长的列表直接回退。
        let dup = rows.x != rows.y && start + lane >= view.outlines[table + 2 * rows.y] &&
                  ((tag >> 26) & 15u) < rows.y;
        if (!dup && mad(hi.x, size.x, a.x) > 0 && mad(hi.y, size.y, a.y) > 0 &&
            mad(lo.y, size.y, b.y) < 0.25) {
            t = tag;
            if (mad(lo.x, size.x, b.x) >= 0.25 && mad(lo.y, size.y, a.y) <= 0 &&
                mad(hi.y, size.y, b.y) >= 0.25)
                t = first.y < last.y ? 1u : 2u;
        }
    }
    tags[lane] = t;
    GroupMemoryBarrierWithGroupSync();
    if (lane < 4) {
        var mask = 0u;
        var w = 0;
        [unroll] for (uint k = 0; k < 32; k++) {
            let x = tags[lane * 32 + k];
            mask |= x > 2 ? 1u << k : 0u;
            w += x == 1u ? 1 : x == 2u ? -1 : 0;
        }
        activeBits[lane] = mask;
        winding[lane] = w;
    }
    GroupMemoryBarrierWithGroupSync();
    return true;
}
func groupWinding() -> int {
    return winding[0] + winding[1] + winding[2] + winding[3];
}

// 单调段与当前子格行相交部分的 x 范围。纵向参数与 partialArea 使用同一对根。
// 缺表时取整条边的投影。返回值只用于保守缩窄遍历区间，不替代局部面积积分。
func rowProjection(float2 first, float2 last, float2 origin, float2 size, uint addr, uint degree,
                   uint table, uint bands, uint grid, uint rowCell) -> float2 {
    float2 xx = float2(first.x, last.x);
    if (degree == 1u) {
        xx = first.x + (last.x - first.x) * ((clamp(float2(first.y, last.y), 0., 0.25) - first.y) /
                                             (last.y - first.y));
    } else if (grid != 0u) {
        let slot = grid + (addr - table - 2 * bands) / 4u;
        let offset = rowCell - view.grid[slot].y;
        let desc = view.grid[slot + 1];
        if (offset < (desc.y >> 16)) {
            let ty = asfloat(view.grid[desc.x + (desc.y & 65535u) + offset]);
            let rev = first.y > last.y;
            let b = control(addr + 2, origin, size).x;
            let c = degree == 2u ? b : control(addr + 4, origin, size).x;
            var p = rev ? float4(last.x, c, b, first.x) : float4(first.x, b, c, last.x);
            if (degree == 2u)
                p.yz = lerp(p.xw, float2(b), 2. / 3.);
            xx = float2(valueAt(p, ty.x), valueAt(p, ty.y));
        }
    }
    return xx;
}

// 每行两个线程分别独占 22 格，段外右侧边的整宽贡献计入本段，无跨段写入。
// 左侧整宽贡献记录在最后一个完整格，边界格单独积分，再从右到左累加。
// 同行的不同实例沿 x 分离，彼此不会读写对方的格子。
func edgeRows(uint2 range, uint2 corner, uint tid, bool indexed) {
    let lane = tid % 44u;
    let part = tid / 44u;
    if (tid >= 88u)
        return;
    let start = float(corner.x) - 1.5;
    let maxX = float(view.extent.x) - 0.25;
    let y = clamp(float(corner.y) + float(lane) * 0.25 - 1.5, 0.0, float(view.extent.y) - 0.25);
    let base = lane * 44u;
    [loop] for (uint k = part * 22; k < (part + 1) * 22; ++k) samples[base + k] = uint2(0);
    for (var j = range.y; j > range.x;) {
        j -= view.refStride;
        let item = view.instances[instanceAt(j)];
        let dy = item.rect.y - y;
        let dx = float2(item.rect.x) - clamp(start + float2(0., 10.75), 0.0, maxX);
        if (dy >= 0.25 || dy + item.rect.w <= 0.0 || dx.y >= 0.25 || dx.x + item.rect.z <= 0.0)
            continue;
        let size = item.rect.zw;
        let table = asuint(item.params.y);
        let bands = uint(item.params.z);
        let rows =
            min(uint2(saturate((float2(0.0, 0.25) - dy) / size.y) * float(bands)), bands - 1);
        let beginX = dx.x < 0.25 ? 0u : uint(clamp(floor((item.rect.x - start) * 4.0), 0.0, 43.0));
        let endX = dx.y + size.x > 0.0
                       ? 44u
                       : uint(clamp(ceil((item.rect.x - start + size.x) * 4.0), 0.0, 44.0));
        let x0 = max(beginX, part * 22u);
        let x1 = min(endX, part * 22u + 22u);
        if (x1 <= x0)
            continue;
        var baseArea = 0.;
        if (indexed)
            baseArea = float(groupWinding()) * 0.0625;
        let rowEnd = indexed ? rows.x + 3u : rows.y;
        for (var row = rows.x; row <= rowEnd; ++row) {
            var bits = indexed ? activeBits[(row - rows.x) & 3u] : 0u;
            let slot = table + 2 * min(row, rows.y);
            var i = indexed ? 0u : view.outlines[slot];
            let end = indexed ? 0u : view.outlines[slot + 1];
            while (bits != 0u || i < end) {
                var tag = 0u;
                if (indexed) {
                    tag = tags[32 * (row - rows.x) + firstbitlow(bits)];
                    bits &= bits - 1u;
                } else {
                    tag = view.outlines[i++];
                    if (row > rows.x && ((tag >> 26) & 15u) < row)
                        continue;
                }
                let addr = curveAddress(tag);
                let degree = tag >> 30;
                let origin = float2(dx.x, dy);
                let first = control(addr, origin, size);
                let last = control(addr + 2 * degree, origin, size);
                if (max(first.x, last.x) <= 0.0) {
                    if (indexed)
                        continue;
                    break;
                }
                let height = min(max(first.y, last.y), 0.25) - max(min(first.y, last.y), 0.0);
                if (height <= 0.0)
                    continue;
                let full = (first.y > last.y ? -height : height) * 0.25;
                var lo = x0;
                var stop = x1;
                if (start >= 0. && start + 10.75 <= maxX) {
                    // 先排除整条边右置的情况，再沿 y 裁短，两端各保留一格浮点余量。
                    lo = uint(clamp(floor(min(first.x, last.x) * 4.), float(x0), float(x1)));
                    if (lo < x1) {
                        let rowCell = uint(y * 4.) - asuint(int(floor(item.rect.y * 4.)));
                        let xx = rowProjection(first, last, origin, size, addr, degree, table,
                                               bands, asuint(item.params.w), rowCell);
                        lo = uint(clamp(floor(4. * min(xx.x, xx.y)) - 1., float(lo), float(x1)));
                        stop = uint(clamp(ceil(4. * max(xx.x, xx.y)) + 1., float(lo), float(x1)));
                    }
                } else {
                    // 视口延拓会重复端格，按实际采样位置查找。
                    let endOrigin = item.rect.x - clamp(start + float(x1 - 1) * 0.25, 0.0, maxX);
                    var hi = x1;
                    if (min(mad(size.x, asfloat(view.outlines[addr]), endOrigin),
                            mad(size.x, asfloat(view.outlines[addr + 2 * degree]), endOrigin)) >=
                        0.25)
                        lo = hi;
                    while (lo < hi) {
                        let mid = (lo + hi) / 2u;
                        let u = item.rect.x - clamp(start + float(mid) * 0.25, 0.0, maxX);
                        if (min(mad(size.x, asfloat(view.outlines[addr]), u),
                                mad(size.x, asfloat(view.outlines[addr + 2 * degree]), u)) >= 0.25)
                            lo = mid + 1;
                        else
                            hi = mid;
                    }
                }
                if (lo > x0)
                    samples[base + lo - 1].x = asuint(asfloat(samples[base + lo - 1].x) + full);
                for (var k = lo; k < stop; ++k) {
                    let x = clamp(start + float(k) * 0.25, 0.0, maxX);
                    let o = float2(item.rect.x - x, dy);
                    let f = control(addr, o, size);
                    let l = control(addr + 2 * degree, o, size);
                    if (max(f.x, l.x) <= 0.0)
                        break;
                    let cell = uint2(float2(x, y) * 4.0) - asuint(int2(floor(item.rect.xy * 4.0)));
                    let v = partialArea(f, l, o, size, float2(0.25), addr, degree, table, bands,
                                        asuint(item.params.w), cell);
                    samples[base + k].y = asuint(asfloat(samples[base + k].y) + v);
                }
            }
        }
        var sum = baseArea;
        for (var k = x1; k > x0;) {
            --k;
            let e = asfloat(samples[base + k]);
            sum += e.x;
            let color = item.color * saturate(abs(sum + e.y) * 16.);
            samples[base + k] =
                color.a <= 0.0 ? uint2(0) : packColor(float4(color.rgb, saturate(color.a)));
        }
    }
}
