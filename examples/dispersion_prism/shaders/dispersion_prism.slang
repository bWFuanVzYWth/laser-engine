module dispersion_prism;
import offline_pt;
import pt;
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

// 棱镜存储 CIE 配色函数。其他场景交替存储反射率和配色函数，水面场景追加角点法线。
[[vk::binding(4, 0)]] StructuredBuffer<float4> spectra;

#include "prism_params.inc.slang"

[[vk::constant_id(0)]] const bool DIRECT_LIGHTING = false;
[[vk::constant_id(1)]] const bool USE_BDPT = true;
[[vk::constant_id(2)]] const bool KEEP_PT = true;
[[vk::constant_id(3)]] const uint SPP_PER_FRAME = 1u;
[[vk::constant_id(4)]] const bool CORNELL_GLASS = false;
[[vk::constant_id(5)]] const bool WATER_CAUSTIC = false;
[[vk::constant_id(6)]] const bool USE_SMS = false;

static const uint VISIBLE_ROWS = 471u;
static const uint MISS = 0xffffffffu;
static const uint SCREEN = 1u;
static const uint LIGHT = 3u;
static const uint LAMP_ID = 0u;
static const uint GLASS = 4u;
static const uint BSDF_UV = 0u;
static const uint BSDF_EVENT = 1u;
static const uint LIGHT_UV = 2u;
#if defined(VCM_EMIT) || defined(VCM_GATHER)
// 与宿主 VCM_MAX_BOUNCES 一致。保留硬上限以限制单次 GPU 派发的路径执行时间。
static const uint VCM_BOUNCE_SAFETY_LIMIT = 256u;
#endif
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
    return trace<true>(ray.value.origin, ray.value.direction, ray.value.t_max).primitive == MISS;
}

struct Wavelength {
    float glass_ior;
    float4 albedo;
    float emission;
    float guide_slope;
    float3 slit_projection;
};

func xyz_observer(float nm) -> float3 {
    if (CORNELL_GLASS) {
        let x = nm - 400.;
        let i = min(uint(x), 299u);
        return lerp(spectra[2u * i + 1u].xyz, spectra[2u * i + 3u].xyz, x - float(i));
    }
    let x = clamp(nm - 360., 0., 470.);
    let i = min(uint(x), 469u);
    if (WATER_CAUSTIC)
        return lerp(spectra[2u * i + 1u].xyz, spectra[2u * i + 3u].xyz, x - float(i));
    return lerp(spectra[i].xyz, spectra[i + 1u].xyz, x - float(i));
}

func wavelength_material(float nm) -> Wavelength {
    if (WATER_CAUSTIC) {
        let x = clamp(nm - 360., 0., 470.);
        let i = 2u * min(uint(x), 469u);
        let t = x - float(i / 2u);
        let albedo = lerp(spectra[i], spectra[i + 2u], t);
        let emission = lerp(spectra[i + 1u].w, spectra[i + 3u].w, t);
        let glass = openpbr::cauchy_ior(params.optics.x, params.optics.y, params.transport.x, nm);
        return {glass, albedo, emission, 0., float3(0.)};
    }
    let glass = openpbr::cauchy_ior(params.optics.x, params.optics.y, params.transport.x, nm);
    if (CORNELL_GLASS) {
        let x = nm - 400.;
        let i = min(uint(x), 299u);
        let albedo = lerp(spectra[2u * i], spectra[2u * i + 2u], x - float(i));
        let band = min(uint(x * 0.01), 2u);
        let emission = lerp(params.cornell_emission[band], params.cornell_emission[band + 1u],
                            x * 0.01 - float(band));
        return {glass, albedo, emission, 0., float3(0.)};
    }
    let direction = normalize(cross(params.light_u.xyz, params.light_v.xyz));
    let entrance_normal = float3(-0.8660254, 0., 0.5);
    let exit_normal = float3(0.8660254, 0., 0.5);
    let inside = openpbr::kernel::dielectric_refract(glass, direction, entrance_normal);
    let outside = openpbr::kernel::dielectric_refract(glass, inside.wo, exit_normal);
    if (inside.valid == 0u || outside.valid == 0u || dot(outside.wo, exit_normal) < 0.08)
        return {glass, float4(0.), params.light_emission.x, 2., float3(0.)};

    // 三段方向固定时，狭缝的横向落点是屏幕 XZ 的仿射函数。把投影依次经入射面和出射面移回屏幕侧。
    let slit_axis = normalize(params.light_v.xz);
    let entrance = params.optics.zw;
    let exit = entrance * float2(-1., 1.);
    let lamp_center = params.light_corner.xz + 0.5 * (params.light_u.xz + params.light_v.xz);
    let a = dot(slit_axis, inside.wo.xz) / dot(entrance_normal, inside.wo);
    let projection = slit_axis - a * entrance_normal.xz;
    let b = dot(projection, outside.wo.xz) / dot(exit_normal, outside.wo);
    let offset = a * dot(entrance_normal.xz, entrance) + b * dot(exit_normal.xz, exit) -
                 dot(slit_axis, lamp_center);
    let screen_normal = -slit_axis.yx;
    let tangent = float2(-screen_normal.y, screen_normal.x);
    let slope = dot(tangent, outside.wo.xz) / dot(screen_normal, outside.wo.xz);
    return {glass, float4(0.), params.light_emission.x, slope,
            float3(projection - b * exit_normal.xz, offset)};
}

