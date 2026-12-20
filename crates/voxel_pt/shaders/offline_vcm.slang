// 静态回放使用生产 PT 的材质解码、纹素发光分布和环境频谱。
#define raygen_main unused_pt_raygen
#include "path_trace.slang"
#undef raygen_main
import vcm;
import contract_sample;
import contract_flags;
import math;

// 低位由宿主 VcmParams 配置。高位与 VcmTerm 的编号一致。
enum VcmTerm : uint {
    Environment = 1,
    Emitter,
    Lamp,
    Sun,
    Connection,
    SunMerge,
    LampMerge,
    Chain,
    SunFirst,
    SunCaustic,
    SunIndirect
};
// 只特化波长宽度与输出选择。介质色散和日盘镜面链仍读逐帧参数。
static const uint SINGLE_WAVE = 1u << 3u;
func vcm_camera_mode() -> uint {
#ifdef PHOTON_MONO
    return SINGLE_WAVE;
#else
    return params.vcm_diagnostics;
#endif
}

func vcm_output(VcmTerm term) -> bool {
    let selected = vcm_camera_mode() >> 8u;
    return selected == 0u || selected == uint(term);
}

#include "offline_photon.inc.slang"
static const uint VCM_COUNTS = 1u;
static const uint VCM_CAUSTICS = 2u;
static const uint CAUSTIC_SLOT = 1u << 9u;
static const uint SOLAR_GLASS_SLOT = 1u << 10u;

func vcm_square(float x) -> float {
    return x * x;
}

func vcm_full_eta(float radius, uint count) -> float {
    return math::PI * radius * radius * float(count);
}

func vcm_area(float3 normal, float3 incoming, float full_eta) -> float {
    return full_eta * clamp(abs(dot(normal, incoming)), 0.5, 1.);
}

func vcm_reflective_eta2(ShadingPoint p, float3 incoming, float full_eta) -> float {
    let n = p.endpoint.normal;
    return dot(n, p.view) * dot(n, incoming) > 0. ? vcm_square(vcm_area(n, incoming, full_eta))
                                                  : 0.;
}

func vcm_material(uint slot) -> uint {
    return vcm::vcm_address(params.iteration.cache.z) + vcm::VCM_CONNECTION_BYTES * slot;
}

// 相机、光子和探测路径逐点抽取同一混合材质。单独使用高位采样域，
// 在连接、合并和方向采样之前决定，后续 PDF 都以选中的材质为条件。
void photon_pigment(inout MaterialHit hit, float3 view, offline_pt::PathSampler rng, uint depth) {
    let a = hit.pigment_alpha();
    if (a > 0. && rng.sample_1d(0u, depth | 0x10000000u) < a * a)
        select_pigment(hit, view);
}

#if PHOTON_LAYERED || PHOTON_RESOLVE
// 每层存一份标量辐亮度，合并计数诊断才需要两个分量。四层写入互不重叠。
func lane_address(uint lane) -> uint {
    let size = DispatchRaysDimensions().xy;
    let pixel = DispatchRaysIndex().xy;
    let stride = (vcm_camera_mode() & VCM_COUNTS) != 0u ? 8u : 4u;
    return probe_base() + 16u * params.probe_count +
           stride * ((lane * size.y + pixel.y) * size.x + pixel.x);
}
#endif

