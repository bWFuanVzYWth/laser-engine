#include "photon_workspace.inc.slang"

static const uint VCM_VERTEX_BYTES = 80u;

func vcm_address(uint slot) -> uint {
    return KEY_BYTES * params.sppm.y + VCM_VERTEX_BYTES * slot;
}

struct MergeDisk {
    float radius, radius_squared, inverse_cell_width, eta, eta_squared;

    __init() {
        let iteration = float(params.frame.x) + 4294967296. * float(params.frame.z) + 1.;
        let base = asfloat(params.sppm.z);
        radius = base * pow(iteration, -1. / 6.);
        radius_squared = radius * radius;
        // 保持网格坐标在宿主已验证的 int32 范围内，查询半径继续收缩。
        inverse_cell_width = rcp(2. * max(radius, base * 0.25));
        eta = math::PI * radius_squared * float(params.sppm.x);
        eta_squared = eta * eta;
    }
};

func vcm_prefix(offline_pt::vcm::Prefix prefix, End previous, End next, Wavelength wave,
                float forward) -> offline_pt::vcm::Prefix {
    let delta = previous.material >= GLASS;
    let outgoing = -next.incoming;
    float reverse;
    if (delta) {
        let n = WATER_CAUSTIC ? previous.shading_normal : previous.point.normal;
        let frame = openpbr::kernel::frame_from_normal(n);
        let wi = openpbr::kernel::to_local(frame, previous.incoming);
        let wo = openpbr::kernel::to_local(frame, outgoing);
        let eta = wave.glass_ior;
        let fresnel = openpbr::kernel::SpecularFresnel(eta, eta, float3(1.));
        let masses = openpbr::kernel::refractive_delta_mass(wo, fresnel, openpbr::kernel::LOBE_ALL);
        reverse = wi.z * wo.z < 0. ? masses.y : masses.x;
    } else {
        reverse = diffuse_pdf(previous, outgoing, previous.incoming, wave);
    }
    let edge = next.point.position - previous.point.position;
    let cosine_in = abs(dot(next.point.normal, next.incoming));
    let cosine_out = abs(dot(previous.point.normal, outgoing));
    return prefix.advance(forward, reverse, cosine_out, cosine_in, dot(edge, edge), delta);
}

#if defined(VCM_EMIT)
func trace_light_vertices(uint path, Wavelength wave, float light_area, MergeDisk disk) {
    let rng = offline_pt::PathSampler(uint2(path & 1023u, path >> 10u), params.frame.xz,
                                      params.frame.w ^ 0xe825a4d7u, 64u);
    var light = start_light(rng, light_area, wave);
    var prefix : offline_pt::vcm::Prefix = {};
    if (light.material != MISS)
        prefix = offline_pt::vcm::Prefix.from_light(light.pdf, light.previous_jacobian, light_area);

    // 每条发射路径独占各深度的槽。排序会把无效槽排到末尾。
    [loop] for (uint depth = 1u; depth <= params.frame.y; ++depth) {
        let slot = (depth - 1u) * params.sppm.x + path;
        let address = vcm_address(slot);
        var key = MISS;
        if (light.material < LIGHT && light.beta > 0. && reflectance(light.material, wave) > 0.) {
            let point = light.point;
            workspace.Store4(address, asuint(float4(point.position, light.beta)));
            workspace.Store4(address + 16u, asuint(float4(point.normal, point.base_offset)));
            workspace.Store4(address + 32u, uint4(asuint(light.incoming), light.material));
            workspace.Store3(address + 48u, asuint(point.traversal_weight));
            workspace.Store4(address + 64u,
                             uint4(asuint(prefix.adjacent), asuint(prefix.connections),
                                   asuint(prefix.merges), depth));
            key = offline_pt::sppm::cell_key(
                offline_pt::sppm::cell(point.position, disk.inverse_cell_width));
        } else {
            workspace.Store(address + 44u, MISS);
        }
        workspace.Store2(KEY_BYTES * slot, uint2(key, slot));

        if (depth < params.frame.y && light.material != MISS && light.material != LIGHT &&
            light.beta > 0.) {
            float pdf;
            let next = advance_sampled<openpbr::TransportMode.Importance>(
                light, wave, rng, depth + 1u, PhotonProposal(), pdf);
            if (next.material != MISS && next.beta > 0.)
                prefix = vcm_prefix(prefix, light, next, wave, pdf);
            light = next;
        } else {
            light.material = MISS;
        }
    }
}

[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let size = DispatchRaysDimensions().xy;
    let disk = MergeDisk();
    let wave = pass_wavelength().material;
    let area = length(cross(params.light_u.xyz, params.light_v.xyz));
    for (uint path = pixel.y * size.x + pixel.x; path < params.sppm.x; path += size.x * size.y)
        trace_light_vertices(path, wave, area, disk);
}
#else
func square_pdf(float value) -> float {
    return value * value;
}

