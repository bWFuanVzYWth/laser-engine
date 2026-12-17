# Vulkan 4K 覆盖层基准

用 `LASER_RECT_BINS=0` 可单独关闭[设备矩形排列](../../../docs/render2d/rect-bins.md)。日志中 rect_tiles 是独占输出的块数，rect_layers 是完全移出主机扫描的层数，rect_refs 按块计矩形引用。references 仅计其余扫描引用。复测可用 `LASER_SCENE=fern;LASER_LEVEL=16;LASER_MOTION=orbit;LASER_FILTER=mitchell;LASER_CACHE=0;LASER_PIPELINED=1;LASER_RECT_BINS=1`。

Vulkan bench、overlay 与 fractals 示例默认允许[设备分桶](../../../docs/render2d/device-bins.md)。用 `LASER_DEVICE_BINS=0` 对照主机分桶。仅完整扫描、禁用缓存的 Mitchell 帧触发，日志出现 `device bins` 时可核对候选区间、原块数、前景和临时字节。此时 table_bytes 是诊断表长度，实际不上传该表。

`LASER_PIPELINED=1` 在原串行测量后重放同一段采样序列。标准错误另报 pipelined_fps，包含场景生成、准备、上传、提交与末帧等待，允许准备与上一帧 GPU 重叠，不含窗口呈现。标准输出 CSV 保持串行口径。Nsight Graphics 的 Environment 可填 `LASER_SCENE=fern;LASER_LEVEL=16;LASER_FILTER=mitchell;LASER_CACHE=0;LASER_DEVICE_BINS=1`。

在 laser-engine 根目录运行。需要支持 Vulkan 光追的设备。默认每组预热 24 帧，再记录 80 帧。标准错误输出每组 GPU P50、P95 和末帧 RGBA8 的 SHA-256。

```powershell
$env:LASER_WARMUP = 24
$env:LASER_FRAMES = 80
cargo bench -p laser_vulkan --features overlay,display-tests --bench overlay |
    Where-Object { $_ -notmatch '^GPU:' } |
    Set-Content -Encoding utf8 target/overlay.csv
```

默认关闭场景与图块复用，用于测量全量路径。设置 `$env:LASER_CACHE = 1` 后重跑相同命令可测静态复用。示例程序使用 `--cache`。首帧与切换场景仍会触发编译或更新。Box 仅复用 CPU 场景，Mitchell 还可复用设备上的二维前景，扫描表变化时整体失效。日志中的 grid jobs 是全量计划，实际执行的调度请看抓帧。静态测试无法估计动画或大范围失效的尾延迟。

设置 `$env:LASER_MOVE = 1` 会逐帧交替显示和隐藏左上角的半透明光标，扰动靠前的块及部分文字。分别用 `LASER_CACHE=0` 和 `LASER_CACHE=1` 对照，保持预热帧数与采样帧数相同，让末帧处于相同状态。该模式包含重新编译及图块比较的 CPU 成本。将 `LASER_MOVE` 设为 0 恢复静态场景。

### 动态场景

用 `LASER_MOTION` 或窗口参数 `--motion` 指定同一组预建帧。环境变量优先于旧的 `LASER_MOVE`。测量增量路径时显式设置 `LASER_CACHE=1` 或 `--cache`。基准默认运行两种滤波器，窗口默认 Mitchell。

| 模式 | 适用场景 | 变化 |
| --- | --- | --- |
| static | 全部 | 固定场景，默认值 |
| blink | 全部 | 左上角光标交替显示，兼容 LASER_MOVE=1 |
| cursor | 全部 | 半透明矩形每帧水平平移 6 px，往返周期 30 帧 |
| edit | text | 中间一行的 120 和 128 交替出现 |
| tint | text | 同一行只改变预乘颜色 |
| scroll | text | 全部文字每帧垂直移动 0.75 px，往返周期 30 帧 |
| phase | text | 固定 1152 个不同子格相位，测全量开销时关闭缓存 |
| mixed | text | 保留 phase 排版，交替修改左上角 2×2 px 矩形的不透明度 |
| recolor | text | 保留 phase 排版，每帧切换全部字形的颜色与不透明度 |

后六种模式在离屏测试中默认选择 text。窗口切换到其他场景时会恢复 static。预建帧不计入渲染器的缓存开销。核对末帧哈希时须保持帧数与预热一致。

固定 3840×2160，缩放 1，离屏串行提交。场景构建、排版、读回、哈希和日志均在计时外。CSV 单位为微秒。

- `prepare_us` 记录 CPU 每帧准备实例和分块的耗时，复用已缓存轮廓。
- `upload_us` 记录 CPU 调用 set_overlay 的耗时，包含映射区写入。
- `overlay_us` 使用同队列 Vulkan 时间戳，含 2D 重建与合成，排除底图、显示变换和最终编码。
- `wall_us` 从 prepare 开始到 fence 完成，包含测试底图、显示变换、最终编码和等待。没有窗口呈现或实际游戏场景负载。

