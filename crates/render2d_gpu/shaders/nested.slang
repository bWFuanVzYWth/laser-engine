// 同形平移时，把当前单元投影到平行四边形的一对平行边的法向上。
// 若平移只收紧上界或只收紧下界，则在此单元内能确定包含方向。
func stripOrder(float2 n, float2 offset, float2 a, float2 delta, float4 cell) -> int {
    let shift = dot(n, delta);
    if (shift == 0.)
        return 0;
    let x = n * (cell.xy - a);
    let y = n * (cell.zw - a);
    let clip = min(x, y);
    let end = max(x, y);
    let span = dot(n, offset);
    let lower = clip.x + clip.y < min(0., span) + max(0., shift);
    let upper = end.x + end.y > max(0., span) + min(0., shift);
    if (lower && upper)
        return 2;
    return (lower ? -1 : (upper ? 1 : 0)) * (shift > 0. ? 1 : -1);
}

// 1 表示后层包含前层，-1 表示后层在前层内。0 表示无证据。
func nestedOrder(Instance front, Instance back, float2 origin, float4 cell, uint u, uint v) -> int {
    if (any(front.rect.zw != back.rect.zw) || any(front.params.xyz != back.params.xyz))
        return 0;
    let a = front.rect.xy * view.scale - origin;
    let delta = (back.rect.xy - front.rect.xy) * view.scale;
    let size = front.rect.zw * view.scale;
    if (front.params.x == 0.) {
        // 同半径填充圆角矩形的成员关系沿各轴远离中心时单调。
        if (front.params.z != 0.)
            return 0;
        let mid = a + (size + delta) * .5;
        let lo = delta * (cell.xy - mid);
        let hi = delta * (cell.zw - mid);
        if (all(min(lo, hi) >= 0.))
            return 1;
        if (all(max(lo, hi) <= 0.))
            return -1;
    } else if (front.params.x == 2.) {
        let other = front.params.yz * view.scale;
        let x = stripOrder(float2(-size.y, size.x), other, a, delta, cell);
        let y = stripOrder(float2(-other.y, other.x), size, a, delta, cell);
        if (x == 2 || y == 2 || x * y < 0)
            return 0;
        return x == 0 ? y : x;
    } else if (front.params.x == 1. && u != 0 && u == v) {
        // 唯一变化边来自同一条双轴单调曲线，正向面积对应 x 左侧。
        let addr = u & 0xffffffu;
        let p = control(addr, a, size);
        let q = control(addr + 2 * (u >> 30), a, size);
        if (min(p.y, q.y) + max(0., delta.y) > cell.y || max(p.y, q.y) + min(0., delta.y) < cell.w)
            return 0;
        let d = q - p;
        let dx = d.y < 0. ? -d.x : d.x;
        let rise = dx > 0. ? -delta.y : (dx < 0. ? delta.y : 0.);
        if (delta.x * rise < 0.)
            return 0;
        let dir = delta.x + rise;
        let flip = ((u >> 24) & 3u);
        if (dir != 0.)
            return (dir > 0.) == (flip == 0 || flip == 3) ? 1 : -1;
    }
    return 0;
}

#if defined(BOX_SWEEP) || defined(LINE_SWEEP)
// 均匀矩形沿法向投影是两个均匀分布的卷积，累积面积由两个二次段和中间直线段组成。
func projectedArea(float2 span, float x) -> float {
    let a = min(span.x, span.y);
    let b = max(span.x, span.y);
    let end = a + b;
    let t = max(0., min(x, end - x));
    let c = t < a ? .5 * (t / a) * (t / b) : (t - .5 * a) / b;
    return x > .5 * end ? 1. - c : c;
}

