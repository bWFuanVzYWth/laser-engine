# PT 前四项优化与管理员捕获验证

现有代码先提交为 engine `ada1491`、Prime `3016af0`。本报告描述其后的工作区改动。
四项已实施，物理测试通过；机器码变小，noinst 仍严重，不能宣称性能问题已解决。

## 四项实现

1. `opaque_evaluate` 的 response/PDF 共用半向量、GGX 分布和遮蔽几何；fractional metal 的 layer/conductor 也复用反射结果。
   保留完整 marginal PDF、离散质量、TIR 和多重散射。优化前的独立组合保留为测试 oracle。
2. Surface 的 overlay/base 汇合后统一解码；UNORM8 图集、皮肤和 packed tint 使用启动时生成的 256 项精确 sRGB 表。
   emitter alias 把已选择的 Java UV 叶交给发光查询；仅在同 face、重复单元和层复用，跨单元舍入或其他层仍按原规则选择。
3. MERS 发布时扫描可达帧，记录 nonmetal、fractional metal、delta、continuous 能力，由实际 SBT SpecId 裁剪状态准备、评估和采样。
   MERS 空间采样是第零级 Load，没有空间过滤或 mip；时间插值产生的分数金属度及粗糙度/分布极值包络均纳入证明。
   未知资源保持保守集合，几何继续证明薄层 SSS。本负载 SBT 仍为 18 行，缩减的是变体内部的大 BSDF 分支。
4. 能量表移到引擎独占的 RGBA16F 44×32×159 D3 image，x 连续，线性 clamp、LOD 0，替代八次 buffer 读取与插值。
   启动时安装，材质换代不重传。绑定 18/19/20 避开 RR 的 11…17；旧资源保留至 fence。
   移除重复能量 buffer，保留 uniform 对齐槽；无 MERS 时仍保留 alias 偏移零的哨兵。

## 同负载对照

使用已有“采葛LLYSH终”导出，固定 1280×720、radius 128、相机、太阳、seed 0、sample group 256、roulette start 2。
离线累积，无 RR，OMM=false、SER=true。这组数据与原始两份游戏捕获独立。
基线 worktree 只额外加入相同证据输出，着色代码保持基线提交。完整参数、输入 hash 和逐次耗时见同名 JSON。

| 指标 | 基线 | 优化后 |
|---|---:|---:|
| closest-hit 变体数 | 18 | 18 |
| closest-hit 机器码合计 | 1,952,896 B | 1,708,544 B（−12.51%） |
| 最大 closest-hit | 137,344 B | 114,304 B |
| 最大 REG metadata | 124 | 118 |
| PT noinst / 全 PC 样本 | 57.31% | 55.62% |
| 短 GPU Trace，12 次 PT 平均 | 5.936 ms | 6.231 ms |
| 无 profiler，128 spp 三次平均累积墙钟 | 632.03 ms | 598.28 ms（−5.34%） |
| closest-hit SPIR-V（含调试信息） | 2,064,752 B | 3,250,156 B |

机器码降幅明确；SPIR-V 因不同 flow 模板分支而增长，不能把它的长度当作最终机器码。
无 profiler 三次：基线 593.67/637.77/664.66 ms，优化后 593.42/589.24/612.18 ms。
短 GPU Trace 方向相反；没有锁时钟，setup 多一次 submit 还可能使随机帧偏移一帧。
这些数据支持代码体积降低，整体收益尚需稳定复测；不支持已经消除 instruction-cache 问题。
四项合测，不能分别归因；noinst 也不是 I-cache miss 的直接计数。

原始 120-submit 捕获各约 650 MiB，总解压超过 2 GiB；另抓 12-submit 紧凑数据用于本表。
混淆映射分别有 546,936 / 551,364 B 的独立完整 hash 验证前缀，覆盖用户 CUBIN；参考对象自身不算独立。
每份匹配四个冻结 SPIR-V。函数/reason 总数未截断；详细 PC histogram 达到默认 key budget，没有据此推断行级热点。

128 spp PNG 平均绝对差 0.907/255，RMSE 5.416/255，PSNR 33.46 dB，最大差 251；已检查画面结构。
硬件权重量化和浮点次序会改变后续随机路径；图像对照不是逐位等价或独立无偏性的证明。
正确性还由独立数值 oracle、材质特化、局部光、介质、天空和 RR GPU 测试约束。

## 管理员权限与缺失信息

普通 Codex shell 非管理员，RunAs helper 的实际令牌回写 `elevated=true`。
Nsight 2026.1 版本查询、PC 探针、关闭 PC 的 counter 探针和两版地形捕获均实际成功，输出已校验 SHA-256。
`--version` 正常显示版本但退出 1，不能据此判定权限失败。没有修改全局计数器权限。

新 `nsight_capture` 分开 PC 与详细 counter 采集，冻结代码、SBT 特化、逐次参数、revision、补丁和未跟踪源。
后续采集还记录采集前后 GPU 时钟、功率和温度。操作及限制见工具 README。

仍需有 Present 的同一固定游戏负载：关闭 PC profiler，以帧结束并启用 multi-pass；
从 UI 选择可用的 local load/store、thread activity、instruction-fetch/cache，以及 RT Live State/Stack。
本机 headless 单轮即使关闭 PC，local load/store 等仍缺失；动态 spill、直接 I-cache 指标和精确 live state 继续未知。

## 常规检查

- Prime workspace 全特性全目标编译和 56 项常规测试通过。
- engine 相关四个 crate 的 66 项常规测试通过。
- `color/openpbr/nsight_trace` 严格 Clippy 通过。`laser_vulkan` 普通 Clippy 通过，严格模式仍有既存告警，未用全局 allow 压掉。
- 最终格式检查与 engine workspace 编译结果见验证 JSON。

## GPU 检查

- OpenPBR 11 项通过，包含 1,440 个独立联合评估 case、864 个 flow 采样 case。
- Prime 17 项通过，包含 RR 运动/投影、天空、玻璃/水、局部光、六项材质对照。
- Shader tables 覆盖轴序、过滤边界、257 个标量上传后的 HALF4 对齐、在途替换及失败后保留。
- RR debug 测试首次在默认测试线程栈下溢出。设置 `RUST_MIN_STACK=16777216` 后全部执行通过，没有跳过断言，也没有需要忽略的 SDK 内部错误。
