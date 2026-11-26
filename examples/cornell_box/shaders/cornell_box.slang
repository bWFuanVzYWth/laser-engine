module cornell_box;
import sampling;
import pt;
import drt;
import brdf;
import color;
import math;

static const uint CAMERA_JITTER = 0u;
static const uint LIGHT_UV = 1u;
static const uint BSDF_UV = 2u;
static const uint ROULETTE = 3u;

// StructuredBuffer 的元素刻意采用 float4，CPU/GPU 每元素都是 16 字节。
// 每三角形三个 float4，首顶点 w 为材质 ID（数值转换，不是 bitcast）。
[[vk::binding(0, 0)]] RaytracingAccelerationStructure scene;
[[vk::binding(1, 0)]] [[vk::image_format("rgba32f")]] RWTexture2D<float4> accumulation;
[[vk::binding(2, 0)]] [[vk::image_format("rgba8")]] RWTexture2D<float4> display;
[[vk::binding(3, 0)]] StructuredBuffer<float4> vertices;
[[vk::binding(4, 0)]] StructuredBuffer<float4> materials;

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
[[vk::binding(5, 0)]] ConstantBuffer<Params> params;
[[vk::constant_id(3)]] const uint CYCLES_SPP = 64;

// Payload 仅返回求交结果。路径循环在 raygen 中，所以递归深度只需 1。
// payload 是 Slang/HLSL 的上下文修饰符，不能在这里用作参数名。
// func 使用现代参数语法：inout 名称: 类型。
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

[[vk::constant_id(0)]] const uint ROULETTE_START = 5;

// 枚举值与主机 Ablation 对应，管线创建时专门化。
[[vk::constant_id(1)]] const uint ABLATION = 0;
[[vk::constant_id(2)]] const uint COUNT_SHADOW_RAYS = 0;
static const uint CAMERA_PCG = 1, LIGHT_PCG = 2, BSDF_PCG = 3, LIGHT_BSDF_PCG = 4;
static const uint ROULETTE_PCG = 5, NEE_HALF = 6, NEE_QUARTER = 7, UNIFORM = 8;
static const uint PCG_AFTER_0 = 9, PCG_AFTER_4 = 13;
static const uint NEE_ONLY = 14;

