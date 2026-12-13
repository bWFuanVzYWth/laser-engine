implementing pt;

namespace pt {
// 符号翻转是球面等距变换。太阳盘跨过坐标面时，多个符号组合可以产生同一方向。
float3 octant_sign(uint k) {
    return select((k & uint3(1, 2, 4)) != 0, float3(-1.), float3(1.));
}

/// 远处均匀圆盘经轴对齐光滑介质链反推到散射点的方向提案。
///
/// 令 p=nω。法向为第 j 轴时，反射只翻转 p_j，折射保持切向分量，
/// p_j² 增加 n_out²−n_in²。空气和单一玻璃之间 Δ=n²−1>1 时，
/// 从盘上方向 s 逆推，p_i²=s_i²+k_iΔ 非负，故整系数 k_i 都非负。
/// 三个 k 之和在空气中为 0，在玻璃中为 1。无论链多长，空气只需
/// 8 种符号，玻璃多选一条轴。每次只追一条真实路径，无需枚举界面。
///
/// 水、多种折射率或斜面仍可用此提案，但覆盖可能不完整。积分器必须
/// 保留支持域外的 BSDF 路径，并验证实际终点、可见性与逐界面的输运。
public struct AxisSpecularChain {
    /// 圆盘中心单位方向，外部介质折射率归一为 1。
    public float3 center;
    /// 1−cos(角半径)，要求为正；也等于盘边缘到中心的弦长平方的一半。
    public float height;

    /// 在真实终点测试原始圆盘。地平线及遮挡另由场景处理。
    public bool hits_light(float3 w) {
        let d = w - center;
        return dot(d, d) <= 2. * height;
    }

    // 最近的镜像中心与 w 同象限，避免对大多数 BSDF 方向做八次测试。
    bool in_images(float3 w) {
        let d = abs(w) - abs(center);
        return dot(d, d) <= 2. * height;
    }

    float image_pdf(float3 w) {
        if (!in_images(w))
            return 0.;
        // 任一异号分量的距离至少为 |center_i|。盘不跨坐标面时只有最近镜像可能命中。
        float count = 1.;
        if (!all(center * center > 2. * height)) {
            count = 0.;
            [loop] for (uint k = 0; k < 8; ++k) count += float(hits_light(w * octant_sign(k)));
        }
        return count / (8. * 6.283185307179586 * height);
    }

    // 反解出射方向。由切向长度恢复余弦，避免在临界角附近依赖舍入后的法向分量。
    float density<let support_only : bool>(float3 w, float ior) {
        if (ior == 1.)
            return support_only ? float(in_images(w)) : image_pdf(w);
        float sum = 0.;
        // 反解三轴共用一处镜像计数和逆映射，避免每轴再各自展开八镜像循环。
        let momentum = ior * w;
        let jacobian = (ior * ior / 3.) * abs(w);
        [loop] for (uint a = 0; a < 3; ++a) {
            var air = momentum;
            air[a] = 0.;
            let c2 = 1. - dot(air, air);
            if (c2 <= 0.)
                continue;
            let c = sqrt(c2);
            air[a] = sign(w[a]) * c;
            // Snell 的立体角雅可比 dΩ_air/dΩ_medium，轴的离散概率为 1/3。
            if (support_only) {
                if (in_images(air))
                    return 1.;
            } else {
                sum += image_pdf(air) * (jacobian[a] / c);
            }
        }
        return sum;
    }

    /// 只对 BSDF 已接受且几何合法的方向判断支持域。与 pdf 使用相同逆映射。
    public bool covers(float3 w, float ior) {
        return density<true>(w, ior) > 0.;
    }

    /// 计算完整混合密度。normal 朝向观察侧，双面薄片禁止折叠。
    public float pdf(float3 w, float ior, float3 normal, bool fold) {
        if (fold && dot(normal, w) <= 0.)
            return 0.;
        return density<false>(w, ior) * (fold ? 2. : 1.);
    }

    /// disk_direction 在原盘立体角上均匀，u 为独立的 [0,1)² 样本，ior >= 1。
    /// 相反方向等概率，故可把不透明表面的背向样本折到正面并将密度加倍。
    public LightDirection sample(float3 disk_direction, float2 u, float ior, float3 normal,
                                 bool fold) {
        var w = disk_direction * octant_sign(min(uint(u.x * 8.), 7u));
        if (ior > 1.) {
            let a = min(uint(u.y * 3.), 2u);
            let s = w[a] < 0. ? -1. : 1.;
            w /= ior;
            w[a] = 0.;
            w[a] = s * sqrt(max(0., 1. - dot(w, w)));
        }
        if (fold && dot(normal, w) < 0.)
            w = -w;
        return {w, pdf(w, ior, normal, fold)};
    }
};

/// 对主路径做互斥分工。零初始化后只跟踪最后一个连续散射点发出的方向。
/// 只有它落在提案内且随后经过至少一个介质事件，圆盘项才交给辅助路径。
/// 无介质的直接照明、相机直接看到的镜像、天空和局部灯始终走原估计器。
public struct ChainCoverage {
    public uint state;

    /// 每次非介质散射都重置；离散事件或未启用辅助估计器时传 false。
    [mutating] public void scatter(bool covered) { state = covered ? 1u : 0u; }

        /// 记录一次真实反射或折射，透明叠加层不计。
        [mutating] public void dielectric() {
        if (state != 0)
            state = 2;
    }

    /// 在主路径逃逸时，仅跳过已由非空镜面链估计的圆盘辐射。
    public bool replaces_disk() {
        return state == 2;
    }
};
} // namespace pt
