// SPDX-License-Identifier: GPL-3.0-only
/// 所有路径深度的离散介电分支提案；不改 Fresnel、吸收或辐射输运的 eta 修正。
module delta_policy;
namespace openpbr {
namespace sampling {
/// 输入为应用事件掩码后的非负反射／透射能量，输出同顺序的离散概率。
/// 将原条件反射概率 F=r/(r+t) 改为 sqrt(F)。用有理化式计算透射概率，
/// 避免 F 接近 1 时直接计算 1-sqrt(F) 的相消；单一有效分支保持概率 1。
/// 平方根是本项目的采样启发式；物理响应／PDF 分离方式参考 PBRT 4e Dielectric BSDF：
/// https://pbr-book.org/4ed/Reflection_Models/Dielectric_BSDF
public func delta_probabilities(reflection : float, transmission : float) -> float2 {
    if (!(reflection > 0.))
        return transmission > 0. ? float2(0., 1.) : float2(0.);
    if (!(transmission > 0.))
        return float2(1., 0.);
    let total = reflection + transmission;
    let reflected = sqrt(reflection / total);
    let transmitted = (transmission / total) / (1. + reflected);
    return float2(reflected, transmitted);
}
} // namespace sampling
} // namespace openpbr
