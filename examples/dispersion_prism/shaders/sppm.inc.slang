[[vk::binding(10, 0)]] RWByteAddressBuffer workspace;

static const uint KEY_BYTES = 8u;
static const uint PHOTON_BYTES = 48u;
static const uint PIXEL_BYTES = 32u;

func photon_address(uint i) -> uint {
    return KEY_BYTES * params.sppm.y + PHOTON_BYTES * i;
}
func pixel_address(uint i) -> uint {
    return photon_address(params.sppm.x) + PIXEL_BYTES * i;
}

struct PassWavelength {
    Wavelength material;
    float3 observer;
};

func pass_wavelength() -> PassWavelength {
    // 光源和相机共享同一波长，每轮再重采样，历史只累积已重建的 XYZ。
    let rng =
        offline_pt::PathSampler(uint2(0u), params.frame.xz, params.frame.w ^ 0x25b84ef1u, 64u);
    let u = rng.sample_1d(BSDF_EVENT, 0u);
    let nm = CORNELL_GLASS ? mad(u, 300., 400.) : color::spectrum::sample_visible_wavelength(u);
    let factor = CORNELL_GLASS ? (300. / 106.856895)
                               : rcp(106.856895 * color::spectrum::visible_sample_pdf(u));
    return {wavelength_material(nm), xyz_observer(nm) * factor};
}

#if defined(SPPM_EMIT)
func emit(uint i, Wavelength wave, float inv_cell_width) {
    let index = params.frame.xz;
    let rng = offline_pt::PathSampler(uint2(i & 1023u, i >> 10u), index,
                                      params.frame.w ^ 0xe825a4d7u, 64u);
    let light_area = length(cross(params.light_u.xyz, params.light_v.xyz));
    var end = start_light(rng, light_area, wave);
    var saved : End = {};
    var depth_saved = 0u;
    var deposits = 0u;
    let last = params.frame.y - 1u;
    [loop] for (uint depth = 0u; end.material != MISS && end.beta > 0.; ++depth) {
        // 第一表面的直接光由相机 NEE 单独估计。
        if (depth != 0u && end.material < GLASS) {
            ++deposits;
            if (rng.sample_1d(SPLIT, depth + 2u) * float(deposits) < 1.) {
                saved = end;
                depth_saved = depth;
            }
        }
        if (depth >= last)
            break;
        end = advance<openpbr::TransportMode.Importance>(end, wave, rng, depth + 2u);
    }
    var key = MISS;
    if (deposits != 0u) {
        // 每条发射路径均匀保留一个可存储顶点，通量乘以顶点数。
        let position = saved.point.position;
        let power = saved.beta * float(deposits);
        let n = normal(saved, saved.incoming);
        let address = photon_address(i);
        workspace.Store4(address, asuint(float4(position, power)));
        workspace.Store4(address + 16u, uint4(asuint(n), depth_saved));
        workspace.Store3(address + 32u, asuint(saved.incoming));
        key = offline_pt::sppm::cell_key(offline_pt::sppm::cell(position, inv_cell_width));
    }
    workspace.Store2(KEY_BYTES * i, uint2(key, i));
}

[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let size = DispatchRaysDimensions().xy;
    let initial_radius = asfloat(params.sppm.z);
    let wave = pass_wavelength().material;
    // 每发光子与一个索引独占槽对应，分辨率只影响工作的分配。
    for (uint i = pixel.y * size.x + pixel.x; i < params.sppm.x; i += size.x * size.y) {
        emit(i, wave, rcp(2. * initial_radius));
    }
}
#else
struct GatherPoint {
    float3 position, normal;
    float weight;
    uint max_light_depth;
};

func direct_light(End receiver, Wavelength wave, offline_pt::PathSampler rng, uint t) -> float {
    let lamp = light_endpoint(rng.sample_2d(LIGHT_UV, t));
    let edge = lamp.position - receiver.point.position;
    let distance_squared = dot(edge, edge);
    if (!(distance_squared > 0.))
        return 0.;
    let direction = edge * rsqrt(distance_squared);
    let cosine = max(0., dot(normal(receiver, receiver.incoming), direction));
    let lamp_cosine = dot(lamp.normal, -direction);
    if (cosine <= 0. || emission_pdf(lamp.normal, -direction) <= 0. ||
        !visible(receiver.point, lamp))
        return 0.;
    let area = length(cross(params.light_u.xyz, params.light_v.xyz));
    return receiver.beta * reflectance(receiver.material, wave) * wave.emission *
           (cosine * math::FRAC_1_PI * lamp_cosine * area / distance_squared);
}

