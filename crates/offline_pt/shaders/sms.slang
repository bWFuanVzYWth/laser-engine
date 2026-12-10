implementing offline_pt;
import pt;

namespace offline_pt {
namespace sms {
// Zeltner et al. 2020 的随机种子、流形投影与 Bernoulli 权重。
// https://rgl.epfl.ch/publications/Zeltner2020Specular
// 用接收点的两个射线方向自由度做 Newton 求解。每一步沿链传播解析微分。

/// 镜面顶点的世界空间微分。raw_normal 是未归一化的着色法线，梯度以世界坐标为自变量。
/// ior 是几何背面介质除以正面介质的折射率，必须在当前波长下求值。
public struct Surface {
    public pt::SurfacePoint point;
    public float3 raw_normal;
    public float3 normal_du, normal_dv;
    public float3 grad_u, grad_v;
    public float ior;
    public uint material;
};

/// 调用方提供实际几何与 delta BSDF，且必须和普通路径的介质侧及法线约定一致。
public interface IScene {
    /// 给定单位方向，只有射线最近命中是可采样的 delta 表面时才返回顶点。
    Optional<Surface> intersect(float3 origin, float3 direction);
    /// 返回反射、透射的 radiance 模式响应，含透射 eta 修正。零表示该事件不可采样。
    float2 response(Surface surface, float cosine);
    /// 检查末个镜面顶点和有限面积光源之间的可见性。
    bool visible(pt::SurfacePoint source, pt::TriangleEndpoint light);
};

/// 接收面和用于种子方向的半球。法线指向接收面上允许连续散射的一侧。
public struct Receiver {
    public pt::SurfacePoint point;
    public float3 normal;
};

struct Differential {
    float3 u, v;
};

struct Ray {
    pt::SurfacePoint origin;
    float3 direction;
    Differential dp, dw;
    float throughput;
    uint events;
};

/// 找到的路径以接收点方向和低位优先的透射事件掩码标识。
/// light_direction 指向光源，weight 包含 delta 响应、面积到立体角的变换和 Bernoulli 权重。
public struct Sample {
    public float3 direction, light_direction;
    public float weight;
    public uint events;
};

/// 从相近路径复制的镜面链种子。position 是接收点一侧的第一个镜面顶点。
/// events 按从接收点出发的顺序从低位编码，1 表示透射。length 取 1..32。
public struct Seed {
    public float3 position;
    public uint length, events;
};

/// PCG RXS-M-XS 的独立试验采样流。需要与相机子路径和光源采样使用不同的种子。
public struct Random {
    private uint state;

    /// 从一个独立的随机字初始化。
    public __init(uint seed) {
        state = seed;
    }

