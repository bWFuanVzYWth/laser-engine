// 输入与 SDK 一致地使用左上原点，速度为去抖动后的 previous-current 像素位移。
func rr_project(Camera c, float3 d) -> float2 {
    let z = dot(d, c.forward.xyz);
    return float2(dot(d, c.right.xyz) / dot(c.right.xyz, c.right.xyz),
                  -dot(d, c.up.xyz) / dot(c.up.xyz, c.up.xyz)) /
           max(z, 1e-5);
}
func rr_motion(float3 previous_ray, float3 camera_ray) -> float2 {
    if (params.history_frames == 0)
        return 0.;
    if (dot(previous_ray, params.previous_camera.forward.xyz) <= 1e-5)
        return float2(32760.);
    return clamp(0.5 * float2(DispatchRaysDimensions().xy) *
                     (rr_project(params.previous_camera, previous_ray) -
                      rr_project(params.camera, camera_ray)),
                 -32760., 32760.);
}
struct RrGuide {
    float3 normal, diffuse, specular;
    float depth, roughness;
    float2 motion, spec_motion;
};
func rr_primary(MaterialHit hit, RayDesc ray, float incident) -> RrGuide {
    var g : RrGuide = {};
    let sky = hit.status == PathStatus.Miss;
    // 用射线参数直接构造相机相对位置，静止时不让大世界坐标和三角形重心误差进入运动。
    let delta = params.camera.origin.xyz - params.previous_camera.origin.xyz;
    g.depth = sky ? 1e6 : max(0.0001, hit.distance * dot(ray.Direction, params.camera.forward.xyz));
    g.motion = g.spec_motion =
        rr_motion(sky ? ray.Direction : delta + hit.distance * ray.Direction, ray.Direction);
    if (sky) {
        g.roughness = 1.;
        return g;
    }
    let glass = hit.status == PathStatus.Dielectric;
    let n = glass ? hit.endpoint.normal : hit.normal_or_extinction;
    g.normal = dot(n, ray.Direction) > 0. ? -n : n;
    g.roughness = glass ? 0. : hit.ior > 0. ? hit.roughness : 1.;
    let base = saturate(hit.color);
    g.diffuse = glass ? 0. : base * (1. - hit.metalness);
    let ior = hit.ior;
    let ratio = (ior - incident) / (ior + incident);
    g.specular = ior > 0. ? lerp(float3(ratio * ratio), base, hit.metalness) : 0.;
    return g;
}
[[vk::binding(12, 0)]] [[vk::image_format("r32f")]] RWTexture2D<float> rr_depth;
[[vk::binding(13, 0)]] [[vk::image_format("rg32f")]] RWTexture2D<float2> rr_velocity;
[[vk::binding(14, 0)]] [[vk::image_format("rgba16f")]] RWTexture2D<float4> rr_normal;
[[vk::binding(15, 0)]] [[vk::image_format("rgba16f")]] RWTexture2D<float4> rr_diffuse;
[[vk::binding(16, 0)]] [[vk::image_format("rgba16f")]] RWTexture2D<float4> rr_specular;
[[vk::binding(17, 0)]] [[vk::image_format("rg32f")]] RWTexture2D<float2> rr_spec_velocity;

func rr_store(uint2 pixel, RrGuide g) {
    rr_depth[pixel] = g.depth;
    rr_velocity[pixel] = g.motion;
    rr_normal[pixel] = float4(g.normal, g.roughness);
    rr_diffuse[pixel] = float4(g.diffuse, 1.);
    rr_specular[pixel] = float4(g.specular, 1.);
    rr_spec_velocity[pixel] = g.spec_motion;
}

