// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0 AND BSD-3-Clause
/// 共享几何的多波长传输与RGB重建边界。
module hwss;
import rgb_spectrum;
import visible_wavelengths;
import atmosphere_spectrum;
import spectrum_packet;
import color;
#include "spectrum_config.slangh"
[[vk::binding(21, 0)]] Texture3D<float4> spectrum_coefficients;
[[vk::binding(22, 0)]] StructuredBuffer<float4> spectrum_observer;
[[vk::binding(23, 0)]] SamplerState spectrum_sampler;
[[vk::binding(24, 0)]] Texture2D<float4> spectrum_lookup;
namespace spectral {
func observer(float nm) -> float4 {
    return spectrum_lookup.SampleLevel(spectrum_sampler,
                                       float2((clamp(nm - 360., 0., 470.) + 0.5) / 1024., 0.5), 0);
}
/// 会话独占的系数资源；全部波长共享一次系数查询。
public struct Lut : color::spectrum::IRgbSpectrumLut {
    /// 硬件三线性查询系数。
    public func coefficients(float3 uvw) -> float3 {
        return spectrum_coefficients.SampleLevel(spectrum_sampler, uvw, 0).xyz;
    }
    /// RGB灯沿用D65。
    public func illuminant(float nm) -> float {
        return observer(nm).w;
    }
};
// PBRT-v4 5f7a606 util/spectrum.h::SampledWavelengths::SampleVisible 的 CDF 循环移位：
// https://github.com/mmp/pbrt-v4/blob/5f7a606/src/pbrt/util/spectrum.h
// 默认 N=4；RBA 2009 §5.4 Eq.(8) 的 PDF/逆 CDF 在引擎
// color/shaders/visible_wavelengths.slang。与 HWSS 2014 原始波长空间等距移位须区分。
func wavelength(float u, uint lane) -> float {
    let up = frac(u + float(lane) / float(SPECTRAL_CHANNELS));
    return color::spectrum::sample_visible_wavelength(up);
}
/// 所有通道共享可见光分布，以循环移位分层。
public func wavelengths(float u) -> SpectralPacket {
#if SPECTRAL_CHANNELS == 4
    return color::spectrum::sample_visible_wavelengths(u);
#else
    SpectralPacket result = SpectralPacket(0.);
#define F(i) packet_set(result, i, wavelength(u, i));
    PACKET_EACH(F)
#undef F
    return result;
#endif
}
func evaluate_polynomial(float3 coefficients, SpectralPacket nm) -> SpectralPacket {
#if SPECTRAL_CHANNELS == 4
    return color::spectrum::evaluate_reflectance(coefficients, nm);
#else
    SpectralPacket result = SpectralPacket(0.);
#define F(i)                                                                                       \
    packet_set(result, i, color::spectrum::evaluate_reflectance(coefficients, packet_lane(nm, i)));
    PACKET_EACH(F)
#undef F
    return result;
#endif
}
/// 输入为 [0,1] 线性 Rec.2020 反射率，调用方在准备材质时完成钳制。
public func reflectance(float3 rgb, SpectralPacket nm) -> SpectralPacket {
    let coefficients = color::spectrum::reflectance_coefficients(Lut(), rgb);
    return evaluate_polynomial(coefficients, nm);
}
/// 16 B 的消光或无界系数。正尺度表示 RGB 重建谱，零为无吸收，负值仅由纯水专用常量保留。
public struct CoefficientSpectrum {
    public float3 polynomial;
    public float scale;
};
/// 以实测吸收谱替代多项式，保留与不同波长包宽度兼容的紧凑路径状态。
public static const CoefficientSpectrum WATER_ABSORPTION = {float3(0.), -1.};
func water_absorption(float nm) -> float {
    // spectral_sampling.rs 第 0 行从 512 起的 95 个采样点，一格为一米。
    let index = clamp((nm - 360.) * 0.2, 0., 94.);
    return spectrum_lookup.SampleLevel(spectrum_sampler, float2((512.5 + index) / 1024., 0.5), 0).x;
}
/// 查表一次后只保留三项多项式与尺度；黑色保持精确零，不能以 epsilon 代替。
public func unbounded_coefficients(float3 rgb) -> CoefficientSpectrum {
    if (!any(rgb > 0.))
        return {float3(0.), 0.};
    let scale = 2. * max(1e-4, max(rgb.x, max(rgb.y, rgb.z)));
    return {color::spectrum::reflectance_coefficients(Lut(), saturate(rgb / scale)), scale};
}
/// 仅介质消光允许负尺度标记。普通系数直接求多项式。
public func evaluate_coefficient(CoefficientSpectrum value, SpectralPacket nm) -> SpectralPacket {
    SpectralPacket result = SpectralPacket(0.);
    if (value.scale < 0.) {
#define F(i) packet_set(result, i, water_absorption(packet_lane(nm, i)));
        PACKET_EACH(F)
#undef F
        return result;
    }
    return evaluate_polynomial(value.polynomial, nm) * value.scale;
}
/// 按非负 RGB 重建无界光谱，不乘照明体。负通道由归一化后的钳制归零。
public func coefficient(float3 rgb, SpectralPacket nm) -> SpectralPacket {
    // RGB 光源的尺度必非负。介质专用的负尺度查水谱分支在这里不可达。
    let c = unbounded_coefficients(rgb);
    return evaluate_polynomial(c.polynomial, nm) * c.scale;
}
/// 空气是精确恒等输运，不展开光谱包或执行 exp；其余介质保持原来的 Beer 衰减。
public func transmittance(CoefficientSpectrum extinction, SpectralPacket nm, float distance)
    -> SpectralPacket {
    if (extinction.scale == 0.)
        return SpectralPacket(1.);
    return exp(-evaluate_coefficient(extinction, nm) * distance);
}
/// RGB 发光体重建谱乘 D65。原生大气有独立的插值路径。
/// 太空太阳也使用同一D65参考；最终传感器不再额外适应白点。
public func emission(float3 rgb, SpectralPacket nm) -> SpectralPacket {
    let power = coefficient(rgb, nm);
#if SPECTRAL_CHANNELS == 4
    let d65 = float4(observer(nm.x).w, observer(nm.y).w, observer(nm.z).w, observer(nm.w).w);
    return power * d65;
#else
    SpectralPacket result = SpectralPacket(0.);
#define F(i) packet_set(result, i, packet_lane(power, i) * observer(packet_lane(nm, i)).w);
    PACKET_EACH(F)
#undef F
    return result;
#endif
}
/// 四节点保存完整多重散射辐亮度；先重建传输系数，再乘完整D65谱，不经过RGB压缩。
/// 必须除以求解使用的同一太阳源谱；直接log-log插值D65辐亮度会重新引入白点误差。
public func native_spectrum(atmosphere::Spectrum values, SpectralPacket nm) -> SpectralPacket {
    atmosphere::Spectrum transfer = {values.low / spectrum_observer[472]};
    if (!any(transfer.low > 0.))
        return SpectralPacket(0.);
    let scale = spectrum_observer[471].x * spectrum_observer[471].y;
    SpectralPacket result = SpectralPacket(0.);
#define F(i)                                                                                       \
    {                                                                                              \
        let wavelength = packet_lane(nm, i);                                                       \
        packet_set(result, i,                                                                      \
                   atmosphere::interpolate_nonzero_spectrum(                                       \
                       transfer, atmosphere::spectrum_interval(wavelength)) *                      \
                       observer(wavelength).w * scale);                                            \
    }
    PACKET_EACH(F)
#undef F
    return result;
}
/// Fog 投影共享波长区间、零谱判定与太阳归一化；原生四节点值只在该阶段内存活。
public func project_atmosphere_transport(atmosphere::Spectrum light, atmosphere::Spectrum tau,
                                         SpectralPacket nm, out SpectralPacket transmission,
                                         out SpectralPacket radiance) {
    atmosphere::Spectrum source = {spectrum_observer[472]};
    atmosphere::Spectrum transfer = {light.low / source.low};
    let scale = spectrum_observer[471].x * spectrum_observer[471].y;
    let has_tau = any(tau.low > 0.);
    let has_light = any(transfer.low > 0.);
    transmission = SpectralPacket(1.);
    radiance = SpectralPacket(0.);
#define F(i)                                                                                       \
    {                                                                                              \
        let wavelength = packet_lane(nm, i);                                                       \
        let interval = atmosphere::spectrum_interval(wavelength);                                  \
        if (has_tau)                                                                               \
            packet_set(transmission, i,                                                            \
                       exp(-atmosphere::interpolate_nonzero_spectrum(tau, interval)));             \
        if (has_light)                                                                             \
            packet_set(radiance, i,                                                                \
                       atmosphere::interpolate_nonzero_spectrum(transfer, interval) *              \
                           observer(wavelength).w * scale);                                        \
    }
    PACKET_EACH(F)
#undef F
}
func xyz_to_linear_bt709(float3 xyz) -> float3 {
    return float3(dot(xyz, float3(3.2409699419, -1.5373831776, -0.4986107603)),
                  dot(xyz, float3(-0.9692436363, 1.8759675015, 0.0415550574)),
                  dot(xyz, float3(0.0556300797, -0.2039769589, 1.0569715142)));
}
/// radiance已含1/N及方向路径混合密度；太阳和RGB灯共用D65，直接CIE积分后转BT.709。
public func to_linear_bt709(SpectralPacket radiance, SpectralPacket nm) -> float3 {
    float3 xyz = 0.;
#define F(i)                                                                                       \
    xyz +=                                                                                         \
        (packet_lane(radiance, i) / color::spectrum::visible_wavelength_pdf(packet_lane(nm, i))) * \
        observer(packet_lane(nm, i)).xyz;
    PACKET_EACH(F)
#undef F
    return xyz_to_linear_bt709(xyz);
}
/// 由采样键消费同一波长包；PBRT 复用 CDF 值求 PDF。
public func sampled_to_linear_bt709(SpectralPacket radiance, SpectralPacket nm, float u) -> float3 {
#if SPECTRAL_CHANNELS == 4
    let up = frac(u + float4(0., 0.25, 0.5, 0.75));
    let pdf = color::spectrum::visible_sample_pdf(up);
    let x = observer(nm.x).xyz;
    let y = observer(nm.y).xyz;
    let z = observer(nm.z).xyz;
    let w = observer(nm.w).xyz;
    let v = radiance / pdf;
    let xyz = fma(w, v.w, fma(z, v.z, fma(y, v.y, x * v.x)));
#else
    float3 xyz = 0.;
#define F(i)                                                                                       \
    {                                                                                              \
        let up = frac(u + float(i) / float(SPECTRAL_CHANNELS));                                    \
        let value = packet_lane(radiance, i) / color::spectrum::visible_sample_pdf(up);            \
        xyz += value * observer(packet_lane(nm, i)).xyz;                                           \
    }
    PACKET_EACH(F)
#undef F
#endif
    return xyz_to_linear_bt709(xyz);
}
/// 仅归一化整条路径的方向密度，不重复计入波长PDF。
/// HWSS 2014 §3.2 的路径采样技术混合（https://doi.org/10.1111/cgf.12419）：
/// posterior逐跳累乘各lane条件PDF再归一化，保留整条路径的相对密度，不能每跳重置为1/N。
public func advance_density(inout SpectralPacket posterior, SpectralPacket pdf) -> float {
    let density = dot(posterior, pdf);
    if (density > 0.)
        posterior = posterior * pdf / density;
    return density;
}
} // namespace spectral
