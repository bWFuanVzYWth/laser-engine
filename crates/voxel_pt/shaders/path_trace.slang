#ifndef DISPERSION_PASS
#define DISPERSION_PASS 0
#endif
#if DISPERSION_PASS
import dispersion;
import visible_wavelengths;
#endif
import mers_hwss;
import spectrum_packet;
#include "spectrum_config.slangh"
import hwss;
import compact_opaque;
import mers;
import math_frame;
import contract_surface;
import service_conversion;
import service_sample;
import materials;
import camera;
import color;
import emitter;
import dielectric;
import voxel_pigment;
import lighting;
import material_trace;
import pt;
import sampling;
import surface;

import offline_pt;
#ifndef PRIMARY_SPLIT
#define PRIMARY_SPLIT 0
#endif
#ifndef OFFLINE_PHOTONS
#define OFFLINE_PHOTONS 0
#endif
[[vk::binding(1, 0)]] [[vk::image_format("rgba32f")]]
RWTexture2D<float4> film;

[[vk::constant_id(3)]] const uint HIT_MATERIAL = mers::ALL;
[[vk::constant_id(0)]] const uint SPECULAR_CHAIN = 0;

// 0/1 为静态特化，2 由交互会话逐帧控制。
func specular_chain_enabled() -> bool {
    return SPECULAR_CHAIN == 1 || (SPECULAR_CHAIN == 2 && params.specular_chain != 0);
}

func can_decode(uint capability) -> bool {
    return (HIT_MATERIAL & capability) != 0;
}

// bounce 从 0 开始，包含相机射线。镜面链的采样域为每个深度预留 8 位。
func path_ray_limit() -> uint {
    return clamp(params.max_path_rays, 1u, 256u);
}

static const uint CAMERA_JITTER = 0, BSDF_UV = 2, ROULETTE = 3, BSDF_COMPONENT = 5;

#include "environment_miss.slang"
#include "path_state.slang"
#if PRIMARY_SPLIT
// 两条管线共享字节码。第一条路径写临时辐射，第二条路径求均值并交给显示或 RR。
[[vk::constant_id(1)]] const uint PRIMARY_SPLIT_LANE = 0;
#else
static const uint PRIMARY_SPLIT_LANE = 0;
#endif
#ifndef OPTICAL_GUIDES
#define OPTICAL_GUIDES 0
#endif
#ifndef VIEW_FOG_PASS
#define VIEW_FOG_PASS 0
#endif

#include "view_fog_record.slang"
func query_light(SpectralShadow light, WavelengthSample sample, PathStatus source,
                 lighting::EmitterPoint sample_point) -> SpectralPacket {
    if (!any(light.contribution > 0.))
        return SpectralPacket(0.);
    let spectral = source != PathStatus.Shadow;
    var shadow : MaterialHit = {source};
    if (spectral) {
        set_environment_query(shadow, sample);
        store_environment(shadow, light.contribution);
    }
    if (source == PathStatus.EmitterShadow)
        set_emitter_point(shadow, sample_point);
    RayDesc ray = {light.origin, 0., light.direction, light.limit};
    TraceRay(scene,
             SURFACE_RAY_FLAGS | RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH |
                 RAY_FLAG_SKIP_CLOSEST_HIT_SHADER,
             0xff, 0, 1, 0, ray, shadow);
    if (shadow.status != PathStatus.Miss)
        return SpectralPacket(0.);
    return spectral ? load_environment(shadow) : light.contribution;
}
func visible_light(SpectralShadow light, WavelengthSample sample, bool solar) -> SpectralPacket {
    return query_light(light, sample, solar ? PathStatus.SolarShadow : PathStatus.Shadow, {});
}
func visible_emitter(SpectralShadow light, WavelengthSample sample,
                     lighting::EmitterPoint sample_point) -> SpectralPacket {
    return query_light(light, sample, PathStatus.EmitterShadow, sample_point);
}

#include "path_stages.slang"
#if DISPERSION_PASS != 3
#if DISPERSION_PASS
#include "dispersion_boundary.slang"
#endif
#include "stage_dispatch.slang"
#include "stage_functions.slang"
#include "trace_specular_chain.slang"
#endif

