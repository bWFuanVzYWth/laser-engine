# OpenPBR 支持子域

材料和数学能力见 `src/lib.rs`、`MATH_AUDIT.md`；原版代码与能量表出处见 `assets/NOTICE.md`。

## 光谱

开启 `spectrum` feature 后，`openpbr::spectral` 将线性 Rec.2020 / D65 的材料重建为三个波长的反射率。
基色和独立薄层 SSS 颜色分别重建，roughness、metalness、权重、厚度与非色散 IOR 保持不变。
介质的 RGB extinction 采用无界系数重建，不乘照明体；发光谱由 `color::rgb_spectrum::emission` 提供。

```rust
fn prepare() -> Result<[u32; 12], Box<dyn std::error::Error>> {
    let wavelengths = color::rgb_spectrum::Wavelengths::new([420., 550., 720.])?;
    let rgb = openpbr::Material::opaque([0.2, 0.4, 0.6], 0.4, 1.5, 0., 0.)?;
    let spectral = openpbr::spectral::Material::from_rec2020(rgb, wavelengths);
    Ok(spectral.to_words()) // 现有 48B ABI，颜色通道现在是三个波长
}
```

Slang 从 `spectral` 导入 `reconstruct_material`、`reconstruct_medium`、`evaluate_spectral` 和 `sample_spectral`。
构建时增加 `color::SHADER_DIR` 的模块搜索目录；GPU 重建资源由 `color::GpuRgbSpectrum` 显式持有，
shader 的 `color::spectrum::RgbSpectrumLut` 使用系数图集、D65 与 sampler 三个绑定。
已测量的反射率／extinction 可以直接以 `from_sampled` 接入，不必经过 RGB 重建。

内核仍使用同一 GGX、能量补偿、事件语义及完整 marginal PDF，三 lane 的均值用于 lobe proposal。
沿整条路径及两侧介质必须使用同一波长包；调用方负责波长采样 PDF、throughput 和 XYZ 积分权重。
结果的 response 和 medium 通道不能作为 RGB 显示。此次增加的是光谱颜色和吸收，不包含折射率色散或薄膜干涉。

验证：`cargo test -p openpbr --features gpu-tests --test gpu -- --include-ignored`，
包括硬件过滤与 CPU 重建的误差包络，以及光谱 BSDF 与独立 CPU 准备输入的采样/响应/PDF 对照。
