# 分形压力回归与设备丢失排查

## 离屏复测

在工作区根目录的新 PowerShell 会话运行。复用 [fractals](../../crates/laser_vulkan/examples/fractals/README.md) 的几何、顺序、配色与面板，固定统计栏，避免计时改变下一帧输入。原有默认八场景与 CSV 列保持不变。

~~~powershell
$env:LASER_FILTER='mitchell'
$env:LASER_WARMUP=2
$env:LASER_FRAMES=8
$env:LASER_MOTION='orbit'
foreach ($s in 'tree','fern') {
    $env:LASER_SCENE=$s
    cargo bench --locked -p laser_vulkan --features display-tests,overlay --bench overlay |
        Where-Object { $_ -match '^(scene,|fern,|tree,)' } |
        Set-Content "target/bench-$s.csv"
}
~~~

- 选择 tree 或 fern。LASER_LEVEL 各自默认 12、18。示例和 bench 的所有阶数统一使用 Jump。
- LASER_FRACTAL_SIZE 可选 3840x2160（默认）、1440x900。LASER_FRACTAL_SCALE 默认为 1.5、1，范围 1 到 2 且逻辑高度至少 680。LASER_CLEAN=1 去掉面板并扩展取景。LASER_FILTER 可选 mitchell、box，未设置会各测一次。
- LASER_MOTION 默认为 static。orbit 从相位零开始，每 480 帧一周，包括预热。输入生成在计时区外。prepare_us 计 Frame2d::prepare，upload_us 计 set_overlay，overlay_us 来自 GPU 时间戳，wall_us 含串行等待。GPU 分位采用最近秩。worst_sample 从零开始，sequence_index 含预热。块表、密度和显示哈希对应最后一帧。复查慢帧可设预热为 sequence_index，测一帧。
- LASER_FERN_MARK 默认 grid，对齐四分之一物理像素的方点。square 为自由方点，grid-circle 为对齐圆点，circle 为自由圆点。后三种诊断输入默认 12 阶，与 grid 同样支持 8–20 阶。高阶输入可能超过单缓冲限制或耗尽主机内存。LASER_POINT_SIZE 为逻辑直径，范围 0.4 到 2，grid 默认 1.25，诊断默认 1.55。对齐时连同宽度一起取整。

只检查旧版故障几何时用以下命令。LASER_GEOMETRY_ONLY=1 在创建 Vulkan 渲染器前退出，仅生成首帧、准备索引并打印分布。

~~~powershell
$env:LASER_GEOMETRY_ONLY=1
$env:LASER_FILTER='mitchell'
$env:LASER_SCENE='fern'
$env:LASER_MOTION='static'
$env:LASER_FRACTAL_SIZE='1440x900'
$env:LASER_FERN_MARK='circle'
$env:LASER_LEVEL=17
cargo bench --locked -p laser_vulkan --features display-tests,overlay --bench overlay
~~~

如需实际提交原始圆点负载，接上面的命令执行一次完整渲染。

~~~powershell
$env:LASER_GEOMETRY_ONLY=0
$env:LASER_WARMUP=0
$env:LASER_FRAMES=1
cargo bench --locked -p laser_vulkan --features display-tests,overlay --bench overlay
~~~

## 统一 Jump 后的复测

RTX 4090，Release，Mitchell，静态首帧，含设置栏。单次冷启动数据只用于诊断，不代表稳态吞吐。两种输入均完成了渲染。

| 输入 | CPU prepare | GPU overlay | 跳变片段 | 块片段引用总数 | 最密块 | 轮廓和跳变表字节 |
|---|---:|---:|---:|---:|---:|---:|
| 自由圆点 17 阶，1440×900，100% | 7508.59 ms | 219.07 ms | 4,713,939 | 6,714,639 | 342,554 | 389,629,816 |
| 网格方点 18 阶，3840×2160，150% | 2223.83 ms | 47.92 ms | 2,132,655 | 3,069,562 | 20,000 | 214,105,680 |

圆点最密块左上角在 (976,128)，前 1% 的块共占 2,937,308 条引用。扫描块按跳变片段计数，直接积分块按实例计数。引用数不包含实际逐子行和逐格读取的重复次数。此前版本统计的是候选图元数，不能直接横比。此次运行没有设备丢失，不能据此保证更大场景不会超时。

