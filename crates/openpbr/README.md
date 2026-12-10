# 覆盖 MERS 的 OpenPBR 子集

本 crate 的目标是刚好覆盖 MERS 表面着色所需的 OpenPBR 子集：标量粗糙度的 GGX、
介电/导体反射、连续金属度、Lambert 与薄层 SSS 混合、界面折射和完整多次散射补偿。
不实现通用 OpenPBR 材料图、粗糙漫反射、可调各向异性、coat、fuzz、薄膜或厚体 SSS。
发光、法线、薄层适用性与介质边界由应用适配；厚或未知厚度的 SSS 回退由调用方决定。

RGB MERS 实时入口 `compact_opaque` 只接收底色和标量参数，薄层反照率由底色等比导出。
其 68 B FP32 状态缓存一次查表结果、有效 IOR、导体补偿和完整提案权重，跨阶段不持有资源。
漫反射统一用余弦半球采样；不再复现上游零粗糙度 EON 的随机方向映射。
公开的材料/介质 ABI 仍供边界转换、光谱重建和独立数值验证使用。

原能量表的 44×32×159 RGBA16F 布局和字节保持不变；不透明入口只解码反射所需分量。
材料和数学契约见 `src/lib.rs`、`MATH_AUDIT.md`；来源与许可见 `assets/NOTICE.md`。

## 光谱

### HWSS 共路径入口

`mers_hwss` 使用 `spectrum_packet` 的编译期波长包，默认由 `spectrum_config.slangh`
选择 **PBRT SampleVisible、4 通道**（`SPECTRAL_STRATEGY=1`、`SPECTRAL_CHANNELS=4`）。
离屏实验可用 `-D` 显式覆盖；下文三波长 Rust 材料 ABI 是独立入口，不控制该默认值。
状态为 `2*N+9` 个 FP32 标量，默认 68 B；所有 lane 共享几何、能量查询及 lane0 提案方向，
各 lane 返回自身的响应和方向边缘 PDF。调用方维护整条路径的混合密度，并在传感器补偿波长 PDF。

波长分布及 PBRT 实现出处见 [color 数据说明](../color/data/README.md#可见光采样出处)。
共享路径的相关理论为 Alexander Wilkie、Shaba Nawaz、Marc Droske、Andrea Weidlich、Johannes Hanika，
**Hero Wavelength Spectral Sampling**，*Computer Graphics Forum* 33(4)，2014，
[DOI: 10.1111/cgf.12419](https://doi.org/10.1111/cgf.12419)，[原文 PDF](https://jo.dreggn.org/home/2014_herowavelength.pdf)。
该论文说明 hero 决定方向、伴随波长沿同一路径估计及组合采样密度的依据。
本项目采用 PBRT 的 **CDF 空间**等距循环移位，而原 HWSS 的基本构造在波长空间等距移位；
不能直接把两者的采样密度互换，也不声称完整移植 PBRT 或论文中的积分器。

### 色散和双向密度

`dispersion` 用 d 线 IOR 和 Abbe 数计算 hero 两侧的绝对折射率。调用方在路径方向开始随波长分离时
使用 `spectral_path::collapse_to_hero`，按当前前缀的 hero 后验概率补偿吞吐，保持已累积的辐射不变。
均匀后验时对应 [PBRT TerminateSecondary](https://github.com/mmp/pbrt-v4/blob/5f7a606/src/pbrt/util/spectrum.h) 的 `N` 倍补偿。

`spectral_path::PrefixDensity` 在各子路径自己的生成顺序中消费逐波长概率。
共用一组波长及同一个均匀 hero 时，用 `shared_hero_log_density` 求联合密度。
它计算的是 `mean(p_camera[lane] * p_light[lane])` 的 `log2`；样本连接使用的测度由调用方统一。
`mers_hwss::reverse_pdf` 提供普通 MERS 提案的反向条件概率。固体界面的连续反向概率用
`refractive_reverse_pdf`，已验证镜面方向的离散概率用 `refractive_delta_mass`。
两种 `TransportMode` 共享采样概率，按传输模式调整折射响应。

### 三波长材料转换接口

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
