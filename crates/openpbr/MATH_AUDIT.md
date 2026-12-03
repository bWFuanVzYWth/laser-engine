# OpenPBR 数学审查

2026-12-04：子集范围以 MERS 表面着色需求为准。零漫反射粗糙度统一采用余弦半球采样，
替代旧 EON 的旋转/归一化映射；响应与完整边缘 PDF 保持 Lambert/薄层 SSS 模型，随机方向不再逐值对齐上游。
不透明核使用各向同性 GGX、只解码反射能量，准备时缓存有效 IOR 与 `(1-Ess)/Ess`。
MERS 紧凑状态用一个缩放量重建薄层颜色，17 个 FP32 标量/68 B；权重及零总能量状态完整保存。
能量表的尺寸、通道、过滤方式和原始字节均保持不变。

2026-11-30 对照 RoboCute 的公开 `dev`（`61047fb1`）和默认分支 `master`（`5985e989`）。移植基线是 `dev` 的厚玻璃修复 `0d982c77` 加作者提供的介电高光补丁。基线到当前 `dev` 在 BSDF 目录里增加了可选自由空间衍射，本文涉及的基础和单叶 BSDF 公式保持相同。[厚玻璃修复](https://github.com/RoboCute/RoboCute/commit/0d982c77b3fd26c2c5a3c0852be3bd05e5860bd8) · [公开版本差异](https://github.com/RoboCute/RoboCute/compare/0d982c77...61047fb1) · [作者补丁来源与哈希](assets/reference/README.md)

能量表文件的 SHA-256 与锁定值一致。六个作者文件按原始字节核对均通过；Git 对四个头文件做了换行归一化，因此对仓库 blob 复核这四项时应先统一两侧换行。表的哈希可直接用二进制文件复核。[锁定清单](assets/robocute.lock.json)

## 会改变结果的差异

| 项目 | RoboCute | 引擎及影响 |
| --- | --- | --- |
| 粗糙介电能量补偿 | 用 32³ LUT 的两个方向能量分量，对固体非离散项按两者之和归一化。 | 作者补丁用 44×32×159 的 HALF4 表，分别解码反射和透射补偿，并返回用于分层的方向反射率。表在临界角两侧分区，等 IOR 直接返回 `(1, 1, 0)`。同一材质的粗糙高光和透射可与公开版本有实质差异。[上游传输](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/mono/transmission.hpp) · [补丁](assets/reference/microfacet.hpp) · [引擎解码](shaders/math_microfacet_energy.slang) |
| 分数金属度 `0 < m < 1` | 顶层响应按 `m` 混合。选金属的概率为 `m E_m / ((1−m) E_d + m E_m)`，其中 `E` 为各闭包方向能量的 RGB 均值。 | 响应和选样概率对齐上游。连续 PDF 和共方向离散质量都使用方向能量归一化后的概率；介电端能量为零时，金属端获得全部提案质量。[上游混合器](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/base/mixing.hpp) · [引擎采样](shaders/opaque_sample.slang) · [引擎求值与 PDF](shaders/opaque_evaluate.slang) |
| 混合采样的返回值 | `MixingBSDF::sample` 返回所选分支的加权贡献和选择概率乘条件 PDF。`pdf` 另算所有分支的边缘密度。 | 引擎连续样本返回完整方向响应和边缘 PDF，可直接用于 MIS。光滑金属与光滑介电在同一镜面方向上的离散响应和概率质量相加。零概率端点只进入有正概率的分支。[上游混合器](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/base/mixing.hpp) · [引擎离散与连续路径](shaders/opaque_sample.slang) |
| 薄层 SSS | 直接用输入颜色 `c`。两半球系数分别为 `c(1−g)/2` 和 `c(1+g)/2`。 | 固定 `g = −1/3`，直接消费薄层反照率。给定灰色 0.5 时，与同参数上游一样，反射／透射积分为 1/3／1/6。Prime PT 的 LabPBR 适配层把纹理底色解释为期望的反射颜色，独立写入 SSS 反照率，保留原底色给 Lambert 和金属。输入灰色 0.5 时适配后反照率为 0.75，反射／透射积分为 0.5／0.25。[上游 SSS](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/mono/subsurface.hpp) · [引擎材料接口](shaders/contract_surface.slang) · [GPU 解析值测试](tests/gpu.rs) |

薄片内部多次反射也有一处边界差异。公开版直接求倒数 `1 / (1 − (RA)²)`，引擎沿用作者补丁，为每个通道的分母设 `10⁻¹⁰` 下限；当掠射且衰减接近零，浮点乘积可能舍入到 1。首表面专用采样策略另有 1:1 的反射／内部事件提案，两侧都可达时才启用，调用方须使用该策略对应的 PDF。[上游薄片](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/mono/transmission.hpp) · [薄片级数](shaders/math_delta.slang) · [首表面策略](shaders/primary_policy.slang)

## 对齐的公式与适用域

- **厚玻璃。** 相对折射率取沿光路的 `η_t / η_i`。引擎在透射的离散采样、连续采样及连续求值中使用辐亮度因子 `1/η²`，并在透射事件更新介质。空气进入 IOR 1.5 的玻璃时因子为 4/9，出射时为 2.25。该约定与当前 `dev` 的辐亮度模式一致。默认分支较老，其采样缺少这项修正。上游还支持重要性传输模式及介质栈，引擎调用方显式给出边界两侧介质。[上游折射](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/base/refractive_fresnel_microfacet.hpp) · [连续折射](shaders/dielectric_refract.slang) · [离散折射与薄片](shaders/math_delta.slang)
- **GGX 与 Fresnel。** 在相同各向同性参数下，分布 D、可见法线采样与 PDF、金属的 `1 + F₀ (1−E_ss)/E_ss` 补偿及光滑界限 `max(α) < 10⁻⁴` 对齐。引擎约分了反射遮蔽项和 Snell 折射 Jacobian 来降低相消，透射遮蔽仍使用 Beta 函数，求值采用分段对数和 Stirling 近似。舍入、极端角度附近的数值误差可不同。[上游微面](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/base/microfacet.hpp) · [上游金属](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/mono/conductor.hpp) · [引擎微面](shaders/math_microfacet_distribution.slang) · [引擎 Fresnel 与 Jacobian](shaders/math_fresnel.slang)
- **材料输入。** 引擎采用线性 RGB 和标量粗糙度，普通漫反射对应 EON 的零漫反射粗糙度情形。薄片用显式厚度与消光系数计算吸收。独立漫反射粗糙度、可调各向异性、光谱色散、coat、fuzz、薄膜、衍射和厚体 SSS 超出本次移植范围。[上游 EON](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/mono/diffuse.hpp) · [上游闭包组合](https://github.com/RoboCute/RoboCute/blob/61047fb163181ca24202d7ac73c9fba0ab88bbb0/rbc/shader/include/bsdfs/openpbr.hpp) · [引擎材料接口](src/lib.rs)

验证采用真实 GPU 比对采样和求值的边缘 PDF、离散事件的 Fresnel 与介质切换、薄层 SSS 的解析反射／透射、HALF4 纹素和全部八类特化入口。上述对上游的判断来自固定提交的源码对照；测试数值来自引擎，未运行两套渲染器的逐像素对拍。[测试入口](tests/production.slang) · [不变量测试](tests/gpu.rs)
