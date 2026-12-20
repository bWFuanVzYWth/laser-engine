import light_tree;
import emitter_alias;
import math_delta;
import dispersion;
import closure_reflection;

[[vk::binding(10, 0)]] RWByteAddressBuffer photons;
#if !PHOTON_EMIT && !PHOTON_PROBE
[[vk::binding(36, 0)]] RaytracingAccelerationStructure photon_bounds;
#endif

// 每槽使用原来的 16 字节连接区，外加 16 字节材质数据。探测点紧随其后。
func photon_material_base() -> uint {
    return params.iteration.cache.w + vcm::VCM_BOUNDS_BYTES * params.iteration.cache.z;
}

func probe_base() -> uint {
    return photon_material_base() + 16u * params.iteration.cache.z;
}

// 发射仍从 16 点组采样。扩大求密度的范围，减少只落在本组圆盘外的高权重光子。
static const uint SUN_PDF_PROBES = 256u;

// 光路编号确定太阳提议和灯树查询点。相机配对时恢复相同条件，
// 发射、直接连接与命中光源共用该密度，合并使用光子自身的前缀。
struct EmissionGuide {
    uint index, count;
    float4 target;
};

func emission_guide(uint path, uint count) -> EmissionGuide {
    if (params.probe_count == 0u)
        return {0u, 0u, float4(params.camera.origin.xyz, 0.)};
    let index = path % params.probe_count;
    let point = asfloat(photons.Load4(probe_base() + 16u * index));
    // 每次遍历探测数组都重新分块。探测点或本轮光路先用尽时，尾块只计实际分配的光路。
    let offset = index % SUN_PDF_PROBES;
    let remaining = min(params.probe_count - index, count - path);
    return {index, min(SUN_PDF_PROBES, offset + remaining),
            point.w > 0. ? point : float4(params.camera.origin.xyz, 0.)};
}

// 四个可见光 CDF 分层共享随机数，每个波长拥有连续的一段光路。
// 分层内的引导、VC 配对、VM 归一化和 MIS 一律使用本层的路径数。
struct PhotonBand {
    uint first, count;
    float u;
    float shift;
};

func photon_width() -> uint {
    return (vcm_camera_mode() & SINGLE_WAVE) != 0u ? 1u : 4u;
}

func photon_band(uint lane) -> PhotonBand {
    let n = params.iteration.cache.x;
    let frame = params.iteration.frame;
    let u = offline_pt::PathSampler::shared_wavelength(frame.xz, frame.w);
    if (photon_width() == 1u)
        return {0u, n, u, 0.};
    let base = n >> 2u;
    let extra = n & 3u;
    return {lane * base + min(lane, extra), base + uint(lane < extra),
            min((float(lane) + u) * 0.25, asfloat(0x3f7fffffu)),
            (float(lane) * 2. - 3.) * (params.scene_extent.y + 1.)};
}

func launch_band(uint path) -> PhotonBand {
    let n = params.iteration.cache.x;
    uint lane = 0u;
    [unroll] for (uint i = 1u; i < 4u; ++i) lane += uint(path >= i * (n >> 2u) + min(i, n & 3u));
    return photon_band(lane);
}

struct PhotonWave {
    WavelengthSample key;
    SpectralPacket nm;
    float glass_ior, water_ior;

    // 目标介质仍以 d 线 IOR 标识。先识别水的吸收谱，再用本轮的 IOR 折射。
    func ior(float nd) -> float {
        return nd == dielectric::WATER_IOR ? water_ior : (nd == 1.5 ? glass_ior : nd);
    }
};

func photon_wave(float u) -> PhotonWave {
    WavelengthSample key = {u};
    let nm = spectral::wavelengths(key.u);
    let wavelength = packet_lane(nm, 0);
    // 缺少材质实测数据，沿用 spectral_caustics 两个场景的 Abbe 数。
    const uint FIXED_IOR = 1u << 2;
    let scale = (params.vcm_diagnostics & FIXED_IOR) == 0u ? 1. : 0.;
    return {key, nm, openpbr::cauchy_ior(1.5, 64.2, scale, wavelength),
            openpbr::cauchy_ior(dielectric::WATER_IOR, 55.8, scale, wavelength)};
}

struct PhotonMedium {
    float ior, extinction;
};

func photon_medium(float4 medium, PhotonWave wave) -> PhotonMedium {
    let sigma = medium_extinction(medium.xyz, medium.w);
    return {wave.ior(medium.w), packet_lane(spectral::evaluate_coefficient(sigma, wave.nm), 0)};
}

