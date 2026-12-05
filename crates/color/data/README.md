# CIE 1931 2° 标准观察者

`CIE_xyz_1931_2deg.csv` 是 CIE 发布的原始配色函数表。每行依次为波长（nm）、x̄、ȳ、z̄，覆盖 360–830 nm，间隔 1 nm。

International Commission on Illumination (CIE), Vienna, 2019. [数据集 DOI](https://doi.org/10.25039/CIE.DS.xvudnb9b) · [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) · [原始 CSV](https://files.cie.co.at/Publications-datasets/CIE_xyz_1931_2deg.csv)

## 光谱标定

International Commission on Illumination（CIE），维也纳，2019。两张原表和随包分发的合并数据均采用 [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)。

| 数据 | 原始 CSV 的 SHA-256 |
| --- | --- |
| [CIE 1931 标准观察者，2°](https://doi.org/10.25039/CIE.DS.xvudnb9b) | `fa663e3535a7e0763a745993a1f0a192eb0275ac46ad2d1befd7626841e713c1` |
| [CIE 标准照明体 D65](https://doi.org/10.25039/CIE.DS.hjfjmt59) | `e76f210bffff3d552ef7113025da5f325d5dfec200dd4b878b1a2f3a507032cb` |

`cie1931_d65.f64le` 由两张 CSV 按波长连接，保留从 360 到 830 nm 的共同区间，共 471 行。每行依次写入 x̄、ȳ、z̄ 和 D65 相对功率四个 IEEE 754 小端 f64。原表中的每个整 nm 都保留，波长由行号给出。数据定义和插值约定见[观察者元数据](https://files.cie.co.at/Publications-datasets/CIE_xyz_1931_2deg.csv_metadata.json)和[D65 元数据](https://files.cie.co.at/Publications-datasets/CIE_std_illum_D65.csv_metadata_v2.json)。

## RGB 光谱重建

`spectrum::bradford_adaptation` 提供显式的观看白点转换，按行返回作用于列向量 XYZ 的矩阵。
调用方选择参考照明体，先做光谱 CIE 积分，再做白点适应和显示原色转换；函数不改变光谱、不做曝光。
大气原有四波长到 RGB 的拟合矩阵已包含原 Sky Tracer 的 `Bradford solar-white-to-D65`。
直接消费原生谱时，调用方也须显式选择观看条件，不能把未适应的 XYZ 当作已使用该太阳白点的场景颜色。

CPU `rgb_spectrum`（`spectrum` feature）及 Slang `rgb_spectrum` 实现
[Jakob / Hanika 2019](https://rgl.epfl.ch/publications/Jakob2019Spectral) 的 sigmoid 二次多项式。
最大通道分区、双 inverse-smoothstep 亮度映射、三线性系数查找、HDR 两倍最大值归一化及 D65 发光重建移植自
[RoboCute](https://github.com/RoboCute/RoboCute) `0d982c77b3fd26c2c5a3c0852be3bd05e5860bd8`，
来源文件 hash 在 `rgb_spectrum.lock.json`；上游采用 Apache-2.0，许可副本在本目录。

输入明确为**线性 Rec.2020 / D65**。sRGB 编码贴图须先解码，再从 BT.709 转到 BT.2020。
`reflectance` 不乘照明体；`emission` 重建谱功率并乘归一化 D65；`coefficient` 是不乘 D65 的非负材质系数。
RGB 对应无穷多个光谱，重建得到的是平滑 metamer；不能恢复真实材质的吸收峰。
极饱和 Rec.2020 颜色也不保证存在完全相符的 [0,1] 反射率谱。
无色输入使用原作者库的解析常量谱，并用有限 ±8192 处理黑白端点。

本地 RoboCute 源码没有其运行时 `rec2020.bytes`，所以本表由原论文作者的
[rgb2spec](https://github.com/mitsuba-renderer/rgb2spec) `721145dedf2491851bd46ab8fd165955cb38ddaf`
重新拟合，不声称与缺失的原表逐字节相同。生成器及系数采用 BSD-3-Clause，见 `rgb2spec-LICENSE.txt`。
`d65_normalized.f32le` 来自上方 CIE D65 原表，沿用 CC BY-SA 4.0。

再生成（已验证 clang 22.1.8，工作目录为固定版本 rgb2spec）：

```powershell
clang++ -O3 -DNDEBUG -std=c++17 rgb2spec_opt.cpp -o rgb2spec_opt.exe
./rgb2spec_opt.exe 64 rec2020.spec REC2020
# 在 laser-engine 中打包到一个新目录，审阅 hash 后再更新资源和 lock。
cargo run -p color --example import_rgb2spec --features spectrum -- C:/path/to/rec2020.spec target/rgb-spectrum-import
```

`rec2020.f32le` 为 `[maxChannel][z][y][x][a,b,c]`，每项 little-endian f32，共 9,437,184 字节。
多项式变量是 nm；GPU 上传时转换为 192×64×64 RGBA32F，x 排列为 `maxChannel*64+x`，不能将原文件直接当图集上传。
D65 为 48×1 R32F，360–830 nm 每 10 nm 一点，归一化因子 `98.89001165954528`。
两张纹理使用 normalized linear clamp、LOD 0，保留完整 f32，`GpuRgbSpectrum` 要求 `FLOAT32_FILTERABLE`。
GPU 过滤权重存在有限子纹素精度，nm 多项式的相消会放大差异；GPU 测试以每轴 1/256 texel 的包络及 f32 舍入界检查，
当前 RTX 4090 样例中对 CPU 全精度插值的最大归一化差为 0.00615，不能要求逐位一致。

## 可见光采样出处

`shaders/visible_wavelengths.slang` 移植自 PBRT-v4 `5f7a606`：
[`src/pbrt/util/sampling.h`](https://github.com/mmp/pbrt-v4/blob/5f7a606/src/pbrt/util/sampling.h)
的 `SampleVisibleWavelengths` / `VisibleWavelengthsPDF`，以及
[`src/pbrt/util/spectrum.h`](https://github.com/mmp/pbrt-v4/blob/5f7a606/src/pbrt/util/spectrum.h)
的 `SampledWavelengths::SampleVisible`。
源码采用 Apache-2.0，许可副本为本目录的 `pbrt-Apache-2.0.txt`。
官方说明见 [PBRT 4e §4.5](https://pbr-book.org/4ed/Radiometry,_Spectra,_and_Color/Representing_Spectral_Distributions)，
[§5 Further Reading](https://pbr-book.org/4ed/Cameras_and_Film/Further_Reading) 明确给出该分布的论文出处。

原始论文：Michał Radziszewski、Krzysztof Boryczko、Witold Alda，
**An Improved Technique for Full Spectral Rendering**，*Journal of WSCG* 17(1–3)，9–16，2009。
[出版记录](https://dspace.zcu.cz/items/6efd89cd-ef13-4b52-8d86-d4957a4417d0)；
[原文 PDF](https://naos-be.zcu.cz/server/api/core/bitstreams/b12b72e6-23d2-402c-878f-237b2ec458c3/content)。
§5.4 式 (8) 用 `1/cosh²(A*(λ-B))` 近似覆盖 XYZ 响应，`A=0.0072 nm⁻¹`、`B=538 nm`。
PBRT 在 360–830 nm 使用归一化密度：

```text
p(λ) = 0.0039398042 / cosh²(0.0072 * (λ - 538))
F⁻¹(u) = 538 - 138.888889 * atanh(0.85691062 - 1.82750197 * u)
λᵢ = F⁻¹(frac(u + i/N)), i = 0..N-1
```

每个 lane 的边缘 PDF 仍为 `p(λᵢ)`；相关分层不改变 `1/N * Σ f(λᵢ)/p(λᵢ)` 的积分期望。
这是一种固定的传感器响应近似分布，不保证任意场景、Oklab 彩噪或相关波长包的总方差最优。
本引擎 HWSS 默认 `N=6`，PBRT 原版默认 `N=4`；六通道是 Prime PT 的实测折中。
