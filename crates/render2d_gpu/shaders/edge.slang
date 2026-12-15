// 独立路径块中，每个线程独占一行，在同一片共享存储内依次写事件和颜色。
// 左侧整宽贡献记录在最后一个完整格，边界格单独积分，再从右到左累加。
// 同行的不同实例沿 x 分离，彼此不会读写对方的格子。
func edgeRows(uint2 range, uint2 corner, uint lane) {
    if (lane >= 44u)
        return;
    let start = float(corner.x) - 1.5;
    let maxX = float(view.extent.x) - 0.25;
    let y = clamp(float(corner.y) + float(lane) * 0.25 - 1.5, 0.0, float(view.extent.y) - 0.25);
    let base = lane * 44u;
    [loop] for (uint k = 0; k < 44; ++k) samples[base + k] = uint2(0);
    for (var j = range.y; j > range.x;) {
        j -= view.refStride;
        let item = view.instances[instanceAt(j)];
        let dy = item.rect.y - y;
        let dx = float2(item.rect.x) - clamp(start + float2(0., 10.75), 0.0, maxX);
        if (dy >= 0.25 || dy + item.rect.w <= 0.0 || dx.y >= 0.25 || dx.x + item.rect.z <= 0.0)
            continue;
        let size = item.rect.zw;
        let table = uint(item.params.y);
        let bands = uint(item.params.z);
        let rows =
            min(uint2(saturate((float2(0.0, 0.25) - dy) / size.y) * float(bands)), bands - 1);
        let x0 = dx.x < 0.25 ? 0u : uint(clamp(floor((item.rect.x - start) * 4.0), 0.0, 43.0));
        let x1 = dx.y + size.x > 0.0
                     ? 44u
                     : uint(clamp(ceil((item.rect.x - start + size.x) * 4.0), 0.0, 44.0));
        if (x1 <= x0)
            continue;
        for (var row = rows.x; row <= rows.y; ++row) {
            let slot = table + 2 * row;
            let end = view.outlines[slot + 1];
            for (var i = view.outlines[slot]; i < end; ++i) {
                let tag = view.outlines[i];
                if (row > rows.x && ((tag >> 24) & 15u) < row)
                    continue;
                let addr = tag & 0xffffffu;
                let degree = tag >> 30;
                let origin = float2(dx.x, dy);
                let first = control(addr, origin, size);
                let last = control(addr + 2 * degree, origin, size);
                if (max(first.x, last.x) <= 0.0)
                    break;
                let height = min(max(first.y, last.y), 0.25) - max(min(first.y, last.y), 0.0);
                if (height <= 0.0)
                    continue;
                let full = (first.y > last.y ? -height : height) * 0.25;
                let endOrigin = item.rect.x - clamp(start + float(x1 - 1) * 0.25, 0.0, maxX);
                var lo = x0;
                var hi = x1;
                if (min(mad(size.x, asfloat(view.outlines[addr]), endOrigin),
                        mad(size.x, asfloat(view.outlines[addr + 2 * degree]), endOrigin)) >= 0.25)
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
                if (lo > x0)
                    samples[base + lo - 1].x = asuint(asfloat(samples[base + lo - 1].x) + full);
                for (var k = lo; k < x1; ++k) {
                    let x = clamp(start + float(k) * 0.25, 0.0, maxX);
                    let o = float2(item.rect.x - x, dy);
                    let f = control(addr, o, size);
                    let l = control(addr + 2 * degree, o, size);
                    if (max(f.x, l.x) <= 0.0)
                        break;
                    let cell = uint2(float2(x, y) * 4.0) - asuint(int2(floor(item.rect.xy * 4.0)));
                    let v = partialArea(f, l, o, size, float2(0.25), addr, degree, table, bands,
                                        uint(item.params.w), cell);
                    samples[base + k].y = asuint(asfloat(samples[base + k].y) + v);
                }
            }
        }
        var sum = 0.0;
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