void decode_hit(out MaterialHit hit, BuiltInTriangleIntersectionAttributes attr, bool emission_mis,
                bool chain) {
    hit = {};
    let instance = InstanceID();
    let primitive = PrimitiveIndex();
    let face = load_hit_face(instance, primitive, can_decode(mers::STATIC_GEOMETRY));
    hit.status = PathStatus.Scatter;
    let feature = world_feature(face);
    let translucent = (face.flags & TRANSLUCENT) != 0 && !feature;
    // 链在非介质表面终止，仅需识别介质和可穿过的光柱。离线光子仍需完整材质。
    if (chain && !translucent && !feature && !can_decode(mers::DIELECTRIC))
        return;
    let texel = emitter::MaterialSurface.decode(face, instance, primitive, attr.barycentrics);
    let triangle = emitter::load_hit_triangle(face, primitive);
    hit.endpoint = emitter::surface_point(triangle, attr.barycentrics);
#if OPTICAL_GUIDES
    // shooting 只在同一帧验证光路拓扑；这里的 TLAS 槽不作为跨帧稳定身份。
    hit.instance = instance;
    hit.quad = face.first_quad + face.quad;
#endif
    let view = -WorldRayDirection();
    let geometric =
        dot(hit.endpoint.normal, view) < 0. ? -hit.endpoint.normal : hit.endpoint.normal;
    if (feature && (face.flags & FEATURE_BEAM) != 0) {
        hit.status = PathStatus.Overlay;
        hit.color = emitter::rec2020(texel.texel.rgb) * texel.texel.a;
        return;
    }
    let entry =
        !feature && (translucent || can_decode(mers::DIELECTRIC)) ? dielectric::entry_at(texel) : 0;
    if (chain && !translucent && entry == 0)
        return;
    mers::Sample preset = {};
    if (translucent || entry != 0) {
        // 介质事件复用不透明 BSDF 的 thin 槽，保留单面接触标志，不增加 payload。
        hit.thin = float(translucent && (face.flags & SINGLE_SIDED) != 0);
        // 共面接缝的另一面可能在相邻 64³ 实例中，局部坐标从 0 变成 64。
        // triangle_point 只计本实例。为邻区平移取整和射线变换各留一个 64 格处的 ULP。
        if (hit.thin != 0.)
            hit.endpoint.offset += 2. * 64. * 1.1920928955078125e-7;
        // 上游提供绕序向外的封闭实体。与旧版 SolidBoundary
        // 一致，正面透射进入材质，背面透射进入空气。
#if OPTICAL_GUIDES
        hit.status = PathStatus.Dielectric;
        hit.ior = dot(hit.endpoint.normal, view) > 0.
                      ? ((entry >> 31) != 0 ? dielectric::WATER_IOR : 1.5)
                      : 1.;
        return;
#else
        float4 pigment;
        let transmitted =
            dielectric::boundary(texel, entry, dot(hit.endpoint.normal, view) > 0., pigment);
        hit.status = PathStatus.Dielectric;
        hit.ior = transmitted.w;
        hit.normal_or_extinction = transmitted.xyz;
        // 接缝只记录进入侧，双向都只保留体吸收，避免从两侧看见不同的涂层。
        if (dielectric::stained(entry) && hit.thin == 0.) {
            hit.roughness = dielectric::surface_coverage(pigment.a);
            hit.color = emitter::rec2020(pigment.rgb);
        }
        if (chain)
            return;
        if (can_decode(mers::MASK_EMISSION))
            preset = material_texel<true>(texel, face.flags, HIT_MATERIAL);
#endif
    } else if (!feature) {
        preset = emitter::hit_material(face, texel, HIT_MATERIAL);
    }
#if !OPTICAL_GUIDES
    hit.intensity = emitter::gain(face, instance, texel, preset, HIT_MATERIAL);
    if (emission_mis && hit.intensity > 0.) {
        hit.area =
            emitter::inverse_area_pdf(face, instance, primitive, attr.barycentrics, triangle);
        hit.instance = instance;
        hit.quad = face.first_quad + face.quad;
#if OFFLINE_PHOTONS
        hit.emission_mis = 1u + uint((face.flags & SINGLE_SIDED) != 0);
        if (hit.emission_mis == 2u && HitKind() != HIT_KIND_TRIANGLE_FRONT_FACE)
            hit.intensity = 0.;
#endif
    }
#endif
    if (hit.status == PathStatus.Scatter || hit.intensity > 0.)
        hit.color = emitter::rec2020(texel.texel.rgb);
    if (hit.status == PathStatus.Dielectric)
        return;
    let use_pbr = can_decode(mers::PRESET) && (!can_decode(mers::FALLBACK) || preset.valid);
    hit.ior = use_pbr ? 1. + 1.5 * preset.auxiliary.w : 0.;
    hit.metalness = !can_decode(mers::METALLIC)   ? 0.
                    : !can_decode(mers::NONMETAL) ? 1.
                                                  : preset.channels.x;
    hit.roughness = preset.channels.z;
    if (can_decode(mers::AUX)) {
        let roughness = float2(preset.channels.z, preset.auxiliary.z);
        let squared = roughness * roughness;
        hit.roughness = sqrt(sqrt(saturate(dot(squared, squared))));
    }
    hit.thin = can_decode(mers::SUBSURFACE) &&
                       (can_decode(mers::STATIC_GEOMETRY) || (face.flags >> 29) == 7)
                   ? preset.channels.w
                   : 0.;
    hit.normal_or_extinction =
        can_decode(mers::NORMAL) && preset.has_normal
            ? emitter::shading_normal(face, primitive, attr.barycentrics, geometric, view,
                                      preset.auxiliary.xy, texel, triangle)
            : geometric;
}