// 首界面只保留几何与光学属性，不让完整 MaterialHit / RrGuide 跨另一条光路存活。
struct GuideBoundary {
    pt::SurfacePoint point;
    float3 optical;
    float ior; // 0 表示强制反射，正值为透射后的绝对 IOR。
    uint2 identity;
};
struct GuideTarget {
    float3 position, normal;
    uint2 identity, chain;
    uint count;
};
// 仅在射线求解中保留角方向的两列微分，不保存整条界面链。
struct GuideDifferential {
    float3 origin, pu, pv, du, dv;
};
func guide_mirror(MaterialHit hit) -> bool {
    return hit.status == PathStatus.Scatter && hit.ior > 0. && hit.metalness == 1. &&
           hit.roughness * hit.roughness < 1e-4;
}
// 同一平面可能跨越多个区块。按有向平面匹配轴对齐的界面，沿法线的坐标在整个面上
// 恒定，另由 guide_hash 区分反射和各折射比。法线贴图还需相同的光学方向。
func guide_identity(MaterialHit hit) -> uint2 {
    let n = hit.endpoint.normal;
    if (uint(n.x != 0.) + uint(n.y != 0.) + uint(n.z != 0.) != 1)
        return uint2(hit.instance, hit.quad);
    let axis = n.x != 0. ? 0u : n.y != 0. ? 1u : 2u;
    let position = hit.endpoint.position[axis];
    let side = axis * 2 + uint(n[axis] < 0.);
    var key = uint2(0x80000000u | side, position == 0. ? 0u : asuint(position));
    if (hit.status != PathStatus.Dielectric) {
        key.x |= 8u;
        let optical = hit.normal_or_extinction;
        if (any(abs(optical) != abs(n))) {
            let bits = select(optical == 0., uint3(0), asuint(optical));
            key ^= bits.xy * uint2(16777619u, 2246822519u) ^ bits.z;
        }
    }
    return key;
}
func guide_boundary(MaterialHit hit, bool reflection, float incident, float3 direction)
    -> GuideBoundary {
    // 当前帧与上一帧的 shooting 必须在同一临界角切换拓扑。
    if (hit.status == PathStatus.Dielectric && dielectric::ratio(incident, hit.ior, hit.thin) == 0.)
        reflection =
            reflection || dielectric::gap_reflection(dot(direction, hit.endpoint.normal)) == 1.;
    return {hit.endpoint,
            hit.status == PathStatus.Dielectric ? hit.endpoint.normal : hit.normal_or_extinction,
            hit.status == PathStatus.Dielectric && !reflection ? hit.ior : 0., guide_identity(hit)};
}
func guide_hash(uint2 state, uint2 identity, float eta) -> uint2 {
    state = (state ^ identity) * uint2(16777619u, 2246822519u);
    return (state ^ asuint(eta)) * uint2(3266489917u, 668265263u);
}
func guide_direction(float3 direction, GuideBoundary boundary, inout float incident, out float eta)
    -> float3 {
    let optical = dot(boundary.optical, direction) > 0. ? -boundary.optical : boundary.optical;
    eta = boundary.ior > 0. ? incident / boundary.ior : 0.;
    var next = eta > 0. ? refract(direction, optical, eta) : float3(0.);
    if (dot(next, next) == 0.) {
        eta = 0.;
        next = reflect(direction, optical);
    } else
        incident = boundary.ior;
    return normalize(next);
}
func guide_side(float3 direction, float3 next, GuideBoundary b, float eta) -> bool {
    let side = dot(direction, b.point.normal) * dot(next, b.point.normal);
    return eta == 0. ? side < 0. : side > 0.;
}
// 平面反射保持长度，仅法线需要依次展开。
func guide_reflect(inout float3x3 m, GuideBoundary b) {
    for (uint row = 0; row < 3; ++row)
        m[row] -= 2. * dot(m[row], b.optical) * b.optical;
}
func guide_intersect(inout GuideDifferential d, float3 direction, float3 point, float3 normal)
    -> bool {
    let denom = dot(normal, direction);
    if (abs(denom) < 1e-5)
        return false;
    let t = dot(normal, point - d.origin) / denom;
    if (t < 0.)
        return false;
    d.origin += t * direction;
    d.pu += t * d.du;
    d.pv += t * d.dv;
    d.pu -= direction * (dot(normal, d.pu) / denom);
    d.pv -= direction * (dot(normal, d.pv) / denom);
    return true;
}
// 对实际同拓扑光路进行 Newton shooting；收敛阈值为输入像素 0.01，不接受未验证的线性外推。
// 最多迭代六次。目标深度由当前帧的追踪上限约束，拓扑变化代表无可复用历史。
func guide_previous(GuideTarget target, float3 guess, float initial_ior, bool force_reflection,
                    out float3 result) -> bool {
    var launch = normalize(guess);
    for (uint iteration = 0; iteration < 6; ++iteration) {
        let u = normalize(cross(abs(launch.z) < 0.9 ? float3(0, 0, 1) : float3(0, 1, 0), launch));
        let v = cross(launch, u);
        GuideDifferential d = {params.previous_camera.origin.xyz, 0., 0., u, v};
        RayDesc ray = {d.origin, 0., launch, 1e6};
        var incident = initial_ior;
        uint2 chain = uint2(2166136261u, 374761393u);
        bool updated = false;
        for (uint count = 0; count <= target.count; ++count) {
            // 折射后初猜可能落在接收面的相邻方块。迭代时延拓已知目标平面，
            // 收敛后才追踪末段并验证可见性，不能把初猜的遮挡当成最终遮挡。
            if (count == target.count) {
                if (any(chain != target.chain) ||
                    !guide_intersect(d, ray.Direction, target.position, target.normal))
                    return false;
                let det = dot(cross(d.pu, d.pv), target.normal);
                if (abs(det) < 1e-9)
                    return false;
                let residual = target.position - d.origin;
                let step = float2(dot(cross(residual, d.pv), target.normal),
                                  dot(cross(d.pu, residual), target.normal)) /
                           det;
                if (!all(isfinite(step)))
                    return false;
                let next = normalize(launch + step.x * u + step.y * v);
                let pixels = 0.5 * float2(DispatchRaysDimensions().xy) *
                             (rr_project(params.previous_camera, next) -
                              rr_project(params.previous_camera, launch));
                // 当前射线与修正方向可能分处接收面的两侧。仅在射线实际可见时接受，
                // 否则在剩余预算内用修正方向复验，避免纹素或小方块边沿一圈假遮挡。
                if (max(abs(pixels.x), abs(pixels.y)) <= 0.01) {
                    var check : MaterialHit = {};
                    trace_material(ray, check, 0x7fu);
                    if (check.status != PathStatus.Miss && check.status != PathStatus.Dielectric &&
                        !guide_mirror(check) &&
                        all(uint2(check.instance, check.quad) == target.identity)) {
                        result = next;
                        return true;
                    }
                    if (all(next == launch))
                        return false;
                }
                launch = next;
                updated = true;
                break;
            }
            var hit : MaterialHit = {};
            trace_material(ray, hit, 0x7fu);
            if (hit.status == PathStatus.Miss)
                return false;
            if (!guide_intersect(d, ray.Direction, hit.endpoint.position, hit.endpoint.normal))
                return false;
            let boundary = hit.status == PathStatus.Dielectric || guide_mirror(hit) ||
                           (count == 0 && force_reflection);
            if (!boundary)
                return false;
            let b = guide_boundary(hit, count == 0 && force_reflection, incident, ray.Direction);
            float eta;
            let next = guide_direction(ray.Direction, b, incident, eta);
            if (!guide_side(ray.Direction, next, b, eta))
                return false;
            let optical = dot(b.optical, ray.Direction) > 0. ? -b.optical : b.optical;
            let cosine = abs(dot(next, optical));
            if (cosine < 1e-5)
                return false;
            let scale = eta == 0. ? 1. : eta;
            let slope =
                eta == 0. ? -2. : eta * eta * abs(dot(ray.Direction, optical)) / cosine - eta;
            d.du = scale * d.du + slope * dot(optical, d.du) * optical;
            d.dv = scale * d.dv + slope * dot(optical, d.dv) * optical;
            chain = guide_hash(chain, b.identity, eta);
            ray.Origin = pt::offset_origin(hit.endpoint, next);
            // 保留解析交点，只同步防自交偏移。若每跳都替换为重心重建位置，
            // 大三角形切向分量的舍入会使 4K 下的残差在 0.01 像素阈值两侧震荡。
            d.origin += ray.Origin - hit.endpoint.position;
            ray.Direction = next;
        }
        if (!updated)
            return false;
    }
    return false;
}
func guide_finish(RrGuide g, float2 motion, bool specular_only, float front_specular) {
    let pixel = DispatchRaysIndex().xy;
    if (specular_only)
        rr_spec_velocity[pixel] = motion;
    else {
        if (front_specular >= 0.)
            g.specular = front_specular;
        g.motion = g.spec_motion = motion;
        rr_store(pixel, g);
    }
}
// 先完成并发布几何 guide，再求解运动；其余输出不跨 shooting 的 TraceRay 存活。
func guide_motion(GuideTarget target, float3 guess, float initial_ior, bool force_reflection,
                  bool specular_only) {
    float3 previous;
    let pixel = DispatchRaysIndex().xy;
    let motion =
        guide_previous(target, guess, initial_ior, force_reflection, previous)
            ? rr_motion(previous, camera_ray(params.camera, 0.5 + params.rr_jitter).Direction)
            : float2(32760.);
    if (!specular_only)
        rr_velocity[pixel] = motion;
    rr_spec_velocity[pixel] = motion;
}
func optical_path(GuideBoundary first, float distance, float initial_ior, bool force_reflection,
                  bool specular_only, float front_specular) {
    let camera = camera_ray(params.camera, 0.5 + params.rr_jitter);
    var ray = camera;
    var incident = initial_ior;
    var b = first;
    float eta;
    let next = guide_direction(ray.Direction, b, incident, eta);
    if (!guide_side(ray.Direction, next, b, eta))
        return;
    float3x3 unfold = float3x3(1, 0, 0, 0, 1, 0, 0, 0, 1);
    if (eta == 0.)
        guide_reflect(unfold, b);
    bool nonlinear = (eta != 0. && eta != 1.) ||
                     (any(b.optical != b.point.normal) && any(b.optical != -b.point.normal));
    uint2 chain = guide_hash(uint2(2166136261u, 374761393u), b.identity, eta);
    ray.Origin = pt::offset_origin(b.point, next);
    ray.Direction = next;
    for (uint count = 1; count < path_ray_limit(); ++count) {
        var hit : MaterialHit = {};
        trace_material(ray, hit, 0x7fu);
        if (hit.status == PathStatus.Miss) {
            var g = rr_primary(hit, camera, incident);
            g.diffuse = g.specular = 0.5;
            guide_finish(g, g.motion, specular_only, front_specular);
            return;
        }
        // 近轴等效距离：平行平面堆栈沿垂直入射面的微小角偏转按 n0/n 缩放。
        // 只用于深度和反求初猜，真正的平移仍逐界面求解，不延长接收平面与原光线求交。
        distance += hit.distance * (initial_ior / incident);
        let glass = hit.status == PathStatus.Dielectric;
        if (!glass && !guide_mirror(hit)) {
            var g = rr_primary(hit, ray, incident);
            g.normal = mul(unfold, g.normal);
            g.depth = distance * dot(camera.Direction, params.camera.forward.xyz);
            if (dot(g.normal, camera.Direction) > 0.)
                g.normal = -g.normal;
            let guess =
                (camera.Origin - params.previous_camera.origin.xyz) + distance * camera.Direction;
            let motion = rr_motion(guess, camera.Direction);
            guide_finish(g, motion, specular_only, front_specular);
            if (nonlinear && params.history_frames != 0 &&
                any(camera.Origin != params.previous_camera.origin.xyz)) {
                GuideTarget target = {hit.endpoint.position, hit.endpoint.normal,
                                      uint2(hit.instance, hit.quad), chain, count};
                guide_motion(target, guess, initial_ior, force_reflection, specular_only);
            }
            return;
        }
        if (count + 1 == path_ray_limit())
            return;
        b = guide_boundary(hit, false, incident, ray.Direction);
        float eta;
        let next = guide_direction(ray.Direction, b, incident, eta);
        if (!guide_side(ray.Direction, next, b, eta))
            return;
        if (eta == 0.)
            guide_reflect(unfold, b);
        nonlinear = nonlinear || (eta != 0. && eta != 1.) ||
                    (any(b.optical != b.point.normal) && any(b.optical != -b.point.normal));
        chain = guide_hash(chain, b.identity, eta);
        ray.Origin = pt::offset_origin(hit.endpoint, next);
        ray.Direction = next;
    }
}
[shader("raygeneration")] func raygen_main() {
    let ray = camera_ray(params.camera, 0.5 + params.rr_jitter);
    var first : MaterialHit = {};
    trace_material(ray, first);
    let pixel = DispatchRaysIndex().xy;
    if (params.view_fog_enabled != 0)
        store_fog_depth(params.view_fog, pixel.y * DispatchRaysDimensions().x + pixel.x,
                        FogDepth(first.distance, first.status == PathStatus.Miss));
    let incident = params.camera.origin.w != 0. ? dielectric::WATER_IOR : 1.;
    let front = rr_primary(first, ray, incident);
    rr_store(pixel, front);
    if (first.status == PathStatus.Miss || path_ray_limit() == 1)
        return;
    let glass = first.status == PathStatus.Dielectric;
    let mirror = guide_mirror(first);
    var boundary = guide_boundary(first, false, incident, ray.Direction);
    var medium = incident;
    float eta;
    guide_direction(ray.Direction, boundary, medium, eta);
    let shared = (glass || mirror) && eta == 0.;
    // 同一光心下，纯旋转和视场变化的重投影只依赖入射方向。首交已写入该运动，
    // 无需为镜面运动再追一条光路。玻璃和镜面仍要追踪以确定深度、法线与反照率。
    let separate = !shared && any(front.specular > 0.) && params.history_frames != 0 &&
                   any(params.camera.origin.xyz != params.previous_camera.origin.xyz);
    if (glass || mirror)
        optical_path(boundary, first.distance, incident, false, false,
                     glass && !shared ? front.specular.x : -1.);
    if (separate) {
        boundary.ior = 0.;
        optical_path(boundary, first.distance, incident, true, true, -1.);
    }
}