#if PHOTON_RESOLVE
[shader("raygeneration")] func raygen_main() {
    float3 sum = 0.;
    let width = photon_width();
    [loop] for (uint lane = 0u; lane < width; ++lane) {
        let address = lane_address(lane);
        if ((vcm_camera_mode() & VCM_COUNTS) != 0u) {
            let accepted = asfloat(photons.Load2(address));
            sum += float3(accepted, float(any(accepted > 0.)));
        } else {
            let value = asfloat(photons.Load(address));
            let wave = photon_wave(photon_band(lane).u);
            sum += spectral::sampled_to_linear_bt709(SpectralPacket(value), wave.nm, wave.key.u);
        }
    }
    let pixel = DispatchRaysIndex().xy;
    let target = uint2(pixel.x, DispatchRaysDimensions().y - 1u - pixel.y);
    offline_pt::accumulate(film, target, params.iteration.frame.xz, sum / float(width));
}
#elif PHOTON_PROBE
// 独立于相机成像和发射序列。在真实材质上随机游走，穿过镜面链后仍可留下探测点。
[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let index = pixel.y * DispatchRaysDimensions().x + pixel.x;
    if (index >= params.probe_count)
        return;
    let frame = params.iteration.frame;
    let rng = offline_pt::PathSampler::light_path(index, frame.xz, frame.w ^ 0x574fe31bu);
    let ndc = rng.sample_2d(0u, 0u) * 2. - 1.;
    let camera = params.camera;
    var ray =
        RayDesc(camera.origin.xyz, 0.0001,
                normalize(camera.forward.xyz + ndc.x * camera.right.xyz - ndc.y * camera.up.xyz),
                lighting::FAR_DISTANCE);
    // 探测只决定提议密度，四个分层共用全谱探测。
    let wave = photon_wave(offline_pt::PathSampler::shared_wavelength(frame.xz, frame.w));
    var medium = photon_medium(camera.origin.w > 0. ? dielectric::water() : dielectric::AIR, wave);
    let roulette_scale = rcp(medium.ior * medium.ior);
    float beta = 1., unused = 0.;
    var probe = vcm::Probe();
    [loop] for (uint depth = 1u; depth <= frame.y && beta > 0.; ++depth) {
        var hit = photon_trace(ray, wave, medium, 0., beta, unused, false);
        if (hit.status == PathStatus.Miss || !(beta > 0.))
            break;
        let view = -ray.Direction;
        photon_pigment(hit, view, rng, depth);
        PreparedSurface prepared = {};
        if (hit.status == PathStatus.Scatter)
            prepared = prepare_surface(hit, view, wave.nm);
        if (photon_connectible(hit, prepared))
            probe.consider(camera.origin.xyz, hit.endpoint.position, rng.sample_1d(3u, depth));
        let step = photon_scatter<openpbr::TransportMode.Radiance>(
            hit, view, prepared, wave, rng, depth, beta, roulette_scale, medium);
        beta = step.beta;
        ray = photon_spawn(hit.endpoint, step.direction);
    }
    photons.Store4(probe_base() + index * 16u, asuint(probe.target));
}
#elif PHOTON_EMIT
func vcm_store(uint slot, uint info, MaterialHit hit, float3 view, float beta, vcm::Prefix prefix,
               float padding, float shift) {
    let p = hit.endpoint;
    let address = vcm::vcm_address(slot);
    photons.Store4(address, asuint(float4(p.position, beta)));
    photons.Store4(address + 16u, asuint(float4(p.normal, p.offset)));
    photons.Store4(address + 32u, uint4(asuint(view), info));
    // 后续连接和合并只使用 connections + merges。光侧核面积只在连接成功时重算。
    photons.Store4(address + 48u, asuint(float4(prefix.adjacent, prefix.connection_ratio(),
                                                hit.metalness, hit.thin)));
    photons.Store4(vcm_material(slot), asuint(float4(hit.normal_or_extinction, hit.ior)));
    let payload = photon_material_base() + 16u * slot;
    photons.Store4(payload, asuint(float4(hit.color, hit.roughness)));
    let bounds = params.iteration.cache.w + vcm::VCM_BOUNDS_BYTES * slot;
    // 四层只在加速结构中平移。单调平移同时作用于原始区间和查询点，
    // 向外再扩一位，避免压扁的区间落在盒面。精确筛选使用原位置和槽号。
    precise float3 lo = p.position - padding;
    precise float3 hi = p.position + padding;
    precise float low = lo.y + shift;
    precise float high = hi.y + shift;
    lo.y = low == 0. ? -asfloat(0x00800000u) : asfloat(asuint(low) + (low < 0. ? 1u : 0xffffffffu));
    hi.y =
        high == 0. ? asfloat(0x00800000u) : asfloat(asuint(high) + (high < 0. ? 0xffffffffu : 1u));
    photons.Store3(bounds, asuint(lo));
    photons.Store3(bounds + 12u, asuint(hi));
}