struct PhotonLamp {
    pt::TriangleEndpoint point;
    float density, conditional_area_pdf;
#if PHOTON_EMIT
    float radiance;
    uint instance, quad;
    bool sided;
    uint medium;
#else
    lighting::EmitterPoint emitter;
    bool sided;
#endif
};

func photon_lamp_point(light_tree::LightSample light, offline_pt::PathSampler rng, uint depth,
                       PhotonWave wave) -> PhotonLamp {
    PhotonLamp lamp = {};
    if (light.pmf <= 0.)
        return lamp;
    var q = rng.sample_2d(1u, depth);
    let face = load_face(light.instance, 2u * light.quad);
    UvSelection mapping;
    let uv_pdf = emitter_alias::proposal<true>(face, light.instance, q, rng.sample_2d(2u, depth),
                                               rng.sample_2d(3u, depth), mapping);
    let first = q.x >= q.y;
    let bary = first ? float2(q.x - q.y, q.y) : float2(q.x, q.y - q.x);
    let b = first ? light.b : light.c;
    let c = first ? light.c : light.d;
    let twice_area = length(cross(b - light.a, c - light.a));
    if (!(uv_pdf > 0. && twice_area > 0.))
        return lamp;
    lamp.point = pt::triangle_endpoint(light.a, b, c, bary);
    lamp.point.normal *= light.winding;
    lamp.sided = (light.userData & SINGLE_SIDED) != 0;
#if PHOTON_EMIT
    lamp.medium = (light.userData & 0x1ffffffu) | ((light.userData >> 26u) << 25u);
#endif
    lamp.conditional_area_pdf = uv_pdf / twice_area;
    lamp.density = light.pmf * lamp.conditional_area_pdf;
#if PHOTON_EMIT
    lamp.instance = light.instance;
    lamp.quad = light.quad;
    let rgb =
        emitter::radiance(face, light.instance, 2u * light.quad + uint(!first), bary, mapping);
    lamp.radiance = packet_lane(spectral::emission(rgb, wave.nm), 0);
#else
    // 相机端仅传递原提案的三角形和重心坐标，可见后由 EmitterShadow 取发光谱。
    lamp.emitter = {light.instance, 2u * light.quad + uint(!first), bary};
#endif
    return lamp;
}

func photon_sample_lamp(float3 reference, offline_pt::PathSampler rng, uint depth, PhotonWave wave)
    -> PhotonLamp {
    return photon_lamp_point(light_tree::select_light_bits(reference, rng.sample_bits(0u, depth)),
                             rng, depth, wave);
}

func photon_emission_pdf(float cosine, bool sided) -> float {
    return (sided ? max(cosine, 0.) : 0.5 * abs(cosine)) * math::FRAC_1_PI;
}

func photon_sun_fraction() -> float {
    if (!(params.air.sun_enabled > 0. && params.air.disk > 0.))
        return 0.;
    return light_tree::has_lights() ? 0.5 : 1.;
}

func photon_in_sun(float3 direction) -> bool {
    let chord = direction - params.sun;
    return direction.y > params.air.horizon && dot(chord, chord) <= 2. * params.air.disk;
}

// 太阳投影平面采用固定世界尺度，半宽随场景范围变化。
static const float PHOTON_SUN_CAUCHY_SCALE = 32.;

struct SunPlane {
    float3 origin, u, v;
    float2 extent, camera_uv, lower, angle_span;
};

func photon_sun_plane(float3 toward_sun) -> SunPlane {
    let basis = openpbr::kernel::frame_from_normal(toward_sun);
    let u = openpbr::kernel::to_world(basis, float3(1., 0., 0.));
    let v = openpbr::kernel::to_world(basis, float3(0., 1., 0.));
    let half_extent = params.scene_extent.xyz;
    let center = params.scene_center;
    let margin = max(max(half_extent.x, max(half_extent.y, half_extent.z)) * 1e-5, 1e-3);
    let extent = float2(dot(abs(u), half_extent), dot(abs(v), half_extent)) + margin;
    let forward = dot(abs(toward_sun), half_extent) + margin;
    let camera = params.camera.origin.xyz - center;
    let camera_uv = float2(dot(camera, u), dot(camera, v));
    let lower = (-extent - camera_uv) / PHOTON_SUN_CAUCHY_SCALE;
    let upper = (extent - camera_uv) / PHOTON_SUN_CAUCHY_SCALE;
    // 两个反正切的差用 atan2 求值，避免相机投影落在矩形外时消减有效位。
    let angle_span = atan2(2. * extent / PHOTON_SUN_CAUCHY_SCALE, 1. + lower * upper);
    return {center + toward_sun * forward, u, v, extent, camera_uv, lower, angle_span};
}

