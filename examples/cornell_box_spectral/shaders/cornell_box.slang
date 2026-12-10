module cornell_box;
import offline_pt;
import pt;
import brdf;
import math;
import contract_flags;
import contract_sample;
import math_delta;
import math_frame;
import math_fresnel;

static const uint CYCLES_SPP = 64u;
static const uint ROULETTE_START = 5u;
static const uint CAMERA_JITTER = 0u;
static const uint LIGHT_UV = 1u;
static const uint BSDF_UV = 2u;
static const uint ROULETTE = 3u;
static const uint DIFFUSE_LIGHT = 3u;
static const uint GLASS = 4u;
[[vk::constant_id(0)]] const bool HAS_GLASS = false;
[[vk::constant_id(1)]] const bool SMOOTH_GLASS = true;
[[vk::constant_id(2)]] const float GLASS_IOR = 1.52;

// StructuredBuffer 的元素刻意采用 float4，CPU/GPU 每元素都是 16 字节。
// 每三角形三个 float4，首顶点 w 为材质 ID（数值转换，不是 bitcast）。
[[vk::binding(0, 0)]]
RaytracingAccelerationStructure scene;
[[vk::binding(1, 0)]] [[vk::image_format("rgba32f")]]
RWTexture2D<float4> accumulation;
[[vk::binding(3, 0)]]
StructuredBuffer<float4> vertices;
// 前 301 对 float4 是光谱表，后续按 PrimitiveIndex 放置三角形顶点法线。
static const uint SPECTRAL_ROWS = 301u;
[[vk::binding(4, 0)]]
StructuredBuffer<float4> scene_data;

// 对应 Rust Params。整个块按 16 字节组织，不依赖 float3 的隐式布局。
struct Params {
    uint4 frame; // xz: 已累积 spp 的低/高字，y: 最大反弹数，w: 采样种子
    float4 light_emission;
    float4 camera_origin;
    float4 camera_forward;
    float4 camera_right;
    float4 camera_up;
    float4 light_corner;
    float4 light_u;
    float4 light_v;
};
[[vk::binding(5, 0)]]
ConstantBuffer<Params> params;

// Payload 仅返回求交结果。路径循环在 raygen 中，所以递归深度只需 1。
struct Payload {
    uint primitive;
    float2 barycentrics;
};
static const uint MISS = 0xFFFFFFFFu;

[shader("miss")] func miss_main(inout rayData : Payload) { rayData.primitive = MISS; }

    [shader("closesthit")] func
    closest_hit_main(inout rayData : Payload, attributes : BuiltInTriangleIntersectionAttributes) {
    rayData.primitive = PrimitiveIndex();
    rayData.barycentrics = attributes.barycentrics;
}

func trace(origin : float3, direction : float3, max_distance : float) -> Payload {
    RayDesc ray;
    ray.Origin = origin;
    ray.Direction = direction;
    ray.TMin = 0.0;
    ray.TMax = max_distance;
    var rayData : Payload = {MISS, float2(0.0)};
    // 所有几何使用同一个 hit group；miss table 的第 0 条记录。
    TraceRay(scene, RAY_FLAG_FORCE_OPAQUE, 0xFF, 0, 0, 0, ray, rayData);
    return rayData;
}

func light_endpoint(uv : float2) -> pt::TriangleEndpoint {
    let a = params.light_corner.xyz;
    let b = a + params.light_u.xyz;
    let d = a + params.light_v.xyz;
    let c = b + params.light_v.xyz;
    // 按场景网格的对角线选择灯面三角形，再将采样坐标转换为重心坐标。
    if (uv.x >= uv.y)
        return pt::triangle_endpoint(a, b, c, float2(uv.x - uv.y, uv.y));
    return pt::triangle_endpoint(a, c, d, float2(uv.x, uv.y - uv.x));
}

struct WavelengthSample {
    float4 reflectance[4];
    float3 observer[4];
    float4 emission;
};

// Wilkie 等，Hero Wavelength Spectral Sampling (2014)，式 (5) 的波长旋转。
// https://doi.org/10.1111/cgf.12419
// 此处主波长在 [400, 700) nm 均匀采样；Lambert 方向 PDF 与波长无关，四通道共享方向。
// 共享分位数影响方差，但每个通道仍有正确的边际密度。色散路径还需考虑条件方向密度与联合 MIS。
func sample_wavelengths(float hero_u) -> WavelengthSample {
    // Cornell Box 等时间测试中，四层均匀采样的全图线性 RGB RMSE 最低。
    // TODO: 在复杂几何、多光源和窄带光谱场景中复测 pbrt 与 AP0 重要性采样。
    WavelengthSample wavelengths;
    [unroll] for (uint lane = 0; lane < 4; ++lane) {
        // 通道 0 为主波长，其余按 75 nm 等距偏移，越过上界时绕回。
        let wavelength_u = frac(hero_u + float(lane) * 0.25);
        let offset_nm = wavelength_u * 300.0;
        let row = min(uint(offset_nm), 299u);
        let t = offset_nm - float(row);
        let i = row * 2u;
        wavelengths.reflectance[lane] = lerp(scene_data[i], scene_data[i + 2u], t);
        // 均匀密度的倒数 300 nm 除以四通道得到 75 nm，再用全可见域的 CIE Y 积分归一化。
        wavelengths.observer[lane] =
            lerp(scene_data[i + 1u].xyz, scene_data[i + 3u].xyz, t) * (75.0 / 106.856895);
        let lamp_index = wavelength_u * 3.0;
        let band = min(uint(lamp_index), 2u);
        wavelengths.emission[lane] =
            lerp(params.light_emission[band], params.light_emission[band + 1u],
                 lamp_index - float(band));
    }
    return wavelengths;
}