## Nsight Graphics 抓帧

建议先用以下参数分开抓取全量和动态帧。每次等待管线建立并稳定后再抓。没有 `--cache` 时始终重新渲染。静态场景叠加 `--cache` 后，预热完成的帧通常只剩合成绘制。

| 参数 | 主要观察项 |
| --- | --- |
| `--scene text` | 全屏常规文字的求交、积分和重建 |
| `--scene large` | 大字形长曲线与局部积分 |
| `--scene tiny` | 小字形稀疏工作组 |
| `--scene overdraw` | 高重叠矩形的合成代价 |
| `--scene crossing` | 六层近重合透明斜边的深度细分，离屏需显式指定 LASER_SCENE=crossing |
| `--scene text --motion mixed --cache` | 混合块局部更新与跨帧重建复用 |
| `--scene text --motion edit --cache` | 单个数字变化时的局部求交与重建 |
| `--scene text --motion scroll --cache` | 全画面运动时的全量回退 |



窗口 example 共用基准的场景、底图、缩放和合成路径。它按 3840×2160 创建无边框窗口，连续提交并呈现，关闭基准计时和读回。如果交换链尺寸不符就报错退出，避免悄悄改变负载。

```powershell
cargo build -p laser_vulkan --features display-tests,overlay --example overlay
cargo build -p laser_vulkan --features display-tests,overlay --example overlay --release
```

在 Nsight 中直接启动 `target/debug/examples/overlay.exe` 可保留 Slang 调试信息。对照发布性能时启动 `target/release/examples/overlay.exe`。字体和着色器已经嵌入，无需指定工作目录。

在 Nsight Graphics 的 `Environment` 输入框中用英文分号分隔多项变量，整行粘贴。下例用于低复用文字，启动参数单独填写 `--scene text --motion phase`。

```text
LASER_GLYPH=1;LASER_STAMP=1;LASER_LOCAL=0;LASER_EDGE_ROWS=0
```

- 启动参数示例为 `--scene text --filter mitchell`，也是默认值。可加 `--frames 120` 限制成功提交的帧数。
- 数字键 1–9 依次选择 `hud`、`layers`、`cards`、`bars`、`text`、`large`、`tiny`、`overdraw`、`crossing`。空格切换 Mitchell 和 Box，Esc 退出。切换后等几帧再抓取，避开首次资源扩容和上传。
- 有曲线预计算任务时先执行 `grid_main`，Mitchell 按物理槽分组。单位缩放下沿同一轴有序分离或小集合两两分离、裁剪覆盖整个滤波支撑域的路径块走 `path_main`，其余块走 `mitchell_main`。每次调度的 Y 方向有 4 个工作组。随后的 `vkCmdDraw` 按块合成，每个实例 6 个顶点。Box 直接在绘制阶段求值。
- 窗口路径还包含交换链 blit 和 FIFO 呈现。比较 GPU 工作量时可以选取上述覆盖层命令，整帧时间包含呈现等待。

## 执行计划与复杂遮挡

[4K 消融记录](../../../docs/render2d/ablation.md)列出了各变体的独立收益、适用场景和输出差异。

同一帧中的独立路径块可以汇合单通道重建值，剩余块使用紧凑交点表进行完整有序合成。首帧至少有 128 个独立块且占非空块的一半，仍要求所有普通路径处于小字形支持范围。改色时只有布局、几何、引用、预算和透明剔除均不变才复用交点和重建图。用 `--scene text --motion mixed --cache` 和前述字形开关抓帧，稳定后应跳过求交与字形重建。

以下为旧管线的历史消融结果。当前版本统一使用 Jump。

RTX 4090，3840×2160，Release，Mitchell。开关按关、开、开、关交错，每轮预热 12 帧、记录 48 帧，每档合并 96 帧。GPU 计时单位为 ms。

| 场景 | 唯一变化 | P50 关 / 开 | P95 关 / 开 | P99 关 / 开 |
|---|---|---:|---:|---:|
| mixed，启用 glyph 和 stamp | 缓存 | 1.208 / 0.150 | 1.488 / 0.159 | 1.979 / 0.161 |
| crossing，关闭缓存 | 困难子格重排 | 61.127 / 15.710 | 63.033 / 16.696 | 65.660 / 16.994 |

两组各自末帧 RGBA8 一致。mixed 的差值含 CPU 场景和最终图块复用，不能全部归因于单通道重建图。crossing 仍以原细分深度为限，探测预算不限制重算开销。另试过将每棵细分树的前四层分给 16 个线程，短测超过 150 ms，未采用。

## 曲线求交对照

`LASER_SCENE` 只运行一个场景。新增的 `large` 在 4K 上绘制两个 1500 px 的“鬱”，`tiny` 分散绘制 2304 个 9 px 的“鬱”，`overdraw` 在屏幕中央叠加 128 层半透明圆角矩形。窗口 example 可用 `--scene large` 等参数选择。