func photon_sun_base_pdf(SunPlane plane, float2 uv) -> float {
    if (any(abs(uv) > plane.extent))
        return 0.;
    let t = (uv - plane.camera_uv) / PHOTON_SUN_CAUCHY_SCALE;
    let inv_pdf = PHOTON_SUN_CAUCHY_SCALE * plane.angle_span * (1. + t * t);
    return rcp(inv_pdf.x * inv_pdf.y);
}

func photon_sun_launch_pdf(SunPlane plane, float2 uv, EmissionGuide guide) -> float {
    let fallback = photon_sun_base_pdf(plane, uv);
    if (params.probe_count == 0u)
        return fallback;
    let first = guide.index - guide.index % SUN_PDF_PROBES;
    float sum = 0.;
    [loop] for (uint i = 0u; i < guide.count; i += vcm::PROBE_GROUP) {
        let address = probe_base() + 16u * (first + i);
        let mix = vcm::SunGuide(address, plane.origin, plane.u, plane.v);
        // 最后一组可能只分到部分光路，但每条仍会从完整的 16 个圆盘中采样。
        let paths = min(vcm::PROBE_GROUP, guide.count - i);
        sum += float(paths) * mix.pdf(photons, uv, fallback);
    }
    return sum / float(guide.count);
}

func photon_sun_first_pdf(pt::SurfacePoint point, float3 toward_sun, EmissionGuide guide) -> float {
    let plane = photon_sun_plane(toward_sun);
    let offset = point.position - plane.origin;
    let uv = float2(dot(offset, plane.u), dot(offset, plane.v));
    return photon_sun_launch_pdf(plane, uv, guide) * abs(dot(point.normal, toward_sun));
}

func photon_solar_radiance(PhotonWave wave) -> float {
    let value = params.air.sky_scale > 0.
                    ? spectral::native_spectrum(params.air.solar_spectrum, wave.nm)
                    : spectral::emission(float3(params.air.simple_sun), wave.nm);
    return packet_lane(value, 0);
}

func photon_spawn(pt::SurfacePoint point, float3 direction) -> RayDesc {
    return {pt::offset_origin(point, direction), 0., direction, lighting::FAR_DISTANCE};
}

func photon_trace(RayDesc ray, PhotonWave wave, PhotonMedium medium, float sun_weight,
                  inout float beta, inout float radiance, bool eye) -> MaterialHit {
    MaterialHit hit = {};
    [loop] for (uint overlay = 0; overlay < 32u; ++overlay) {
        hit.status = eye ? PathStatus.Scatter : PathStatus.LightPath;
        hit.emission_mis = uint(eye);
        set_environment_query(hit, wave.key, sun_weight);
        trace_material(ray, hit);
        let attenuation = exp(-medium.extinction * hit.distance);
        if (hit.status == PathStatus.Overlay) {
            if (eye && vcm_output(VcmTerm.Environment))
                radiance +=
                    beta * attenuation * packet_lane(spectral::emission(hit.color, wave.nm), 0);
            ray.TMin = asfloat(asuint(hit.distance) + 1u);
            continue;
        }
        beta *= attenuation;
        if (eye && vcm_output(VcmTerm.Environment) && hit.status == PathStatus.Miss)
            radiance += beta * packet_lane(load_environment(hit), 0);
        return hit;
    }
    beta = 0.;
    return hit;
}

struct PhotonBsdf {
    float response, pdf, reverse;
};

enum PhotonEvaluation {
    Eye,
    Light,
    Chain
};

func photon_evaluate(PreparedSurface prepared, float3 outgoing, PhotonEvaluation mode)
    -> PhotonBsdf {
    let p = prepared.point;
    let frame = openpbr::kernel::frame_from_normal(p.normal);
    let wi = openpbr::kernel::to_local(frame, p.view);
    let wo = openpbr::kernel::to_local(frame, outgoing);
    let g = p.endpoint.normal;
    if (!(dot(g, p.view) * dot(g, outgoing) * wo.z > 0.))
        return {};
    let f = openpbr::hwss::evaluate(wi, wo, prepared.bsdf);
    let response = packet_lane(f.response, 0);
    if (!(response > 0.))
        return {};
    if (mode == PhotonEvaluation.Chain)
        return {response, 0., 0.};
    let reverse = openpbr::hwss::reverse_pdf(EnergyLut(), wi, wo, prepared.bsdf, false);
    let correction = mode == PhotonEvaluation.Light
                         ? pt::importance_shading_normal_factor(p.view, outgoing, g, p.normal)
                         : 1.;
    return {response * correction, packet_lane(f.pdf, 0), packet_lane(reverse, 0)};
}