func vcm_light_path(uint index, PhotonBand band, vcm::RadiusField merge_radius) {
    let path = index - band.first;
    let wave = photon_wave(band.u);
    var slots = vcm::LightSlots(4u, index);
    let frame = params.iteration.frame.xz;
    let seed = params.iteration.frame.w;
    let rng = offline_pt::PathSampler::light_path(path, frame, seed ^ 0xe825a4d7u);
    let launch = photon_launch(path, frame, seed, rng, wave, emission_guide(path, band.count));
    let emit_sun = launch.sun;
    let lamp = launch.lamp;
    let trace_pdf = launch.trace_pdf;
    let first_pdf = launch.first_pdf;
    var ray = launch.ray;
    var beta = launch.beta;
    if (beta > 0.) {
        var medium = launch_medium(lamp, ray.Direction, wave);
        let roulette_scale = (medium.ior * medium.ior) / beta;
        float unused = 0.;
        var hit = photon_trace(ray, wave, medium, 0., beta, unused, false);
        let edge = hit.endpoint.position - lamp.point.position;
        let forward =
            first_pdf * (emit_sun ? abs(dot(hit.endpoint.normal, ray.Direction))
                                  : pt::surface_density_jacobian(edge, hit.endpoint.normal));
        if (hit.status != PathStatus.Miss && forward > 0.) {
            let backward = emit_sun ? 1. : pt::surface_density_jacobian(-edge, lamp.point.normal);
            let connect_pdf =
                emit_sun ? lighting::sun_pdf()
                         : light_tree::light_pmf(hit.endpoint.position, lamp.instance, lamp.quad) *
                               lamp.conditional_area_pdf;
            var prefix = vcm::Prefix.from_emitter(forward, backward, trace_pdf, connect_pdf);
            let limit = params.iteration.frame.y;
            bool delta_chain = true;
            bool solar_glass = emit_sun;
            [loop] for (uint depth = 1u; depth <= limit && beta > 0.; ++depth) {
                let view = -ray.Direction;
                photon_pigment(hit, view, rng, depth);
                PreparedSurface prepared = {};
                float eta2 = 0.;
                if (hit.status == PathStatus.Scatter)
                    prepared = prepare_surface(hit, view, wave.nm);
                if (photon_connectible(hit, prepared)) {
                    let radius = merge_radius.at(hit.endpoint.position);
                    let full_eta = vcm_full_eta(radius, band.count);
                    eta2 = vcm_square(vcm_area(hit.endpoint.normal, view, full_eta));
                    // 光源之后至少一次离散散射，且到合并点之前没有连续散射。
                    let info = (depth - 1u) | (uint(emit_sun) << 8u) |
                               (delta_chain && depth > 1u ? CAUSTIC_SLOT : 0u) |
                               (solar_glass && depth > 1u ? SOLAR_GLASS_SLOT : 0u);
                    let slot = slots.reserve(beta, rng.sample_1d(3u, depth), info);
                    if (slot != 0xffffffffu)
                        vcm_store(slot, info, hit, view, beta, prefix,
                                  merge_radius.bounds_padding(radius), band.shift);
                }
                if (depth == limit)
                    break;
                let step = photon_scatter<openpbr::TransportMode.Importance>(
                    hit, view, prepared, wave, rng, depth, beta, roulette_scale, medium);
                delta_chain = delta_chain && step.delta;
                solar_glass = solar_glass && hit.status == PathStatus.Dielectric;
                beta = step.beta;
                if (!(beta > 0.))
                    break;
                ray = photon_spawn(hit.endpoint, step.direction);
                let next = photon_trace(ray, wave, medium, 0., beta, unused, false);
                if (next.status == PathStatus.Miss)
                    break;
                let merge_eta2 = eta2 > 0. && dot(hit.endpoint.normal, view) *
                                                      dot(hit.endpoint.normal, step.direction) >
                                                  0.
                                     ? eta2
                                     : 0.;
                // 光侧在到达后已持有两端数据，直接按几何端点推进。
                let segment = next.endpoint.position - hit.endpoint.position;
                prefix = prefix.advance(step.pdf, step.reverse,
                                        abs(dot(hit.endpoint.normal, step.direction)),
                                        abs(dot(next.endpoint.normal, step.direction)),
                                        dot(segment, segment), step.delta, merge_eta2);
                hit = next;
            }
        }
    }
    slots.finish(photons, params.iteration);
}

[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let size = DispatchRaysDimensions().xy;

    let merge_radius = vcm::RadiusField(params.iteration);
    let light_paths = params.iteration.cache.x;
    let path = pixel.y * size.x + pixel.x;
    if (path < light_paths)
        vcm_light_path(path, launch_band(path), merge_radius);
}
#else

func vcm_attenuation(PhotonMedium medium, float r2) -> float {
    return exp(-medium.extinction * sqrt(r2));
}

func vcm_shadow(pt::SurfacePoint from, pt::TriangleEndpoint to, float weight) -> SpectralShadow {
    let ray = pt::connection_ray(from, to);
    if (!ray.hasValue)
        return {};
    let r = ray.value;
    return SpectralShadow(r.origin, r.direction, SpectralPacket(weight), r.t_max);
}

struct LampDirection {
    float3 direction;
    float r2, cosine, emission_pdf;
};

func lamp_direction(float3 position, PhotonLamp lamp, EmissionGuide guide) -> LampDirection {
    if (!(lamp.density > 0.))
        return {};
    let edge = lamp.point.position - position;
    let r2 = dot(edge, edge);
    if (!(r2 > 0.))
        return {};
    let direction = edge * rsqrt(r2);
    let cosine = dot(lamp.point.normal, -direction);
    let base_pdf = photon_emission_pdf(cosine, lamp.sided);
    if (!(base_pdf > 0.))
        return {};
    return {direction, r2, cosine,
            vcm::EmissionCone(lamp.point.position, guide.target).pdf(-direction, base_pdf)};
}

func vcm_direct(ShadingPoint eye, vcm::Prefix prefix, PhotonLamp lamp, PhotonMedium medium,
                float full_eta, float sun_fraction, EmissionGuide guide, LampDirection sample,
                PhotonBsdf f) -> SpectralShadow {
    if (!(f.response > 0.))
        return {};
    let p = eye.endpoint;
    let direction = sample.direction;
    let r2 = sample.r2;
    let cosine = sample.cosine;
    let emission_pdf = sample.emission_pdf;
    let geometry = abs(cosine) / r2;
    let eta2 = vcm_reflective_eta2(eye, direction, full_eta);
    let trace_pdf = (1. - sun_fraction) *
                    light_tree::light_pmf(guide.target.xyz, lamp.emitter.instance,
                                          lamp.emitter.primitive >> 1u) *
                    lamp.conditional_area_pdf;
    let competitors =
        vcm_square(geometry * f.pdf / lamp.density) +
        vcm_square(trace_pdf / lamp.density * emission_pdf * abs(dot(p.normal, direction)) / r2) *
            prefix.connection_sum(eta2, f.reverse);
    let weight =
        vcm_attenuation(medium, r2) * f.response * geometry / (lamp.density * (1. + competitors));
    return vcm_shadow(p, lamp.point, weight);
}

