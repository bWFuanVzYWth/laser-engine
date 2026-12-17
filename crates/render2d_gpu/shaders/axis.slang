// 每个任务至多八条单调曲线，单轴根标头为相对起点加一、容量及参数表地址。
// 采用实例局部子格相位，裁剪不参与身份。所有曲线按 y 递增定向。
#ifdef PROJECT
#define axis_grid_main axis_project_main
#endif
func axisPoly(uint addr, uint degree, bool rev, uint axis, float shift, float size) -> float4 {
    let a = mad(size, asfloat(view.outlines[addr + axis]), shift);
    let b = mad(size, asfloat(view.outlines[addr + 2 + axis]), shift);
    let c = mad(size, asfloat(view.outlines[addr + 4 + axis]), shift);
    let d = mad(size, asfloat(view.outlines[addr + 2 * degree + axis]), shift);
    var p = rev ? float4(d, c, b, a) : float4(a, b, c, d);
    if (degree == 2)
        p.yz = float2(b);
    return p;
}

[shader("compute")][numthreads(128, 1, 1)] func axis_grid_main(uint3 group : SV_GroupID,
                                                               uint lane : SV_GroupIndex) {
    let job = group.x + group.y * 65535u;
    if (job >= view.gridCount)
        return;
    let j = view.gridStart + 5u * job;
    let info = view.tiles[j];
    let axis = info >> 16;
    let item = view.instances[info & 65535u];
    let pack = view.tiles[j + 1];
    let k = lane / 16;
    if (k > (pack >> 29))
        return;
    let tag = view.outlines[(pack & 0x1fffffffu) + k];
    let addr = curveAddress(tag);
    let degree = tag >> 30;
    let rev = asfloat(view.outlines[addr + 1]) > asfloat(view.outlines[addr + 2 * degree + 1]);
    let pitch = view.tiles[j + 4];
#ifdef PROJECT
    let step = 1u + axis;
#else
    let step = 1u;
#endif
    let dst = view.tiles[j + 3] + k * pitch * step;
    let size = item.rect[axis + 2];
    let shift = frac(item.rect[axis] * 4.) * .25;
    let p = axisPoly(addr, degree, rev, axis, shift, size);
    let first = uint(floor(max(0., min(p.x, p.w)) * 4.));
    let data = (uint *)view.grid;
    if (lane % 16 == 0) {
        let h = view.tiles[j + 2] + (addr - asuint(item.params.y) - 2 * uint(item.params.z)) / 4;
        data[h] = first | (pitch << 16);
        data[h + 1] = dst;
    }
    for (var i = lane % 16; i < pitch; i += 16) {
        let t = root(axisPoly(addr, degree, rev, axis, shift - (float(first + i) - 1.) * .25, size),
                     0., degree);
        data[dst + i * step] = asuint(t);
#ifdef PROJECT
        if (axis == 1)
            data[dst + i * step + 1] =
                asuint(valueAt(cubicControls(axisPoly(addr, degree, rev, 0, 0., 1.), degree), t));
#endif
    }
}

// 越过保护格时回到局部求根，不能读取相邻曲线的参数。
func axisPair(uint slot, uint cell, uint stride, float4 p, uint degree, out uint offset) -> float2 {
    let data = (uint *)view.grid;
    let head = data[slot];
    let local = cell + 1u - (head & 65535u);
    if (local >= (head >> 16) - 1u) {
        offset = 0;
        return float2(root(p, 0., degree), root(p, .25, degree));
    }
    offset = data[slot + 1] + local * stride;
    return asfloat(uint2(data[offset], data[offset + stride]));
}

func axisPartial(uint addr, uint degree, float2 a, float2 b, float2 origin, float2 size,
                 uint2 headers, uint2 cell) -> float {
    if (degree == 1)
        return lineArea(a, b, float2(.25));
    let rev = a.y > b.y;
    let x = axisPoly(addr, degree, rev, 0, origin.x, size.x);
    let y = axisPoly(addr, degree, rev, 1, origin.y, size.y);
    uint unused;
    let tx = axisPair(headers.x, cell.x, 1, x, degree, unused);
    let ty = axisPair(headers.y, cell.y, 1, y, degree, unused);
    return (rev ? -1. : 1.) *
           intervalArea(cubicControls(x, degree), cubicControls(y, degree), float2(.25), tx, ty);
}