`LASER_GRID_BYTES` 设置交点表有效数据上限。窗口版对应 `--grid-bytes N`。默认上限 128 MiB，零关闭预计算，超额实例直接积分。Vulkan 缓冲按 2 的幂增长并跨帧复用，调低预算不会立即释放已有分配。此预算不包含实例和任务表。面积及单通道重建占用求交后的剩余预算。标准错误输出每组任务数与交点表有效字节数。Box 无预计算任务。

```powershell
$env:LASER_SCENE = 'text'
$env:LASER_GRID_BYTES = '0'
cargo bench -p laser_vulkan --features overlay,display-tests --bench overlay
Remove-Item Env:LASER_GRID_BYTES
cargo bench -p laser_vulkan --features overlay,display-tests --bench overlay
Remove-Item Env:LASER_SCENE
```

比较两次 `overlay_us` 和图像哈希。时间戳覆盖预求交、计算依赖、重建及合成。观察 P95、最大耗时及 CPU 准备增量。也可以设置小于正常用量的预算验证混合路径。测试中的 `overlay_quality` 同时比较零预算、部分预算、完整预算、非整数 DPI、重合字形、跨工作组长段和裁剪后的线性 FP16 读回。

几何按双轴单调段分组，每个工作组最多处理 8 条曲线，每条最多 64 个轴向子区间。每个区间存储两个 FP32 局部根。保留两侧局部坐标的舍入方式，同一行或列复用求交结果。分区填充、部分裁剪、细分区域保留通用积分。工作组上限只约束求交预计算，透明重叠和可见性细分仍取决于输入复杂度。

### RTX 4090 交点表开关对照

同一 Release 二进制，按关、开、开、关的顺序运行。每组预热 18 帧、记录 64 帧，每种设置各 128 帧。下表为 Mitchell 路径的 GPU 时间，单位 ms。P95 采用最近秩。未剔除慢帧，最大值只代表本次观测。四轮八场景、两种滤波器的末帧 RGBA8 哈希全部匹配。原五个 4K 场景也与重构前的输出一致。

着色器统一了局部坐标和控制点的乘加顺序。与重构前独立保存的 640×320 质量图相比，Mitchell、Box 各有 3 个像素的 RGB 相差一个 8 位码值，8 倍 Box 参考图有 313 个像素相差一个码值。当前版本交点表开关的线性 FP16 质量测试逐位一致。

| 场景 | P50 关 → 开 | P95 关 → 开 | 最大值 关 → 开 |
|---|---:|---:|---:|
| HUD | 0.394 → 0.101 | 0.542 → 0.104 | 0.809 → 0.105 |
| 密集文字 | 21.988 → 6.246 | 25.310 → 7.012 | 25.861 → 7.666 |
| 超大字形 | 13.149 → 3.189 | 24.582 → 3.954 | 38.951 → 4.776 |
| 小字形 | 3.159 → 1.035 | 4.388 → 1.690 | 4.682 → 2.055 |

密集文字的 CPU 准备中位数从 0.720 增至 0.915 ms。27,648 个求交工作组使用 59,249,672 字节的表。独立的预算扫描每档预热 20 帧、记录 48 帧。交点表预算为 0、8、16、32、64 MiB 时，GPU 中位耗时依次为 23.12、19.89、17.72、13.45、6.61 ms，末帧哈希一致。

四个纯矩形场景都没有求交任务。开启预计算时面板、卡片、细柱、128 层叠加的 GPU 中位耗时分别为 0.760、1.781、1.230、1.348 ms。上述开关只控制曲线预计算，两组都含恒定组和单轴组的专用重建路径。

## 2026-12-15 初版实测（求交重构前）

i9-14900KF，RTX 4090，驱动 616.56，Cargo bench 优化构建。A 为 0ef85be 的原始着色器，B 为本次优化。两版计时使用同一测试程序，提交前仅调整默认帧数、参数检查和哈希打印。按 ABBA、BAAB、ABBA 跑三轮，后两轮先完整预跑一遍。每种场景、滤波器和版本合计 480 帧。合并全部样本取中位数及最近秩 P95，未删除慢帧。下表单位均为毫秒。

| 场景 | Mitchell P50 A → B | Mitchell P95 A → B | Box P50 B | B 准备 / 上传 P50¹ | B 整帧 P50¹ |
|---|---:|---:|---:|---:|---:|
| HUD，8 行带底色文字 | 0.536 → 0.350 | 0.615 → 0.375 | 0.092 | 0.021 / 0.001 | 0.690 |
| 8 层半透明圆角面板 | 10.992 → 1.120 | 11.811 → 1.451 | 0.413 | 0.444 / 0.056 | 1.971 |
| 2700 张描边圆角卡片 | 3.997 → 1.951 | 4.812 → 2.448 | 0.306 | 0.211 / 0.028 | 2.562 |
| 1920 根亚像素偏移细柱 | 7.332 → 1.306 | 8.062 → 1.589 | 0.237 | 0.397 / 0.042 | 2.097 |
| 16×72 组 20 px 中英混排 | 30.528 → 21.771 | 34.634 → 38.676 | 3.127 | 0.717 / 0.043 | 22.985 |