// 仅保存当前顶点及上一条边的几何因子。MIS 递推采用 PBRT 的面积密度和 delta 约定，
// 平方比率前缀递推见 van Antwerpen, Recursive MIS Computation for Streaming BDPT, §5。
struct End {
    pt::TriangleEndpoint point;
    float3 shading_normal;
    float3 incoming;
    float beta;
    float pdf, previous_pdf, previous_jacobian;
    float previous_sum; // 连接向前移到上一顶点时，从该顶点起的平方比率前缀。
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

struct SmsScene : offline_pt::sms::IScene {
    float ior;

    func intersect(float3 origin, float3 direction) -> Optional<offline_pt::sms::Surface> {
        let hit = trace(origin, direction, 1e20);
        if (hit.primitive == MISS)
            return none;
        let base = hit.primitive * 3u;
        let a = vertices[base];
        if (uint(a.w) != GLASS)
            return none;
        let b = vertices[base + 1u].xyz;
        let c = vertices[base + 2u].xyz;
        var surface : offline_pt::sms::Surface = {};
        surface.point = pt::triangle_point(a.xyz, b, c, hit.barycentrics);
        surface.raw_normal = surface.point.normal;
        surface.ior = ior;
        surface.material = GLASS;
        if (WATER_CAUSTIC) {
            let normals = glass_normals(base);
            let ab = b - a.xyz;
            let ac = c - a.xyz;
            let ng = surface.point.normal;
            let inverse_area = rcp(dot(cross(ab, ac), ng));
            surface.raw_normal = interpolate_normal(normals, hit.barycentrics);
            surface.normal_du = normals[1] - normals[0];
            surface.normal_dv = normals[2] - normals[0];
            surface.grad_u = cross(ac, ng) * inverse_area;
            surface.grad_v = cross(ng, ab) * inverse_area;
        }
        return surface;
    }

    func response(offline_pt::sms::Surface surface, float cosine) -> float2 {
        let fresnel = openpbr::kernel::SpecularFresnel(surface.ior, surface.ior, float3(1.));
        let rt = openpbr::kernel::specular_interface_response(fresnel, cosine);
        let eta = cosine > 0. ? rcp(surface.ior) : surface.ior;
        return float2(rt.reflection.x, rt.transmission.x * eta * eta);
    }

    func visible(pt::SurfacePoint source, pt::TriangleEndpoint light) -> bool {
        let ray = pt::connection_ray(source, light);
        return ray.hasValue &&
               trace<true>(ray.value.origin, ray.value.direction, ray.value.t_max).primitive ==
                   MISS;
    }
};

func move_bit(End end) -> float {
    return end.can_move_connection ? 1. : 0.;
}

func scale_sum(float sum, float reverse_pdf, float forward_pdf) -> float {
    if (sum == 0. || reverse_pdf <= 0. || forward_pdf <= 0.)
        return 0.;
    let r = reverse_pdf / forward_pdf;
    let ratio_squared = r * r;
    return ratio_squared == 0. ? 0. : sum * ratio_squared;
}

func normal(End end, float3 incoming) -> float3 {
    return dot(incoming, end.point.normal) >= 0. ? end.point.normal : -end.point.normal;
}

func cosine_pdf(float3 n, float3 direction) -> float {
    return max(0., dot(n, direction)) * math::FRAC_1_PI;
}

func cone_pdf(float3 axis, float3 direction, float sine_squared) -> float {
    let cosine = dot(axis, direction);
    return cosine >= sqrt(1. - sine_squared) ? cosine * math::FRAC_1_PI / sine_squared : 0.;
}

func sample_cone(float3 axis, float2 uv, float sine_squared) -> float3 {
    let r = sqrt(uv.x * sine_squared);
    let phi = 2. * math::PI * uv.y;
    let direction = float3(r * cos(phi), r * sin(phi), sqrt(1. - r * r));
    return normalize(
        openpbr::kernel::to_world(openpbr::kernel::frame_from_normal(axis), direction));
}

static const float PHOTON_WEIGHT = 0.5;
static const float PHOTON_NARROW = 0.7;

struct PhotonProposal {
    float4 primary, secondary;

