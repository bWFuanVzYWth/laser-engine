// 坐标以裁剪后的像素左上角为原点。返回物理面积，不按剩余像素面积归一化。
func cornerLoss(float2 lo, float2 hi, float r) -> float {
    lo = max(lo, 0.0);
    if (any(hi <= lo) || dot(hi, hi) <= r * r)
        return 0.0;
    let total = (hi.x - lo.x) * (hi.y - lo.y);
    if (dot(lo, lo) >= r * r)
        return total;
    let a = clamp(sqrt(max(0.0, (r - hi.y) * (r + hi.y))), lo.x, hi.x);
    let b = clamp(sqrt(max(0.0, (r - lo.y) * (r + lo.y))), a, hi.x);
    let ya = sqrt(max(0.0, (r - a) * (r + a)));
    let yb = sqrt(max(0.0, (r - b) * (r + b)));
    // 弦上方梯形减圆弓。小角度直接计算 theta-sin(theta) 会相消。
    let angle = atan2(max(0.0, b * ya - a * yb), a * b + ya * yb);
    let t = angle * angle;
    let arc = angle < 0.25 ? angle * t * (1.0 / 6.0 - t * (1.0 / 120.0 - t / 5040.0))
                           : angle - sin(angle);
    return clamp((hi.x - b) * (hi.y - lo.y) + (b - a) * (hi.y - 0.5 * (ya + yb)) -
                     0.5 * r * r * arc,
                 0.0, total);
}

func boxArea(float2 a, float2 b, float r, float2 pixel) -> float {
    let lo = max(a, 0.0);
    let hi = min(b, pixel);
    if (any(hi <= lo))
        return 0.0;
    let area = (hi.x - lo.x) * (hi.y - lo.y);
    if (r <= 0.0)
        return area;
    let l = a + r;
    let h = b - r;
    if (any((lo >= l) & (hi <= h)))
        return area;
    return area - cornerLoss(l - hi, l - lo, r) - cornerLoss(lo - h, hi - h, r) -
           cornerLoss(float2(l.x - hi.x, lo.y - h.y), float2(l.x - lo.x, hi.y - h.y), r) -
           cornerLoss(float2(lo.x - h.x, l.y - hi.y), float2(hi.x - h.x, l.y - lo.y), r);
}

// Green 公式，每条有向边贡献区间内的积分 ∫ clamp(x,0,w) dy。
func lineArea(float2 a, float2 b, float2 pixel) -> float {
    let y = clamp(float2(a.y, b.y), 0.0, pixel.y);
    let dy = y.y - y.x;
    if (dy == 0.0 || max(a.x, b.x) <= 0.0)
        return 0.0;
    if (min(a.x, b.x) >= pixel.x)
        return pixel.x * dy;
    let x = a.x + (b.x - a.x) * ((y - a.y) / (b.y - a.y));
    let left = min(x.x, x.y);
    let span = abs(x.y - x.x);
    if (span == 0.0)
        return clamp(left, 0.0, pixel.x) * dy;
    let t = saturate((float2(0.0, pixel.x) - left) / span);
    let cx = clamp(x, 0.0, pixel.x);
    return dy * (pixel.x * (1.0 - t.y) + 0.5 * (cx.x + cx.y) * (t.y - t.x));
}