// TODO：加入粗糙高光或混合材质后，用完整 BSDF 的采样 PDF 重测双侧 MIS 与纯 NEE。
// 在 1080p、4K 比较每 spp 耗时、500 ms 和离线等时长的 RMSE、低频功率与局部误差。
func scattering_pdf(normal : float3, wi : float3) -> float {
    return ABLATION == UNIFORM ? 0.5 * math::FRAC_1_PI : brdf::lambertian_pdf(normal, wi);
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

func sample_1d(sampler : sampling::Pcg4dSampler, stream : uint, bounce : uint) -> float {
    return sampler.sample_1d(stream, bounce);
}

func sample_1d(sampler : sampling::CyclesPure, stream : uint, bounce : uint) -> float {
    return sampler.sample_1d((bounce << 2) | stream);
}
func sample_2d(sampler : sampling::CyclesPure, stream : uint, bounce : uint) -> float2 {
    return sampler.sample_2d((bounce << 2) | stream);
}
func sample_2d(sampler : sampling::Pcg4dSampler, stream : uint, bounce : uint) -> float2 {
    return sampler.sample_2d(stream, bounce);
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

[shader("raygeneration")] func raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let size = DispatchRaysDimensions().xy;
    let white = sampling::pcg4d_sampler(pixel, params.frame.xz, params.frame.w);
#ifdef CYCLES_PURE
    let sampler =
        sampling::CyclesPure(pixel, params.frame.x, params.frame.w ^ params.frame.z, CYCLES_SPP);
#else
    let sampler = white;
#endif
    let jitter = ABLATION == CAMERA_PCG ? white.sample_2d(CAMERA_JITTER, 0u)
                                        : sample_2d(sampler, CAMERA_JITTER, 0u);
    var shadow_count = 0u;
    let uv = (float2(pixel) + jitter) / float2(size);
    let sensor = float2(2.0 * uv.x - 1.0, 1.0 - 2.0 * uv.y);
    var origin = params.camera_origin.xyz;
    let aspect = float(size.x) / float(size.y);
    let horizontal = (sensor.x * aspect) * params.camera_right.xyz;
    let vertical = sensor.y * params.camera_up.xyz;
    var direction = normalize(params.camera_forward.xyz + horizontal + vertical);
    var throughput = float3(1.0);
    var radiance = float3(0.0);
    var previous_point = origin;
    var previous_pdf = 0.0;

    let light_normal = normalize(cross(params.light_u.xyz, params.light_v.xyz));
    let light_area = length(cross(params.light_u.xyz, params.light_v.xyz));

    for (uint bounce = 0; bounce < params.frame.y; ++bounce) {
        let hit = trace(origin, direction, 1.0e20);
        if (hit.primitive == MISS)
            break; // 黑色环境

        let base = hit.primitive * 3u;
        let a = vertices[base];
        let b = vertices[base + 1u];
        let c = vertices[base + 2u];
        let material_id = uint(a.w);
        let albedo = materials[material_id * 2u].xyz;
        let emission = materials[material_id * 2u + 1u].xyz;
        let point = pt::triangle_point(a.xyz, b.xyz, c.xyz, hit.barycentrics);
        let geometric_normal = point.normal;

        // 相机直接看见灯时权重为一，散射后命中灯时与上一顶点的灯面采样配对。
        let on_light = any(emission > 0.0);
        if (on_light) {
            let cosine_light = dot(geometric_normal, -direction);
            if (cosine_light > 0.0) {
                if (bounce == 0u)
                    radiance += throughput * emission;
                else if (ABLATION != NEE_ONLY) {
                    let delta = point.position - previous_point;
                    let ratio = previous_pdf * cosine_light * light_area / dot(delta, delta);
                    let weight = ratio * ratio / (1.0 + ratio * ratio);
                    radiance += throughput * emission * weight;
                }
            }
        }
        let normal = dot(geometric_normal, direction) < 0.0 ? geometric_normal : -geometric_normal;
        // bounce 是到达当前顶点前已经完成的散射次数，相机采样另行处理。
        let pcg_tail =
            ABLATION >= PCG_AFTER_0 && ABLATION <= PCG_AFTER_4 && bounce >= ABLATION - PCG_AFTER_0;
        // 下一事件估计：均匀采样矩形面积灯，另发一条可见性射线。

        let nee_weight =
            bounce < 2 ? 1u : (ABLATION == NEE_HALF ? 2u : (ABLATION == NEE_QUARTER ? 4u : 1u));
        // 远离常规的四个域，每个反弹另分配一个独立决策域。
        // 平面灯对自身的直接照度为零，但仍会反射房间内的间接光。
        if (!on_light && (nee_weight == 1u || white.sample_1d(4u, bounce) * nee_weight < 1.0)) {
            let light_u = pcg_tail || ABLATION == LIGHT_PCG || ABLATION == LIGHT_BSDF_PCG
                              ? white.sample_2d(LIGHT_UV, bounce)
                              : sample_2d(sampler, LIGHT_UV, bounce);
            let light = light_endpoint(light_u);
            let delta = light.position - point.position;
            let distance2 = dot(delta, delta);
            let distance = sqrt(distance2);
            let wi = delta / distance;
            let cosine_surface = max(0.0, dot(normal, wi));
            let cosine_light = max(0.0, dot(light_normal, -wi));
            if (cosine_surface > 0.0 && cosine_light > 0.0) {
                let connection = pt::connection_ray(point, light);
                if (connection.hasValue) {
                    let ray = connection.value;
                    shadow_count++;
                    if (trace(ray.origin, ray.direction, ray.t_max).primitive == MISS) {
                        let geometry = cosine_surface * cosine_light * light_area / distance2;
                        let reflected = throughput * brdf::lambertian_eval(albedo);
                        var weight = 1.0;
                        // 最后一层只采灯面。其余层用同一立体角测度下的 PDF 比值。
                        if (ABLATION != NEE_ONLY && bounce + 1u < params.frame.y) {
                            let ratio = scattering_pdf(normal, wi) * cosine_light * light_area *
                                        nee_weight / distance2;
                            weight = 1.0 / (1.0 + ratio * ratio);
                        }
                        radiance +=
                            reflected * params.light_emission.xyz * geometry * nee_weight * weight;
                    }
                }
            }
        }

        // 最后一次 NEE 已计入贡献，无需再采样不会追踪的下一段路径。
        if (bounce + 1u == params.frame.y)
            break;

        // Lambert BRDF 使用 cosine/pdf 后，throughput 只需乘 albedo。
        let bsdf_u = pcg_tail || ABLATION == BSDF_PCG || ABLATION == LIGHT_BSDF_PCG
                         ? white.sample_2d(BSDF_UV, bounce)
                         : sample_2d(sampler, BSDF_UV, bounce);
        throughput *= albedo;
        if (ABLATION == UNIFORM)
            throughput *= 2.0 * (1.0 - bsdf_u.x);
        if (bounce + 1u >= ROULETTE_START) {
            let survival = pt::rouletteProbability(throughput, 1.0);
            let decision = pcg_tail || ABLATION == ROULETTE_PCG
                               ? white.sample_1d(ROULETTE, bounce)
                               : sample_1d(sampler, ROULETTE, bounce);
            if (decision >= survival)
                break;
            throughput /= survival;
        }
        direction = ABLATION == UNIFORM ? brdf::uniform_hemisphere_sample(normal, bsdf_u)
                                        : brdf::lambertian_sample(normal, bsdf_u);
        previous_point = point.position;
        // NEE 抽稀使其有效 PDF 除以 nee_weight；轮盘赌另由 throughput 补偿。
        previous_pdf = scattering_pdf(normal, direction) * nee_weight;
        origin = pt::offset_origin(point, direction);
    }

    // 每次 vkCmdTraceRaysKHR 恰好生成 1 spp，在线性 HDR 空间做 running mean。
    let n = float(params.frame.x) + float(params.frame.z) * 4294967296.0;
    if (COUNT_SHADOW_RAYS != 0u)
        radiance = float3(shadow_count);
    var average = radiance;
    if ((params.frame.x | params.frame.z) != 0u)
        average = accumulation[pixel].xyz + (radiance - accumulation[pixel].xyz) / (n + 1.0);
    accumulation[pixel] = float4(average, 1.0);

    // 仅显示结果做 Reinhard + sRGB；绝不把 tone mapping 结果参与累积。
    display[pixel] = float4(drt::reinhard(color::LinearBt709(average)).to_bt709().value(), 1.0);
}