¹ 两列使用 Mitchell，分别取各自的中位数。Box 作为未改动的对照组。

每 200 ms 用 nvidia-smi 记录整卡负载、频率、功耗和温度。升频后 SM 采样为 2820–2850 MHz，最高温度 57°C。首轮 HUD 可能受升频影响。未独占 GPU，整卡统计无法区分后台抢占和着色器自身的波动。

密集文字三轮的 Mitchell P95 分别为 33.90 → 23.31、38.08 → 41.63、32.48 → 38.68 ms。两版均有成串慢帧，最大值 62.04 → 60.78 ms。中位数稳定改善，长尾仍需结合 GPU 队列跟踪定位。仅文字覆盖层的中位数就超过 60 Hz 的 16.67 ms 预算。

## 光栅实例与调度

Mitchell 分块时，`DrawId` 标识按绘制顺序展开的实例，`GeometryId` 标识本轮廓代次内的几何表，`RasterId` 标识本次分块内的光栅求值。仅在单位缩放和非负原点下尝试合并。候选槽冲突最多增加重复计算。相位比较使用精确的四分之一像素网格余量，不量化排版位置。几何、尺寸或相位变化后必须重新分块。只改颜色且可见性不变时可沿用代表实例。

交点任务从光栅实例选择一个代表绘制。局部更新按脏块引用的所有光栅号筛选任务，即使代表绘制自身位于干净块也能保留所需交点。光栅号不会跨计划用作缓存命中依据。日志中的 `rasters` 是当前光栅条目数，可能大于理论最少的等价类数量。

面积调度将每个绘制的起始块号打包成 16 位，两项共用一个 32 位字。零表示直接积分，其余块号从 1 开始，每块容纳 128 个 FP32 面积。面积缓冲基址通过推送常量提供。CPU 端 `Frame2d::plan_areas` 只接收追加调度数据的数组，调用方无需再维护按交点槽号分配的计数数组。

### 光栅身份拆分对照

RTX 4090，4K release，开启同帧面积复用，关闭跨帧缓存。以 `7b27300` 为基线，按旧、新、新、旧顺序各预热 24 帧并记录 80 帧。每版合并 160 帧。单位为 ms。

| text | 基线 | 拆分后 |
|---|---:|---:|
| CPU 准备 P50 | 0.803 | 0.812 |
| CPU 上传阶段 P50 | 0.252 | 0.224 |
| GPU P50 | 2.028 | 2.033 |
| GPU P95 | 2.645 | 2.498 |
| 整体 P50 | 3.497 | 3.448 |

14,976 次绘制使用 93 个光栅实例。GPU 面积索引从 59,904 字节减至 29,952 字节，面积数据仍为 975,872 字节。CPU 引入每次绘制 4 字节的映射和每个光栅条目 8 字节的记录，取消按交点缓冲槽数分配的面积计数数组。打散相位后登记 14,976 个条目，无共享任务，单轮各 80 帧 GPU P50 为 3.988 / 3.993 ms。

## 同帧面积复用

`LASER_AREA=1` 为重复出现的小型路径增加 `area_main`。它在交点求解之后按 1/4 像素子格存储 FP32 面积。颜色、透明度、遮挡和 Mitchell 重建仍按实例计算。绘制实例通过帧内光栅表共享面积。相同轮廓、尺寸和两轴子格相位是复用条件。纯直线字形也能共享，面积表可以从缓冲偏移零开始。该优化与跨帧脏块缓存分开控制。部分重绘仍使用原求值器。

实验只处理完整重建、单位缩放、独立块至少 128 个、单个外框不超过 64×64 px 且重复至少 8 次的情况。逐边模式不启用。额外面积缓冲的有效数据上限为 8 MiB，与交点表共用 `LASER_GRID_BYTES` 预算。后端按二次幂扩容，实际分配包括预留空间。无任务时不调度额外着色器。日志的 full area candidate 仅表示完整更新时的候选量。

```powershell
$env:LASER_CACHE = 0
$env:LASER_SCENE = 'text'
foreach ($motion in 'static','phase') {
    $env:LASER_MOTION = $motion
    foreach ($reuse in 0,1) {
        $env:LASER_AREA = "$reuse"
        cargo bench -p laser_vulkan --features overlay,display-tests --bench overlay
    }
}
Remove-Item Env:LASER_MOTION,Env:LASER_SCENE,Env:LASER_AREA
cargo test -p laser_vulkan --features overlay --lib overlay_area_reuse -- --ignored --nocapture
```

窗口 example 支持 `--scene text --motion phase`。它固定排版，为 1152 个文本起点设置不同的子格相位。该场景会增加交点表开销，适合在同一场景内比较开关。

提交 `7b27300` 的历史基线，2026-12-16，RTX 4090，4K release，关闭跨帧缓存。按关、开、开、关运行，每轮预热 24 帧后采集 80 帧。时间均为 ms。