// 平行带可有不同宽度、不同透明度和任意层序。另一对边必须包住整个裁剪单元。
// 只复用投影轴，不把近似平行的边当作平行。
func parallelMasks(uint2 range, float2 origin, float side, out float4 result) -> bool {
    result = float4(0.);
    let first = view.instances[instanceAt(range.x)];
    if (first.params.x != 2.)
        return false;
    let clip = clipAt(range.x, origin);
    let lo = max(clip.xy, 0.);
    let size = min(clip.zw, side) - lo;
    if (any(size <= 0.))
        return false;
    let u = first.rect.zw * view.scale;
    let n = float2(-u.y, u.x);
    let span = abs(n * size);
    if (!(max(span.x, span.y) > 0.))
        return false;
    let base = min(n * size, 0.);
    let end = span.x + span.y;
    var x = 0.;
    var area = 0.;
    // 每轮至少越过一个端点，最后一段到达格壁。显式上限防止退化输入无法前进。
    let count = (range.y - range.x) / view.refStride;
    for (uint step = 0; step <= 2 * count; ++step) {
        var next = end;
        var color = float4(0.);
        for (uint i = range.x; i < range.y; i += view.refStride) {
            let item = view.instances[instanceAt(i)];
            let a = item.rect.xy * view.scale - origin - lo;
            let v = item.params.yz * view.scale;
            if (step == 0) {
                if (item.params.x != 2. || any(item.rect.zw != first.rect.zw) ||
                    any(clipAt(i, origin) != clip))
                    return false;
                let m = float2(-v.y, v.x);
                let d = dot(m, u);
                let lower = min(m * size, 0.);
                let upper = max(m * size, 0.);
                let t = dot(m, a);
                if (d == 0. || t + min(0., d) > lower.x + lower.y ||
                    t + max(0., d) < upper.x + upper.y)
                    return false;
            }
            let left = dot(n, a) - base.x - base.y;
            let right = left + dot(n, v);
            let l = min(left, right);
            let r = max(left, right);
            if (x < l)
                next = min(next, l);
            else if (x < r) {
                next = min(next, r);
                color = item.color + (1. - item.color.a) * color;
            }
        }
        let total = projectedArea(span, next);
        result += max(0., total - area) * color;
        if (next >= end) {
            result *= size.x * size.y / (side * side);
            result.a = saturate(result.a);
            return true;
        }
        x = next;
        area = total;
    }
    return false;
}

// 同一凸图元沿单轴平移时，包含两个极端位置的点也覆盖全部中间位置。
// 按位移最小、最大两层归并 source-over 多项式，不枚举 2^N 个子集。
func translatedPairs(uint2 range, uint axis, float2 origin, float side, float4 clip, bool ordered,
                     out float4 result) -> bool {
    result = float4(0.);
    let first = view.instances[instanceAt(range.x)];
    let u = first.rect.zw * view.scale;
    let v = first.params.yz * view.scale;
    let det = u.x * v.y - u.y * v.x;
    if (abs(det) < 1.e-6 * length(u) * length(v) || det == 0.)
        return false;
    let lo = max(clip.xy, 0.);
    let size = min(clip.zw, side) - lo;
    if (any(size <= 0.))
        return true;
    for (uint i = range.x; i < range.y; i += view.refStride) {
        let a = view.instances[instanceAt(i)];
        let start = a.rect.xy * view.scale - origin - lo;
        var delta = a.color;
        var transmission = 1.;
        for (uint j = i; j < range.y; j += view.refStride) {
            let b = view.instances[instanceAt(j)];
            // 按空间顺序绘制时，端点之间的所有层都在其后，区间透射率可递推。
            if (ordered && i != j) {
                delta = -b.color.a * transmission * a.color;
                transmission *= 1. - b.color.a;
            }
            let shift = (b.rect.xy - a.rect.xy) * view.scale;
            let ds = float2(shift.x * v.y - shift.y * v.x, u.x * shift.y - u.y * shift.x) / det;
            if (any(abs(ds) >= 1.))
                continue;
            let base = start + max(0., ds.x) * u + max(0., ds.y) * v;
            let h = u * (1. - abs(ds.x));
            let w = v * (1. - abs(ds.y));
            let p = base + h;
            let q = base + w;
            let r = p + w;
            let area = abs(lineArea(base, p, size) + lineArea(p, r, size) + lineArea(r, q, size) +
                           lineArea(q, base, size));
            if (area == 0.)
                continue;
            if (!ordered && i != j) {
                // 端点并列时用原层号破平局。其余中间层只影响底色或透射率。
                var behind = float4(0.);
                var through = -b.color.a;
                for (uint k = range.x; k < range.y; k += view.refStride) {
                    let c = view.instances[instanceAt(k)];
                    let afterA =
                        c.rect[axis] > a.rect[axis] || (c.rect[axis] == a.rect[axis] && k > i);
                    let afterB =
                        c.rect[axis] > b.rect[axis] || (c.rect[axis] == b.rect[axis] && k > j);
                    if (afterA == afterB || k == i || k == j)
                        continue;
                    if (k < i)
                        behind = c.color + (1. - c.color.a) * behind;
                    else
                        through *= 1. - c.color.a;
                }
                delta = through * (a.color - a.color.a * behind);
            }
            result += delta * min(area, size.x * size.y);
        }
    }
    result /= side * side;
    result.a = saturate(result.a);
    return true;
}
#endif