    /// 生成 [0, 1) 的均匀样本。
    [mutating] public func next() -> float {
        state = state * 747796405u + 2891336453u;
        let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
        return float(((word >> 22u) ^ word) >> 8u) * (1. / 16777216.);
    }
};

func tangent_frame(float3 n) -> Differential {
    let axis = abs(n.z) < 0.75 ? float3(0., 0., 1.) : float3(1., 0., 0.);
    let u = normalize(cross(axis, n));
    return {u, cross(n, u)};
}

func project(float3 v, Differential frame) -> float2 {
    return float2(dot(v, frame.u), dot(v, frame.v));
}

func tangent_hit(float3 dp, float3 d, float3 n, float inverse_cosine) -> float3 {
    return dp - d * (dot(n, dp) * inverse_cosine);
}

func normal_derivative(Surface surface, float3 dp, float3 n, float inverse_length) -> float3 {
    let dn =
        surface.normal_du * dot(surface.grad_u, dp) + surface.normal_dv * dot(surface.grad_v, dp);
    return (dn - n * dot(n, dn)) * inverse_length;
}

func scatter_derivative(float3 dw, float3 dn, float3 w, float3 n, float eta, float offset,
                        float slope) -> float3 {
    let dc = -dot(dw, n) - dot(w, dn);
    return eta * dw + offset * dn + (slope * dc) * n;
}

func walk<S : IScene>(S scene, Receiver receiver, float3 direction, uint count, bool seed,
                      uint events, inout Random rng) -> Optional<Ray> {
    var ray : Ray = {receiver.point,           direction, {float3(0.), float3(0.)},
                     tangent_frame(direction), 1.,        0u};
    [loop] for (uint i = 0u; i < count; ++i) {
        let hit = scene.intersect(pt::offset_origin(ray.origin, ray.direction), ray.direction);
        if (!hit.hasValue)
            return none;
        let surface = hit.value;
        let w = ray.direction;
        let ng = surface.point.normal;
        let geo_cos = -dot(w, ng);
        let normal_length = length(surface.raw_normal);
        let normal_scale =
            normal_length > 0. && dot(surface.raw_normal, ng) > 0. ? rcp(normal_length) : 0.;
        let n = normal_scale > 0. ? surface.raw_normal * normal_scale : ng;
        let cos_in = -dot(w, n);
        if (abs(cos_in) < 1e-6 || abs(geo_cos) < 1e-6 || geo_cos * cos_in <= 0.)
            return none;
        let response = scene.response(surface, cos_in);
        let side = cos_in > 0. ? 1. : -1.;
        // 选种子事件时让概率和 Fresnel 响应同阶，并保持所有非零事件的支持。
        let eta_ti = side > 0. ? surface.ior : rcp(surface.ior);
        let transmission = response.y * (eta_ti * eta_ti);
        let transmit = seed ? rng.next() * (response.x + transmission) < transmission
                            : ((events >> i) & 1u) != 0u;
        let weight = transmit ? response.y : response.x;
        if (!(weight > 0.))
            return none;

        let facing = n * side;
        let c = abs(cos_in);
        var eta = 1.;
        var offset = 2. * c;
        var slope = 2.;
        if (transmit) {
            ray.events |= 1u << i;
            eta = rcp(eta_ti);
            let discriminant = (1. - eta) * (1. + eta) + (eta * c) * (eta * c);
            if (!(discriminant > 0.))
                return none;
            let root = sqrt(discriminant);
            offset = (eta - 1.) * (eta + 1.) / (eta * c + root);
            slope = eta - eta * eta * c / root;
        }
        let next = eta * w + offset * facing;
        if (dot(next, ng) * geo_cos * (transmit ? -1. : 1.) <= 0. ||
            dot(next, n) * cos_in * (transmit ? -1. : 1.) <= 0.)
            return none;

        let distance = dot(surface.point.position - ray.origin.position, w);
        let inv_cos = -rcp(geo_cos);
        let pu = tangent_hit(ray.dp.u + distance * ray.dw.u, w, ng, inv_cos);
        let pv = tangent_hit(ray.dp.v + distance * ray.dw.v, w, ng, inv_cos);
        let du = normal_derivative(surface, pu, n, side * normal_scale);
        let dv = normal_derivative(surface, pv, n, side * normal_scale);
        let wu = scatter_derivative(ray.dw.u, du, w, facing, eta, offset, slope);
        let wv = scatter_derivative(ray.dw.v, dv, w, facing, eta, offset, slope);
        let inv_length = rsqrt(dot(next, next));
        let unit = next * inv_length;
        ray.dw = {(wu - unit * dot(unit, wu)) * inv_length,
                  (wv - unit * dot(unit, wv)) * inv_length};
        ray.dp = {pu, pv};
        ray.origin = surface.point;
        ray.direction = unit;
        ray.throughput *= weight;
    }
    return ray;
}

func determinant(float2 u, float2 v) -> float {
    return u.x * v.y - u.y * v.x;
}

func close_path<S : IScene>(S scene, Ray ray, pt::TriangleEndpoint light, float3 direction,
                            float3 goal, float distance) -> Optional<Sample> {
    let n = light.normal;
    let w = ray.direction;
    let c = dot(w, n);
    if (abs(c) < 1e-6 || dot(w, ray.origin.normal) * dot(goal, ray.origin.normal) <= 0. ||
        !scene.visible(ray.origin, light))
        return none;
    // 灯面面积对接收点单位立体角的行列式。投影可直接用两个灯面切向量的法线分量。
    let u = tangent_hit(ray.dp.u + distance * ray.dw.u, w, n, rcp(c));
    let v = tangent_hit(ray.dp.v + distance * ray.dw.v, w, n, rcp(c));
    let jacobian = abs(dot(cross(u, v), n));
    let weight = ray.throughput / jacobian;
    if (!(weight > 0.) || !isfinite(weight))
        return none;
    return Sample(direction, goal, weight, ray.events);
}

func solve<S : IScene, let random_events : bool>(S scene, Receiver receiver,
                                                 pt::TriangleEndpoint light, uint count,
                                                 float3 initial_direction, uint initial_events,
                                                 inout Random rng) -> Optional<Sample> {
    var direction = initial_direction;
    var best_error = 4.01;
    var base = direction;
    var step = float3(0.);
    var scale = 1.;
    var events = initial_events;
    [loop] for (uint i = 0u; i < 20u; ++i) {
        Optional<Ray> ray = none;
        if (dot(receiver.normal, direction) > 0.)
            ray = walk(scene, receiver, direction, count, random_events && i == 0u, events, rng);
        if (ray.hasValue) {
            events = ray.value.events;
            let delta = light.position - ray.value.origin.position;
            let distance = length(delta);
            if (!(distance > 0.))
                return none;
            let goal = delta / distance;
            let residual = goal - ray.value.direction;
            let error = dot(residual, residual);
            if (error < 4e-11)
                return close_path(scene, ray.value, light, direction, goal, distance);
            if (error < best_error) {
                let output = tangent_frame(ray.value.direction);
                let input = tangent_frame(direction);
                let goal_du = (goal * dot(goal, ray.value.dp.u) - ray.value.dp.u) / distance;
                let goal_dv = (goal * dot(goal, ray.value.dp.v) - ray.value.dp.v) / distance;
                let u = project(ray.value.dw.u - goal_du, output);
                let v = project(ray.value.dw.v - goal_dv, output);
                let b = project(residual, output);
                let det = determinant(u, v);
                if (abs(det) < 1e-8 * max(dot(u, u), dot(v, v)) || det == 0. || !isfinite(det))
                    return none;
                step = (input.u * determinant(b, v) + input.v * determinant(u, b)) / det;
                base = direction;
                best_error = error;
                scale = min(1., 0.5 / length(step));
                direction = normalize(base + scale * step);
                continue;
            }
        }
        scale *= 0.5;
        if (i == 0u || scale < (1. / 64.))
            return none;
        direction = normalize(base + scale * step);
    }
    return none;
}

func attempt<S : IScene>(S scene, Receiver receiver, pt::TriangleEndpoint light, uint count,
                         inout Random rng) -> Optional<Sample> {
    let to_light = light.position - receiver.point.position;
    let axis = normalize(to_light);
    // 灯光方向附近的种子与全半球提案混合，保留镜面反射和强偏折解的支持。
    let guided = dot(axis, receiver.normal) > 0. && rng.next() < 0.5;
    let z = guided ? lerp(0.8660254, 1., rng.next()) : sqrt(rng.next());
    let phi = 6.283185307179586 * rng.next();
    let r = sqrt(1. - z * z);
    let n = guided ? axis : receiver.normal;
    let frame = tangent_frame(n);
    let direction = normalize(n * z + r * (cos(phi) * frame.u + sin(phi) * frame.v));
    return solve<S, true>(scene, receiver, light, count, direction, 0u, rng);
}

/// 给定固定种子和灯面位置，返回至多一个确定的镜面流形解。权重含面积 Jacobian 和镜面响应。
/// 调用方在 PT 命中同一光源时以相同种子重求，且仅移除与该解匹配的路径贡献。
public func solve_seed<S : IScene>(S scene, Receiver receiver, pt::TriangleEndpoint light,
                                   Seed seed) -> Optional<Sample> {
    let edge = seed.position - receiver.point.position;
    let length_squared = dot(edge, edge);
    if (seed.length == 0u || seed.length > 32u || !(length_squared > 0.))
        return none;
    var unused_rng = Random(0u);
    return solve<S, false>(scene, receiver, light, seed.length, edge * rsqrt(length_squared),
                           seed.events, unused_rng);
}

/// 用首射线方向容差和事件掩码检验同一链长下的路径是否对应求出的解。
public func same_root(Optional<Sample> result, float3 direction, uint events) -> bool {
    if (!result.hasValue || result.value.events != events)
        return false;
    let difference = result.value.direction - direction;
    return dot(difference, difference) < 1e-8;
}

// 若单次命中特定根的概率为 p，则截断于 K 的几何试验满足
// p * E[min(T,K)] = 1-(1-p)^K。普通 PT 使用独立的 K 次全部失败来补齐 (1-p)^K。
/// 对固定接收点、灯面样本及链长估计 SMS 项。
/// 调用方另乘接收点的投影 BSDF、发射和灯的逆联合 PDF（光源选择概率乘条件面积密度）。
/// chain_length 取 1..32，trials 必须为正，同一场景与设置也用于 path_weight。
public func sample<S : IScene>(S scene, Receiver receiver, pt::TriangleEndpoint light,
                               uint chain_length, uint trials, inout Random rng)
    -> Optional<Sample> {
    let result = attempt(scene, receiver, light, chain_length, rng);
    if (!result.hasValue)
        return none;
    var weight = 1u;
    [loop] while (weight < trials) {
        if (same_root(attempt(scene, receiver, light, chain_length, rng), result.value.direction,
                      result.value.events))
            break;
        ++weight;
    }
    var sample = result.value;
    sample.weight *= float(weight);
    return sample;
}

/// 对同一链类的普通 PT 灯光命中估计残余权重。初始方向和事件必须来自实际路径。
public func path_weight<S : IScene>(S scene, Receiver receiver, pt::TriangleEndpoint light,
                                    uint chain_length, uint trials, float3 direction, uint events,
                                    inout Random rng) -> float {
    [loop] for (uint i = 0u; i < trials; ++i) {
        if (same_root(attempt(scene, receiver, light, chain_length, rng), direction, events))
            return 0.;
    }
    return 1.;
}

} // namespace sms
} // namespace offline_pt
