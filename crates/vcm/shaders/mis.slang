implementing vcm;

namespace vcm {

func squared(float value) -> float {
    return value * value;
}

/// 当前子路径顶点的平方 MIS 前缀。adjacent 为 dVCM，connections 为 §6.1 的 cVC。
/// merges 在推进时纳入各竞争顶点的有效核面积，密度转换采用几何法线与面积度量。
/// https://iliyan.com/publications/ImplementingVCM/
public struct Prefix {
    public float adjacent, connections, merges;

    /// 以首个光侧表面顶点初始化。forward_area 已含发射方向到该表面的转换。
    public static func from_light(float forward_area, float reverse_jacobian, float light_area)
        -> Prefix {
        return Prefix(squared(rcp(forward_area)),
                      squared(reverse_jacobian * light_area / forward_area), 0.);
    }

    /// 发射和直接连接允许使用不同的端点密度。无限光源在立体角度量下取 reverse_jacobian=1。
    public static func from_emitter(float forward_area, float reverse_jacobian, float trace_pdf,
                                    float connect_pdf) -> Prefix {
        let inverse = rcp(trace_pdf * forward_area);
        return Prefix(squared(connect_pdf * inverse), squared(reverse_jacobian * inverse), 0.);
    }

    /// 通过一条边推进。连续事件传入立体角密度和出发顶点的 (N * 核面积)²。
    /// delta 事件传入离散概率质量，无本地合并策略。
    public func advance(float forward, float reverse, float cosine_out, float cosine_in,
                        float distance_squared, bool delta, float eta_squared) -> Prefix {
        let inverse_forward = rcp(forward * cosine_in);
        let scale = cosine_out * inverse_forward;
        let reverse_ratio = squared(scale * reverse);
        if (delta)
            return Prefix(0., connections * reverse_ratio, merges * reverse_ratio);

        return Prefix(squared(distance_squared * inverse_forward),
                      connections * reverse_ratio + adjacent * squared(scale),
                      merges * reverse_ratio + eta_squared * squared(scale));
    }

    /// 返回此前顶点产生的连接与合并累计比率。
    public func connection_ratio() -> float {
        return connections + merges;
    }

    /// 一个端点对连接权重的竞争项，eta 使用当前端点的有效核面积。
    public func connection_sum(float eta_squared, float reverse) -> float {
        return eta_squared + merging_sum(reverse);
    }

    /// 合并权重分母的一侧，已乘 eta²。调用方用 eta 除以完整分母，包含合并归一化。
    public func merging_sum(float reverse) -> float {
        return adjacent + connection_ratio() * squared(reverse);
    }
};

} // namespace vcm