func vcm_sun(ShadingPoint eye, float3 direction, PhotonBsdf f, vcm::Prefix prefix, float full_eta,
             float sun_fraction, EmissionGuide guide) -> SpectralShadow {
    if (!(f.response > 0.))
        return {};
    let ray = photon_spawn(eye.endpoint, direction);
    let pdf = lighting::sun_pdf();
    let first_area = photon_sun_first_pdf(eye.endpoint, direction, guide);
    let eta2 = vcm_reflective_eta2(eye, direction, full_eta);
    let competitors = vcm_square(f.pdf / pdf) + vcm_square(sun_fraction * first_area) *
                                                    prefix.connection_sum(eta2, f.reverse);
    let weight = f.response / (pdf * (1. + competitors));
    return SpectralShadow(ray.Origin, ray.Direction, SpectralPacket(weight), ray.TMax);
}

struct ConnectionSample {
    float4 flux;
    float3 incoming;
    float3 direction;
    float r2;
};

func sample_connection(float3 from, uint slot, uint remaining) -> ConnectionSample {
    let address = vcm::vcm_address(slot);
    let info = photons.Load4(address + 32u);
    if ((info.w & 255u) >= remaining)
        return {};
    let flux = asfloat(photons.Load4(address));
    let edge = flux.xyz - from;
    let r2 = dot(edge, edge);
    if (!(r2 > 0.))
        return {};
    return {flux, asfloat(info.xyz), edge * rsqrt(r2), r2};
}

func vcm_connect(ShadingPoint eye, vcm::Prefix prefix, uint slot, ConnectionSample candidate,
                 PhotonBsdf f_eye, PhotonWave wave, PhotonMedium medium, float full_eta, uint count)
    -> SpectralShadow {
    if (!(f_eye.response > 0.))
        return {};
    let address = vcm::vcm_address(slot);
    // 眼侧通过后才读 MIS 项、几何平面及两组材质，共 64 B。
    let n = asfloat(photons.Load4(address + 16u));
    let flux = candidate.flux;
    let direction = candidate.direction;
    let r2 = candidate.r2;
    let edge = flux.xyz - eye.endpoint.position;
    let target = pt::TriangleEndpoint(flux.xyz, n.xyz, n.w, float3(0.));
    let address_material = photon_material_base() + 16u * slot;
    let normal_ior = asfloat(photons.Load4(vcm_material(slot)));
    let rgb_roughness = asfloat(photons.Load4(address_material));
    let terms = asfloat(photons.Load4(address + 48u));
    MaterialHit hit = {};
    hit.endpoint = pt::SurfacePoint(flux.xyz, n.xyz, n.w);
    hit.normal_or_extinction = normal_ior.xyz;
    hit.ior = normal_ior.w;
    hit.color = rgb_roughness.xyz;
    hit.roughness = rgb_roughness.w;
    hit.metalness = terms.z;
    hit.thin = terms.w;
    let surface = prepare_surface(hit, candidate.incoming, wave.nm);
    let f_light = photon_evaluate(surface, -direction, PhotonEvaluation.Light);
    if (!(f_light.response > 0.))
        return {};
    let light_prefix = vcm::Prefix(terms.x, terms.y, 0.);
    let from_eye = f_eye.pdf * pt::surface_density_jacobian(edge, n.xyz);
    let from_light = f_light.pdf * pt::surface_density_jacobian(-edge, eye.endpoint.normal);
    let eta2 = vcm_reflective_eta2(eye, direction, full_eta);
    let light_radius = vcm::RadiusField(params.iteration).at(flux.xyz);
    let light_eta2 =
        dot(n.xyz, surface.point.view) * dot(n.xyz, -direction) > 0.
            ? vcm_square(vcm_area(n.xyz, surface.point.view, vcm_full_eta(light_radius, count)))
            : 0.;
    let competitors =
        vcm_square(from_eye) * light_prefix.connection_sum(light_eta2, f_light.reverse) +
        vcm_square(from_light) * prefix.connection_sum(eta2, f_eye.reverse);
    let weight = vcm_attenuation(medium, r2) * flux.w * f_eye.response * f_light.response /
                 (r2 * (1. + competitors));
    return vcm_shadow(eye.endpoint, target, weight);
}