| 场景 | GPU P50 关 / 开 | GPU P95 关 / 开 | 整体 P50 关 / 开 | 面积字节 |
|---|---:|---:|---:|---:|
| text | 3.524 / 2.027 | 4.463 / 2.559 | 4.985 / 3.484 | 975872 |
| tiny | 0.517 / 0.204 | 0.522 / 0.207 | 1.041 / 0.700 | 184320 |
| large | 2.225 / 2.226 | 2.710 / 2.826 | 2.677 / 2.698 | 0 |

另测 phase 单轮各 80 帧，无复用任务，GPU P50 为 3.995 / 3.987 ms。对应交点表有效数据约 56.5 MiB，超过当时版本的扫描上限。当前版本按光栅条目计数，已移除该上限。上述结果只覆盖当前合成负载。局部曲线列表原型在 9 px 密集小字上退化，未纳入运行管线。

## 单通道重建实验与抓帧

`LASER_STAMP=1` 隐含 `LASER_AREA=1`。两个实验默认关闭。设置在创建覆盖层时读取。抓帧不加 `--cache`，关闭 `LASER_EDGE_ROWS`。先抓 text，再抓 phase 和 tiny。对照组用 `LASER_STAMP=0 LASER_AREA=1`。phase 应没有面积、重建和查表调度。

```powershell
$env:LASER_EDGE_ROWS = '0'
$env:LASER_STAMP = '1'
.\target\release\examples\overlay.exe --scene text
.\target\release\examples\overlay.exe --scene text --motion phase
.\target\release\examples\overlay.exe --scene tiny
```

按 dispatch 检查 `grid_main`、`area_main`、`stamp_main`、`gather_main`、`path_main`、`mitchell_main` 和最终绘制，跳过空批。重建任务输出 8×8 的有符号 FP32 标量块。查表时按实例乘预乘颜色，合计后写入 FP16。通常要求同一像素相位至少出现 8 次。高复用场景可补齐低频相位，见下节。至少 128 个命中槽，任务数不超过命中槽数的四倍。额外重建数据最多 2 MiB，服从交点和面积表剩余预算。视口边缘保留原延拓。线性扫描失败时至多对八个引用做两两分离检查，最多 28 对，保持 0.5 px 余量。此检查独立于实验开关。

首轮基线，2026-12-16，RTX 4090，4K release，Mitchell，关闭跨帧缓存。旧面积版、增加两两检查、再开单通道重建，按 ABC CBA 运行。每轮预热 24 帧后采集 80 帧，每档合并 160 帧，单位 ms。尾延迟有波动。

| 场景 | GPU P50 A / B / C | GPU P95 A / B / C | 整体 P50 A / B / C |
|---|---:|---:|---:|
| text | 2.031 / 1.380 / 0.288 | 2.372 / 2.236 / 0.522 | 3.414 / 2.817 / 1.944 |
| tiny | 0.204 / 0.204 / 0.122 | 0.208 / 0.209 / 0.126 | 0.687 / 0.719 / 0.636 |
| text phase | 3.990 / 3.480 / 3.487 | 4.963 / 4.268 / 4.627 | 5.658 / 5.160 / 5.196 |
| large | 2.227 / 2.221 / 2.220 | 2.710 / 2.689 / 2.584 | 2.692 / 2.715 / 2.702 |

text 从 23072 个独立槽增至 28080，27469 个可直接着色，其余 611 个走路径管线。525 个重建任务占 134400 字节，附加上传包括 29952 字节索引、2100 字节任务和 112320 字节槽表。CPU 调度与上传 P50 从 0.214 增至 0.469 ms。tiny 命中 6140/6600。低复用 phase 的首轮 Nsight 抓帧中，路径求值和交点计算分别为 4.179 和 0.554 ms。

八场景两滤波器中只有 text 和 tiny 的 Mitchell 输出哈希发生变化。O8 与 I 的线性 FP16 读回测试将所有变化像素与抽样非空像素对照双精度积分。O8 峰值误差从 0.000930 降至 0.000483，RMS 从 0.000090 降至 0.000053。I 峰值从 0.000994 降至 0.000431。此精度检查限于测试字体、颜色和黑底。跨帧缓存开启且有复用候选时，静止帧可复用，变化时整帧重建以保持与全量相同的舍入。局部编辑不能同时获得两种优化的全部收益。

### 低频相位与显存驻留对照

2026-12-16，沿用上述设备和 ABC CBA 采样方法，每档 160 帧。A 为上次抓帧的单通道版本，B 为本次单通道版本，C 额外开启 `LASER_LOCAL=1`。三档均使用 `LASER_STAMP=1`、`LASER_CACHE=0`。以下结果单位为 ms。

