import pt;
import brdf;
#include "reservoir.slangh"
#include "scene.slangh"

// 显式 scalar ABI；ByteAddressBuffer 默认结构布局可能按 std430 对齐 float3。
#include "path.slangh"
#include "storage.slangh"
[shader("raygeneration")] void raygen_main() {
    uint2 pixel = DispatchRaysIndex().xy;
    uint i = pixelIndex(pixel);
    uint rng = seed(i, params.frame.w + params.frame.x);
#if PASS == 0
    arena.Store4(hitAddr(i, false), trace(params.camera.origin.xyz, directionAt(pixel), 1e20).data);
#elif PASS == 1
    saveReservoir(reservoirAddr(i, false), initialPath(primary(i, false), rng));
#elif PASS == 2
    int j = donorPixel(i);
    if (j < 0)
        return;
    saveReplay(replayAddr(i, 0),
               retrace(primary(i, false), params.camera, loadReservoir(reservoirAddr(j, true))));
    saveReplay(replayAddr(i, 1),
               retrace(primary(j, true), params.previous, loadReservoir(reservoirAddr(i, false))));
#elif PASS == 3
    int j = donorPixel(i);
    if (j < 0)
        return;
    PathReservoir current = loadReservoir(reservoirAddr(i, false)),
                  history = loadReservoir(reservoirAddr(j, true));
    history.M = min(history.M, 20.0);
    let forward = shifted(i, false, 0, history, i);
    let reverse = shifted(i, true, 1, current, j);
    float wc = 1 - balance(target(reverse.pathThroughput) * reverse.Jacobian * history.M,
                           target(current.integrand) * current.M);
    float wh = balance(target(history.integrand) * history.M,
                       target(forward.pathThroughput) * forward.Jacobian * current.M);
    PathReservoir result = {};
    history.reconnectionJacobian = forward.reconnectionJacobian;
    result.merge(forward.pathThroughput, forward.Jacobian, history, uniform(rng), wh);
    result.merge(current.integrand, 1, current, uniform(rng), wc);
    result.finalizeReservoirWeight();
    saveReservoir(reservoirAddr(i, false), result);
#elif PASS == 4
    HitInfo h = primary(i, false);
    uint mask = 0;
    float mass = loadReservoir(reservoirAddr(i, false)).M;
    if (h.data.x) {
        Surface s = surface(h, params.camera.origin.xyz);
        float depth = distance(s.point.position, params.camera.origin.xyz);
        for (uint k = 0; k < 3; k++) {
            int j = neighbor(pixel, k);
            if (j < 0)
                continue;
            HitInfo other = primary(j, false);
            if (!other.data.x)
                continue;
            Surface t = surface(other, params.camera.origin.xyz);
            float z = distance(t.point.position, params.camera.origin.xyz);
            if (dot(s.n, t.n) < 0.5 || abs(depth - z) >= 0.1 * max(depth, z))
                continue;
            mask |= 1u << k;
            mass += loadReservoir(reservoirAddr(j, false)).M;
        }
    }
    arena.Store2(maskAddr(i), uint2(mask, asuint(mass)));
#elif PASS == 5 || PASS == 6
    uint mask = arena.Load(maskAddr(i));
    for (uint k = 0; k < 3; k++) {
        if (!(mask & (1u << k)))
            continue;
        int j = neighbor(pixel, k);
        PathReservoir source = loadReservoir(reservoirAddr(j, false));
#if PASS == 5
        saveReplay(replayAddr(i, k), retrace(primary(i, false), params.camera, source));
#else
        saveShift(shiftAddr(i, k), shifted(i, false, k, source, i));
#endif
    }
#elif PASS == 7
    uint2 info = arena.Load2(maskAddr(i));
    float sum = asfloat(info.y);
    PathReservoir c = loadReservoir(reservoirAddr(i, false)), result = {};
    float wc = c.M / sum;
    rng = seed(rng, 917);
    for (uint k = 0; k < 3; k++) {
        if (!(info.x & (1u << k)))
            continue;
        int j = neighbor(pixel, k);
        let f = loadShift(shiftAddr(i, k));
        let rev = loadShift(shiftAddr(j, k));
        PathReservoir n = loadReservoir(reservoirAddr(j, false));
        wc += n.M / sum *
              (1 - balance(target(rev.pathThroughput) * rev.Jacobian * (sum - c.M),
                           target(c.integrand) * c.M));
        float w =
            n.M / sum *
            balance(target(n.integrand) * (sum - c.M), target(f.pathThroughput) * f.Jacobian * c.M);
        n.reconnectionJacobian = f.reconnectionJacobian;
        result.merge(f.pathThroughput, f.Jacobian, n, uniform(rng), w);
    }
    result.merge(c.integrand, 1, c, uniform(rng), wc);
    result.finalizeReservoirWeight();
    saveReservoir(reservoirAddr(i, true), result);
    HitInfo h = primary(i, false);
    float3 rgb = result.integrand * result.weight;
    if (h.data.x)
        rgb += surface(h, params.camera.origin.xyz).emission;
    uint count = params.layoutInfo.w;
    if (count > 0)
        rgb = lerp(film[pixel].xyz, rgb, 1.0 / (float(count) + 1.0));
    film[pixel] = float4(rgb, 1);
#endif
}
