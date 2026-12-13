// SPDX-License-Identifier: GPL-3.0-only
/// 所有路径深度的离散介电分支提案；不改 Fresnel、吸收或辐射输运的 eta 修正。
module delta_policy;
namespace openpbr {
namespace sampling {
// t 单独传入，避免从舍入到 1 的反射能量反推透射。
func sqrt_probabilities(float r, float t) -> float2 {
    let root = sqrt(r);
    return float2(root, t / (1. + root));
}
/// 无损界面满足 r+t=1，保留两个端点的单事件分布。透射概率用有理化式避免相消。
public func lossless_probabilities(float r, bool equal_branch_mass, bool sqrt_proposal) -> float2 {
    let t = 1. - r;
    let p = sqrt_proposal ? sqrt_probabilities(r, t) : float2(r, t);
    return equal_branch_mass && r > 0. && t > 0. ? float2(0.5) : p;
}
/// 输入为应用事件掩码后的非负反射／透射能量，输出同顺序的离散概率。
/// 开启首表面路径分裂时，两种有效事件各占一半。其余情况下反射概率为 sqrt(r/(r+t))。
/// 透射概率用有理化式计算，避免 F 接近 1 时直接计算 1-sqrt(F) 的相消。单一有效分支保持概率 1。
/// 平方根是本项目的采样启发式；物理响应／PDF 分离方式参考 PBRT 4e Dielectric BSDF：
/// https://pbr-book.org/4ed/Reflection_Models/Dielectric_BSDF
public func delta_probabilities(reflection : float, transmission : float,
                                equal_branch_mass : bool = false) -> float2 {
    if (!(reflection > 0.))
        return transmission > 0. ? float2(0., 1.) : float2(0.);
    if (!(transmission > 0.))
        return float2(1., 0.);
    if (equal_branch_mass)
        return float2(0.5);
    let total = reflection + transmission;
    return sqrt_probabilities(reflection / total, transmission / total);
}
} // namespace sampling
} // namespace openpbr
