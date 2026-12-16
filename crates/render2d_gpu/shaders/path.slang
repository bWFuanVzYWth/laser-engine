// 单调三次曲线与像素边界的交点。先平移目标，再用二分约束 Newton 迭代。
func root(float4 p, float target) -> float {
    p = (p - target) * (p.w < p.x ? -1.0 : 1.0);
    if (p.x >= 0.0)
        return 0.0;
    if (p.w <= 0.0)
        return 1.0;
    var lo = 0.0;
    var hi = 1.0;
    var t = -p.x / (p.w - p.x);
#ifdef GLYPH_GRID
    // 小字形先尝试六次区间内 Newton 步，再保留完整的 24 次二分机会。
    // 残差单位是目标轴上的像素距离，不是曲线参数。
    let warmup = 6;
    let tolerance = 1.e-7;
#else
    let warmup = 0;
    let tolerance = 0.0;
#endif
    for (int i = 0; i < warmup + 48; ++i) {
        let q = lerp(p.xyz, p.yzw, t);
        let s = lerp(q.xy, q.yz, t);
        let value = lerp(s.x, s.y, t);
        if (abs(value) <= tolerance)
            return t;
        if (value < 0.0)
            lo = t;
        else
            hi = t;
        let mid = 0.5 * (lo + hi);
        if (mid == lo || mid == hi)
            return mid;
        let slope = 3.0 * (s.y - s.x);
        let next = slope > 0.0 ? t - value / slope : mid;
        t = (i < warmup || (i & 1) == 0) && next > lo && next < hi ? next : mid;
    }
    return t;
}
func valueAt(float4 p, float t) -> float {
    let q = lerp(p.xyz, p.yzw, t);
    let s = lerp(q.xy, q.yz, t);
    return lerp(s.x, s.y, t);
}
func integrand(float4 x, float4 y, float t) -> float {
    let dy = y.yzw - y.xyz;
    let d = lerp(dy.xy, dy.yz, t);
    return valueAt(x, t) * 3.0 * lerp(d.x, d.y, t);
}

// 已按 y 递增定向。x 在区间内单调，只有右侧饱和段和中段有贡献。
func curveArea(float4 x, float4 y, float2 pixel, uint slot, uint2 cell) -> float {
    float2 tx, ty;
    if (!gridInterval(slot, cell, tx, ty)) {
        tx = float2(root(x, 0.0), root(x, pixel.x));
        ty = float2(root(y, 0.0), root(y, pixel.y));
    }
    return intervalArea(x, y, pixel, tx, ty);
}
func intervalArea(float4 x, float4 y, float2 pixel, float2 tx, float2 ty) -> float {
    let low = max(y.x, 0.);
    let high = min(y.w, pixel.y);
    let begin = ty.x;
    let end = ty.y;
    let left = clamp(tx.x, begin, end);
    let right = clamp(tx.y, begin, end);
    let yr = right == begin ? low : (right == end ? high : clamp(valueAt(y, right), low, high));
    let full = pixel.x * (x.w >= x.x ? high - yr : yr - low);
    let mid = 0.5 * (left + right);
    let span = 0.5 * abs(right - left);
    // x(t)y'(t) 至多五次，三点 Gauss-Legendre 对该多项式精确。
    let delta = span * sqrt(0.6);
    return full + span / 9.0 *
                      (8.0 * integrand(x, y, mid) +
                       5.0 * (integrand(x, y, mid - delta) + integrand(x, y, mid + delta)));
}

func control(uint addr, float2 origin, float2 size) -> float2 {
    return mad(size, asfloat(uint2(view.outlines[addr], view.outlines[addr + 1])), origin);
}

// 已排除完全落在左侧或右侧的边。保留逐格与逐边相同的局部坐标和升阶顺序。
func partialArea(float2 first, float2 last, float2 origin, float2 size, float2 pixel, uint addr,
                 uint degree, uint table, uint bands, uint grid, uint2 cell) -> float {
    if (degree == 1u)
        return lineArea(first, last, pixel);
    let reverse = first.y > last.y;
    let a = reverse ? last : first;
    let d = reverse ? first : last;
    var b = control(addr + 2, origin, size);
    var c = b;
    if (degree == 2u) {
        // 精确升阶，保留原二次曲线的参数化。
        c = lerp(d, b, 2.0 / 3.0);
        b = lerp(a, b, 2.0 / 3.0);
    } else {
        let other = control(addr + 4, origin, size);
        c = reverse ? b : other;
        b = reverse ? other : b;
    }
    let integral = curveArea(float4(a.x, b.x, c.x, d.x), float4(a.y, b.y, c.y, d.y), pixel,
                             grid == 0u ? 0u : grid + (addr - table - 2u * bands) / 4u, cell);
    return reverse ? -integral : integral;
}

// 若仅有一条非常量边，记录其有向控制点地址以识别相邻面。
// 右侧整高贡献是常数。右侧部分高度的边也会使遮罩发生变化。
func pathCoverage(float2 origin, float2 size, float2 pixel, uint table, uint bands, uint grid,
                  uint2 cell, out uint edge) -> float {
    edge = 0;
    var multiple = false;
    let rows =
        min(uint2(saturate((float2(0.0, pixel.y) - origin.y) / size.y) * float(bands)), bands - 1);
    var area = 0.0;
    for (var row = rows.x; row <= rows.y; ++row) {
        let slot = table + 2 * row;
        let end = view.outlines[slot + 1];
        for (var i = view.outlines[slot]; i < end; ++i) {
            let tag = view.outlines[i];
            if (row > rows.x && ((tag >> 24) & 15u) < row)
                continue;
            let addr = tag & 0xffffffu;
            let degree = tag >> 30;
            let first = control(addr, origin, size);
            let last = control(addr + 2 * degree, origin, size);
            if (max(first.x, last.x) <= 0.0)
                break;
            let reverse = first.y > last.y;
            let a = reverse ? last : first;
            let d = reverse ? first : last;
            let dy = min(d.y, pixel.y) - max(a.y, 0.0);
            if (dy <= 0.0)
                continue;
            if (min(a.x, d.x) < pixel.x || dy < pixel.y) {
                multiple = multiple || edge != 0u;
                edge = (tag & 0xc0ffffffu) | (reverse ? 0x01000000u : 0u);
            }
            if (min(a.x, d.x) >= pixel.x) {
                area += (reverse ? -dy : dy) * pixel.x;
            } else {
                area += partialArea(first, last, origin, size, pixel, addr, degree, table, bands,
                                    grid, cell);
            }
        }
    }
    if (multiple)
        edge = 0;
    else if (area < 0.0 && edge != 0u)
        edge |= 0x02000000u;
    return abs(area);
}