| 场景 | GPU P50 A / B / C | GPU P95 A / B / C | 整体 P50 A / B / C |
|---|---:|---:|---:|
| text | 0.287 / 0.226 / 0.172 | 0.292 / 0.230 / 0.177 | 1.892 / 1.717 / 1.779 |
| tiny | 0.123 / 0.065 / 0.052 | 0.127 / 0.068 / 0.054 | 0.656 / 0.576 / 0.559 |
| text phase | 3.483 / 3.479 / 3.441 | 4.309 / 4.454 / 4.349 | 5.195 / 5.262 / 5.288 |
| large | 2.224 / 2.221 / 2.211 | 2.813 / 2.593 / 2.790 | 2.706 / 2.707 / 2.712 |

在单通道模式下，若每个光栅条目平均至少使用 16 次、全部外框不超过 32×32、总面积任务不超过 4096 组、交点缓冲后仍有至少 4 MiB 预算，就为低频相位一并生成面积和重建任务。最外侧子格透明时，视口延拓等价于外部补零。全命中时直接按槽号调度。text 命中 28080/28080，面积与重建分别占 1216512 和 168192 字节，省去 112320 字节槽表。tiny 命中 6600/6600，面积与重建分别占 281600 和 90112 字节。两场景正常情况下均不再派发 `path_main`。phase 仍用原解析路径。

上传缓冲保持映射，覆盖层默认使用普通主机可见内存。`LASER_LOCAL=1` 在分配时优先申请可直接写入的设备本地内存，申请或映射失败时退回普通模式。B 和 C 的 text 调度与上传分别为 0.337 和 0.447 ms。显存直写改善 GPU 时间，但增加 CPU 写入开销。另试过显式暂存复制，未得到稳定的整帧收益，未保留该分支。Box 和 Mitchell 分别使用 `fragment_main` 和 `filtered_main`。

B 和 C 的全部场景末帧哈希一致。相对 A，新增命中槽的舍入变化只影响 text 和 tiny 的 Mitchell 末帧哈希。加入单独的低频相位后，双精度对照中 O8、I 的新路径峰值误差分别为 0.000483 和 0.000431。

### 低复用小字形实验

