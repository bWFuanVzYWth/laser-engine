import mers_hwss;
import spectrum_packet;
#include "spectrum_config.slangh"
import hwss;
import compact_lobes;
import compact_opaque;
import contract_sample;
import mers;
import contract_surface;
import math_frame;
import opaque_evaluate;
import opaque_lobes;
import contract_flags;
import service_conversion;
import opaque_sample;
import opaque_state;
import service_sample;
import service_sanitization;
import materials;
import brdf;
import camera;
import math;
import color;
import emitter;
import dielectric;
import lighting;
import material_trace;
import pt;
import sampling;
import surface;

import offline_pt;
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
#include "stage_contracts.slang"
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
    if (spectral)
        set_environment_query(shadow, sample);
    if (source == PathStatus.EmitterShadow)
        set_emitter_point(shadow, sample_point);
    RayDesc ray = {light.origin, 0., light.direction, light.limit};
    TraceRay(scene,
             SURFACE_RAY_FLAGS | RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH |
                 RAY_FLAG_SKIP_CLOSEST_HIT_SHADER,
             0xff, 0, 1, 0, ray, shadow);
    if (shadow.status != PathStatus.Miss)
        return SpectralPacket(0.);
    return spectral ? light.contribution * load_environment(shadow) : light.contribution;
}
func visible_light(SpectralShadow light, WavelengthSample sample = {}, bool solar = false)
    -> SpectralPacket {
    return query_light(light, sample, solar ? PathStatus.SolarShadow : PathStatus.Shadow, {});
}
func visible_emitter(SpectralShadow light, WavelengthSample sample,
                     lighting::EmitterPoint sample_point) -> SpectralPacket {
    return query_light(light, sample, PathStatus.EmitterShadow, sample_point);
}

#include "path_stages.slang"
#include "stage_dispatch.slang"
#include "stage_functions.slang"
#include "trace_specular_chain.slang"

void decode_hit(out MaterialHit hit, BuiltInTriangleIntersectionAttributes attr,
                bool emission_mis) {
    hit = {};
    let instance = InstanceID();
    let primitive = PrimitiveIndex();
    let face = load_hit_face(instance, primitive, can_decode(mers::STATIC_GEOMETRY));
    let texel = emitter::MaterialSurface.decode(face, instance, primitive, attr.barycentrics);
    hit.status = PathStatus.Scatter;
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
    let feature = world_feature(face);
    if (feature && (face.flags & FEATURE_BEAM) != 0) {
        hit.status = PathStatus.Overlay;
        hit.color = emitter::rec2020(texel.texel.rgb) * texel.texel.a;
        return;
    }
    let translucent = (face.flags & TRANSLUCENT) != 0 && !feature;
    let entry =
        !feature && (translucent || can_decode(mers::DIELECTRIC)) ? dielectric::entry_at(texel) : 0;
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
        let transmitted = dot(hit.endpoint.normal, view) > 0. ? dielectric::interior(texel, entry)
                                                              : dielectric::AIR;
        hit.status = PathStatus.Dielectric;
        hit.ior = transmitted.w;
        hit.normal_or_extinction = transmitted.xyz;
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
    let r2 = preset.channels.z * preset.channels.z;
    let d2 = preset.auxiliary.z * preset.auxiliary.z;
    hit.roughness =
        can_decode(mers::AUX) ? sqrt(sqrt(saturate(r2 * r2 + d2 * d2))) : preset.channels.z;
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
    // 镜面链命中不透明静态面立即停止。保留显式透明面、可能由纹素决定的介质和光柱。
    // 离线光子也从光源侧出发，但仍需完整材质，不能走这条捷径。
    if (hit.status == PathStatus.SpecularChain && can_decode(mers::STATIC_GEOMETRY) &&
        !can_decode(mers::DIELECTRIC)) {
        let face = load_hit_face(InstanceID(), PrimitiveIndex(), true);
        if ((face.flags & TRANSLUCENT) == 0 && !world_feature(face)) {
            hit.status = PathStatus.Scatter;
            return;
        }
    }
    let emission_mis = hit.emission_mis != 0;
    decode_hit(hit, attr, emission_mis);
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
    if (world_feature(face)) {
        let casts_shadow = (face.flags & FEATURE_NO_SHADOW) == 0;
        let shadow = hit.status == PathStatus.Shadow || hit.status == PathStatus.SolarShadow ||
                     hit.status == PathStatus.EmitterShadow;
        let beam = (face.flags & FEATURE_BEAM) != 0;
        if ((!casts_shadow && (shadow || VIEW_FOG_PASS)) ||
            (beam && (HitKind() != HIT_KIND_TRIANGLE_FRONT_FACE || OPTICAL_GUIDES))) {
            IgnoreHit();
            return;
        }
        let alpha =
            emitter::MaterialSurface.decode(face, instance, primitive, attr.barycentrics).texel.a;
        if (beam ? alpha <= 0. : alpha < CUTOUT_ALPHA)
            IgnoreHit();
        return;
    }
    // 相邻介质的共面界面只接受进入侧；普通玻璃外壁仍须双面命中才能出射。
    if ((face.flags & TRANSLUCENT) != 0) {
        if ((face.flags & SINGLE_SIDED) != 0 && HitKind() != HIT_KIND_TRIANGLE_FRONT_FACE)
            IgnoreHit();
        return;
    }
    let candidate = classify_candidate(face.flags, CUTOUT);
    if (candidate == Candidate.Accept)
        return;
    if (face.check_dielectric && params.has_materials != 0) {
        // alpha、图集来源和像素坐标共享一次 UV 解码。覆盖标志中的 RGB 不参与这三项。
        let sample = Surface<false, emitter::ATTRIBUTE_WORDS>.decode(face, instance, primitive,
                                                                     attr.barycentrics);
        if ((candidate == Candidate.SampleAlpha && sample.texel.a >= CUTOUT_ALPHA) ||
            dielectric::entry_at(sample) != 0)
            return;
    } else if (candidate == Candidate.SampleAlpha &&
               cutout_covered<emitter::ATTRIBUTE_WORDS>(face, instance, primitive,
                                                        attr.barycentrics)) {
        return;
    }
    IgnoreHit();
}

#if !OPTICAL_GUIDES
#include "path_vertex.slang"
func trace_path(uint frame) -> float3 {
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
    let medium = params.camera.origin.w != 0. ? dielectric::water() : dielectric::AIR;
    path.extinction = medium_extinction(medium.xyz, medium.w);
    path.medium_ior = medium.w;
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