// 每个线程独占一行。以列为主序存放差分，同行内无需组屏障。
#ifdef NARROW_ROWS
#define axis_rows_main axis_narrow_main
groupshared float changes[48 * 32];
#else
#ifdef PACK_ROWS
#define axis_rows_main axis_pack_main
#endif
groupshared float changes[96 * 32];
#endif

func horizontalRow(uint j, uint row, uint lane) {
    let item = view.instances[view.tiles[j]];
    let size = item.rect.zw;
    let pitch = uint2(ceil(size * 4.)) + 1;
    if (row >= pitch.y)
        return;
    let heads = uint2(view.tiles[j + 1], view.tiles[j + 2]);
    let origin = (frac(item.rect.xy * 4.) - float2(0., row)) * .25;
    let bands = uint(item.params.z);
    let table = asuint(item.params.y);
    let rows =
        min(uint2(saturate((float2(0., .25) - origin.y) / size.y) * float(bands)), bands - 1);
    for (var k = 0u; k < pitch.x; k++)
        changes[k * 32 + lane] = 0.;
    for (var band = rows.x; band <= rows.y; band++) {
        let end = view.outlines[table + 2 * band + 1];
        for (var i = view.outlines[table + 2 * band]; i < end; i++) {
            let tag = view.outlines[i];
            if (band > rows.x && ((tag >> 26) & 15u) < band)
                continue;
            let addr = curveAddress(tag);
            let degree = tag >> 30;
            let a = control(addr, origin, size);
            let b = control(addr + 2 * degree, origin, size);
            let dy = clamp(b.y, 0., .25) - clamp(a.y, 0., .25);
            if (dy == 0.)
                continue;
            let rev = a.y > b.y;
            let slots = heads + (addr - table - 2 * bands) / 4;
            float2 xx, ty = float2(0.);
            float4 py = float4(0.);
            if (degree == 1) {
                xx = a.x + (b.x - a.x) * ((clamp(float2(a.y, b.y), 0., .25) - a.y) / (b.y - a.y));
            } else {
                py = axisPoly(addr, degree, rev, 1, origin.y, size.y);
                uint at;
                ty = axisPair(slots.y, row, 2, py, degree, at);
                if (at != 0) {
                    let data = (float *)view.grid;
                    xx = mad(size.x, float2(data[at + 1], data[at + 3]), origin.x);
                } else
                    xx = float2(a.x, b.x);
            }
            let first = uint(clamp(floor(4. * min(xx.x, xx.y)) - 1., 0., float(pitch.x)));
            let stop = uint(clamp(ceil(4. * max(xx.x, xx.y)) + 1., float(first), float(pitch.x)));
            // 按 x 顺序把相邻的 t 区间与本行区间求交。片段只写相邻面积之差。
            var prev = dy * .25;
            for (var k = first; k < stop; k++) {
                let shift = origin.x - float(k) * .25;
                float area;
                if (degree == 1) {
                    let o = float2(shift, origin.y);
                    area =
                        lineArea(control(addr, o, size), control(addr + 2, o, size), float2(.25));
                } else {
                    let px = axisPoly(addr, degree, rev, 0, shift, size.x);
                    uint unused;
                    let tx = axisPair(slots.x, k, 1, px, degree, unused);
                    // 单调片段与两个有序根区间相交。保护格可整段计入或跳过。
                    let rising = px.w >= px.x;
                    if (max(tx.x, tx.y) < ty.x)
                        area = rising ? dy * .25 : 0.;
                    else if (min(tx.x, tx.y) > ty.y)
                        area = rising ? 0. : dy * .25;
                    else
                        area = (rev ? -1. : 1.) * intervalArea(cubicControls(px, degree),
                                                               cubicControls(py, degree),
                                                               float2(.25), tx, ty);
                }
                if (k > 0)
                    changes[(k - 1) * 32 + lane] += prev - area;
                prev = area;
            }
            if (stop > 0)
                changes[(stop - 1) * 32 + lane] += prev;
        }
    }
#if defined(PACK_ROWS) || defined(NARROW_ROWS)
    // 逆向恢复覆盖的同时，向相邻的四个输出像素累加。每个差分只读一次。
    let width = uint(ceil(size.x)) + 5;
    let pad = 14u + uint(frac(item.rect.x) * 4.);
    let dst = view.areaBase + view.tiles[j + 3];
    let firstRow = row & ~3u;
    let stripe = dst + firstRow * width + (row & 3u);
    let stride = min(4u, pitch.y - firstRow);
    var sum = 0.;
    var accum = float4(0.);
    for (var pos = width + 3; pos > 0;) {
        --pos;
        [unroll] for (uint k = 0; k < 4; k++) {
            let u = pos * 4 + 3 - k - pad;
            if (u < pitch.x) {
                sum += changes[u * 32 + lane];
                let w = float4(weights[4 + k], weights[k], weights[3 - k], weights[7 - k]);
                accum += saturate(abs(sum) * 16.) * (w / 18432.);
            }
        }
        if (pos < width)
            ((float *)view.grid)[stripe + pos * stride] = accum.x;
        accum = float4(accum.yzw, 0.);
    }
#else
    var sum = 0.;
    for (var k = pitch.x; k > 0;) {
        --k;
        sum += changes[k * 32 + lane];
        changes[k * 32 + lane] = saturate(abs(sum) * 16.);
    }
    let width = uint(ceil(size.x)) + 5;
    let pad = 14u + uint(frac(item.rect.x) * 4.);
    let dst = view.areaBase + view.tiles[j + 3];
    for (var x = 0u; x < width; x++) {
        var v = 0.;
        [unroll] for (uint k = 0; k < 16; k++) {
            let u = x * 4 + k - pad;
            if (u < pitch.x)
                v += changes[u * 32 + lane] * (weights[max(k, 15u - k) - 8] / 18432.);
        }
        ((float *)view.grid)[dst + x * pitch.y + row] = v;
    }
#endif
}

