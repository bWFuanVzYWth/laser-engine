# Fractal study

从 Laser Engine 根目录运行。使用与 overlay 抓帧示例相同的 Vulkan 设备、测试底图、Frame2d 及显示合成路径。硬件要求沿用该示例。UI 使用引擎控件，三种分形逐帧生成真实的二维图元。

```powershell
cargo run --release -p laser_vulkan --features display-tests,overlay --example fractals
```

构建后可以直接在 Nsight Graphics 中启动 `target\release\examples\fractals.exe`。例如以下三组参数分别偏向 密集重叠、CPU 事件扫描和固定图形的重放。

```text
--scene fern --level 18 --size 3840x2160
--scene tree --level 12 --size 3840x2160
--scene dragon --level 13 --paused --clean --filter box
```

Mitchell 下允许设备直接排列重叠小矩形。默认网格蕨可以在 Nsight 中查看 `rect_main` 和 `jump_main`。环境变量 `LASER_DEVICE_BINS=1;LASER_RECT_BINS=0` 只关闭矩形排列，保留间接分桶。圆点仍由通用扫描处理。

## 交互

| 键 | 功能 |
| --- | --- |
| 1 / 2 / 3 | 切换毕达哥拉斯树、巴恩斯利蕨、龙形曲线，各自保留参数 |
| Tab / H | 展开设置栏，或隐藏整个界面 |
| Space | 暂停或继续相位推进。暂停仍然每帧生成和提交，便于重复抓帧 |
| 左右方向键、减号和加号 | 减少或增加一阶 |
| F / R | 切换 Mitchell 与 Box，或重置当前图案 |
| 拖动、滚轮、0 | 平移、指针中心缩放、适配画布 |
| Esc | 退出 |

设置栏可以调节分支角或卷曲、填充比例或笔宽、细分、播放速度和配色。窗口启动默认展开设置并自动播放。动画在当前滑杆基值上增加周期偏移。拖动视图或隐藏面板会改变取景和可见图元数。

## 压力范围

| 图案 | 阶数 n | 几何 | 默认路径 |
| --- | --- | --- | --- |
| Tree | 1–15 | 2^(n+1)−1 个旋转方形，最多 65,535 | Jump |
| Fern | 8–20 | 2^n 个确定性的 IFS 样本，最多 1,048,576 | Jump |
| Dragon | 1–16 | 2^n 条折线段，最多 65,536 | Jump |

所有阶数都走 Jump。蕨叶保留全部迭代样本，不合并重叠点。默认 grid 使用四分之一物理像素网格。示例和 bench 共用 LASER_FERN_MARK，可选 circle、grid-circle、square、grid。可通过 LASER_POINT_SIZE 指定逻辑点宽。原始圆点压力场景在 Nsight 环境变量栏填入 LASER_FERN_MARK=circle;LASER_POINT_SIZE=1.55，启动参数为 --scene fern --level 17 --size 1440x900。密集输入的事件扫描可能耗时数秒。

几何实例数量与单个缓冲区字节数是不同的约束。例子先校验阶数，实际分块、片段及重建目标继续执行引擎的单缓冲检查和 Vulkan 设备限制，超限即报错。高阶会有明显卡顿，尤其是 Jump 的 CPU 准备时间。建议从默认值逐步增加。

## 计时

- Build 包括几何生成、面板布局和绘制列表。Prepare 是 CPU 侧帧准备。GPU 2D 为上一已完成帧的 Vulkan 时间戳，仅统计二维重建合成。面板显示最近已读回的数据。
- FPS、P95 和 Peak 来自最近最多 126 个窗口帧间隔，包含等待、显示和交互。图中横线代表 16.67 ms。调整参数后旧样本会逐渐滑出。
- `--bench N` 离屏预热 3 帧后输出 N 行 CSV，每次提交等待完成，动画按固定 1/60 秒步长推进。serial_ms 包含提交、显示管线和等待，不代表交互模式吞吐率。三个字节列只覆盖对应帧数据，不是总显存。
- `--snapshot FILE.png` 通过同一 Vulkan 渲染路径读回初始相位的场景。可用 `--collapsed` 收起设置栏，`--clean` 去除所有 UI，`--frames N` 限制原生窗口呈现帧数。命令行分辨率是物理像素，离屏模式可避免桌面实际尺寸对测试的影响。

```powershell
target\release\examples\fractals.exe --scene fern --level 18 --size 3840x2160 --bench 30 | Where-Object { $_ -match '^(sample,|[0-9]+,)' } | Set-Content target\fern.csv
target\release\examples\fractals.exe --scene tree --level 12 --snapshot target\tree.png
cargo test -p laser_vulkan --features display-tests,overlay --example fractals
```

离屏 overlay bench 的两种分形负载、缩放对照与圆点设备丢失排查见[分形压力回归](../../../../docs/render2d/fractals.md)。