func vcm_gather(PreparedSurface eye, vcm::Prefix prefix, uint remaining, float radius,
                float full_eta, PhotonBand band, float chain_ior, inout float2 accepted) -> float {
    let p = eye.point;
    let n = dot(p.endpoint.normal, p.view) > 0. ? p.endpoint.normal : -p.endpoint.normal;
    let radius2 = radius * radius;
    precise float3 origin = p.endpoint.position + float3(0., band.shift, 0.);
    let ray = RayDesc(origin, 0., float3(1., 0., 0.), max(radius * 1e-6, 1e-16));
    RayQuery<RAY_FLAG_FORCE_NON_OPAQUE> query;
    query.TraceRayInline(photon_bounds, 0u, 0xffu, ray);
    float sum = 0.;
    [loop] while (query.Proceed()) {
        let slot = query.CandidatePrimitiveIndex();
        if ((slot >> 2u) - band.first >= band.count)
            continue;
        let address = vcm::vcm_address(slot);
        let flux = asfloat(photons.Load4(address));
        let edge = flux.xyz - p.endpoint.position;
        let r2 = dot(edge, edge);
        let height = dot(n, edge);
        if (r2 >= radius2 || height * height > 0.01 * radius2)
            continue;
        let info = photons.Load4(address + 32u);
        if ((vcm_camera_mode() & VCM_CAUSTICS) != 0u && (info.w & CAUSTIC_SLOT) == 0u)
            continue;
        let incoming = asfloat(info.xyz);
        let cosine = dot(n, incoming);
        if ((info.w & 255u) >= remaining || !(cosine > 0.))
            continue;
        let ellipse = vcm::MergeEllipse(n, incoming, cosine);
        if (ellipse.squared_radius(edge, r2, height) >= radius2)
            continue;
        let plane = asfloat(photons.Load4(address + 16u));
        let photon_normal = dot(plane.xyz, incoming) > 0. ? plane.xyz : -plane.xyz;
        if (dot(n, photon_normal) <= 0.9)
            continue;
        // 相邻面沿连线折起时，两端法向投影异号或为零。平行错层同号，
        // 只留两次交点重建的法向误差，不能让合并半径代替面间容差。
        let other = dot(photon_normal, edge);
        let tolerance = p.endpoint.offset + plane.w;
        if (min(height, other) > tolerance || max(height, other) < -tolerance)
            continue;
        // 只有两端都没有其他连续顶点时，辅助链才独占整条路径。
        // 在原始世界方向上做与相机端相同的支持域测试，不依赖本次链是否成功。
        if (chain_ior > 0. && (info.w & SOLAR_GLASS_SLOT) != 0u) {
            pt::AxisSpecularChain disk = {params.sun, params.air.disk};
            if (disk.covers(incoming, chain_ior))
                continue;
        }
        let f = photon_evaluate(eye, incoming, PhotonEvaluation.Eye);
        if (!(f.response > 0.))
            continue;
        accepted += (info.w & 256u) != 0u ? float2(1., 0.) : float2(0., 1.);
        let eta = full_eta * ellipse.minor_ratio;
        let terms = asfloat(photons.Load2(address + 48u));
        let light_prefix = vcm::Prefix(terms.x, terms.y, 0.);
        let denominator =
            eta * eta + light_prefix.merging_sum(f.pdf) + prefix.merging_sum(f.reverse);
        let solar = (info.w & 256u) != 0u;
        let sun_term = (info.w & 255u) == 0u           ? VcmTerm.SunFirst
                       : (info.w & CAUSTIC_SLOT) != 0u ? VcmTerm.SunCaustic
                                                       : VcmTerm.SunIndirect;
        if (vcm_output(solar ? VcmTerm.SunMerge : VcmTerm.LampMerge) ||
            (solar && vcm_output(sun_term)))
            sum += flux.w * (f.response / abs(dot(p.normal, incoming))) * (eta / denominator);
    }
    return sum;
}

// 相机至此只有离散事件。日盘和此点之间也只允许非空的光滑介质链。
// 唯一连续顶点就是当前点，没有更早的可连接或可合并顶点。
struct SolarChain {
    float3 direction;
    float throughput;
};

// 太阳投影已含出射余弦。镜面末跳没有本地直接采光或合并，仍须计入此前的竞争策略。
func continuation_sun_weight(pt::SurfacePoint point, PhotonScatter step, vcm::Prefix prefix,
                             float eta2, float sun_fraction, EmissionGuide guide) -> float {
    if (step.delta && !(prefix.connection_ratio() > 0. && step.reverse > 0.))
        return 1.;
    let area = photon_sun_first_pdf(point, step.direction, guide);
    if (step.delta) {
        let ratio = sun_fraction * lighting::sun_pdf() * area * (step.reverse / step.pdf);
        return rcp(1. + vcm_square(ratio) * prefix.connection_ratio());
    }
    let ratio = lighting::sun_pdf() / step.pdf;
    return rcp(1. + vcm_square(ratio) +
               vcm_square(sun_fraction * ratio * area) * prefix.connection_sum(eta2, step.reverse));
}

// 对这类路径，原相机命中与该点 VM 的权重之和为一。两者在支持域内
// 同时退出，新样本直接估计整项。多次连续散射仍由完整 VCM 估计。
func vcm_chain(SolarChain chain, pt::SurfacePoint start, PhotonMedium incident, PhotonWave wave,
               sampling::Sobol rng, uint depth) -> float {
    var ray = photon_spawn(start, chain.direction);
    var medium = incident;
    var beta = chain.throughput;
    [loop] for (uint d = depth + 1u; d <= params.iteration.frame.y + 1u; ++d) {
        let hit = chain_intersection(ray);
        if (hit.status == PathStatus.Miss)
            return d > depth + 1u && photon_in_sun(ray.Direction)
                       ? beta * exp(-medium.extinction * hit.distance) * photon_solar_radiance(wave)
                       : 0.;
        if (hit.status != PathStatus.Dielectric || d > params.iteration.frame.y)
            break;
        let a = hit.pigment_alpha();
        beta *= exp(-medium.extinction * hit.distance) * (1. - a * a);
        let u = rng.sample_1d(chain_domain(depth - 1u) | ((d - 1u) << 3u) | BSDF_COMPONENT);
        let step = photon_dielectric<openpbr::TransportMode.Radiance>(hit, -ray.Direction, wave, u,
                                                                      beta, medium);
        if (!(step.beta > 0.) || !isfinite(step.beta))
            break;
        beta = step.beta;
        ray = photon_spawn(hit.endpoint, step.direction);
    }
    return 0.;
}