Nsight 的单行环境变量见[抓帧设置](#nsight-graphics-抓帧)。下面的多行命令供 PowerShell 使用。

`LASER_GLYPH=1` 开启单字形工作组，默认关闭。可与 `LASER_STAMP=1` 一起开启，已有面积任务时仍优先使用面积复用。关闭 `LASER_EDGE_ROWS`，不加 `--cache`。此时 phase 可以比较 `glyph_grid_main`、`glyph_main`、`glyph_gather_main` 和 `filtered_main`。将 `LASER_GLYPH` 改为 0 可抓取 `path_main` 对照。

```powershell
$env:LASER_GLYPH = '1'
$env:LASER_STAMP = '1'
$env:LASER_LOCAL = '0'
$env:LASER_EDGE_ROWS = '0'
.\target\release\examples\overlay.exe --scene text --motion phase
```

初版仅在单位缩放、完整更新、至少 128 个独立槽且没有混合槽、128 至 65535 个实例、光栅条目数至少为实例数一半时考虑。所有实例须为可见小路径，外框不超过 23×23 px，距视口各边至少 0.5 px。初版每组 256 线程，按 4×8 子格安排相邻 32 个线程，无子组指令依赖。组共享存储 14976 字节。每个实例只在局部外框计算覆盖率，重建值保留 FP32 的有符号负瓣。按行安排线程的早期版本在同一场景约 2.25 ms。

RTX 4090，4K release，Mitchell，phase，关闭跨帧缓存，按 ABC CBA 交替对照，每轮预热 24 帧、采集 80 帧，每档合计 160 帧，单位 ms。

| 路径 | GPU P50 | GPU P95 | CPU 调度与上传 P50 | 整体 P50 |
|---|---:|---:|---:|---:|
| A 原逐格 | 3.478 | 4.442 | 0.280 | 5.207 |
| B 单字形 | 1.723 | 1.744 | 0.331 | 3.482 |
| C 单字形与显存直写 | 1.697 | 2.107 | 0.480 | 3.620 |

基线 `c52160b` 的 phase 场景中，14976 个实例对应 28080 个屏幕槽。交点表 59249672 字节，重建图 22473216 字节，合并分配 80 MiB。另上传 59904 字节偏移表。单通道重建上限 32 MiB，受 `LASER_GRID_BYTES` 剩余预算约束。缓存候选场景发生变化时全帧重建。八个静态场景两种滤波器的末帧哈希在开关前后一致。phase 发生舍入变化，B 和 C 末帧一致。Vulkan `overlay_glyph_phases` 对 O8、I 和永的变化像素与抽样非空像素做双精度参考对照，三者新路径峰值误差均低于 0.00049，测试还覆盖重复帧和降低预算后的回退。未覆盖任意字体与材料。

### 单字形紧凑交点表

启用方式同上。单字形批次使用 `glyph_grid_main`，相邻子格在公共网格线上共用 FP32 根。每个槽从 8 字节降至 4 字节。普通 `grid jobs` 日志沿用通用布局的预算估计，单字形批次实际交点表用量见 `full glyph candidate` 的 `grid_bytes`。CPU 仍以通用布局保守地筛选预算内的求交任务。phase 交点表从 59249672 降到 29624836 字节。首次分配的交点与重建合并缓冲从 80 降到 56 MiB，已有缓冲不会主动缩容。

4K phase，RTX 4090，release，普通映射，跨帧缓存关闭。基线 A 和紧凑版 B 每轮预热 24 帧，ABBA 每轮记录 80 帧，BAAB 每轮记录 180 帧。合并每版 520 帧，时间单位为 ms。

| 版本 | GPU P50 | GPU P95 | GPU P99 | 整体 P50 | 整体 P95 |
|---|---:|---:|---:|---:|---:|
| A | 1.726 | 2.358 | 2.665 | 3.493 | 4.251 |
| B | 1.522 | 2.273 | 2.513 | 3.279 | 4.075 |

首轮 GPU P95 从 2.320 增至 2.370 ms，反序复测后合并结果有所改善，尾延迟收益仍需更多负载验证。phase 和八个静态场景两种滤波器的末帧 RGBA8 哈希均一致。双精度对照中 O8、I 和永的线性峰值误差均低于 0.00049。另试过扩大条带和调整工作分布，短测未见稳定收益，保留 8 行条带。

### 单字形行掩码与求根

相对于 `e653247`，每组仍有 256 个线程，连续 32 线程处理 8×4 子格。每个子格行预筛一次曲线，以两个 u32 保存首地址和掩码，原始范围超过 32 项则整行回退。每组多一次同步，组共享存储增加 768 字节至 15744 字节。全局缓冲布局不变。紧凑表管线优先连续尝试六次有区间保护的 Newton 步，目标轴 FP32 残差在 1e-7 px 以内时提前退出。该数值不代表输出误差上限。

RTX 4090，4K phase，Mitchell，release，无跨帧缓存，开关同上。ABBA 后 BAAB，每轮预热 24 帧，记录 200 帧。每版 800 帧，时间单位 ms。GPU 列为离屏 overlay 时间。

| 版本 | GPU P50 | GPU P95 | GPU P99 | GPU 最大值 | 整体 P50 | 整体 P95 |
|---|---:|---:|---:|---:|---:|---:|
| A 紧凑表 | 1.519 | 1.842 | 1.901 | 1.912 | 3.253 | 3.614 |
| B 行掩码与求根 | 1.176 | 1.545 | 1.686 | 1.801 | 2.923 | 3.336 |

四轮 B 的 GPU P95 在 1.481 至 1.585 ms，A 在 1.826 至 1.862 ms。未证明任意负载下的尾延迟。临时替换 phase 文本做短测，重复 O8、间隔的永、单个鬱均有改善。纯直线 I 初测从 0.362 增至 0.391 ms，ABBA 复测从约 0.400 降到 0.391 ms，收益不确定。单带跳过掩码的试验未保留。

八个静态场景两种滤波器的末帧哈希一致。4K phase 的 Mitchell 输出中 3 个像素变化，RGB 各最多差 1 级，Alpha 一致。双精度参考检查 O8、I、永和鬱，线性峰值均低于 0.00049。鬱 覆盖跨带引用超限的逐格回退。

## 字形空间分类实验

`LASER_SPATIAL=1` 在登记持久字形时构建两级 8×8 掩码，随轮廓上传。每个节点 16 字节，另有一个 4 字节根地址。基准首次准备日志记录累计建表字形数和索引有效字节。不同场景可能共享已登记的字形，测首次成本时用 `LASER_SCENE` 选择单一场景并重新启动。

单位缩放、单个独立字形且两轴外框均大于 352 px 时，GPU 查询整个 11×11 像素滤波支撑域。每轴至多跨两个细格且所有相交格一致时，直接输出透明或填充色。超出条件、遇到轮廓或表缺失均保留原求值。小字也会构建索引，便于观察额外开销。实验默认关闭，可与逐边积分独立组合。

```powershell
$env:LASER_SCENE = 'large'
$env:LASER_CACHE = 0
foreach ($spatial in 0,1) {
    foreach ($edge in 0,1) {
        $env:LASER_SPATIAL = "$spatial"
        $env:LASER_EDGE_ROWS = "$edge"
        cargo bench -p laser_vulkan --features overlay,display-tests --bench overlay
    }
}
Remove-Item Env:LASER_SPATIAL,Env:LASER_EDGE_ROWS,Env:LASER_SCENE
cargo test -p laser_vulkan --features overlay --lib overlay_spatial -- --ignored --nocapture
```

### 2026-12-16 空间分类对照

RTX 4090，release，3840×2160，关闭场景缓存。按表中顺序跑一遍再逆序跑一遍，每次预热 24 帧、记录 80 帧。下表是每组 160 帧合并后的 Mitchell 覆盖层 GPU 耗时，单位 ms。

| 算法 | text P50 | large P50 | large P95 | tiny P50 |
|---|---:|---:|---:|---:|
| 逐格 | 3.525 | 2.223 | 3.027 | 0.519 |
| 空间分类与逐格 | 3.527 | 1.302 | 1.965 | 0.520 |
| 逐边 | 4.163 | 1.234 | 1.687 | 0.772 |
| 空间分类与逐边 | 4.173 | 0.820 | 1.149 | 0.775 |

四种组合的八个场景和两种滤波器末帧 RGBA8 哈希一致。独立进程各六次启动 large，首轮 Box 准备含首次登记字形，CPU 中位数约从 497 µs 增至 529 µs。该字形的分类索引占 1044 字节。逐边仍会增加普通文字和小字的耗时，两个实验开关均默认关闭。

## 逐边积分实验

在创建 Vulkan 覆盖层之前设置 `LASER_EDGE_ROWS=1`，独立路径块将使用 `edge_main`。每行分成两个独立的 22 格区间，按行投影缩短边界积分范围。段内从右向左扫描后复用原 Mitchell 重建。分段扫描改变浮点累加顺序。同时设置 `LASER_SPATIAL=1` 可让单实例组共享局部边表。参见[分段与投影消融](../../../docs/render2d/edge-events.md)。默认仍使用逐格算法。其余管线和缓存策略保持不变。

同一个 release 二进制可用于交替对照。保留 `text`、`tiny` 和 `large` 三种尺度，比较全量重建的 GPU 时间。Vulkan 测试读取线性 FP16 附件，在所有差异像素和部分相同像素上用 CPU 双精度重新求交、积分及滤波。参考输入为打包后的 FP32 几何，误差衡量范围为光栅化和重建。测试使用分离路径、单位比例和黑色背景。

```powershell
$env:LASER_CACHE = 0
$env:LASER_EDGE_ROWS = 1
cargo bench -p laser_vulkan --features overlay,display-tests --bench overlay
Remove-Item Env:LASER_EDGE_ROWS
cargo bench -p laser_vulkan --features overlay,display-tests --bench overlay
cargo test -p laser_vulkan --features overlay --lib overlay_edge_rows -- --ignored
```

## 优化与校验

设置 `LASER_SHADER_EVIDENCE_DIR` 后，支持 Vulkan 管线可执行统计的设备会向标准错误输出计算管线的驱动编译统计。对比耗时时关闭该选项。

每个 8×8 输出组检查完整支撑域，包含两侧各 1.5 像素的相邻区域。若所有图层沿某轴均处于裁剪框内、远离圆角和边框内缘，该轴只计算一个子区域，并在卷积中复用。两轴都满足时从 1936 次降到 1 次。一般路径按 4×4 子区域安排相邻线程，提高求交分支的一致性。核权重、负瓣、积分精度、两次卷积和 FP16 存储均保留。

每组末帧的 4K RGBA8 哈希在各轮及两版间一致。另用被遮挡的斜边强制完整二维计算，逐位对比含圆角、边框和小数裁剪的线性 FP16 输出。以下测试需要 Vulkan 验证层。

```powershell
cargo test -p laser_vulkan --features overlay --lib overlay_quality -- --ignored
```

## 单轴求交实验

[运行参数、Nsight 环境变量与 4K 消融](../../../docs/render2d/axis.md)。

## 直边透明合成

第 9 个场景使用 Jump。

另有六个显式压力场景，bench 设 LASER_SCENE，example 用 --scene。dense、deep、shuffled、curves、comb 和 diagonal 分别覆盖密集约束、深层引用、乱序、圆弧、不同宽度平行带和长斜边。详见[计算量放大审查和运行参数](../../../docs/render2d/amplification.md)。块统计在计时区外输出。

## 有序边事件

所有示例和 bench 使用有序边事件与通过验证的直接积分。旧积分器及其模式开关已退役。输出 JumpStats 记录交换、前缀更新和实际非零片段。见[复杂度推导、适用范围及 4K 对照](../../../docs/render2d/jump.md)。该模式可能因无法判定的曲线次序或容量不足显式失败。direct_refs 表示经验证的直接积分引用，paths 表示可复用独立小路径，spans 与 reduced 分别为格壁合并前后的片段数。

树和蕨叶通过 LASER_SCENE=tree 或 fern 选择。详见[分形压力回归](../../../docs/render2d/fractals.md)。块引用分布按扫描片段或直接图元计数，未计子行索引造成的重读。outline_bytes 包含扫描表和轮廓。

## 混合曲线求交

显式选择 LASER_SCENE=bezier（窗口参数 --scene bezier）。4K 下铺排 16×9 组镜像的二次和三次 Bézier、圆及斜线，调整组间的亚像素相位。每组都有多种边相交且透明度小于 1。它不参加默认八场景。原 curves 场景只测近重合的圆。

设置 LASER_UI_PROBES 为已有目录时，bench 在计时结束后写出末帧的 RGBA8 PNG，文件名含场景和滤波器，同名文件会覆盖。比较时关闭缓存，确保预热、运动相位与帧数一致。显示缓冲的差异不能替代线性参考积分。
