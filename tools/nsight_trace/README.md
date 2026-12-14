# Nsight Trace 离线分析

优化跟进：[四项 PT 优化与采集验证](reports/2026-12-03-pt-optimization.md)、[运动 Guide 与 PT 状态优化](reports/2026-12-06-rt-state.md)、[WRPV v11 与镜面链 SER](reports/2026-12-13-v11-ser.md)、[主路径指令构成与局部光源查询](reports/2026-12-13-raygen.md)、[主 PT 首尾、访存与莫顿序实测](reports/2026-12-13-memory.md)、[介质长路径和等时间采样](reports/2026-12-14-medium.md)、[Slang 运输与命中解码优化](reports/2026-12-14-slang.md)、[Slang 局部指令与访存](reports/2026-12-14-slang-local.md)、[主 PT 架构、SER 与 Closest Hit](reports/2026-12-14-architecture.md)、[命中特化消融](reports/2026-12-14-specialization.md)、[按场景收窄与材质计算迁移](reports/2026-12-14-hit-classification.md)、[Raygen 栈构成与实测](reports/2026-12-14-raygen-stack.md)、[光学 Guide、雾与曝光](reports/2026-12-14-auxiliary.md)。

## 新捕获与证据冻结

`nsight_capture` 缺省只写计划，只有 `--run` 才启动目标；`--admin` 使用隐藏 UAC helper，回写实际权限令牌。
输出目录必须全新。`--repo` 保存 revision、补丁及非忽略的未跟踪文件，附 SHA-256；忽略的场景资源须另行冻结。
`--target-env` 原样转发 ngfx 的 `--env`，可将回放参数传入提权后的目标。值会以明文写入计划，请勿传入凭据。
采集前后记录可用的 `nvidia-smi` 时钟、功率、温度和驱动信息，不更改设备设置。

```powershell
cargo build -p nsight_trace --release
$ngfx = 'C:/Program Files/NVIDIA Corporation/Nsight Graphics 2026.1.0/host/windows-desktop-nomad-x64/ngfx.exe'
./target/release/nsight_capture.exe --ngfx $ngfx --exe C:/path/to/app.exe --dir C:/path/to/project --args='--headless --frames 512' --out target/nsight/new-pc --mode pc --start-after-submits 64 --limit-to-submits 12 --repo C:/repositories/laser-engine --repo C:/repositories/prime_pt --run --admin
```

有 Present 的固定游戏场景，不指定触发参数时默认 F11，缺省捕获三帧。分开运行 `--mode pc` 与 `--mode counters`。
Nsight 2026.1 的 `--help-all` 说明 PC profiler 会占用部分 SM/L1TEX 采集资源。
Counters 模式关闭实时 Shader Profiler，以帧结束时启用 multi-pass；headless 的 `--limit-to-submits` 不启用 multi-pass。
两轮须固定相机、动画、场景、种子、分辨率、SPP、warmup；不同随机帧不是同一帧精确重放。
保留 Shader Pipeline / external shader debug collection，使用含 NonSemantic debug info 的 `nsight` 构建。
本机 Nsight 目标参数曾损坏中文目录名，本次用 ASCII junction 指向同一只读地形缓存。

助手向目标传递 `LASER_SHADER_EVIDENCE_DIR` 和 revision。本版引擎每条管线输出实际 Vulkan SPIR-V（含后续 pass/RR guide）及 SHA-256，
`pipeline.json` 保存管线句柄、SBT/SpecId、any-hit 前缀、raygen 特化、debug 状态、设备和驱动；
`frames.jsonl` 保存提交序号、主机时间、尺寸和绑定 5 的原始 u32 参数。主机时间不能直接当作 GPU Ptimer。
逐次写主机文件可能影响性能，须另抓关闭证据输出的 timing-only 数据。旧目标缺失这些信息时保留 unavailable。
`pipelines.groupStackBytes` 记录各管线内 Vulkan 着色器组的栈需求（字节），借用的游戏设备也可记录。分别看 `main`、`single`、`following`、`guides` 和 `pre_trace`，不要相加或当成某条指令的活跃状态与溢出量。
`pipelines.closestHitStages`、`anyHitStages` 和 `preTraceClosestHitStages` 记录去重后实际创建的阶段数。SBT 槽位仍按原来的常量行排列。
独占设备的证据模式还按可用性请求 executable-properties 统计，原名/描述/值写到 `compilerStatistics`；当前 NVIDIA RT 管线可能返回空列表，不可当成零寄存器。
离线对照可显式启用 `RayDispatch::set_stage_timing` 后读取 GPU pass 时间。默认关闭，不需要管理员权限。
`GpuStageTimes::metered_display` 覆盖提交内的可选泛光、自动曝光和显示变换，不含覆盖层和呈现。未执行测光显示链时只记录相邻时间戳的间隔。