// 在首个阴影查询前结束候选几何、材质和 BSDF 的寿命。只留下待追踪射线和权重。
struct VcmPending {
    SpectralShadow lamp, sun, connection;
    lighting::EmitterPoint emitter;
    SolarChain chain;
};

// 首槽索引和有效数共同占一字。四槽路径的有效数为 0..4，64 B 顶点的 u32
// 字节地址保证索引最多占 26 位。空槽哨兵在读取时消解。
struct LightPair {
    uint packed;

    static func load(uint first) -> LightPair {
        let info = photons.Load(vcm::vcm_address(first) + 44u);
        return {(first << 3u) | (info == 0xffffffffu ? 0u : info >> 16u)};
    }
    func count() -> uint {
        return packed & 7u;
    }
    func first_slot() -> uint {
        return packed >> 3u;
    }
};

// 求值和可见性按相同的位序消费。链走自己的介质追踪。
enum EyeSample : uint {
    Lamp,
    Sun,
    Connection,
    Chain
};

func prepare_connections(PreparedSurface prepared, vcm::Prefix prefix, PhotonWave wave,
                         PhotonMedium medium, EmissionGuide guide, float full_eta,
                         float sun_fraction, uint count, LightPair pairing,
                         offline_pt::PathSampler lamps, sampling::Sobol solar,
                         offline_pt::PathSampler connections, uint depth, uint remaining,
                         pt::LightDirection specular) -> VcmPending {
    VcmPending pending = {};
    let light_count = pairing.count();
    let lamp = photon_sample_lamp(prepared.point.endpoint.position, lamps, depth, wave);
    let local = lamp_direction(prepared.point.endpoint.position, lamp, guide);
    // 只构造一次日盘方向，支持域、BSDF、投影密度和阴影射线使用同一个值。
    let sun = lighting::sun_direction(params.sun, solar, depth << 3u);
    uint mask = uint(local.emission_pdf > 0.);
    if (sun_fraction > 0. && medium.extinction <= 0. && photon_in_sun(sun))
        mask |= 1u << uint(EyeSample.Sun);
    uint slot = 0u;
    ConnectionSample candidate = {};
    if (light_count > 0u && remaining > 1u) {
        slot = pairing.first_slot() + connections.sample_index(1u, depth, light_count);
        candidate = sample_connection(prepared.point.endpoint.position, slot, remaining - 1u);
        if (candidate.r2 > 0.)
            mask |= 1u << uint(EyeSample.Connection);
    }
    if (specular.pdf > 0.)
        mask |= 1u << uint(EyeSample.Chain);
    // 每次消耗一个有效方向。独立 VC 光侧和 VM 候选留在各自的生命周期内。
    PhotonBsdf local_f = {}, sun_f = {}, connection_f = {};
    [loop] while (mask != 0u) {
        let i = EyeSample(firstbitlow(mask));
        mask &= mask - 1u;
        let direction = i == EyeSample.Lamp    ? local.direction
                        : i == EyeSample.Sun   ? sun
                        : i == EyeSample.Chain ? specular.direction
                                               : candidate.direction;
        let f =
            photon_evaluate(prepared, direction,
                            i == EyeSample.Chain ? PhotonEvaluation.Chain : PhotonEvaluation.Eye);
        if (i == EyeSample.Lamp)
            local_f = f;
        else if (i == EyeSample.Sun)
            sun_f = f;
        else if (i == EyeSample.Connection)
            connection_f = f;
        else
            pending.chain = SolarChain(specular.direction, f.response / specular.pdf);
    }
    pending.lamp = vcm_direct(prepared.point, prefix, lamp, medium, full_eta, sun_fraction, guide,
                              local, local_f);
    pending.sun = vcm_sun(prepared.point, sun, sun_f, prefix, full_eta, sun_fraction, guide);
    pending.connection = vcm_connect(prepared.point, prefix, slot, candidate, connection_f, wave,
                                     medium, full_eta, count);

    pending.emitter = lamp.emitter;
    return pending;
}