// 同形且只沿一个坐标轴平移的乱序遮罩。证明全族单调后按几何层次
// 取面积差，每一圈仍按绘制顺序做 source-over，不交换透明层。
func rankedMasks(uint2 range, float2 origin, float side, out float4 result) -> bool {
    result = float4(0.);
    let first = view.instances[instanceAt(range.x)];
    if (first.params.x != 2. && any(first.params.xz != 0.))
        return false;
    let clip = clipAt(range.x, origin);
    var lo = first.rect.xy;
    var hi = lo;
    var prev = lo;
    var up = true;
    var down = true;
    for (uint i = range.x + view.refStride; i < range.y; i += view.refStride) {
        let item = view.instances[instanceAt(i)];
        if (any(item.params.xyz != first.params.xyz) || any(item.rect.zw != first.rect.zw) ||
            any(clipAt(i, origin) != clip))
            return false;
        lo = min(lo, item.rect.xy);
        hi = max(hi, item.rect.xy);
        up = up && all(item.rect.xy >= prev);
        down = down && all(item.rect.xy <= prev);
        prev = item.rect.xy;
    }
    if ((lo.x == hi.x) == (lo.y == hi.y))
        return false;
    let axis = lo.x == hi.x ? 1u : 0u;
    let cell = float4(0., 0., side, side);
    var left = first;
    var right = first;
    left.rect.xy = lo;
    right.rect.xy = hi;
    if (first.params.x == 0.) {
        let center = (lo[axis] + first.rect[axis + 2] * .5) * view.scale[axis] - origin[axis];
        if (center < side && center + (hi[axis] - lo[axis]) * view.scale[axis] > 0.)
            return false;
    }
    let dir = nestedOrder(left, right, origin, cell, 0, 0);
    if (dir == 0) {
#if defined(BOX_SWEEP) || defined(LINE_SWEEP)
        if (first.params.x == 2.)
            return translatedPairs(range, axis, origin, side, clip, up || down, result);
#endif
        return false;
    }
    let sign = float(dir);
    var threshold = min(lo[axis] * sign, hi[axis] * sign);
    let end = max(lo[axis] * sign, hi[axis] * sign);
    var covered = 0.;
    for (;;) {
        var next = end;
        var color = float4(0.);
        for (uint j = range.x; j < range.y; j += view.refStride) {
            let item = view.instances[instanceAt(j)];
            let key = item.rect[axis] * sign;
            if (key < threshold)
                continue;
            if (key > threshold)
                next = min(next, key);
            color = item.color + (1. - item.color.a) * color;
        }
        var mask = first;
        mask.rect[axis] = threshold * sign;
        mask.color = float4(1.);
        let area = max(covered, evaluate(mask, origin, cell, clip, 1. / (side * side)).premul.a);
        result += (area - covered) * color;
        if (threshold >= end || area >= 1.)
            break;
        threshold = next;
        covered = area;
    }
    return true;
}