// closest-hit 只解码；积分器、旧吞吐、介质、光样本不进入 payload。
[shader("closesthit")] void closest_hit_main(inout MaterialHit hit,
                                             BuiltInTriangleIntersectionAttributes attr) {
#if VIEW_FOG_PASS
    hit.status = PathStatus.Scatter;
    hit.distance = RayTCurrent();
    return;
#else
    let emission_mis = hit.emission_mis != 0;
    let chain = hit.status == PathStatus.SpecularChain;
    decode_hit(hit, attr, emission_mis, chain);
    hit.distance = RayTCurrent();
#endif
}[shader("miss")] void miss_main(inout MaterialHit hit) {
#if !VIEW_FOG_PASS && !OPTICAL_GUIDES
    if (hit.status == PathStatus.EmitterShadow)
        hit.color = emitter_point(hit).radiance();
    if (hit.status == PathStatus.Scatter || hit.status == PathStatus.SolarShadow ||
        hit.status == PathStatus.EmitterShadow)
        evaluate_environment(hit);
#endif
    hit.status = PathStatus.Miss;
    hit.distance = RayTCurrent();
}

// 介质边界两面都参与追踪；叶片等遮罩保持逐纹素裁切。
[shader("anyhit")] func any_hit_main(inout hit : MaterialHit,
                                     attr : BuiltInTriangleIntersectionAttributes) {
    let instance = InstanceID();
    let primitive = PrimitiveIndex();
    let face = load_coverage_face(instance, primitive);
    bool beam = false, check_dielectric = false;
    var candidate = Candidate.SampleAlpha;
    if (world_feature(face)) {
        let casts_shadow = (face.flags & FEATURE_NO_SHADOW) == 0;
        let shadow = hit.status == PathStatus.Shadow || hit.status == PathStatus.SolarShadow ||
                     hit.status == PathStatus.EmitterShadow;
        beam = (face.flags & FEATURE_BEAM) != 0;
        if ((!casts_shadow && (shadow || VIEW_FOG_PASS != 0)) ||
            (beam && (HitKind() != HIT_KIND_TRIANGLE_FRONT_FACE || OPTICAL_GUIDES != 0))) {
            IgnoreHit();
            return;
        }
    } else if ((face.flags & TRANSLUCENT) != 0) {
        // 相邻介质的共面界面只接受进入侧；普通玻璃外壁仍须双面命中才能出射。
        if ((face.flags & SINGLE_SIDED) != 0 && HitKind() != HIT_KIND_TRIANGLE_FRONT_FACE)
            IgnoreHit();
        return;
    } else {
        candidate = classify_candidate(face.flags, CUTOUT);
        check_dielectric = face.check_dielectric && params.has_materials != 0;
        if (!check_dielectric && candidate == Candidate.SampleAlpha)
            candidate = cutout_bounds(face);
        if (candidate == Candidate.Accept)
            return;
        if (!check_dielectric && candidate == Candidate.Reject) {
            IgnoreHit();
            return;
        }
    }
    // 三条路径共用一处 UV 与 alpha 解码。拒绝的背面仍可能是纹素定义的介质出口。
    let sample = Surface<false, emitter::ATTRIBUTE_WORDS>.decode(face, instance, primitive,
                                                                 attr.barycentrics);
    let covered = beam ? sample.texel.a > 0. : sample.texel.a >= CUTOUT_ALPHA;
    if (candidate == Candidate.SampleAlpha && covered)
        return;
    if (check_dielectric && dielectric::entry_at(sample) != 0)
        return;
    IgnoreHit();
}

