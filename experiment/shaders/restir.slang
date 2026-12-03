import pt;
import brdf;
#include "reservoir.slangh"
#include "scene.slangh"

// 显式 scalar ABI；ByteAddressBuffer 默认结构布局可能按 std430 对齐 float3。
#include "guiding.slangh"
#include "path.slangh"
#include "replay.slangh"
#include "resampling.slangh"
#include "storage.slangh"
#include "variants.slangh"
#if PASS == 12
#include "histogram.slangh"
#endif
[shader("raygeneration")] void raygen_main() {
    uint2 pixel = DispatchRaysIndex().xy;
    if (params.mode.x == RGB)
        pixel.x %= params.mode.y;
    uint i = pixelIndex(pixel);
    uint rng = seed(i, params.frame.w + params.frame.x);
#if PASS >= 2 && PASS <= 6
    if (params.mode.x == REFERENCE)
        return;
#endif
#if PASS == 0
    if (channel() != 0)
        return;
    HitInfo h = trace(params.camera.origin.xyz, directionAt(pixel), 1e20);
    if (conditionalMode()) {
        uint addr = 392 * params.layoutInfo.x + hitAddr(i, false);
        arena.Store4(addr, h.data);
        if (h.data.x) {
            Surface s = surface(h, params.camera.origin.xyz);
            uint prefixRng = seed(rng, 0x5ab5);
            float3 wi = brdf::lambertian_sample(s.n, uniform2(prefixRng));
            h = trace(pt::offset_origin(s.point, wi), wi, 1e20);
            // 静止 Lambert 场景中，前缀吞吐量除以余弦采样 PDF 等于主顶点反射率。
            // 新旧前缀在同像素的目标与提议之比相同，选取概率只依赖置信权重。
            if ((params.mode.z >> 2) > 0 && params.frame.y != 0) {
                float oldM = min(params.frame.x, params.tuning.x);
                if (uniform(prefixRng) * (oldM + 1) < oldM)
                    h = primary(i, true);
            }
            h.data.w = addr + 1;
        }
    }
    arena.Store4(hitAddr(i, false), h.data);
#elif PASS == 1
    if (channel() != 0)
        return;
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
    history.M = min(history.M, float(params.tuning.x));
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
    if (params.mode.x == MCMC_REPLAY)
        mutateReplay(primary(i, false), i, result, rng);
    if (params.mode.x == MCMC)
        mutateEmitter(primary(i, false), result, rng);
    if (params.mode.x == MCMC_VERTEX || params.mode.x == MCMC_PARTIAL)
        mutateVertex(primary(i, false), i, result, rng);
    saveReservoir(reservoirAddr(i, false), result);
#elif PASS == 4
    HitInfo h = primary(i, false);
    uint mask = 0;
    float mass = loadReservoir(reservoirAddr(i, false)).M;
    if (h.data.x) {
        Surface s = surface(h, params.camera.origin.xyz);
        float depth = distance(s.point.position, params.camera.origin.xyz);
        if (params.mode.x == HISTOGRAM)
            selectStrata(pixel, i, h);
        if (params.mode.x == COMPATIBILITY)
            chooseNeighbors(pixel, i, s, depth);
        for (uint k = 0; k < 3; k++) {
            int j = selectedNeighbor(pixel, i, k);
            if (j < 0)
                continue;
            HitInfo other = primary(j, false);
            if (!other.data.x)
                continue;
            Surface t = surface(other, params.camera.origin.xyz);
            float z = distance(t.point.position, params.camera.origin.xyz);
            if (params.mode.x != COMPATIBILITY &&
                (dot(s.n, t.n) < 0.5 || abs(depth - z) >= 0.1 * max(depth, z)))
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
        int j = selectedNeighbor(pixel, i, k);
        PathReservoir source = loadReservoir(reservoirAddr(j, false));
#if PASS == 5
        saveReplay(replayAddr(i, k), retrace(primary(i, false), params.camera, source));
#else
        saveShift(shiftAddr(i, k), shifted(i, false, k, source, i));
#endif
    }
#elif PASS == 7
    if (params.mode.x == REFERENCE) {
        PathReservoir r = loadReservoir(reservoirAddr(i, false));
        HitInfo h = primary(i, false);
        float3 rgb = r.integrand * r.weight;
        if (h.data.x)
            rgb += surface(h, params.camera.origin.xyz).emission;
        writeFilm(pixel, rgb);
        return;
    }
    uint2 info = arena.Load2(maskAddr(i));
    float sum = asfloat(info.y);
    PathReservoir c = loadReservoir(reservoirAddr(i, false)), result = {};
    bool ordered = histogramMode() || params.mode.x == BLUE_DITHER;
    PathReservoir candidates[4];
    float jac[4], mis[4];
    uint count = 0;
    float3 shiftError = 0;
    float wc = c.M / sum;
    rng = seed(rng, 917);
    for (uint k = 0; k < 3; k++) {
        if (!(info.x & (1u << k)))
            continue;
        int j = selectedNeighbor(pixel, i, k);
        let f = loadShift(shiftAddr(i, k));
        PrecomputedShiftData rev;
        if (params.mode.x == COMPATIBILITY || params.mode.x == HISTOGRAM ||
            params.mode.x == HISTOGRAM_PARALLEL || (params.tuning.w & 2) != 0) {
            HitInfo h = primary(j, false);
            rev = shift(
                retrace(h, params.camera, c), c,
                threshold(surface(h, params.camera.origin.xyz), params.camera, c.initRandomSeed));
        } else
            rev = loadShift(shiftAddr(j, k));
        if (params.tuning.w & 4) {
            HitInfo h = primary(j, false);
            let check = shift(
                retrace(h, params.camera, c), c,
                threshold(surface(h, params.camera.origin.xyz), params.camera, c.initRandomSeed));
            let saved = loadShift(shiftAddr(j, k));
            float3 diff = abs(check.pathThroughput - saved.pathThroughput);
            shiftError =
                max(shiftError,
                    float3(max(diff.x, max(diff.y, diff.z)), abs(check.Jacobian - saved.Jacobian),
                           abs(check.reconnectionJacobian - saved.reconnectionJacobian)));
        }
        PathReservoir n = loadReservoir(reservoirAddr(j, false));
        wc += n.M / sum *
              (1 - balance(target(rev.pathThroughput) * rev.Jacobian * (sum - c.M),
                           target(c.integrand) * c.M));
        float w =
            n.M / sum *
            balance(target(n.integrand) * (sum - c.M), target(f.pathThroughput) * f.Jacobian * c.M);
        n.reconnectionJacobian = f.reconnectionJacobian;
        if (ordered) {
            n.integrand = f.pathThroughput;
            candidates[count] = n;
            jac[count] = f.Jacobian;
            mis[count++] = w;
        } else
            result.merge(f.pathThroughput, f.Jacobian, n, uniform(rng), w);
    }
    if (ordered) {
        candidates[count] = c;
        jac[count] = 1;
        mis[count++] = wc;
        result = orderedResample(candidates, jac, mis, count, pixel);
    } else
        result.merge(c.integrand, 1, c, uniform(rng), wc);
    result.finalizeReservoirWeight();
    if ((params.mode.x == MCMC_REPLAY || params.mode.x == MCMC_PARTIAL) && result.weight > 0)
        copyReplay(result, pssAddress(i, 2), 0, false);
    saveReservoir(reservoirAddr(i, true), result);
    HitInfo h = primary(i, false);
    if ((params.mode.z >> 2) != 0 && !(params.tuning.w & 5))
        return;
    float3 rgb = result.integrand * result.weight;
    if (conditionalMode()) {
        HitInfo first = {arena.Load4(392 * params.layoutInfo.x + hitAddr(i, false))};
        rgb = conditionalEstimate(first, rgb, rng);
    } else if (h.data.x)
        rgb += surface(h, params.camera.origin.xyz).emission;
    if (params.tuning.w & 4)
        rgb = shiftError;
    if (params.tuning.w & 1) {
        uint broken = 0;
        for (uint k = 0; k < 3; k++)
            if (info.x & (1u << k)) {
                uint j = selectedNeighbor(pixel, i, k);
                if (asint(arena.Load(neighborListAddr(j) + 4 * k)) != int(i) ||
                    !(arena.Load(maskAddr(j)) & (1u << k)))
                    broken++;
            }
        rgb = float3(countbits(info.x), broken, h.data.x != 0 ? 1 : 0);
    }
    writeFilm(pixel, rgb);
#elif PASS == 8
    if (params.mode.x == PATH_GUIDING)
        fitGuide(pixel);
    else if (!(params.tuning.w & 5))
        finalGather(pixel, i, rng);
#elif PASS == 9
    sortTile(pixel);
#endif
}