struct PhotonScatter {
    float3 direction;
    float beta, pdf, reverse;
    bool delta;
};

func photon_dielectric<let mode : openpbr::TransportMode>(MaterialHit hit, float3 view,
                                                          PhotonWave wave, float u, float beta,
                                                          inout PhotonMedium medium)
    -> PhotonScatter {
    PhotonScatter result = {};
    let g = hit.endpoint.normal;
    if (hit.thin != 0. && medium.ior == wave.glass_ior && hit.ior == 1.5) {
        float3 outgoing;
        float weight, pdf;
        let transmitted = dielectric::scatter(-view, g, 0., u, false, true, outgoing, weight, pdf,
                                              wave.glass_ior);
        if (transmitted)
            medium = photon_medium(float4(hit.normal_or_extinction, hit.ior), wave);
        // 两侧等折射率，正反方向余弦相同，概率质量相同，eta 因子相消。
        result = {outgoing, beta * weight, pdf, pdf, true};
    } else {
        let frame = openpbr::kernel::frame_from_normal(dot(g, view) > 0. ? g : -g);
        let wi = openpbr::kernel::to_local(frame, view);
        let fresnel = openpbr::closure::dielectric_fresnel(wave.ior(hit.ior) / medium.ior);
        let proposal = openpbr::kernel::refractive_delta_sample<false, mode>(
            wi, u, fresnel, openpbr::kernel::LOBE_ALL);
        if (!(proposal.pdf > 0.))
            return result;
        let transmitted = proposal.wo.z < 0.;
        let reverse =
            openpbr::kernel::refractive_delta_mass(proposal.wo, fresnel, openpbr::kernel::LOBE_ALL);
        if (transmitted) {
            beta *= packet_lane(pigment_filter(hit, wave.nm), 0);
            medium = photon_medium(float4(hit.normal_or_extinction, hit.ior), wave);
        }
        result = {openpbr::kernel::to_world(frame, proposal.wo),
                  beta * proposal.response.value.x / proposal.pdf, proposal.pdf,
                  transmitted ? reverse.y : reverse.x, true};
    }
    return result;
}

func photon_scatter<let mode : openpbr::TransportMode>(MaterialHit hit, float3 view,
                                                       PreparedSurface prepared, PhotonWave wave,
                                                       offline_pt::PathSampler rng, uint depth,
                                                       float beta, float roulette_scale,
                                                       inout PhotonMedium medium) -> PhotonScatter {
    PhotonScatter result = {};
    let importance = mode == openpbr::TransportMode.Importance;
    let g = hit.endpoint.normal;
    if (hit.status == PathStatus.Dielectric) {
        result = photon_dielectric<mode>(hit, view, wave, rng.sample_1d(1u, depth), beta, medium);
    } else {
        let frame = openpbr::kernel::frame_from_normal(prepared.point.normal);
        let wi = openpbr::kernel::to_local(frame, view);
        let u = float3(rng.sample_2d(0u, depth), rng.sample_1d(1u, depth));
        let sample = openpbr::hwss::sample(wi, u, prepared.bsdf);
        let f = sample.value;
        let pdf = packet_lane(f.pdf, 0);
        if (!(pdf > 0.))
            return result;
        let events = openpbr::kernel::to_bsdf_event_flags(f.flags);
        let delta = (events & openpbr::DISCRETE) != 0;
        let outgoing = normalize(openpbr::kernel::to_world(frame, sample.direction));
        if (!openpbr::kernel::geometric_event_support(g, view, outgoing, events))
            return result;
        let reverse =
            openpbr::hwss::reverse_pdf(EnergyLut(), wi, sample.direction, prepared.bsdf, delta);
        let correction = importance ? pt::importance_shading_normal_factor(view, outgoing, g,
                                                                           prepared.point.normal)
                                    : 1.;
        result = {outgoing, beta * packet_lane(f.response, 0) * correction / pdf, pdf,
                  packet_lane(reverse, 0), delta};
    }
    if (!(result.beta > 0.) || !isfinite(result.beta))
        return {};
    if (depth >= params.roulette_start) {
        let eta2 = medium.ior * medium.ior;
        let compensated = result.beta * roulette_scale * (importance ? rcp(eta2) : eta2);
        let survival = sqrt(saturate(compensated));
        result.beta = rng.sample_1d(2u, depth) < survival ? result.beta / survival : 0.;
    }
    return result;
}