// 三种可见性共用一处 TraceRay。保持灯、日盘、合并、连接的累加次序。
void resolve_connections(VcmPending pending, WavelengthSample key, uint light_count, float gathered,
                         float beta, inout float radiance) {
    uint mask = uint(vcm_output(VcmTerm.Lamp) && any(pending.lamp.contribution > 0.)) |
                (uint(vcm_output(VcmTerm.Sun) && any(pending.sun.contribution > 0.))
                 << uint(EyeSample.Sun)) |
                (uint(vcm_output(VcmTerm.Connection) && any(pending.connection.contribution > 0.))
                 << uint(EyeSample.Connection));
    float vc = 0.;
    [loop] while (mask != 0u) {
        let i = EyeSample(firstbitlow(mask));
        mask &= mask - 1u;
        let shadow = i == EyeSample.Lamp  ? pending.lamp
                     : i == EyeSample.Sun ? pending.sun
                                          : pending.connection;
        let kind = i == EyeSample.Lamp  ? PathStatus.EmitterShadow
                   : i == EyeSample.Sun ? PathStatus.SolarShadow
                                        : PathStatus.Shadow;
        let c = packet_lane(query_light(shadow, key, kind, pending.emitter), 0);
        if (i == EyeSample.Connection)
            vc = c;
        else
            radiance += beta * c;
    }
    radiance += beta * gathered;
    radiance += beta * float(light_count) * vc;
}

// 命中同一个灯面只展开一份灯树遍历，两个接收点的条件概率分别求值。
func emitter_competitors(MaterialHit hit, float3 view, float3 previous, vcm::Prefix prefix,
                         EmissionGuide guide, float sun_fraction) -> float {
    float competitors = 0.;
    uint mask = hit.area > 0.
                    ? uint(prefix.adjacent > 0.) | (uint(prefix.connection_ratio() > 0.) << 1u)
                    : 0u;
    [loop] while (mask != 0u) {
        let from_eye = (mask & 1u) != 0u;
        mask &= mask - 1u;
        let receiver = from_eye ? previous : guide.target.xyz;
        let pmf = light_tree::light_pmf(receiver, hit.instance, hit.quad);
        if (from_eye) {
            competitors += vcm_square(pmf / hit.area) * prefix.adjacent;
        } else {
            let p = (1. - sun_fraction) * pmf / hit.area;
            let directional = vcm::EmissionCone(hit.endpoint.position, guide.target)
                                  .pdf(view, photon_emission_pdf(dot(hit.endpoint.normal, view),
                                                                 hit.emission_mis == 2u));
            competitors += vcm_square(p * directional) * prefix.connection_ratio();
        }
    }
    return competitors;
}

// 在出射端结束几何法线的寿命。到达端仍用真实端点计算面积密度，不使用带偏移的射线原点。
struct VcmDeparture {
    float3 position;
    float cosine, pdf, reverse, eta2;
    bool delta;

    func arrive(vcm::Prefix prefix, pt::SurfacePoint to, float3 direction) -> vcm::Prefix {
        let edge = to.position - position;
        return prefix.advance(pdf, reverse, cosine, abs(dot(to.normal, direction)), dot(edge, edge),
                              delta, eta2);
    }
};

func vcm_depart(pt::SurfacePoint from, PhotonScatter step, float eta2) -> VcmDeparture {
    return {from.position, abs(dot(from.normal, step.direction)), step.pdf, step.reverse, eta2,
            step.delta};
}