    __init() {
        primary = float4(0.);
        secondary = float4(0.);
    }
};

func wide_photon_cone(float4 cone) -> float {
    return min(0.5, 16. * cone.w);
}

// sampled 标识实际生成方向的锥，避免锥边界的舍入误差漏掉对应密度。
func photon_cone_pdf(float4 cone, float3 direction, uint sampled) -> float {
    let wide = wide_photon_cone(cone);
    let cosine = max(0., dot(cone.xyz, direction));
    let narrow_pdf =
        sampled == 1u ? cosine * math::FRAC_1_PI / cone.w : cone_pdf(cone.xyz, direction, cone.w);
    let wide_pdf =
        sampled != 0u ? cosine * math::FRAC_1_PI / wide : cone_pdf(cone.xyz, direction, wide);
    return PHOTON_NARROW * narrow_pdf + (1. - PHOTON_NARROW) * wide_pdf;
}

func mixed_photon_pdf(float base, PhotonProposal proposal, float3 direction,
                      uint primary_sampled = 0u, uint secondary_sampled = 0u) -> float {
    if (proposal.primary.w <= 0.)
        return base;
    var guided = photon_cone_pdf(proposal.primary, direction, primary_sampled);
    if (proposal.secondary.w > 0.)
        guided = 0.5 * (guided + photon_cone_pdf(proposal.secondary, direction, secondary_sampled));
    return (1. - PHOTON_WEIGHT) * base + PHOTON_WEIGHT * guided;
}

static const float NARROW_SLOPE = 0.0048;
static const float WIDE_SLOPE = 0.023;
static const float VERTICAL_SLOPE = 0.015;
static const float NARROW_WEIGHT = 0.78;
static const float WIDE_WEIGHT = 0.17;

func horizontal(float3 axis) -> float3 {
    return float3(-axis.z, 0., axis.x);
}

func guide_slope(End end, float3 n, Wavelength wave) -> Optional<float> {
    if (CORNELL_GLASS || WATER_CAUSTIC || end.material != SCREEN || n.x >= 0. ||
        abs(wave.guide_slope) >= 0.5)
        return none;
    let offset = dot(wave.slit_projection, float3(end.point.position.xz, 1.));
    // 主谱带以外保持余弦提案。约 790 mm 的有效传播距离只用于一次瞄准修正，
    // 辐亮度仍由实际求交与折射计算。
    if (abs(offset) > 36. || abs(end.point.position.y) > 62.)
        return none;
    return wave.guide_slope + offset / 790.;
}

func aperture_pdf(float3 n, float c, float center, float nominal, float3 direction,
                  float sampled_width) -> float {
    if (c <= 0.)
        return 0.;
    let x = dot(horizontal(n), direction);
    let y = abs(direction.y);
    let narrow = sampled_width == NARROW_SLOPE ||
                 (abs(x - c * center) <= c * NARROW_SLOPE && y <= c * VERTICAL_SLOPE);
    let wide = sampled_width == WIDE_SLOPE ||
               (abs(x - c * nominal) <= c * WIDE_SLOPE && y <= c * WIDE_SLOPE);
    let density = (narrow ? NARROW_WEIGHT / (NARROW_SLOPE * VERTICAL_SLOPE) : 0.) +
                  (wide ? WIDE_WEIGHT / (WIDE_SLOPE * WIDE_SLOPE) : 0.);
    return density * rcp(4. * c * c * c);
}

func sample_aperture(float3 n, float center, float2 aperture, float2 uv) -> float3 {
    let slope = (2. * uv - 1.) * aperture + float2(center, 0.);
    return normalize(n + horizontal(n) * slope.x + float3(0., slope.y, 0.));
}

func diffuse_pdf(End end, float3 incoming, float3 outgoing, Wavelength wave) -> float {
    let n = normal(end, incoming);
    let c = dot(n, outgoing);
    let cosine = max(0., c) * math::FRAC_1_PI;
    let slope = guide_slope(end, n, wave);
    if (!slope.hasValue)
        return cosine;
    return cosine * (1. - NARROW_WEIGHT - WIDE_WEIGHT) +
           aperture_pdf(n, c, slope.value, wave.guide_slope, outgoing, 0.);
}

func emission_pdf(float3 axis, float3 direction) -> float {
    return cone_pdf(axis, direction, params.light_emission.y);
}

func reflectance(uint material, Wavelength wave) -> float {
    if (CORNELL_GLASS || WATER_CAUSTIC)
        return wave.albedo[material];
    if (material == SCREEN)
        return 0.84;
    return material == 2u ? 0.08 : 0.17;
}

func move_sum(End end, float reverse_pdf, float previous_reverse_pdf) -> float {
    let sum = move_bit(end) + scale_sum(end.previous_sum, previous_reverse_pdf, end.previous_pdf);
    return scale_sum(sum, reverse_pdf, end.pdf);
}

func previous_reverse(End end, float3 outgoing, Wavelength wave) -> float {
    // 相邻 delta 事件的 PDF 按 PBRT 的 remap0 取 1，连接移到该事件旁的策略不计入权重。
    if (end.material >= GLASS)
        return 1.;
    return diffuse_pdf(end, outgoing, end.incoming, wave) * end.previous_jacobian;
}

func make_ray(End end, float3 direction) -> Payload {
    let origin = pt::offset_origin(pt::surface_point(end.point), direction);
    return trace(origin, direction, 1e20);
}

func advance_sampled<let mode : openpbr::TransportMode>(End end, Wavelength wave,
                                                        offline_pt::PathSampler sampler, uint depth,
                                                        PhotonProposal photons,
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
        let photon_sample = photons.primary.w > 0. ? sampler.sample_1d(SPLIT, depth) : 1.;
        if (photon_sample < PHOTON_WEIGHT) {
            let mass = photons.secondary.w > 0. ? 0.5 * PHOTON_WEIGHT : PHOTON_WEIGHT;
            let second = photon_sample >= mass;
            let local = photon_sample - (second ? mass : 0.);
            let narrow = local < PHOTON_NARROW * mass;
            let cone = second ? photons.secondary : photons.primary;
            direction = sample_cone(cone.xyz, uv, narrow ? cone.w : wide_photon_cone(cone));
            let sampled = narrow ? 1u : 2u;
            pdf = mixed_photon_pdf(diffuse_pdf(end, end.incoming, direction, wave), photons,
                                   direction, second ? 0u : sampled, second ? sampled : 0u);
        } else {
            let slope = guide_slope(end, n, wave);
            let event = slope.hasValue ? sampler.sample_1d(BSDF_EVENT, depth) : 1.;
            let width = event < NARROW_WEIGHT                 ? NARROW_SLOPE
                        : event < NARROW_WEIGHT + WIDE_WEIGHT ? WIDE_SLOPE
                                                              : 0.;
            direction =
                width == NARROW_SLOPE
                    ? sample_aperture(n, slope.value, float2(NARROW_SLOPE, VERTICAL_SLOPE), uv)
                : width == WIDE_SLOPE ? sample_aperture(n, wave.guide_slope, float2(WIDE_SLOPE), uv)
                                      : brdf::lambertian_sample(n, uv);
            // 已在导向域内生成的方向保留对应 PDF，避免浮点误差误判采样边界。
            let c = dot(n, direction);
            let cosine = max(0., c) * math::FRAC_1_PI;
            pdf = slope.hasValue
                      ? cosine * (1. - NARROW_WEIGHT - WIDE_WEIGHT) +
                            aperture_pdf(n, c, slope.value, wave.guide_slope, direction, width)
                      : cosine;
            pdf = mixed_photon_pdf(pdf, photons, direction);
        }
        let cosine = cosine_pdf(n, direction);
        beta = pdf > 0. ? end.beta * reflectance(end.material, wave) * (cosine / pdf) : 0.;
        scatter_pdf = pdf;
    }
#if defined(VCM_EMIT) || defined(VCM_GATHER)
    // depth 包含首表面偏移，depth == 3 对应完成第二次散射。
    if (depth >= 3u) {
        let survival = sqrt(saturate(beta * end.roulette_scale));
        if (survival < 1.) {
            if (sampler.sample_1d(BSDF_EVENT, depth + VCM_BOUNCE_SAFETY_LIMIT) >= survival) {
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
    next.previous_pdf = end.pdf;
    next.previous_jacobian = pt::surface_density_jacobian(edge, end.point.normal);
    next.previous_sum = move_bit(end);
    if (end.previous_sum > 0.) {
        next.previous_sum +=
            scale_sum(end.previous_sum, previous_reverse(end, direction, wave), end.previous_pdf);
    }
    next.can_move_connection = !delta && next.material < GLASS;
    return next;
}

func advance<let mode : openpbr::TransportMode>(End end, Wavelength wave,
                                                offline_pt::PathSampler sampler, uint depth,
                                                PhotonProposal photons = PhotonProposal()) -> End {
    float unused_pdf;
    return advance_sampled<mode>(end, wave, sampler, depth, photons, unused_pdf);
}

func power_weight(float sum) -> float {
    return rcp(1. + sum);
}

func start_light(offline_pt::PathSampler sampler, float light_area, Wavelength wave) -> End {
    let source = light_endpoint(sampler.sample_2d(LIGHT_UV, 1u));
    let sine_squared = params.light_emission.y;
    let direction = sample_cone(source.normal, sampler.sample_2d(BSDF_UV, 1u), sine_squared);
    let origin = pt::offset_origin(pt::surface_point(source), direction);
    let beta = wave.emission * light_area * math::PI * sine_squared;
    var end = read_end(trace(origin, direction, 1e20), -direction, beta);
#if defined(VCM_EMIT)
    // 光侧使用不含 eta² 响应因子的 Importance 模式，按初始发射通量归一化。
    end.roulette_scale = beta > 0. ? rcp(beta) : 1.;
#endif
    if (end.material == MISS)
        return end;
    let edge = end.point.position - source.position;
    end.pdf = cosine_pdf(source.normal, direction) / sine_squared *
              pt::surface_density_jacobian(edge, end.point.normal);
    if (!(end.pdf > 0.)) {
        end.material = MISS;
        return end;
    }
    end.previous_pdf = rcp(light_area);
    end.previous_jacobian = pt::surface_density_jacobian(edge, source.normal);
    end.previous_sum = 1.; // 矩形灯自身允许 s=0 的 BSDF 命中策略。
    end.can_move_connection = end.material < GLASS;
    return end;
}

func connect(End eye, End light, Wavelength wave) -> float {
    if (eye.material >= GLASS || light.material >= GLASS)
        return 0.;
    let edge = light.point.position - eye.point.position;
    let distance2 = dot(edge, edge);
    if (!(distance2 > 0.))
        return 0.;
    let d = edge * rsqrt(distance2);
    let eye_cosine = cosine_pdf(normal(eye, eye.incoming), d);
    let light_cosine = cosine_pdf(normal(light, light.incoming), -d);
    if (!(eye_cosine > 0. && light_cosine > 0.) || !visible(eye.point, light.point))
        return 0.;
    let eye_pdf = diffuse_pdf(eye, eye.incoming, d, wave);
    let light_pdf = diffuse_pdf(light, light.incoming, -d, wave);
    let eye_sum = move_sum(eye, light_pdf * pt::surface_density_jacobian(edge, eye.point.normal),
                           previous_reverse(eye, d, wave));
    let light_sum =
        move_sum(light, eye_pdf * pt::surface_density_jacobian(edge, light.point.normal),
                 previous_reverse(light, -d, wave));
    return (eye.beta * reflectance(eye.material, wave)) *
           (light.beta * reflectance(light.material, wave)) *
           (eye_cosine * light_cosine / distance2) * power_weight(eye_sum + light_sum);
}

func eye_contribution(End eye, uint t, uint limit, Wavelength wave, float light_area,
                      offline_pt::PathSampler sampler, float emission_weight = 1.,
                      PhotonProposal photons = PhotonProposal()) -> float {
    var result = 0.;
    if (eye.material == LIGHT && emission_pdf(eye.point.normal, eye.incoming) > 0.) {
        var emission_sum = 0.;
        if (eye.can_move_connection || (USE_BDPT && eye.previous_sum > 0.)) {
            let reverse = emission_pdf(eye.point.normal, eye.incoming) * eye.previous_jacobian;
            emission_sum = USE_BDPT ? move_sum(eye, rcp(light_area), reverse)
                                    : scale_sum(move_bit(eye), rcp(light_area), eye.pdf);
        }
        result = eye.beta * wave.emission * (emission_weight * power_weight(emission_sum));
    }
    if (!DIRECT_LIGHTING || t >= limit || eye.material >= GLASS)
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
    // 光源位置均匀采样，s=1 的光源侧只有转成 s=0 这一项。
    let eye_pdf = mixed_photon_pdf(diffuse_pdf(eye, eye.incoming, d, wave), photons, d);
    let light_sum = scale_sum(1., eye_pdf * geometry, rcp(light_area));
    let eye_sum =
        USE_BDPT ? move_sum(eye, lamp_pdf * pt::surface_density_jacobian(edge, eye.point.normal),
                            previous_reverse(eye, d, wave))
                 : 0.;
    result += eye.beta * reflectance(eye.material, wave) * wave.emission *
              (eye_cosine * light_area * geometry) * power_weight(eye_sum + light_sum);
    return result;
}

struct Radiance {
    float hero;
    float neutral;
    bool spectral_path;
};

func environment(inout Radiance L, float value) {
    if (L.spectral_path)
        L.hero += value;
    else
        L.neutral += value;
}

func advance_eye_sampled(inout End eye, inout Radiance L, Wavelength wave,
                         offline_pt::PathSampler rng, uint depth, bool keep_pt,
                         PhotonProposal photons, out float scatter_pdf) {
    if (CORNELL_GLASS || WATER_CAUSTIC) {
        eye = advance_sampled<openpbr::TransportMode.Radiance>(eye, wave, rng, depth, photons,
                                                               scatter_pdf);
        return;
    }
    let ambient = params.light_emission.w;
    let control = keep_pt && eye.material == SCREEN;
    if (control) {
        // Lambert 屏对均匀环境的积分为反照率乘环境；后续散射只估计相对该常量的残差。
        environment(L, eye.beta * reflectance(SCREEN, wave) * ambient);
    }
    // 色散界面改变方向或权重；屏的引导方向同样随波长改变。
    L.spectral_path |=
        params.transport.x != 0. && (eye.material >= GLASS || eye.material == SCREEN);
    eye = advance_sampled<openpbr::TransportMode.Radiance>(eye, wave, rng, depth, photons,
                                                           scatter_pdf);
    if (keep_pt && (eye.material == MISS) != control)
        environment(L, eye.beta * (control ? -ambient : ambient));
}

func advance_eye(inout End eye, inout Radiance L, Wavelength wave, offline_pt::PathSampler rng,
                 uint depth, bool keep_pt, PhotonProposal photons = PhotonProposal()) {
    float unused_pdf;
    advance_eye_sampled(eye, L, wave, rng, depth, keep_pt, photons, unused_pdf);
}

#if defined(SMS_GUIDED)
#include "photon_workspace.inc.slang"
#include "sms_photon_guide.inc.slang"
#endif

func sms_transport(End eye, Wavelength wave, offline_pt::PathSampler camera_rng,
                   offline_pt::PathSampler sms_rng) -> Radiance {
    let limit = params.frame.y + 2u;
    let light_area = length(cross(params.light_u.xyz, params.light_v.xyz));
    let adapter = SmsScene(wave.glass_ior);
    eye.pdf = 1.;
    eye.previous_pdf = 1.;
    var L : Radiance = {};
    var receiver : offline_pt::sms::Receiver = {};
    var first_direction = float3(0.);
    var target_length = 0u;
    var chain_length = 0u;
    var events = 0u;
#if defined(SMS_GUIDED)
    var guide : PhotonGuide = {};
    var guide_queries = 2u;
#endif
    [loop] for (uint t = 2u; eye.material != MISS && eye.beta > 0.; ++t) {
        var emission_weight = 1.;
        if (eye.material == LIGHT && target_length != 0u && chain_length == target_length &&
            emission_pdf(eye.point.normal, eye.incoming) > 0.) {
#if defined(SMS_GUIDED)
            // 给定种子和灯面位置，SMS 负责确定选中的根。PT 保留其它根。
            let solved = offline_pt::sms::solve_seed(adapter, receiver, eye.point, guide.seed);
            if (offline_pt::sms::same_root(solved, first_direction, events) &&
                emission_pdf(eye.point.normal, -solved.value.light_direction) > 0.)
                emission_weight = 0.;
#else
            var rng = offline_pt::sms::Random(asuint(sms_rng.sample_1d(BSDF_EVENT, t)));
            emission_weight =
                offline_pt::sms::path_weight(adapter, receiver, eye.point, target_length,
                                             params.sms.y, first_direction, events, rng);
#endif
        }
        let start = eye.material < GLASS;
        if (t >= limit || (start && reflectance(eye.material, wave) <= 0.)) {
            L.hero +=
                eye_contribution(eye, t, limit, wave, light_area, camera_rng, emission_weight);
            break;
        }

        var photons = PhotonProposal();
        if (start) {
            let maximum = min(params.sms.x, limit - t - 1u);
            target_length = 0u;
#if defined(SMS_GUIDED)
            // 优先查询最早的接收点。查不到种子时，仍可在下一个接收点尝试。
            let try_sms = maximum > 0u && guide_queries > 0u;
#else
            let try_sms = maximum > 0u;
#endif
            if (try_sms) {
                receiver = offline_pt::sms::Receiver(pt::surface_point(eye.point),
                                                     normal(eye, eye.incoming));
#if defined(SMS_GUIDED)
                guide = photon_seed(receiver, LAMP_ID, maximum);
                target_length = guide.seed.length;
                guide_queries = target_length != 0u ? 0u : guide_queries - 1u;
                photons = guide.proposal;
#else
                // 随机选中的链长由 SMS 和 PT 互补估计。
                target_length = 1u + uint(sms_rng.sample_1d(SPLIT, t) * float(maximum));
#endif
            }
            if (target_length != 0u) {
                chain_length = 0u;
                events = 0u;
                let lamp = light_endpoint(sms_rng.sample_2d(LIGHT_UV, t));
#if defined(SMS_GUIDED)
                let sample = offline_pt::sms::solve_seed(adapter, receiver, lamp, guide.seed);
#else
                var rng = offline_pt::sms::Random(asuint(sms_rng.sample_1d(BSDF_UV, t)));
                let sample = offline_pt::sms::sample(adapter, receiver, lamp, target_length,
                                                     params.sms.y, rng);
#endif
                if (sample.hasValue &&
                    emission_pdf(lamp.normal, -sample.value.light_direction) > 0.) {
                    let bsdf = reflectance(eye.material, wave) *
                               cosine_pdf(receiver.normal, sample.value.direction);
                    L.hero += eye.beta * bsdf * wave.emission * (light_area * sample.value.weight);
                }
            }
        }

        L.hero +=
            eye_contribution(eye, t, limit, wave, light_area, camera_rng, emission_weight, photons);
        let previous = eye;
        advance_eye(eye, L, wave, camera_rng, t, true, photons);
        if (target_length != 0u && eye.material != MISS) {
            let d = -eye.incoming;
            if (start) {
                first_direction = d;
            } else {
                let n = previous.point.normal;
                if (dot(previous.incoming, n) * dot(d, n) < 0.)
                    events |= 1u << chain_length;
                ++chain_length;
                if (chain_length > target_length)
                    target_length = 0u;
            }
        }
    }
    return L;
}

func transport(End eye, Wavelength wave, offline_pt::PathSampler camera_rng,
               offline_pt::PathSampler light_rng, offline_pt::PathSampler split_rng,
               float connection_weight) -> Radiance {
    let limit = params.frame.y + 2u;
    let light_area = length(cross(params.light_u.xyz, params.light_v.xyz));
    eye.pdf = 1.; // t=1 不参与 MIS，首表面的相机密度在其余策略的比率中约掉。
    eye.previous_pdf = 1.;
    var L : Radiance = {};
    uint t = 2u;
    uint s = 2u;
    L.hero = KEEP_PT ? eye_contribution(eye, t, limit, wave, light_area, camera_rng) : 0.;
    var light : End = {};
    light.material = MISS;
    if (USE_BDPT && connection_weight > 0. && limit >= 4u)
        light = start_light(light_rng, light_area, wave);
    [loop] while (eye.material != MISS) {
        if (USE_BDPT && light.material != MISS) {
            let k = s + t;
            // 在 k 上均匀访问 k-3 个内部切分之一。对完整 BDPT 的连接估计做抽稀，
            // MIS 保持原策略集合，贡献按实际访问概率的倒数补偿。
            L.hero += (connection_weight * float(k - 3u)) * connect(eye, light, wave);
            if (k >= limit) {
                light.material = MISS;
            } else if (split_rng.sample_1d(SPLIT, k) < float(s - 1u) / float(k - 2u)) {
                light = advance<openpbr::TransportMode.Importance>(light, wave, light_rng, s);
                ++s;
                continue;
            }
        }
        if (t >= limit || (!KEEP_PT && light.material == MISS))
            break;
        advance_eye(eye, L, wave, camera_rng, t, KEEP_PT);
        ++t;
        if (KEEP_PT && eye.material != MISS)
            L.hero += eye_contribution(eye, t, limit, wave, light_area, camera_rng);
    }
    return L;
}

func sample_xyz(uint2 pixel, uint2 size, uint2 index) -> float3 {
    let seed = params.frame.w;
    let camera_rng = offline_pt::PathSampler(pixel, index, seed, 64u);
    let jitter = camera_rng.sample_2d(BSDF_UV, 0u);
    let ray = offline_pt::pinhole_direction(pixel, size, jitter, params.camera_forward.xyz,
                                            params.camera_right.xyz, params.camera_up.xyz);
    let hit = trace(params.camera_origin.xyz, ray, 1e20);
    if (hit.primitive == MISS)
        return params.neutral_xyz.xyz * (KEEP_PT ? params.light_emission.w : 0.);

    // 两条子路径共享一个波长。Cornell 保持原始光谱表的 400–700 nm 积分范围。
    let eye = read_end(hit, -ray, 1.);
    let light_rng = offline_pt::PathSampler(pixel, index, seed ^ 0xa511e9b3u, 64u);
#if defined(SMS_GUIDED)
    let spectral = pass_wavelength();
    let L = sms_transport(eye, spectral.material, camera_rng, light_rng);
    return spectral.observer * L.hero + params.neutral_xyz.xyz * L.neutral;
#else
    let split_rng = offline_pt::PathSampler(pixel, index, seed ^ 0x63d83595u, 64u);
    let u = camera_rng.sample_1d(BSDF_EVENT, 0u);
    let nm = CORNELL_GLASS ? mad(u, 300., 400.) : color::spectrum::sample_visible_wavelength(u);
    let wave = wavelength_material(nm);
    // 同一小块共享抽样决策，让跳过光源子路径的线程尽量一起执行。
    // 相机路径的 MIS 仍使用全策略的密度，连接项按实际抽中概率补偿。
    var connection_weight = 1.;
    if (!CORNELL_GLASS && !WATER_CAUSTIC && USE_BDPT && KEEP_PT) {
        let group = uint2((index.x >> 2u) | (index.y << 30u), index.y >> 2u);
        let tile_rng = offline_pt::PathSampler(pixel >> 3u, group, seed ^ 0xf3494bf3u, 64u);
        let selected = uint(4. * tile_rng.sample_1d(SPLIT, 0u));
        connection_weight = (index.x & 3u) == selected ? 4. : 0.;
    }
    let L = USE_SMS ? sms_transport(eye, wave, camera_rng, light_rng)
                    : transport(eye, wave, camera_rng, light_rng, split_rng, connection_weight);
    if (CORNELL_GLASS)
        return xyz_observer(nm) * (L.hero * (300. / 106.856895));
    return xyz_observer(nm) * (L.hero / (106.856895 * color::spectrum::visible_sample_pdf(u))) +
           params.neutral_xyz.xyz * L.neutral;
#endif
}

#if defined(VCM_EMIT) || defined(VCM_GATHER)
#include "vcm.inc.slang"
#elif defined(SPPM_EMIT) || defined(SPPM_GATHER) || defined(SMS_PHOTON_EMIT)
#include "sppm.inc.slang"
#else
[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let size = DispatchRaysDimensions().xy;
    let index = params.frame.xz;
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
    xyz *= params.light_emission.z / float(SPP_PER_FRAME);
    let rgb = float3(dot(xyz, float3(3.24097, -1.53738, -0.49861)),
                     dot(xyz, float3(-0.96924, 1.87597, 0.04156)),
                     dot(xyz, float3(0.05563, -0.20398, 1.05697)));
    offline_pt::accumulate(accumulation, pixel, index, rgb, SPP_PER_FRAME);
}
#endif