#ifdef STRIPE
#define axis_vertical_main axis_stripe_main
#endif
[shader("compute")][numthreads(128, 1, 1)] func axis_vertical_main(uint3 group : SV_GroupID,
                                                                   uint lane : SV_GroupIndex) {
    let j = view.gridStart + 4 * group.x;
    let id = view.tiles[j];
    let item = view.instances[id];
    let height = uint(ceil(item.rect.w * 4.)) + 1;
    let size = uint2(ceil(item.rect.zw)) + 5;
    let pad = 14u + uint(frac(item.rect.y) * 4.);
    let src = view.areaBase + view.tiles[j + 3];
    let dst = view.stampBase + view.tiles[view.stampLookup + id];
    let data = (float *)view.grid;
    for (var i = lane; i < size.x * size.y; i += 128) {
        var v = 0.;
        [unroll] for (uint k = 0; k < 16; k++) {
            let y = (i / size.x) * 4 + k - pad;
            if (y < height) {
#ifdef STRIPE
                // 末条带紧排，避免图与图之间留出未写的补齐行。
                let base = y & ~3u;
                let offset = base * size.x + (i % size.x) * min(4u, height - base) + (y & 3u);
#else
                let offset = (i % size.x) * height + y;
#endif
                v += data[src + offset] * (weights[max(k, 15u - k) - 8] / 18432.);
            }
        }
        data[dst + i] = v;
    }
}

    [shader("compute")][numthreads(32, 1, 1)] func
    axis_rows_main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex) {
    let job = group.x + group.y * 65535u;
    if (job >= view.gridCount)
        return;
    let key = view.tiles[view.gridStart + job];
#if defined(PACK_ROWS) || defined(NARROW_ROWS)
    let logRows = 5u - (key >> 24);
    let id = (key & 65535u) + (lane >> logRows);
    horizontalRow(view.areaLookup + 4 * id, ((key >> 16) & 255u) + (lane & ((1u << logRows) - 1)),
                  lane);
#else
    horizontalRow(view.areaLookup + 4 * (key & 65535u), (key >> 16) + lane, lane);
#endif
}