#if !OPTICAL_GUIDES && DISPERSION_PASS != 3
#include "path_vertex.slang"
#endif
#if DISPERSION_PASS
#include "dispersion_path.slang"
#else
#if !OPTICAL_GUIDES
func trace_path(uint frame)
    ->float3 {
    let sampler = path_sampler(frame);
#if PRIMARY_SPLIT
    // 同一像素两条路径共用相机点、波长包和已投影的视距雾；散射和灯光使用独立索引。
    let camera_sampler = path_sampler();
#else
    let camera_sampler = sampler;
#endif
#if RR_COLOR
    var ray = camera_ray(params.camera, 0.5 + params.rr_jitter);
#else
    var ray = camera_ray(params.camera, camera_sampler.sample_2d(CAMERA_JITTER));
#endif
    PathState path = {};
    path.wavelength_sample = wavelength_sample(camera_sampler);
    path.wavelengths = spectral::wavelengths(path.wavelength_sample.u);
    path.throughput = path.pdf_weights = SpectralPacket(1. / float(SPECTRAL_CHANNELS));
    let underwater = params.camera.origin.w != 0.;
    if (underwater)
        path.extinction = spectral::WATER_ABSORPTION;
    path.medium_ior = underwater ? dielectric::WATER_IOR : 1.;
    let initial_ior = path.medium_ior;
    SpectralPacket radiance = SpectralPacket(0.);
    // 首跳只切换提案，反弹、灯树和可见性查询共用一份循环体。
    [loop] for (uint bounce = 0; bounce < path_ray_limit(); ++bounce) {
        if (!trace_vertex(sampler, bounce, initial_ior, path, ray, radiance))
            break;
    }
    return spectral::sampled_to_linear_bt709(apply_view_fog(radiance), path.wavelengths,
                                             path.wavelength_sample.u);
}
#endif

#if RR_COLOR
[[vk::binding(11, 0)]] [[vk::image_format("rgba16f")]] RWTexture2D<float4> rr_noisy;
#endif

#if VIEW_FOG_PASS
#include "view_fog.slang"
#elif OPTICAL_GUIDES
#include "rr_guides.slang"
#else
#if PRIMARY_SPLIT
[[vk::binding(10, 0)]] RWStructuredBuffer<float4> primary_radiance;
#endif
[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
#if PRIMARY_SPLIT
    let index = pixel.y * DispatchRaysDimensions().x + pixel.x;
    let radiance = trace_path(params.frame * 2u + PRIMARY_SPLIT_LANE);
#else
    let radiance = trace_path(params.frame);
#endif
    let target = uint2(pixel.x, DispatchRaysDimensions().y - 1 - pixel.y);
#if PRIMARY_SPLIT
    if (PRIMARY_SPLIT_LANE == 0) {
        primary_radiance[index] = float4(radiance, 1.);
        return;
    }
    let linear = (primary_radiance[index].rgb + radiance) * 0.5;
#else
    let linear = radiance;
#endif
#if RR_COLOR
    // 两条首面路径先在有符号线性域求均值，最后才在 RR 的宽色域中执行 FP16 钳制。
    let wide = color::LinearBt709(linear).to_linear_bt2020().value();
    let v = select(isfinite(wide), clamp(wide, 0., 65504.), float3(0.));
    rr_noisy[pixel] = float4(v, 1.);
#elif !PRIMARY_SPLIT
    offline_pt::accumulate(film, target, uint2(params.history_frames, 0), linear);
#else
    film[target] = float4(linear, 1.);
#endif
}
#endif
#endif