func vcm_hit(End eye, offline_pt::vcm::Prefix prefix, Wavelength wave, float inverse_area,
             MergeDisk disk) -> float {
    let directional = emission_pdf(eye.point.normal, eye.incoming);
    if (!(directional > 0.))
        return 0.;
    let competitors =
        square_pdf(inverse_area) * prefix.adjacent +
        square_pdf(inverse_area * directional) * prefix.connection_ratio(disk.eta_squared);
    return eye.beta * wave.emission * power_weight(competitors);
}

func vcm_direct(End eye, offline_pt::vcm::Prefix prefix, pt::TriangleEndpoint lamp, Wavelength wave,
                float area, MergeDisk disk) -> float {
    let edge = lamp.position - eye.point.position;
    let distance_squared = dot(edge, edge);
    if (!(distance_squared > 0.))
        return 0.;
    let direction = edge * rsqrt(distance_squared);
    let eye_cosine = dot(normal(eye, eye.incoming), direction);
    let lamp_cosine = dot(lamp.normal, -direction);
    let emission = emission_pdf(lamp.normal, -direction);
    if (!(eye_cosine > 0. && lamp_cosine > 0. && emission > 0.) || !visible(eye.point, lamp))
        return 0.;
    let geometry = lamp_cosine / distance_squared;
    let forward = diffuse_pdf(eye, eye.incoming, direction, wave);
    let reverse = diffuse_pdf(eye, direction, eye.incoming, wave);
    let competitors = square_pdf(area * geometry * forward) +
                      square_pdf(emission * eye_cosine / distance_squared) *
                          prefix.connection_sum(disk.eta_squared, reverse);
    return eye.beta * reflectance(eye.material, wave) * wave.emission *
           (eye_cosine * math::FRAC_1_PI * area * geometry) * power_weight(competitors);
}

func vcm_connect(End eye, offline_pt::vcm::Prefix eye_prefix, uint slot, Wavelength wave,
                 MergeDisk disk) -> float {
    let address = vcm_address(slot);
    let incoming_material = workspace.Load4(address + 32u);
    if (incoming_material.w == MISS)
        return 0.;
    let position_beta = asfloat(workspace.Load4(address));
    let normal_offset = asfloat(workspace.Load4(address + 16u));
    var light : End = {};
    light.point.position = position_beta.xyz;
    light.point.normal = normal_offset.xyz;
    light.incoming = asfloat(incoming_material.xyz);
    light.material = incoming_material.w;
    let edge = light.point.position - eye.point.position;
    let distance_squared = dot(edge, edge);
    if (!(distance_squared > 0.))
        return 0.;
    let direction = edge * rsqrt(distance_squared);
    let eye_cosine = cosine_pdf(normal(eye, eye.incoming), direction);
    let light_cosine = cosine_pdf(normal(light, light.incoming), -direction);
    if (!(eye_cosine > 0. && light_cosine > 0.))
        return 0.;
    light.point.base_offset = normal_offset.w;
    light.point.traversal_weight = asfloat(workspace.Load3(address + 48u));
    if (!visible(eye.point, light.point))
        return 0.;

    let terms = asfloat(workspace.Load3(address + 64u));
    let light_prefix = offline_pt::vcm::Prefix(terms.x, terms.y, terms.z);
    let from_eye = diffuse_pdf(eye, eye.incoming, direction, wave) *
                   pt::surface_density_jacobian(edge, light.point.normal);
    let from_light = diffuse_pdf(light, light.incoming, -direction, wave) *
                     pt::surface_density_jacobian(-edge, eye.point.normal);
    let eye_reverse = diffuse_pdf(eye, direction, eye.incoming, wave);
    let light_reverse = diffuse_pdf(light, -direction, light.incoming, wave);
    let competitors =
        square_pdf(from_eye) * light_prefix.connection_sum(disk.eta_squared, light_reverse) +
        square_pdf(from_light) * eye_prefix.connection_sum(disk.eta_squared, eye_reverse);
    return (eye.beta * reflectance(eye.material, wave) * eye_cosine) *
           (position_beta.w * reflectance(light.material, wave) * light_cosine) *
           (power_weight(competitors) / distance_squared);
}

func vcm_merge_cell(End eye, offline_pt::vcm::Prefix eye_prefix, float3 eye_normal, int3 cell,
                    uint max_depth, Wavelength wave, MergeDisk disk) -> float {
    let key = offline_pt::sppm::cell_key(cell);
    var sum = 0.;
    [loop] for (uint i = photon_lower_bound(key); i < params.sppm.y; ++i) {
        let entry = workspace.Load2(KEY_BYTES * i);
        if (entry.x != key)
            break;
        let address = vcm_address(entry.y);
        let position_beta = asfloat(workspace.Load4(address));
        let displacement = position_beta.xyz - eye.point.position;
        let height = dot(eye_normal, displacement);
        if (dot(displacement, displacement) >= disk.radius_squared ||
            height * height > 0.01 * disk.radius_squared ||
            any(offline_pt::sppm::cell(position_beta.xyz, disk.inverse_cell_width) != cell))
            continue;
        let incoming = asfloat(workspace.Load3(address + 32u));
        if (!(dot(eye_normal, incoming) > 0.))
            continue;
        var light_normal = asfloat(workspace.Load3(address + 16u));
        if (dot(light_normal, incoming) < 0.)
            light_normal = -light_normal;
        if (dot(eye_normal, light_normal) <= 0.9)
            continue;
        let stored = workspace.Load4(address + 64u);
        if (stored.w > max_depth)
            continue;
        let terms = asfloat(stored.xyz);
        let light_prefix = offline_pt::vcm::Prefix(terms.x, terms.y, terms.z);
        let forward = diffuse_pdf(eye, eye.incoming, incoming, wave);
        let reverse = diffuse_pdf(eye, incoming, eye.incoming, wave);
        // 将 MIS 分母整体乘 eta²，一并完成圆核和已发射路径数的归一化。
        let denominator = disk.eta_squared + light_prefix.merging_sum(disk.eta_squared, forward) +
                          eye_prefix.merging_sum(disk.eta_squared, reverse);
        sum += position_beta.w * (disk.eta / denominator);
    }
    return sum;
}

