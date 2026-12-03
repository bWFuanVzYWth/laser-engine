// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0 AND BSD-3-Clause
/// 光谱适配：保留现有闭包/PDF/非色散 IOR，颜色 lane 改为同一路径的三个波长。
/// 所有 nm 须为有限 [360,830]，整条路径及两侧介质使用相同波长包和采样权重。
module spectral;
__exported import api;
import rgb_spectrum;

namespace openpbr {
/// 已准备的三波长反射率材质；同一包不可在路径中途换序。
public struct SpectralMaterial {
    public var material : Material;
    public var wavelengths : float3;
};
/// 非色散 IOR 与三波长 extinction；吸收不乘 D65。
public struct SpectralMedium {
    public var values : float4;
    public var wavelengths : float3;
};
/// 从线性 Rec.2020 基色及独立薄层 SSS 反照率重建；输入须符合 Material 契约。
public func reconstruct_material<Lut>(lut : Lut, material : Material, nm : float3)
    -> SpectralMaterial where Lut : color::spectrum::IRgbSpectrumLut {
    var sampled : Material = material;
    sampled.base_roughness.xyz = color::spectrum::reflectance(lut, material.base_roughness.xyz, nm);
    if ((material.control.x & 4u) != 0u)
        sampled.set_subsurface_albedo(
            color::spectrum::reflectance(lut, material.subsurface_albedo(), nm));
    return {sampled, nm};
}
/// 输入 medium 的 yzw 是非负线性 Rec.2020 系数，返回同三个波长的吸收系数。
public func reconstruct_medium<Lut>(lut : Lut, medium : float4, nm : float3)
    -> SpectralMedium where Lut : color::spectrum::IRgbSpectrumLut {
    return {float4(medium.x, color::spectrum::coefficient(lut, medium.yzw, nm)), nm};
}
/// 全闭包连续响应和 marginal PDF；结果的三个 response lane 是波长，不是 RGB。
public func evaluate_spectral<EnergyLut>(energy : EnergyLut, material : SpectralMaterial,
                                         normal : float3, view : float3, direction : float3,
                                         incident : SpectralMedium, transmitted : SpectralMedium)
    -> Evaluation where EnergyLut : IEnergyLut {
    return evaluate(energy, material.material, normal, view, direction, incident.values,
                    transmitted.values);
}
/// 完整闭包采样；Sample.medium 的 yzw 是同三波长 extinction，跨边界不重建波长。
/// 保留原始 response/pdf、eta 与事件；调用方以自身的波长 PDF/XYZ 权重累计辐射。
public func sample_spectral<EnergyLut>(energy : EnergyLut, material : SpectralMaterial,
                                       normal : float3, view : float3, u : float3,
                                       incident : SpectralMedium, transmitted : SpectralMedium)
    -> Sample where EnergyLut : IEnergyLut {
    return sample(energy, material.material, normal, view, u, incident.values, transmitted.values);
}
} // namespace openpbr
