module spectral_caustics;
import offline_pt;
import ray_geometry;
import vcm;
import brdf;
import math;
import visible_wavelengths;
import dispersion;
import contract_flags;
import contract_sample;
import math_delta;
import math_fresnel;
import math_frame;

[[vk::binding(0, 0)]] RaytracingAccelerationStructure scene;
[[vk::binding(1, 0)]] [[vk::image_format("rgba32f")]] RWTexture2D<float4> accumulation;
[[vk::binding(3, 0)]] StructuredBuffer<float4> vertices;

// 每个波长交替存储反射率和配色函数，水面场景追加角点法线。
[[vk::binding(4, 0)]] StructuredBuffer<float4> spectra;

struct Params {
    vcm::Iteration iteration;
    float4 camera_origin, camera_forward, camera_right, camera_up;
    float4 light_corner, light_u, light_v;
    float2 optics; // d 线 IOR 和 Abbe 数
    float dispersion_scale;
    uint boundary_base;
    float4 cornell_emission;
};
[[vk::binding(5, 0)]] ConstantBuffer<Params> params;

[[vk::constant_id(0)]] const uint SPP_PER_FRAME = 1u;
[[vk::constant_id(1)]] const bool CORNELL_GLASS = false;
static const bool WATER_CAUSTIC = !CORNELL_GLASS;

static const uint VISIBLE_ROWS = 471u;
static const uint MISS = 0xffffffffu;
static const uint LIGHT = 3u;
static const uint GLASS = 4u;
static const uint BSDF_UV = 0u;
static const uint BSDF_EVENT = 1u;
static const uint LIGHT_UV = 2u;
static const uint SPLIT = 3u;

struct Payload {
    uint primitive;
    float2 barycentrics;
};

[shader("miss")] func miss_main(inout Payload hit) { hit.primitive = MISS; }

    [shader("closesthit")] func
    closest_hit_main(inout Payload hit, BuiltInTriangleIntersectionAttributes attributes) {
    hit.primitive = PrimitiveIndex();
    hit.barycentrics = attributes.barycentrics;
}

func trace<let shadow : bool = false>(float3 origin, float3 direction, float limit) -> Payload {
    var ray : RayDesc;
    ray.Origin = origin;
    ray.Direction = direction;
    ray.TMin = 0.;
    ray.TMax = limit;
    var hit : Payload = {shadow ? 0u : MISS, float2(0.)};
    uint flags = RAY_FLAG_FORCE_OPAQUE;
    if (shadow)
        flags |= RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_SKIP_CLOSEST_HIT_SHADER;
    TraceRay(scene, flags, 0xff, 0, 0, 0, ray, hit);
    return hit;
}

func light_endpoint(float2 uv) -> pt::TriangleEndpoint {
    let a = params.light_corner.xyz;
    let b = a + params.light_u.xyz;
    let d = a + params.light_v.xyz;
    let c = b + params.light_v.xyz;
    if (uv.x >= uv.y)
        return pt::triangle_endpoint(a, b, c, float2(uv.x - uv.y, uv.y));
    return pt::triangle_endpoint(a, c, d, float2(uv.x, uv.y - uv.x));
}

func visible(pt::TriangleEndpoint a, pt::TriangleEndpoint b) -> bool {
    let ray = pt::connection_ray(pt::surface_point(a), b);
    if (!ray.hasValue)
        return false;
#if defined(VCM_GATHER)
    // 两类连接只关心是否受阻。内联遍历避免跨阴影 TraceRay 保存整条 VCM 路径状态。
    RayDesc segment;
    segment.Origin = ray.value.origin;
    segment.Direction = ray.value.direction;
    segment.TMin = 0.;
    segment.TMax = ray.value.t_max;
    RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH> query;
    query.TraceRayInline(scene, 0u, 0xffu, segment);
    while (query.Proceed()) {
    }
    return query.CommittedStatus() == COMMITTED_NOTHING;
#else
    return trace<true>(ray.value.origin, ray.value.direction, ray.value.t_max).primitive == MISS;
#endif
}

struct Wavelength {
    float glass_ior;
    float4 albedo;
    float emission;
};

func spectral_offset(float nm) -> float {
    return CORNELL_GLASS ? nm - 400. : clamp(nm - 360., 0., 470.);
}

func xyz_observer(float nm) -> float3 {
    let x = spectral_offset(nm);
    let i = min(uint(x), CORNELL_GLASS ? 299u : 469u);
    return lerp(spectra[2u * i + 1u].xyz, spectra[2u * i + 3u].xyz, x - float(i));
}