func camera_sample(uint2 pixel, uint2 size, PassWavelength wave, out GatherPoint point) -> float3 {
    let rng = offline_pt::PathSampler(pixel, params.frame.xz, params.frame.w, 64u);
    let direction = offline_pt::pinhole_direction(pixel, size, rng.sample_2d(BSDF_UV, 0u),
                                                  params.camera_forward.xyz,
                                                  params.camera_right.xyz, params.camera_up.xyz);
    var eye = read_end(trace(params.camera_origin.xyz, direction, 1e20), -direction, 1.);
    point = {};
    if (eye.material == MISS)
        return params.neutral_xyz.xyz * params.light_emission.w;
    var env : Radiance = {};
    var radiance = 0.;
    var recorded = false;
    let limit = params.frame.y + 2u;
    [loop] for (uint t = 2u; eye.material != MISS && eye.beta > 0.; ++t) {
        if (!recorded && eye.material == LIGHT && emission_pdf(eye.point.normal, eye.incoming) > 0.)
            radiance += eye.beta * wave.material.emission;
        if (t >= limit)
            break;
        if (!recorded && eye.material < GLASS) {
            point.position = eye.point.position;
            point.normal = normal(eye, eye.incoming);
            point.weight = eye.beta * reflectance(eye.material, wave.material) * math::FRAC_1_PI;
            point.max_light_depth = limit - t - 1u;
            radiance += direct_light(eye, wave.material, rng, t);
            if (params.light_emission.w == 0.)
                break;
            recorded = true;
        }
        // 环境项沿原相机路径估计。面积灯的间接项由光子密度给出。
        advance_eye(eye, env, wave.material, rng, t, true);
    }
    return wave.observer * (radiance + env.hero) + params.neutral_xyz.xyz * env.neutral;
}

func lower_bound(uint key) -> uint {
    var lo = 0u;
    var hi = params.sppm.y;
    [loop] while (lo < hi) {
        let mid = (lo + hi) >> 1u;
        if (workspace.Load(KEY_BYTES * mid) < key)
            lo = mid + 1u;
        else
            hi = mid;
    }
    return lo;
}

func gather_cell(GatherPoint point, int3 grid, float inv_cell_width, float rr, inout uint found)
    -> float {
    let key = offline_pt::sppm::cell_key(grid);
    var flux = 0.;
    [loop] for (uint i = lower_bound(key); i < params.sppm.y; ++i) {
        let item = workspace.Load2(KEY_BYTES * i);
        if (item.x != key)
            break;
        let address = photon_address(item.y);
        let photon = asfloat(workspace.Load4(address));
        let displacement = photon.xyz - point.position;
        if (dot(displacement, displacement) >= rr ||
            any(offline_pt::sppm::cell(photon.xyz, inv_cell_width) != grid))
            continue;
        let normal_depth = workspace.Load4(address + 16u);
        if (normal_depth.w > point.max_light_depth ||
            dot(asfloat(normal_depth.xyz), point.normal) <= 0.9)
            continue;
        // 拒绝穿过近邻表面的光子和从接收面背侧入射的光子。
        let height = dot(point.normal, displacement);
        let incident = asfloat(workspace.Load3(address + 32u));
        if (height * height > 0.01 * rr || dot(point.normal, incident) <= 0.)
            continue;
        flux += photon.w;
        ++found;
    }
    return flux;
}

func gather(GatherPoint point, float rr, float inv_cell_width, out uint found) -> float {
    found = 0u;
    if (point.weight <= 0. || point.max_light_depth == 0u)
        return 0.;
    let radius = sqrt(rr);
    let lo = offline_pt::sppm::cell(point.position - radius, inv_cell_width);
    let hi = offline_pt::sppm::cell(point.position + radius, inv_cell_width);
    var flux = 0.;
    for (int z = lo.z; z <= hi.z; ++z)
        for (int y = lo.y; y <= hi.y; ++y)
            for (int x = lo.x; x <= hi.x; ++x)
                flux += gather_cell(point, int3(x, y, z), inv_cell_width, rr, found);
    return point.weight * flux;
}

[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let size = DispatchRaysDimensions().xy;
    let index = params.frame.xz;
    let initial_radius = asfloat(params.sppm.z);
    let wavelength = pass_wavelength();
    let address = pixel_address(pixel.y * size.x + pixel.x);
    var history = offline_pt::sppm::Pixel(initial_radius);
    if ((index.x | index.y) != 0u) {
        let first = asfloat(workspace.Load4(address));
        let second = asfloat(workspace.Load4(address + 16u));
        history.radius_squared = first.x;
        history.count = first.y;
        history.flux = float3(first.zw, second.x);
        history.direct_mean = second.yzw;
    }
    GatherPoint point;
    let direct = camera_sample(pixel, size, wavelength, point);
    uint found;
    let response = gather(point, history.radius_squared, rcp(2. * initial_radius), found);
    let count = float(index.x) + float(index.y) * 4294967296. + 1.;
    history.update(found, wavelength.observer * response, direct, count);
    workspace.Store4(address,
                     asuint(float4(history.radius_squared, history.count, history.flux.xy)));
    workspace.Store4(address + 16u, asuint(float4(history.flux.z, history.direct_mean)));
    let xyz = history.estimate(count * float(params.sppm.x)) * params.light_emission.z;
    let rgb = float3(dot(xyz, float3(3.24097, -1.53738, -0.49861)),
                     dot(xyz, float3(-0.96924, 1.87597, 0.04156)),
                     dot(xyz, float3(0.05563, -0.20398, 1.05697)));
    accumulation[pixel] = float4(rgb, 1.);
}
#endif
