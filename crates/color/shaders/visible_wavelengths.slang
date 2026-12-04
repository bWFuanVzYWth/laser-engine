// SPDX-License-Identifier: Apache-2.0
// pbrt is Copyright(c) 1998-2020 Matt Pharr, Wenzel Jakob, and Greg Humphreys.
// 移植自 PBRT-v4 5f7a606 的 util/sampling.h 与 util/spectrum.h；许可见 data/pbrt-Apache-2.0.txt。
module visible_wavelengths;

namespace color::spectrum {
/// PBRT 的四波长可见光采样：在 CDF 空间循环移位，整个路径固定波长包。
/// u 属于 [0,1)，FP32 端点夹取仅防止逆 CDF 舍入越出 360..830 nm。
public func sample_visible_wavelengths(float u) -> float4 {
    let up = frac(u + float4(0., 0.25, 0.5, 0.75));
    return clamp(538. - 138.888889 * atanh(0.85691062 - 1.82750197 * up), 360., 830.);
}
/// 各通道以 nm 为测度的边缘 PDF；颜色积分须逐通道除以它，不能混入方向 MIS。
public func visible_wavelengths_pdf(float4 nm) -> float4 {
    let c = cosh(0.0072 * (nm - 538.));
    return select(nm >= 360. && nm <= 830., 0.0039398042 / (c * c), float4(0.));
}
} // namespace color::spectrum