func spectral_to_rgb(WavelengthSample wavelengths, float4 spectral_radiance) -> float3 {
    var tristimulus = float3(0.0);
    [unroll] for (uint lane = 0; lane < 4; ++lane) {
        tristimulus += wavelengths.observer[lane] * spectral_radiance[lane];
    }
    return float3(dot(tristimulus, float3(3.24097, -1.53738, -0.49861)),
                  dot(tristimulus, float3(-0.96924, 1.87597, 0.04156)),
                  dot(tristimulus, float3(0.05563, -0.20398, 1.05697)));
}

struct PathState {
    float3 origin;
    float3 direction;
    float4 throughput;
    float3 previous_point;
    float previous_pdf;
    bool previous_delta;
    float eta_scale;
};

struct SurfaceHit {
    pt::SurfacePoint point;
    uint material;
};

func resolve_hit(Payload hit) -> SurfaceHit {
    let base = hit.primitive * 3u;
    let a = vertices[base];
    let point = pt::triangle_point(a.xyz, vertices[base + 1u].xyz, vertices[base + 2u].xyz,
                                   hit.barycentrics);
    return {point, uint(a.w)};
}

// Veach 与 Guibas 的 power heuristic，β=2，两策略各一次采样。
// 均匀面积灯的立体角 PDF 为 r²/(A cosθ灯)，两侧权重用同一测度。
// https://graphics.stanford.edu/papers/combine/
// 首次命中灯面时没有竞争采样策略，后续命中与上一顶点的灯面采样配对。
func emission_weight(PathState path, pt::SurfacePoint point, uint bounce, float light_area)
    -> float {
    let cosine = dot(point.normal, -path.direction);
    if (cosine <= 0.0)
        return 0.0;
    if (bounce == 0u || (HAS_GLASS && path.previous_delta))
        return 1.0;
    let delta = point.position - path.previous_point;
    let ratio = path.previous_pdf * cosine * light_area / dot(delta, delta);
    let ratio2 = ratio * ratio;
    return ratio2 / (1.0 + ratio2);
}

func direct_lighting(pt::SurfacePoint point, float3 normal, float2 uv, float3 area_vector,
                     float4 reflected, float4 emission, bool sample_bsdf) -> float4 {
    let light = light_endpoint(uv);
    let delta = light.position - point.position;
    let distance2 = dot(delta, delta);
    let wi = delta * rsqrt(distance2);
    let cosine_surface = dot(normal, wi);
    let projected_area = dot(area_vector, -wi);
    if (cosine_surface <= 0.0 || projected_area <= 0.0)
        return float4(0.0);
    let connection = pt::connection_ray(point, light);
    if (!connection.hasValue)
        return float4(0.0);
    let ray = connection.value;
    // 直连被遮挡时废弃该 NEE 样本。穿玻璃的光路由实际镜面折射事件生成。
    if (trace(ray.origin, ray.direction, ray.t_max).primitive != MISS)
        return float4(0.0);

    let inv_light_pdf = projected_area / distance2;
    let geometry = cosine_surface * inv_light_pdf;
    var weight = 1.0;
    if (sample_bsdf) {
        let ratio = brdf::lambertian_pdf(cosine_surface) * inv_light_pdf;
        weight = rcp(mad(ratio, ratio, 1.0));
    }
    return reflected * emission * geometry * weight;
}

func survive(inout PathState path, offline_pt::PathSampler sampler, uint bounce) -> bool {
    if (bounce + 1u >= ROULETTE_START) {
        let survival = pt::rouletteProbability(path.throughput * (HAS_GLASS ? path.eta_scale : 1.));
        if (sampler.sample_1d(ROULETTE, bounce) >= survival)
            return false;
        path.throughput /= survival;
    }
    return true;
}

func scatter(inout path : PathState, pt::SurfacePoint point, float3 normal, float4 albedo,
             offline_pt::PathSampler sampler, uint bounce) -> bool {
    path.throughput *= albedo;
    if (!survive(path, sampler, bounce))
        return false;
    let uv = sampler.sample_2d(BSDF_UV, bounce);
    path.direction = brdf::lambertian_sample(normal, uv);
    path.previous_point = point.position;
    path.previous_pdf = brdf::lambertian_pdf(normal, path.direction);
    path.previous_delta = false;
    path.origin = pt::offset_origin(point, path.direction);
    return true;
}