func photon_connectible(MaterialHit hit, PreparedSurface surface) -> bool {
    return hit.status == PathStatus.Scatter &&
           !(surface.bsdf.metalness == 1. && surface.bsdf.ior > 0. && surface.bsdf.alpha < 1e-4);
}

#if PHOTON_EMIT
// 发光面与整格玻璃相接时，相机从玻璃中直接命中灯面。反向路径也从玻璃中
// 出发，没有额外的空气界面、颜料或透射事件。
func launch_medium(PhotonLamp lamp, float3 direction, PhotonWave wave) -> PhotonMedium {
    if ((lamp.medium & (1u << 28)) == 0u || dot(lamp.point.normal, direction) <= 0.)
        return PhotonMedium(1., 0.);
    SurfaceSample sample = {};
    sample.pixel = int2(lamp.medium & 0x3fffu, (lamp.medium >> 14) & 0x3fffu);
    float4 pigment;
    return photon_medium(dielectric::boundary(sample, dielectric::entry_at(sample), true, pigment),
                         wave);
}

struct PhotonLaunch {
    RayDesc ray;
    PhotonLamp lamp;
    float beta, trace_pdf, first_pdf;
    bool sun;
};

func photon_launch(uint path, uint2 frame, uint seed, offline_pt::PathSampler rng, PhotonWave wave,
                   EmissionGuide guide) -> PhotonLaunch {
    let choice = offline_pt::PathSampler::light_path(path, frame, seed ^ 0xa2b4ef16u);
    let lamp_rng = offline_pt::PathSampler::light_path(path, frame, seed ^ 0xc1b94193u);
    let sun_fraction = photon_sun_fraction();
    let emit_sun = rng.sample_1d(2u, 0u) < sun_fraction;
    RayDesc ray = {};
    PhotonLamp lamp = {};
    float beta = 0., trace_pdf = 0., first_pdf = 0.;
    if (emit_sun) {
        let solar = sampling::Sobol::light_path(path, frame, seed ^ 0xd9813c7bu);
        let direction = lighting::sun_direction(params.sun, solar, 0u);
        if (photon_in_sun(direction)) {
            let plane = photon_sun_plane(direction);
            let random = rng.sample_2d(3u, 0u);
            let angle = atan(plane.lower) + random * plane.angle_span;
            var uv = clamp(plane.camera_uv + PHOTON_SUN_CAUCHY_SCALE * tan(angle), -plane.extent,
                           plane.extent);
            if (params.probe_count > 0u) {
                let first = guide.index - guide.index % vcm::PROBE_GROUP;
                let mix = vcm::SunGuide(probe_base() + 16u * first, plane.origin, plane.u, plane.v);
                uv = mix.sample(photons, choice.sample_1d(0u, 0u), random, uv);
            }
            ray = {plane.origin + uv.x * plane.u + uv.y * plane.v, 0., -direction,
                   lighting::FAR_DISTANCE};
            trace_pdf = sun_fraction * lighting::sun_pdf();
            first_pdf = photon_sun_launch_pdf(plane, uv, guide);
            beta = photon_solar_radiance(wave) / (trace_pdf * first_pdf);
        }
    } else {
        lamp = photon_sample_lamp(guide.target.xyz, lamp_rng, 0u, wave);
        trace_pdf = (1. - sun_fraction) * lamp.density;
        if (lamp.radiance > 0. && trace_pdf > 0.) {
            let u = rng.sample_2d(0u, 0u);
            let phi = 2. * math::PI * u.y;
            let cone = vcm::EmissionCone(lamp.point.position, guide.target);
            let aimed = cone.width > 0. && choice.sample_bits(0u, 0u) < 0x80000000u;
            let side = lamp.sided || rng.sample_bits(1u, 0u) < 0x80000000u ? 1. : -1.;
            let basis =
                openpbr::kernel::frame_from_normal(aimed ? cone.axis : lamp.point.normal * side);
            let cosine = aimed ? 1. - cone.width * u.x : sqrt(1. - u.x);
            let direction = openpbr::kernel::to_world(
                basis,
                float3(sqrt(max(0., 1. - cosine * cosine)) * float2(cos(phi), sin(phi)), cosine));
            let projected = dot(lamp.point.normal, direction);
            let cosine_pdf = photon_emission_pdf(projected, lamp.sided);
            first_pdf = cone.pdf(direction, cosine_pdf);
            if (cosine_pdf > 0. && first_pdf > 0.)
                beta = lamp.radiance * abs(projected) / (trace_pdf * first_pdf);
            ray = photon_spawn(pt::surface_point(lamp.point), direction);
        }
    }
    return PhotonLaunch(ray, lamp, beta, trace_pdf, first_pdf, emit_sun);
}
#endif