func wavelength_material(float nm) -> Wavelength {
    let glass = openpbr::cauchy_ior(params.optics.x, params.optics.y, params.dispersion_scale, nm);
    let x = spectral_offset(nm);
    let i = min(uint(x), CORNELL_GLASS ? 299u : 469u);
    let t = x - float(i);
    let albedo = lerp(spectra[2u * i], spectra[2u * i + 2u], t);
    if (CORNELL_GLASS) {
        let band = min(uint(x * 0.01), 2u);
        let emission = lerp(params.cornell_emission[band], params.cornell_emission[band + 1u],
                            x * 0.01 - float(band));
        return {glass, albedo, emission};
    }
    return {glass, albedo, lerp(spectra[2u * i + 1u].w, spectra[2u * i + 3u].w, t)};
}

// 仅保存当前顶点和相邻边的几何因子，路径状态大小与深度无关。
struct End {
    pt::TriangleEndpoint point;
    float3 shading_normal;
    float3 incoming;
    float beta;
    float pdf, previous_jacobian;
    uint material;
    bool can_move_connection;
#if defined(VCM_EMIT) || defined(VCM_GATHER)
    float roulette_scale;
#endif
#if defined(VCM_GATHER) || defined(VCM_EMIT)
    uint primitive;
#endif
};

func glass_normals(uint base) -> float3x3 {
    let i = 2u * VISIBLE_ROWS + base;
    return float3x3(spectra[i].xyz, spectra[i + 1u].xyz, spectra[i + 2u].xyz);
}

func interpolate_normal(float3x3 normals, float2 uv) -> float3 {
    return (1. - uv.x - uv.y) * normals[0] + uv.x * normals[1] + uv.y * normals[2];
}

func read_end(Payload hit, float3 incoming, float beta) -> End {
    var end : End = {};
    end.material = MISS;
    end.beta = beta;
#if defined(VCM_EMIT) || defined(VCM_GATHER)
    end.roulette_scale = 1.;
#endif
    if (hit.primitive != MISS) {
#if defined(VCM_GATHER) || defined(VCM_EMIT)
        end.primitive = hit.primitive;
#endif
        let base = hit.primitive * 3u;
        let a = vertices[base];
        end.point = pt::triangle_endpoint(a.xyz, vertices[base + 1u].xyz, vertices[base + 2u].xyz,
                                          hit.barycentrics);
        end.incoming = incoming;
        end.material = uint(a.w);
        if (WATER_CAUSTIC && end.material == GLASS) {
            let n = interpolate_normal(glass_normals(base), hit.barycentrics);
            end.shading_normal = dot(n, end.point.normal) > 0. ? normalize(n) : end.point.normal;
        }
    }
    return end;
}

func normal(End end, float3 incoming) -> float3 {
    return dot(incoming, end.point.normal) >= 0. ? end.point.normal : -end.point.normal;
}

func cosine_pdf(float3 n, float3 direction) -> float {
    return max(0., dot(n, direction)) * math::FRAC_1_PI;
}

func sample_emission(float3 axis, float2 uv) -> float3 {
    let r = sqrt(uv.x);
    let phi = 2. * math::PI * uv.y;
    let direction = float3(r * cos(phi), r * sin(phi), sqrt(1. - r * r));
    return normalize(
        openpbr::kernel::to_world(openpbr::kernel::frame_from_normal(axis), direction));
}

func diffuse_pdf(End end, float3 incoming, float3 outgoing, Wavelength wave) -> float {
    return cosine_pdf(normal(end, incoming), outgoing);
}

func emission_pdf(float3 axis, float3 direction) -> float {
    return cosine_pdf(axis, direction);
}

func reflectance(uint material, Wavelength wave) -> float {
    return wave.albedo[material];
}

func make_ray(End end, float3 direction) -> Payload {
    let origin = pt::offset_origin(pt::surface_point(end.point), direction);
    return trace(origin, direction, 1e20);
}