混淆 shader 用同捕获的冻结 SPIR-V 明确指定 `--xor-reference-blob` 派生映射，再用其他完整 SPIR-V hash 独立验证。
`unavailableObjects` 给出 blob、字节数及同尺寸候选；尺寸相同不证明身份，SPIR-V 身份也不能代替 SBT/参数证据。
大型捕获可超过 16 个 LZ4 块，本版按输入边界验证实际块数。缺省单 chunk 1024 MiB、总解压 2048 MiB，
可显式设置 `--max-chunk-mib` / `--max-total-mib`。必要时提高 `--max-pc-keys`，并用小 `--pc-top` 控制 JSON 体积。
函数/reason 全量计数与 PC 截断分别报告。

详细 local load/store、thread activity、直接 instruction-cache 指标未必在默认 metric set；
应在有 Present 的 UI 选择可用指标并做 multi-pass，确认覆盖后解释数值。
精确 RT live state / continuation stack 需 Shader Profiler 的 Live State/Stack；REG 或 CUDA LOCAL/STACK 不能代替。
本机两种 headless 探针均成功，但 local load/store 等仍不可用，未填零。

官方说明：[overview](https://docs.nvidia.com/nsight-graphics/UserGuide/gpu-trace-overview.html)、
[GPU Trace UI](https://docs.nvidia.com/nsight-graphics/UserGuide/gpu-trace-ui.html)、
[counter permission](https://developer.nvidia.com/nvidia-development-tools-solutions-err_nvgpuctrperm-permission-issue-performance-counters)。

## 离线分析

从 `simple_engine/scripts/nsight/nsight_diagnostics` 移植为 Rust。
来源、逐文件 hash 与工具范围见 `port.lock.json`。生产工具不调用 Python。
只读取已有捕获并执行 CPU 工具，不启动应用、GPU capture 或 replay；输入在分析前后校验完整 SHA-256。
采集由独立的 `nsight_capture` 程序显式执行，见上节；离线分析程序的行为不变。

```powershell
cargo build -p nsight_trace --release
$hostDir = 'C:/Program Files/NVIDIA Corporation/Nsight Graphics 2026.1.0/host/windows-desktop-nomad-x64'
./target/release/nsight_trace.exe C:/capture.ngfx-gputrace --out target/nsight/run --nsight-host $hostDir --pc-reasons --pc-top 10000 --internal-rt
```

`--out` 必须为新目录或空目录，已有证据不覆盖。退出码：0 完整、3 部分可用、2 失败。
缺失 counter、混淆对象或未知 profile 都独立记录，部分可用不是测量值为零。

支持 WRPV v10 / v11、严格 LZ4 容量上限、安装 DLL 内嵌或 `--schema-dir` 缓存的 protobuf descriptor，
v10 的 5 份或 v11 的 7 份 descriptor 的完整 SHA-256 必须匹配相应版本的已审查集合。未知字段和缺失 required 字段拒绝解码。
支持捕获帧、Dispatch/TraceRays 相邻 GPU Ptimer、管线绑定与原始调用参数。
多时钟值、重复 timestamp 或非正区间不推测耗时。

周期 counter 由隔离 Windows x64 worker 调用 graphics NVPerf host 白名单，最长 300 秒；
百分比按窗口重叠 ns 加权，sum 按样本内均匀假设分摊，缺失覆盖不外推。
`--metric` 可重复指定指标。输出包括原始 `chunks/`、`schemas/`、元数据、GPU 窗口、
`counter-samples.csv`、`counters.json`、`shaders.json`、`summary.json` 和 `report.md`。
PCIe 指标包含 profiler 的数据采集流量，不能直接归为应用的 PCIe 瓶颈。

### WRPV v11 和 Shader Profiler

```powershell
$hostDir = 'C:/Program Files/NVIDIA Corporation/Nsight Graphics 2026.4.1/host/windows-desktop-nomad-x64'
./target/release/nsight_trace.exe C:/capture.ngfx-gputrace --out target/nsight/run11 --nsight-host $hostDir --pc-reasons --shader-profiler --pc-top 64 --max-pc-keys 5000000
```

v11 支持已核对的 2026.4.0 / 2026.4.1 schema。按 `UseApplicationFramesForRegionOfInterest` 选择
`ApplicationFrames` 或 `PresentedFrames`。前后帧提交也会出现在命令流中，请按 `containedFrameIds` 和 counter 覆盖率筛选。
`--pc-reasons` 另行校验插件和设备，已核对 2026.4.1、Arch 400 / Impl 2、PerSM 1。

`--shader-profiler` 显式启用本机 host 目录的 `ngfx-mcp.exe`，经 stdio 读取单设备捕获的官方归因。
测试版本为 2026.4.1。全捕获的官方采样范围可能与按 Ptimer 划分的 PC 窗口差少量边界样本。
使用目录中的 NOINST 名称匹配原因，原始 per-SM 记录的编号和官方接口的编号不通用。
`shader-profiler.json` 保存每个 shader 的静态指令数、样本、停顿分布、全局热点前 100 项、完整 live state 树和可用的 SPIR-V 路径与 SHA-256。
`shader-profiler.md` 列出热点 shader 和调用点的活跃字节与值数。全体 shader 与未归因样本之和须等于官方总数。
v11 在 LZ4 之后混淆。原始私有 CUBIN 无法导出时仍明确标记部分可用。以下 XOR 参照流程仅适用于旧格式。

## Shader、PC 与源码

导出 SPIR-V、用户 CUBIN、标准 shader instructions/debug ELF 和内部 RT redacted ELF。
ELF 符号归属使用经过边界检查的绝对 GPU VA；反汇编副本只规范化符号地址，校验 text 字节未变。
redacted 对象只提供具名范围，不推断缺失的指令、寄存器或 RT continuation stack。

混淆对象需要 `--xor-reference-trace`、`--xor-reference-device`、`--xor-reference-blob` 和
`--xor-reference-spv` 的明确参考；映射长度严格受参考限制。
`--expected-spv-dir` 递归扫描独立冻结的 SPIR-V，以完整 hash 比对。
参考对象自身的 hash 匹配被标为 `referenceDerivedSelfMatch/notIndependent`，不充当独立验证；
其他完整匹配用于记录已独立验证的映射前缀。

`--cuda-bin` 指定 CPU `nvdisasm.exe` / `cuobjdump.exe`。
`--spirv-dis` 配合可重复 `--source-pair device:cubinModule=spirvModule` 关联调试源。
源码、内联调用链、静态指令组成和 PC 样本分别保留。
SASS 首指令允许指向配对 SPIR-V 入口的函数体内指令，修复旧脚本只接受 `OpFunction` 而跳过真实 closest-hit 源码的问题。
已导出 SASS 的源码分析可以单独重跑，不重复求值 counter 或反汇编：

```powershell
./target/release/nsight_trace.exe --source-input target/nsight/run --out target/nsight/source-run --spirv-dis C:/VulkanSDK/1.4.363.1/Bin/spirv-dis.exe --source-pair 0:18=76
```

PC 数据只接受已审查 PerSM version 1 和 16 字节记录。`--pc-reasons` 同时校验
WarpVizPlugin SHA、捕获 Arch=400/Impl=2 及 record version；新安装不沿用旧版私有 reason 枚举。
`--max-pc-keys` 限制所有窗口累计唯一 PC/raw pair，超限时明确关闭频次表；
完整的窗口/函数/reason 计数继续保留，不受 top-N 截断影响。
PC 样本比例不是耗时、调用数、动态指令数或 I-cache miss 计数。REG metadata 不是峰值 live state。

## 验证

`cargo test -p nsight_trace` 运行边界、解压、ABI、PC、SASS 和源位置回归。
有旧工具冻结结果时，可用不含 NVIDIA 测试数据的集成测试逐项比较：

```powershell
$env:LASER_NSIGHT_ORACLE = 'C:/oracle/run'
$env:LASER_NSIGHT_RESULT = 'C:/rust/run'
cargo test -p nsight_trace --test captures -- --ignored
```

测试从 `LASER_NSIGHT_RESULT/summary.json` 读取捕获、host 与参考路径，实际调用当前新编译的 Rust CLI 到临时目录，
再对照旧工具的输入 hash、帧/调用时间、pipeline、PC/reason 计数、counter 覆盖与有限指标；
指标数值的相对误差门限为 1e-12。2026-12-03 两份捕获的结论和重现命令见 `reports/2026-12-03-prime.md`。
