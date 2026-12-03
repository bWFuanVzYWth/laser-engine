// 从 Conditional 首命中条件估计分叉。多个后缀共用确定的主命中，在线性空间求均值。
// Kajiya, The Rendering Equation (1986), 路径分裂；Veach & Guibas (1995), power heuristic。
// https://graphics.stanford.edu/papers/combine/
// Owen, Scrambled Net Variance for Integrals of Smooth Functions (1997)；采样复用项目的
// CyclesPure。 每个像素按 frame * paths + lane 编号，把分层维度分别分给灯面、BSDF 与轮盘。
// 直接累积每个深度的条件贡献，可消去从同一路径各顶点中再抽一个候选的方差。
import pt;
import brdf;
import sampling;
#include "reservoir.slangh"
#include "scene.slangh"

float3 estimate(Surface s, uint maxDepth, sampling::CyclesPure sequence) {
    float3 beta = 1, sum = 0;
    float bsdfLightWeight = 1;
    for (uint depth = 0; depth <= maxDepth; depth++) {
        sum += beta * s.emission * bsdfLightWeight;
        if (!any(s.color > 0))
            break;
        bool more = depth < maxDepth;
        Surface light = surface(lightHit(sequence.sample_2d(3 * depth)), s.point.position);
        float3 delta = light.point.position - s.point.position;
        float dist2 = dot(delta, delta);
        if (dist2 > 0 && any(light.emission > 0)) {
            float3 wi = delta * rsqrt(dist2);
            float ratio = invPi * max(0., dot(s.n, wi)) * max(0., dot(light.point.normal, -wi)) *
                          lightArea() / dist2;
            if (ratio > 0 && visible(s, light)) {
                float weighted = more ? ratio / (1 + ratio * ratio) : ratio;
                sum += beta * s.color * light.emission * weighted;
            }
        }
        if (!more)
            break;
        beta *= s.color;
        // 推迟轮盘，使最主要的间接光路径保持连续；概率补偿保留剩余深度的期望。
        if (depth >= 3) {
            float keep = clamp(max(beta.x, max(beta.y, beta.z)), 0.05, 0.95);
            if (sequence.sample_1d(3 * depth + 2) >= keep)
                break;
            beta /= keep;
        }
        float3 dir = brdf::lambertian_sample(s.n, sequence.sample_2d(3 * depth + 1));
        HitInfo h = trace(pt::offset_origin(s.point, dir), dir, 1e20);
        if (!h.data.x)
            break;
        Surface next = surface(h, s.point.position);
        float g = geometryTerm(next, s.point.position);
        float ratio = invPi * max(0., dot(s.n, dir)) * g * lightArea();
        bsdfLightWeight = ratio * ratio / (1 + ratio * ratio);
        s = next;
    }
    return sum;
}
[shader("raygeneration")] void raygen_main() {
    uint2 p = DispatchRaysIndex().xy;
    HitInfo h = trace(params.camera.origin.xyz, directionAt(p), 1e20);
    float3 value = 0;
    if (h.data.x) {
        Surface s = surface(h, params.camera.origin.xyz);
        uint count = params.mode.w;
        for (uint j = 0; j < count; j++) {
            sampling::CyclesPure sequence =
                sampling::CyclesPure(p, params.frame.x * count + j, params.frame.w, 256);
            value += estimate(s, params.frame.z + 1, sequence);
        }
        value /= count;
    }
    uint n = params.layoutInfo.w;
    if (n)
        value = lerp(film[p].xyz, value, rcp(float(n) + 1));
    film[p] = float4(value, 1);
}