func advance_sampled<let mode : openpbr::TransportMode>(End end, Wavelength wave,
                                                        offline_pt::PathSampler sampler, uint depth,
                                                        out float scatter_pdf) -> End {
    scatter_pdf = 0.;
    let delta = end.material >= GLASS;
    float3 direction;
    float pdf, beta;
    if (delta) {
        let geometric = end.point.normal;
        let n = WATER_CAUSTIC ? end.shading_normal : geometric;
        let frame = openpbr::kernel::frame_from_normal(n);
        let local = openpbr::kernel::to_local(frame, end.incoming);
        let eta = wave.glass_ior;
        let fresnel = openpbr::kernel::SpecularFresnel(eta, eta, float3(1.));
        let sample = openpbr::kernel::refractive_delta_sample<false, mode>(
            local, sampler.sample_1d(BSDF_EVENT, depth), fresnel, openpbr::kernel::LOBE_ALL);
        if (sample.pdf <= 0.) {
            end.material = MISS;
            end.beta = 0.;
            return end;
        }
        direction = normalize(openpbr::kernel::to_world(frame, sample.wo));
        beta = end.beta * (sample.response.value.x / sample.pdf);
#if defined(VCM_GATHER)
        if (mode == openpbr::TransportMode.Radiance &&
            sample.response.flags == openpbr::kernel::LOBE_DELTA_TRANSMISSION)
            end.roulette_scale *= sample.eta * sample.eta;
#endif
        scatter_pdf = sample.pdf;
        if (WATER_CAUSTIC) {
            let in_geo = dot(end.incoming, geometric);
            let out_geo = dot(direction, geometric);
            // 保持水面几何边界的介质侧，并对光源子路径应用伴随法线修正。
            if (in_geo * local.z <= 0. || out_geo * sample.wo.z <= 0.) {
                end.material = MISS;
                end.beta = 0.;
                return end;
            }
            if (mode == openpbr::TransportMode.Importance)
                beta *= abs((local.z * out_geo) / (in_geo * sample.wo.z));
        }
        pdf = 1.;
    } else {
        let n = normal(end, end.incoming);
        let uv = sampler.sample_2d(BSDF_UV, depth);
        direction = brdf::lambertian_sample(n, uv);
        pdf = cosine_pdf(n, direction);
        beta = pdf > 0. ? end.beta * reflectance(end.material, wave) : 0.;
        scatter_pdf = pdf;
    }
#if defined(VCM_EMIT) || defined(VCM_GATHER)
    // depth 包含首表面偏移，depth == 3 对应完成第二次散射。
    if (depth >= 3u) {
        let survival = sqrt(saturate(beta * end.roulette_scale));
        if (survival < 1.) {
            if (sampler.sample_1d(BSDF_EVENT, depth + vcm::MAX_BOUNCES) >= survival) {
                end.material = MISS;
                end.beta = 0.;
                return end;
            }
            beta /= survival;
        }
    }
#endif
    var next = read_end(make_ray(end, direction), -direction, beta);
#if defined(VCM_EMIT) || defined(VCM_GATHER)
    next.roulette_scale = end.roulette_scale;
#endif
    if (next.material == MISS)
        return next;
    let edge = next.point.position - end.point.position;
    next.pdf = delta ? 1. : pdf * pt::surface_density_jacobian(edge, next.point.normal);
    if (!(next.pdf > 0.)) {
        next.material = MISS;
        next.beta = 0.;
        return next;
    }
    next.can_move_connection = !delta && next.material < GLASS;
    return next;
}

func power_weight(float sum) -> float {
    return rcp(1. + sum);
}

func start_light(offline_pt::PathSampler sampler, float light_area, Wavelength wave) -> End {
    let source = light_endpoint(sampler.sample_2d(LIGHT_UV, 1u));
    let direction = sample_emission(source.normal, sampler.sample_2d(BSDF_UV, 1u));
    let origin = pt::offset_origin(pt::surface_point(source), direction);
    let beta = wave.emission * light_area * math::PI;
    var end = read_end(trace(origin, direction, 1e20), -direction, beta);
#if defined(VCM_EMIT)
    // 光侧使用不含 eta² 响应因子的 Importance 模式，按初始发射通量归一化。
    end.roulette_scale = beta > 0. ? rcp(beta) : 1.;
#endif
    if (end.material == MISS)
        return end;
    let edge = end.point.position - source.position;
    end.pdf =
        cosine_pdf(source.normal, direction) * pt::surface_density_jacobian(edge, end.point.normal);
    if (!(end.pdf > 0.)) {
        end.material = MISS;
        return end;
    }
    end.previous_jacobian = pt::surface_density_jacobian(edge, source.normal);
    end.can_move_connection = end.material < GLASS;
    return end;
}

func eye_contribution(End eye, uint t, uint limit, Wavelength wave, float light_area,
                      offline_pt::PathSampler sampler) -> float {
    var result = 0.;
    if (eye.material == LIGHT && emission_pdf(eye.point.normal, eye.incoming) > 0.) {
        let ratio = eye.can_move_connection ? rcp(light_area) / eye.pdf : 0.;
        result = eye.beta * wave.emission * power_weight(ratio * ratio);
    }
    if (t >= limit || eye.material >= GLASS)
        return result;

    let lamp = light_endpoint(sampler.sample_2d(LIGHT_UV, t));
    let edge = lamp.position - eye.point.position;
    let distance2 = dot(edge, edge);
    if (!(distance2 > 0.))
        return result;
    let d = edge * rsqrt(distance2);
    let eye_cosine = cosine_pdf(normal(eye, eye.incoming), d);
    let lamp_cos = dot(lamp.normal, -d);
    let lamp_pdf = emission_pdf(lamp.normal, -d);
    if (!(eye_cosine > 0. && lamp_pdf > 0.) || !visible(eye.point, lamp))
        return result;
    let geometry = lamp_cos / distance2;
    let ratio = (eye_cosine * geometry) / rcp(light_area);
    return result + eye.beta * reflectance(eye.material, wave) * wave.emission *
                        (eye_cosine * light_area * geometry) * power_weight(ratio * ratio);
}