func vcm_camera(PhotonWave wave, PhotonBand band, vcm::RadiusField merge_radius,
                out float2 accepted) -> float {
    accepted = 0.;
    let pixel = DispatchRaysIndex().xy;
    let frame = params.iteration.frame.xz;
    let seed = params.iteration.frame.w;
    let rng = offline_pt::PathSampler(pixel, frame, seed, params.sample_group);
    let connections =
        offline_pt::PathSampler(pixel, frame, seed ^ 0xa511e9b3u, params.sample_group);
    let lamps = offline_pt::PathSampler(pixel, frame, seed ^ 0x9b6c1eb5u, params.sample_group);
    let solar = sampling::Sobol::for_pixel(pixel, frame, seed ^ 0x761b13a1u, params.sample_group);
    let jitter = params.sample_group == 0u ? rng.camera_sample().xy : rng.sample_2d(0u, 0u);
    var ray = camera_ray(params.camera, jitter);
    var medium =
        photon_medium(params.camera.origin.w > 0. ? dielectric::water() : dielectric::AIR, wave);
    let roulette_scale = rcp(medium.ior * medium.ior);
    let sun_fraction = photon_sun_fraction();
    let count = band.count;
    float beta = 1., radiance = 0.;
    let caustics = (vcm_camera_mode() & VCM_CAUSTICS) != 0u;
    LightPair pairing = {};
    EmissionGuide guide = {};
    VcmDeparture departure = {};
    float sun_weight = 1.;
    let chain_rng =
        sampling::Sobol::for_pixel(pixel, frame, seed ^ 0x3181ac57u, params.sample_group);
    const uint SPECULAR_CHAINS = 1u << 4u;
    let enable_chain = sun_fraction > 0. && (params.vcm_diagnostics & SPECULAR_CHAINS) != 0;
    pt::AxisSpecularChain disk = {params.sun, params.air.disk};
    pt::ChainCoverage coverage = {};
    bool delta_prefix = true;
    vcm::Prefix prefix = {};
    let limit = params.iteration.frame.y;
    [loop] for (uint depth = 1u; depth <= limit + 1u; ++depth) {
        var hit = photon_trace(ray, wave, medium, sun_weight, beta, radiance, !caustics);
        if (hit.status == PathStatus.Miss || !(beta > 0.))
            break;
        // 首条射线命中后才选光路、读取探测点和首槽，此后逐跳沿用同一配对。
        if (depth == 1u) {
            let path = connections.sample_index(0u, 0u, count);
            guide = emission_guide(path, count);
            let first_slot = (band.first + path) * params.iteration.cache.y;
            pairing = LightPair.load(first_slot);
        } else {
            prefix = departure.arrive(prefix, hit.endpoint, ray.Direction);
        }
        let previous = departure.position;
        let view = -ray.Direction;
        let light_count = pairing.count();
        if (vcm_output(VcmTerm.Emitter) && !caustics && hit.intensity > 0.) {
            let competitors = emitter_competitors(hit, view, previous, prefix, guide, sun_fraction);
            radiance += beta *
                        packet_lane(spectral::emission(hit.color * hit.intensity, wave.nm), 0) /
                        (1. + competitors);
        }
        if (depth > limit)
            break;
        photon_pigment(hit, view, rng, depth);
        PreparedSurface prepared = {};
        if (hit.status == PathStatus.Scatter)
            prepared = prepare_surface(hit, view, wave.nm);
        let connectible = photon_connectible(hit, prepared);
        let radius = connectible ? merge_radius.at(hit.endpoint.position) : 0.;
        let full_eta = vcm_full_eta(radius, band.count);
        let use_chain = enable_chain && delta_prefix && connectible && depth < limit;
        VcmPending pending = {};
        float gathered = 0.;
        if (connectible) {
            let remaining = limit + 1u - depth;
            gathered = vcm_gather(prepared, prefix, remaining, radius, full_eta, band,
                                  use_chain ? medium.ior : 0., accepted);
            if (!caustics) {
                pt::LightDirection specular = {};
                if (use_chain)
                    specular = sample_chain(disk, hit.endpoint, view, medium.ior, hit.thin <= 0.,
                                            chain_rng, depth - 1u);
                pending = prepare_connections(prepared, prefix, wave, medium, guide, full_eta,
                                              sun_fraction, count, pairing, lamps, solar,
                                              connections, depth, remaining, specular);
            }
        }
        // 主散射、镜面链覆盖和日盘权重都在首条阴影射线前确定。
        let incident = medium;
        let step = photon_scatter<openpbr::TransportMode.Radiance>(
            hit, view, prepared, wave, rng, depth, beta, roulette_scale, medium);
        let eta2 = connectible && !step.delta
                       ? vcm_reflective_eta2(prepared.point, step.direction, full_eta)
                       : 0.;
        if (enable_chain) {
            delta_prefix = delta_prefix && step.delta;
            if (hit.status == PathStatus.Dielectric)
                coverage.dielectric();
            else
                coverage.scatter(use_chain && !step.delta && step.pdf > 0. &&
                                 disk.covers(step.direction, incident.ior));
        }
        sun_weight = coverage.replaces_disk() ? 0. : 1.;
        if (step.beta > 0. && sun_weight > 0. && !caustics && sun_fraction > 0. &&
            (step.delta || connectible) && medium.extinction == 0. &&
            photon_in_sun(step.direction)) {
            sun_weight =
                continuation_sun_weight(hit.endpoint, step, prefix, eta2, sun_fraction, guide);
        }
        departure = vcm_depart(hit.endpoint, step, eta2);
        ray = photon_spawn(hit.endpoint, step.direction);
        resolve_connections(pending, wave.key, light_count, gathered, beta, radiance);
        if (vcm_output(VcmTerm.Chain) && pending.chain.throughput > 0.)
            radiance +=
                beta * vcm_chain(pending.chain, hit.endpoint, incident, wave, chain_rng, depth);
        beta = step.beta;
        if (!(beta > 0.))
            break;
    }
    return radiance;
}

#if PHOTON_LAYERED
[shader("raygeneration")] func raygen_main() {
    let lane = DispatchRaysIndex().z;
    if (lane >= photon_width())
        return;
    let band = photon_band(lane);
    float2 accepted;
    let value = vcm_camera(photon_wave(band.u), band, vcm::RadiusField(params.iteration), accepted);
    if ((vcm_camera_mode() & VCM_COUNTS) != 0u)
        photons.Store2(lane_address(lane), asuint(accepted));
    else
        photons.Store(lane_address(lane), asuint(value));
}
#else
[shader("raygeneration")] func raygen_main() {
    float3 sum = 0.;
    let width = photon_width();
    [loop] for (uint lane = 0u; lane < width; ++lane) {
        let band = photon_band(lane);
        let wave = photon_wave(band.u);
        float2 accepted;
        let value = vcm_camera(wave, band, vcm::RadiusField(params.iteration), accepted);
        let rgb = spectral::sampled_to_linear_bt709(SpectralPacket(value), wave.nm, wave.key.u);
        // 统计每条相机路径通过几何与 BSDF 检查的合并次数和命中率。
        sum += (vcm_camera_mode() & VCM_COUNTS) != 0u ? float3(accepted, float(any(accepted > 0.)))
                                                      : rgb;
    }
    let pixel = DispatchRaysIndex().xy;
    let target = uint2(pixel.x, DispatchRaysDimensions().y - 1u - pixel.y);
    offline_pt::accumulate(film, target, params.iteration.frame.xz, sum / float(width));
}
#endif

#endif
