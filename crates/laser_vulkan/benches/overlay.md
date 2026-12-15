# Vulkan 4K 覆盖层基准

在 laser-engine 根目录运行。需要支持 Vulkan 光追的设备。默认每组预热 24 帧，再记录 80 帧。标准错误输出每组 GPU P50、P95 和末帧 RGBA8 的 SHA-256。

```powershell
$env:LASER_WARMUP = 24
$env:LASER_FRAMES = 80
cargo bench -p laser_vulkan --features overlay,display-tests --bench overlay |
    Where-Object { $_ -notmatch '^GPU:' } |
    Set-Content -Encoding utf8 target/overlay.csv
```

默认关闭场景与图块复用，用于测量全量路径。设置 `$env:LASER_CACHE = 1` 后重跑相同命令可测静态复用。示例程序使用 `--cache`。首帧与切换场景仍会触发编译或更新。Box 仅复用 CPU 场景，Mitchell 还复用设备上的二维前景。日志中的 grid jobs 是全量计划，实际执行的调度请看抓帧。静态测试无法估计动画或大范围失效的尾延迟。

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

后三种模式在离屏测试中默认选择 text。窗口切换到其他场景时会恢复 static。预建帧不计入渲染器的缓存开销。核对末帧哈希时须保持帧数与预热一致。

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
| `--scene text --motion edit --cache` | 单个数字变化时的局部求交与重建 |
| `--scene text --motion scroll --cache` | 全画面运动时的全量回退 |



窗口 example 共用基准的场景、底图、缩放和合成路径。它按 3840×2160 创建无边框窗口，连续提交并呈现，关闭基准计时和读回。如果交换链尺寸不符就报错退出，避免悄悄改变负载。

```powershell
cargo build -p laser_vulkan --features display-tests,overlay --example overlay
cargo build -p laser_vulkan --features display-tests,overlay --example overlay --release
```

在 Nsight 中直接启动 `target/debug/examples/overlay.exe` 可保留 Slang 调试信息。对照发布性能时启动 `target/release/examples/overlay.exe`。字体和着色器已经嵌入，无需指定工作目录。

- 启动参数示例为 `--scene text --filter mitchell`，也是默认值。可加 `--frames 120` 限制成功提交的帧数。
- 数字键 1–8 依次选择 `hud`、`layers`、`cards`、`bars`、`text`、`large`、`tiny`、`overdraw`。空格切换 Mitchell 和 Box，Esc 退出。切换后等几帧再抓取，避开首次资源扩容和上传。
- 有曲线预计算任务时先执行 `grid_main`，Mitchell 按物理槽分组。单位缩放下沿同一轴分离、裁剪覆盖整个滤波支撑域的路径块走 `path_main`，其余块走 `mitchell_main`。每次调度的 Y 方向有 4 个工作组。随后的 `vkCmdDraw` 按块合成，每个实例 6 个顶点。Box 直接在绘制阶段求值。
- 窗口路径还包含交换链 blit 和 FIFO 呈现。比较 GPU 工作量时可以选取上述覆盖层命令，整帧时间包含呈现等待。

## 曲线求交对照

`LASER_SCENE` 只运行一个场景。新增的 `large` 在 4K 上绘制两个 1500 px 的“鬱”，`tiny` 分散绘制 2304 个 9 px 的“鬱”，`overdraw` 在屏幕中央叠加 128 层半透明圆角矩形。窗口 example 可用 `--scene large` 等参数选择。

`LASER_GRID_BYTES` 设置交点表有效数据上限。窗口版对应 `--grid-bytes N`。默认上限 128 MiB，零关闭预计算，超额实例直接积分。Vulkan 缓冲按 2 的幂增长并跨帧复用，调低预算不会立即释放已有分配。此预算不包含实例、任务表或重建结果。标准错误输出每组任务数与交点表有效字节数。Box 无预计算任务。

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

## 同帧面积复用

`LASER_AREA=1` 为重复出现的小型路径增加 `area_main`。它在交点求解之后按 1/4 像素子格存储 FP32 面积。颜色、透明度、遮挡和 Mitchell 重建仍按实例计算。实例使用同一个非零交点表头才共享面积，这要求轮廓、尺寸和两轴子格相位完全相同。该优化与跨帧脏块缓存分开控制。部分重绘仍使用原求值器。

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

2026-12-16，RTX 4090，4K release，关闭跨帧缓存。按关、开、开、关运行，每轮预热 24 帧后采集 80 帧。时间均为 ms。

| 场景 | GPU P50 关 / 开 | GPU P95 关 / 开 | 整体 P50 关 / 开 | 面积字节 |
|---|---:|---:|---:|---:|
| text | 3.524 / 2.027 | 4.463 / 2.559 | 4.985 / 3.484 | 975872 |
| tiny | 0.517 / 0.204 | 0.522 / 0.207 | 1.041 / 0.700 | 184320 |
| large | 2.225 / 2.226 | 2.710 / 2.826 | 2.677 / 2.698 | 0 |

另测 phase 单轮各 80 帧，无复用任务，GPU P50 为 3.995 / 3.987 ms。对应交点表有效数据约 56.5 MiB，超过本实验的扫描上限。上述结果只覆盖当前合成负载。局部曲线列表原型在 9 px 密集小字上退化，未纳入运行管线。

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

在创建 Vulkan 覆盖层之前设置 `LASER_EDGE_ROWS=1`，独立路径块将使用 `edge_main`。每个线程处理一行 44 个子格，记录每条边的整宽贡献终点和边界格积分，从右向左扫描后复用原 Mitchell 重建。整行扫描改变浮点累加顺序。默认仍使用逐格算法。其余管线和缓存策略保持不变。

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
