implementing offline_pt;

namespace offline_pt {
namespace vcm {

func squared(float value) -> float {
    return value * value;
}

/// 当前子路径顶点的平方 MIS 前缀。adjacent 为 dVCM，其余两项为 §6.1 的 cVC、cVM。
/// 前缀与合并半径无关，密度转换采用几何法线与面积度量。
/// https://iliyan.com/publications/ImplementingVCM/
public struct Prefix {
    public float adjacent, connections, merges;

    /// 以首个光侧表面顶点初始化。forward_area 已含发射方向到该表面的转换。
    public static func from_light(float forward_area, float reverse_jacobian, float light_area)
        -> Prefix {
        return Prefix(squared(rcp(forward_area)),
                      squared(reverse_jacobian * light_area / forward_area), 0.);
    }

    /// 通过一条边推进。连续事件传入立体角密度，delta 事件传入离散概率质量。
    public func advance(float forward, float reverse, float cosine_out, float cosine_in,
                        float distance_squared, bool delta) -> Prefix {
        let inverse_forward = rcp(forward * cosine_in);
        let scale = cosine_out * inverse_forward;
        let reverse_ratio = squared(scale * reverse);
        if (delta)
            return Prefix(0., connections * reverse_ratio, merges * reverse_ratio);

        return Prefix(squared(distance_squared * inverse_forward),
                      connections * reverse_ratio + adjacent * squared(scale),
                      merges * reverse_ratio + squared(scale));
    }

    /// 返回连接使用的累计比率 dVC。eta 取发射路径数乘合并圆盘面积。
    public func connection_ratio(float eta_squared) -> float {
        return connections + eta_squared * merges;
    }

    /// 一个端点对连接权重的竞争项，调用方再乘生成该端点的面积密度平方。
    public func connection_sum(float eta_squared, float reverse) -> float {
        return eta_squared + adjacent + connection_ratio(eta_squared) * squared(reverse);
    }

    /// 合并权重分母的一侧，已乘 eta²。调用方用 eta 除以完整分母，包含合并归一化。
    public func merging_sum(float eta_squared, float reverse) -> float {
        return adjacent + connection_ratio(eta_squared) * squared(reverse);
    }
};

} // namespace vcm
} // namespace offline_pt