// 单向 PT 和 VCM 共用同一光谱表范围、条件密度与 CIE 归一化。
struct PassWavelength {
    Wavelength material;
    float3 observer;
};

func sample_wavelength(float u) -> PassWavelength {
    float inverse_pdf;
    float nm;
    if (CORNELL_GLASS) {
        nm = color::spectrum::sample_visible_400_700(u, inverse_pdf);
    } else {
        nm = color::spectrum::sample_visible_wavelength(u);
        inverse_pdf = rcp(color::spectrum::visible_sample_pdf(u));
    }
    return {wavelength_material(nm), xyz_observer(nm) * (inverse_pdf / 106.856895)};
}

#if defined(VCM_EMIT) || defined(VCM_GATHER)
func pass_wavelength() -> PassWavelength {
    let frame = params.iteration.frame;
    return sample_wavelength(offline_pt::PathSampler::shared_wavelength(frame.xz, frame.w));
}

func vcm_surface_row(uint primitive) -> uint4 {
    return asuint(spectra[params.boundary_base + primitive]);
}

func vcm_boundary_row(uint index) -> float4 {
    return spectra[index];
}

func vcm_toward_inside(uint primitive, float3 position) -> float3 {
    let base = primitive * 3u;
    return ((vertices[base].xyz - position) + (vertices[base + 1u].xyz - position) +
            (vertices[base + 2u].xyz - position)) /
           3.;
}

func vcm_reverse_pdf(End previous, float3 outgoing, Wavelength wave, bool delta) -> float {
    if (delta) {
        let n = WATER_CAUSTIC ? previous.shading_normal : previous.point.normal;
        let frame = openpbr::kernel::frame_from_normal(n);
        let wi = openpbr::kernel::to_local(frame, previous.incoming);
        let wo = openpbr::kernel::to_local(frame, outgoing);
        let eta = wave.glass_ior;
        let fresnel = openpbr::kernel::SpecularFresnel(eta, eta, float3(1.));
        let masses = openpbr::kernel::refractive_delta_mass(wo, fresnel, openpbr::kernel::LOBE_ALL);
        return wi.z * wo.z < 0. ? masses.y : masses.x;
    }
    return diffuse_pdf(previous, outgoing, previous.incoming, wave);
}

#include "vcm_pass.inc.slang"
#else
func sample_xyz(uint2 pixel, uint2 size, uint2 index) -> float3 {
    let rng = offline_pt::PathSampler(pixel, index, params.iteration.frame.w);
    let camera = rng.camera_sample();
    let ray = offline_pt::pinhole_direction(pixel, size, camera.xy, params.camera_forward.xyz,
                                            params.camera_right.xyz, params.camera_up.xyz);
    var eye = read_end(trace(params.camera_origin.xyz, ray, 1e20), -ray, 1.);
    if (eye.material == MISS)
        return float3(0.);
    let spectral = sample_wavelength(camera.z);
    let wave = spectral.material;
    let limit = params.iteration.frame.y + 2u;
    let light_area = length(cross(params.light_u.xyz, params.light_v.xyz));
    float radiance = 0.;
    [loop] for (uint t = 2u; eye.material != MISS; ++t) {
        radiance += eye_contribution(eye, t, limit, wave, light_area, rng);
        if (t >= limit)
            break;
        float pdf;
        eye = advance_sampled<openpbr::TransportMode.Radiance>(eye, wave, rng, t, pdf);
    }
    return spectral.observer * radiance;
}

[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let size = DispatchRaysDimensions().xy;
    let index = params.iteration.frame.xz;
    var xyz = float3(0.);
    if (SPP_PER_FRAME == 1u) {
        xyz = sample_xyz(pixel, size, index);
    } else {
        [loop] for (uint i = 0u; i < SPP_PER_FRAME; ++i) {
            let low = index.x + i;
            let high = index.y + uint(low < index.x);
            xyz += sample_xyz(pixel, size, uint2(low, high));
        }
    }
    xyz /= float(SPP_PER_FRAME);
    let rgb = float3(dot(xyz, float3(3.24097, -1.53738, -0.49861)),
                     dot(xyz, float3(-0.96924, 1.87597, 0.04156)),
                     dot(xyz, float3(0.05563, -0.20398, 1.05697)));
    offline_pt::accumulate(accumulation, pixel, index, rgb, SPP_PER_FRAME);
}
#endif