func vcm_merge(End eye, offline_pt::vcm::Prefix prefix, uint max_depth, Wavelength wave,
               MergeDisk disk) -> float {
    let position = eye.point.position;
    let lo = offline_pt::sppm::cell(position - disk.radius, disk.inverse_cell_width);
    let hi = min(offline_pt::sppm::cell(position + disk.radius, disk.inverse_cell_width), lo + 1);
    let eye_normal = normal(eye, eye.incoming);
    var sum = 0.;
    for (int z = lo.z; z <= hi.z; ++z)
        for (int y = lo.y; y <= hi.y; ++y)
            for (int x = lo.x; x <= hi.x; ++x)
                sum +=
                    vcm_merge_cell(eye, prefix, eye_normal, int3(x, y, z), max_depth, wave, disk);
    // 光子通量以面积计量，合并只乘接收点 BSDF。
    return eye.beta * reflectance(eye.material, wave) * math::FRAC_1_PI * sum;
}

func vcm_camera(uint2 pixel, uint2 size, PassWavelength spectral, MergeDisk disk) -> float3 {
    let index = params.frame.xz;
    let seed = params.frame.w;
    let rng = offline_pt::PathSampler(pixel, index, seed, 64u);
    let connection_rng = offline_pt::PathSampler(pixel, index, seed ^ 0xa511e9b3u, 64u);
    let path_u = connection_rng.sample_1d(SPLIT, 1u);
    let light_path = min(uint(path_u * float(params.sppm.x)), params.sppm.x - 1u);
    let direction = offline_pt::pinhole_direction(pixel, size, rng.sample_2d(BSDF_UV, 0u),
                                                  params.camera_forward.xyz,
                                                  params.camera_right.xyz, params.camera_up.xyz);
    var eye = read_end(trace(params.camera_origin.xyz, direction, 1e20), -direction, 1.);
    if (eye.material == MISS)
        return params.neutral_xyz.xyz * params.light_emission.w;
    let wave = spectral.material;
    let area = length(cross(params.light_u.xyz, params.light_v.xyz));
    let limit = params.frame.y + 2u;
    var L : Radiance = {};
    // 首次相机命中处的零前缀去掉了 t=1 的相机连接策略。
    var prefix : offline_pt::vcm::Prefix = {};
    [loop] for (uint t = 2u; eye.material != MISS && eye.beta > 0.; ++t) {
        if (eye.material == LIGHT) {
            L.hero += vcm_hit(eye, prefix, wave, rcp(area), disk);
            break;
        }
        if (t >= limit)
            break;
        if (eye.material < GLASS) {
            if (!(reflectance(eye.material, wave) > 0.))
                break;
            let remaining = limit - t;
            let lamp = light_endpoint(rng.sample_2d(LIGHT_UV, t));
            L.hero += vcm_direct(eye, prefix, lamp, wave, area, disk);
            L.hero += vcm_merge(eye, prefix, remaining, wave, disk);
            let slots = remaining - 1u;
            if (slots > 0u) {
                // 对完整配对光路径的连接和作均匀抽稀。空槽仍计入抽样概率。
                let u = connection_rng.sample_1d(SPLIT, t);
                let layer = min(uint(u * float(slots)), slots - 1u);
                L.hero += float(slots) *
                          vcm_connect(eye, prefix, layer * params.sppm.x + light_path, wave, disk);
            }
        }
        let previous = eye;
        float pdf;
        advance_eye_sampled(eye, L, wave, rng, t, true, PhotonProposal(), pdf);
        if (eye.material != MISS && eye.beta > 0.)
            prefix = vcm_prefix(prefix, previous, eye, wave, pdf);
    }
    return spectral.observer * L.hero + params.neutral_xyz.xyz * L.neutral;
}

[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let xyz = params.light_emission.z *
              vcm_camera(pixel, DispatchRaysDimensions().xy, pass_wavelength(), MergeDisk());
    let rgb = float3(dot(xyz, float3(3.24097, -1.53738, -0.49861)),
                     dot(xyz, float3(-0.96924, 1.87597, 0.04156)),
                     dot(xyz, float3(0.05563, -0.20398, 1.05697)));
    offline_pt::accumulate(accumulation, pixel, params.frame.xz, rgb);
}
#endif