func glass_normal(Payload hit, float3 normal, float3 direction) -> float3 {
    let base = 2u * SPECTRAL_ROWS + 3u * hit.primitive;
    let uv = hit.barycentrics;
    let sum = (1. - uv.x - uv.y) * scene_data[base].xyz + uv.x * scene_data[base + 1u].xyz +
              uv.y * scene_data[base + 2u].xyz;
    let n2 = dot(sum, sum);
    if (!(n2 > 0.))
        return normal;
    let smooth = sum * rsqrt(n2);
    let arrival = dot(direction, normal);
    if (dot(smooth, normal) <= 0. || dot(direction, smooth) * arrival <= 0. ||
        dot(reflect(direction, smooth), normal) * arrival >= 0.)
        return normal;
    // 几何法线决定内外介质。平滑折射跨错一侧时回退到真实三角形法线。
    let transmitted = openpbr::kernel::dielectric_refract(GLASS_IOR, direction, smooth);
    if (transmitted.valid != 0u && dot(transmitted.wo, normal) * arrival <= 0.)
        return normal;
    return smooth;
}

func scatter_glass(inout PathState path, pt::SurfacePoint point, Payload hit,
                   offline_pt::PathSampler sampler, uint bounce) -> bool {
    let n = SMOOTH_GLASS ? glass_normal(hit, point.normal, path.direction) : point.normal;
    let frame = openpbr::kernel::frame_from_normal(n);
    let wi = openpbr::kernel::to_local(frame, -path.direction);
    let fresnel = openpbr::kernel::SpecularFresnel(GLASS_IOR, GLASS_IOR, float3(1.));
    let sample = openpbr::kernel::refractive_delta_sample<false, openpbr::TransportMode.Radiance>(
        wi, sampler.sample_1d(BSDF_UV, bounce), fresnel, openpbr::kernel::LOBE_ALL);
    if (!(sample.pdf > 0.))
        return false;
    path.throughput *= sample.response.value.x / sample.pdf;
    path.direction = normalize(openpbr::kernel::to_world(frame, sample.wo));
    path.origin = pt::offset_origin(point, path.direction);
    path.previous_delta = true;
    path.eta_scale = dot(path.direction, point.normal) < 0. ? GLASS_IOR * GLASS_IOR : 1.;
    return survive(path, sampler, bounce);
}

func material_reflectance(WavelengthSample wavelengths, uint material) -> float4 {
    float4 albedo;
    [unroll] for (uint lane = 0; lane < 4; ++lane) albedo[lane] =
        wavelengths.reflectance[lane][material];
    return albedo;
}

func trace_path(float3 direction, offline_pt::PathSampler sampler, WavelengthSample wavelengths)
    -> float4 {
    let origin = params.camera_origin.xyz;
    var path : PathState = {origin, direction, float4(1.0), origin, 0.0, false, 1.};
    var radiance = float4(0.0);
    let area_vector = cross(params.light_u.xyz, params.light_v.xyz);
    let light_area = length(area_vector);
    for (uint bounce = 0; bounce < params.frame.y; ++bounce) {
        let hit = trace(path.origin, path.direction, 1.0e20);
        if (hit.primitive == MISS)
            break;

        let surface = resolve_hit(hit);
        let point = surface.point;
        let sample_bsdf = bounce + 1u < params.frame.y;
        if (HAS_GLASS && surface.material == GLASS) {
            if (!sample_bsdf || !scatter_glass(path, point, hit, sampler, bounce))
                break;
            continue;
        }
        let normal = dot(point.normal, path.direction) < 0.0 ? point.normal : -point.normal;
        // 达到深度上限时仅保留灯面采样，其 MIS 权重为 1，更长的路径贡献被截断。
        let albedo = material_reflectance(wavelengths, surface.material);
        if (surface.material == DIFFUSE_LIGHT) {
            radiance += path.throughput * wavelengths.emission *
                        emission_weight(path, point, bounce, light_area);
        } else {
            let uv = sampler.sample_2d(LIGHT_UV, bounce);
            let reflected = path.throughput * (albedo * math::FRAC_1_PI);
            radiance += direct_lighting(point, normal, uv, area_vector, reflected,
                                        wavelengths.emission, sample_bsdf);
        }
        if (!sample_bsdf)
            break;
        if (!scatter(path, point, normal, albedo, sampler, bounce))
            break;
    }
    return radiance;
}

[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let size = DispatchRaysDimensions().xy;
    let index = params.frame.xz;
    let sampler = offline_pt::PathSampler(pixel, index, params.frame.w, CYCLES_SPP);
    let jitter = sampler.sample_2d(CAMERA_JITTER, 0u);
    let direction = offline_pt::pinhole_direction(pixel, size, jitter, params.camera_forward.xyz,
                                                  params.camera_right.xyz, params.camera_up.xyz);
    let wavelengths = sample_wavelengths(sampler.sample_1d(CAMERA_JITTER, 1u));
    let spectrum = trace_path(direction, sampler, wavelengths);
    let radiance = spectral_to_rgb(wavelengths, spectrum);
    offline_pt::accumulate(accumulation, pixel, index, radiance);
}
