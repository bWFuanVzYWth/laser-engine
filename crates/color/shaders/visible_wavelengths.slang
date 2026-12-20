// SPDX-License-Identifier: Apache-2.0
// pbrt is Copyright(c) 1998-2020 Matt Pharr, Wenzel Jakob, and Greg Humphreys.
// 移植自 PBRT-v4 5f7a606 的 util/sampling.h 与 util/spectrum.h；许可见 data/pbrt-Apache-2.0.txt。
// 分布来自 Radziszewski/Boryczko/Alda 2009 §5.4 Eq.(8)，详见 data/README.md 的可见光采样出处。
module visible_wavelengths;

namespace color::spectrum {
func visible_sample_t<let N : int>(vector<float, N> u) -> vector<float, N> {
    return fma(-1.82750197, u, 0.85691062);
}

// t 位于 [-0.971,0.857]。1±t 均为正，将 atanh 化为一次 log2，系数为 -138.888889 * ln(2)/2。
func visible_nm<let N : int>(vector<float, N> u) -> vector<float, N> {
    let t = visible_sample_t(u);
    let ratio = (1. + t) / (1. - t);
    return clamp(fma(-48.135220910, log2(ratio), 538.), 360., 830.);
}
/// PBRT 可见光逆 CDF；u 属于 [0,1)，夹取仅防止 FP32 舍入越出 360..830 nm。
/// 原始分布：Radziszewski/Boryczko/Alda, An Improved Technique for Full Spectral Rendering,
/// Journal of WSCG 17(1–3), 2009, §5.4 Eq.(8)：p(λ) ∝ sech²(0.0072*(λ−538))。
/// 原文：https://dspace.zcu.cz/items/6efd89cd-ef13-4b52-8d86-d4957a4417d0
/// 逆 CDF 常数移植自 PBRT-v4 5f7a606 的 SampleVisibleWavelengths：
/// https://github.com/mmp/pbrt-v4/blob/5f7a606/src/pbrt/util/sampling.h
public func sample_visible_wavelength(float u) -> float {
    return visible_nm<1>(u).x;
}
/// 单波长的边缘 PDF，以 nm 为测度，区间外为零；调用方负责 1/N 与 1/p 积分权重。
/// 同上 RBA 2009 §5.4 Eq.(8)，0.0039398042 是 PBRT 对 360–830 nm 使用的归一化常数；
/// 对应 util/sampling.h::VisibleWavelengthsPDF，不能替换成仅 Y 响应的密度。
public func visible_wavelength_pdf(float nm) -> float {
    let c = cosh(0.0072 * (nm - 538.));
    return nm >= 360. && nm <= 830. ? 0.0039398042 / (c * c) : 0.;
}
/// 仅用于 sample_visible_wavelength(u) 的同一个 u，不能用于任意波长。
/// 由 RBA 2009/PBRT 的逆 CDF 复用 t：sech²(atanh(t))=1-t²，避免反算 cosh。
/// 采样分布与归一化常数不变；FP32 逆变换/端点夹取带来的舍入差异由 GPU 对照验证。
public func visible_sample_pdf<let N : int>(vector<float, N> u) -> vector<float, N> {
    let t = visible_sample_t(u);
    return 0.0039398042 * fma(-t, t, 1.);
}
/// 使用与逆 CDF 相同的标量样本。
public func visible_sample_pdf(float u) -> float {
    return visible_sample_pdf<1>(u).x;
}
/// 仅提供 400–700 nm 光谱表的场景使用条件分布。常数分别为 F(400) 和 F(700)−F(400)，
/// F(nm) = (0.85691062 − tanh(0.0072 × (538 − nm))) / 1.82750197。
/// 返回波长和以 nm 为测度的逆密度。截取区间后须将原逆密度乘以该区间的概率质量。
public func sample_visible_400_700(float u, out float inverse_pdf) -> float {
    const float mass = 0.8656668431;
    let full = fma(u, mass, 0.0536346497);
    inverse_pdf = mass / visible_sample_pdf(full);
    return clamp(sample_visible_wavelength(full), 400., 700.);
}
/// 先把偏移折回再相加。24 位 CDF 键直接加至 [1,2) 再取 frac 会因 FP32 舍入丢一位。
/// 包、标量后缀和传感器 PDF 共用同一旋转；对 j/4 和 24 位键，结果可精确表示。
public func rotate_cdf<let N : int>(float u, vector<float, N> offset) -> vector<float, N> {
    return u + select(u >= 1. - offset, offset - 1., offset);
}
public func packet_cdf(float u) -> float4 {
    return rotate_cdf<4>(u, float4(0., 0.25, 0.5, 0.75));
}
/// PBRT 的四波长可见光采样：在 CDF 空间循环移位，整个路径固定波长包。
/// u 属于 [0,1)，FP32 端点夹取仅防止逆 CDF 舍入越出 360..830 nm。
public func sample_visible_wavelengths(float u) -> float4 {
    let up = packet_cdf(u);
    return visible_nm(up);
}
/// 各通道以 nm 为测度的边缘 PDF；颜色积分须逐通道除以它，不能混入方向 MIS。
public func visible_wavelengths_pdf(float4 nm) -> float4 {
    let c = cosh(0.0072 * (nm - 538.));
    return select(nm >= 360. && nm <= 830., 0.0039398042 / (c * c), float4(0.));
}
} // namespace color::spectrum