## 历史对照（旧版 Tiles 与 Jump，2026-12-17）

两份 Nsight Graphics 抓帧各取完整落在采样范围中的一帧。离屏测试按系统缩放取 150%，保留设置栏。无法从启动参数还原窗口实际 DPI、动画相位和交互状态。下表最后三列为独立的 [8 帧离屏复测](fractals-local.csv)，单位均为 ms。短样本只用于定位瓶颈。

| 抓帧与场景 | 帧间隔 | 主要调度 | CPU prepare 均值 | GPU p50 | GPU 范围 |
| --- | ---: | --- | ---: | ---: | ---: |
| 03_04_58 蕨 18 | 170.49 | mitchell_main 168.68 | 9.26 | 256.09 | 127.48–298.89 |
| 03_06_23 树 12 | 94.35 | jump_main 4.10 | 90.88 | 3.77 | 3.74–5.83 |

树末帧 Jump 处理 35,950 条边，生成 138,146 个证书、717,469 个节点。下一步应拆开 CPU 事件扫描和索引构造计时。

蕨的 grid_main 仅 0.028 ms。以 mitchell_main 开始为零点，计算 warp 启动计数在约 3.73–55.63、72.03–122.13、130.41–168.68 ms 三段为零。末尾 10% 时间活跃 warp 约为峰值的 0.13%，显存吞吐约 0.99%。这说明少数在途工作拖住了整个调度，多次出现。计数器无法直接识别某个拖尾像素。

关闭面板后固定 4K、18 阶、静态方点，将逻辑宽度分别设为 1.875 和 1.25，物理宽度均取整到 2 px。8 帧 GPU p50 从 100% 的 24.31 ms 增长到 150% 的 192.15 ms。块引用数分别为 473,727 和 474,944，p99 都是 195，最大都是 2,182。将 f32 逻辑左上角乘缩放的过程提升至 f64 检查，偏离四分之一像素网格的坐标由 0 增至 349,647 / 524,288，最大偏离约 0.000122 px。150% 下逻辑步长 1/6 无法精确表示。局部坐标乘加可能保留微小残差，引出额外细分。需要单独控制坐标表达才能确定这部分因果贡献。

## 圆点与设备丢失

旧版 1440×900、17 阶、自由圆点返回 ERROR_DEVICE_LOST。Windows 同时记录了 02:45:48 nvlddmkm 153，02:45:52 和 02:46:11 LiveKernelEvent 141。最可能发生了 GPU 执行超时。没有故障转储证明具体指令，也无法完全排除驱动或非法访存。旧版排查期间未再次向 GPU 提交该负载。

CPU 重建得到 131,072 个点，含界面共 131,406 个实例。块表 990,148 字节，224,813 条引用，块引用 p50 / p99 / 最大值为 2 / 557 / 2,602，单像素最多 197 个点心。输入表远低于缓冲区上限。

缩到 12 阶，固定 1440×900、100%、静态、直径 1.55、Mitchell，预热 1 帧测 4 帧。自由方点和自由圆点的块引用均为 14,854，最密块均为 106 条。

| GPU p50（ms） | 方点 | 圆点 |
| --- | ---: | ---: |
| 对齐，实际宽度 1.50 | 0.630 | 28.582 |
| 自由，宽度 1.55 | 3.463 | 169.085 |

[resolveCell](../../crates/render2d_gpu/shaders/composite.slang) 遇到多个变化遮罩且无法利用相同、互补或嵌套关系时二分。每个子问题重新逆扫块引用。默认深度 16 的满二叉树上界为 131,071 个节点，实际访问量取决于几何和提前终止。圆弧相交、近切或密集重合时，单个子格就可能产生大量重复工作。同组其他线程还要等待这些子格完成。

临时将深度置零，4096 个自由圆点降至约 0.73 ms，4K 静态 150% 方点也从约 270 降至 23 ms。两者显示哈希都发生变化，实验修改已撤回。独立用 LASER_JUMP=1 测 4096 个自由圆点，GPU 仅 2.26–2.50 ms，但 CPU prepare 为 39–40 ms，显示哈希也不同。后续优先验证显式物理网格输入和局部重叠事件复用，并对照高精度参考评估误差。
