# DRT Studio

在 Laser Engine 工作区根目录运行。默认使用 Oklab ACES-inspired 和七带曝光图，界面沿用参考变换的英文命名。

```powershell
cargo run --locked -p drt_workbench
cargo run --locked -p drt_workbench -- --analysis --compare aces_20
cargo run --locked -p drt_workbench -- --drt rgb_reinhard --folder D:\images
cargo run --locked -p drt_workbench -- --trajectory --analysis --snapshot target/drt.png
```

可传单个文件路径，也可以拖入文件或目录。支持 EXR、HDR、PNG、JPEG 和 WebP。目录只扫描第一层，按路径排序。变换名可用界面全名或着色器文件名去掉后缀。另有 `--show-anomalies` 和窗口冒烟测试用的 `--frames N`。

## 操作

| 场景 | 操作 |
| --- | --- |
| 素材 | F3 打开文件，F4 打开目录，方向键左右切图。Strip 展开或隐藏缩略图，滚轮浏览。Signals 提供七带曝光图和 61 带颜色轨迹。 |
| 预览 | 滚轮围绕指针缩放，拖动画面平移。0 或双击适配画布，1 按物理像素显示。 |
| 对比 | C 切换 A/B。两侧共享源图、曝光和取景。拖动分割线，双击居中。Swap 交换主次。参数按算法保存，选中相同算法时共享。 |
| 调整 | 滚轮滚动右栏。拖动滑杆，或点数字输入后按 Enter 确认，Esc 放弃。Home 或双击曝光轨道归零。Reset 只重置当前曲线，Reset all parameters 同时恢复三组曲线、曝光和异常开关。 |
| 分析 | A 切换分析区。灰轴和分布都跟随 A。拖动点云旋转，右键或双击复位。 |
| 着色器 | F5 重新读取可见变换文件。约每 650 ms 检查修改时间，失败保留原管线。参考变换的公共封装仍编入程序，修改公共文件需重新构建。 |
| 退出 | Esc 先退出编辑或菜单，再退出程序。 |

## 颜色与读图

- 浮点文件沿用旧工程的**场景线性 ACES2065-1 / AP0** 约定。普通整型图片按 sRGB 解码后转换到 AP0。没有自动识别 ICC、EXR chromaticities、相机空间或其他传递函数。普通线性 Rec.709 HDR 需先转换。主预览使用 RGB，忽略 alpha。
- AP0 输入为 RGBA16F。DRT 逐像素读取，保留原有扩展 sRGB 的 RGBA16F 输出接口和独立参考向量。显示重建逐样本解码到线性 sRGB，放大双线性插值，缩小按像素重叠面积加权。A/B 使用同一坐标，分别取样。异常色也会被缩小滤波，定位单像素建议 1:1。
- 线性 RGBA16F 合成图像、分析图与预乘 UI。SDR 优先 sRGB 附件，普通 UNORM 在末级显式编码一次。支持时使用扩展线性 scRGB。Windows 按系统参考白尼特值除以 80 缩放，白点亮度未知时比例取 1。自动峰值由显示器能力和算法共同限制，未知时默认 1×，可在 scRGB 下手动调整。仅支持 SDR 的变换仍以 1× 工作。没有对具体面板做校准。
- 灰轴横轴为相对 18% 灰的 −12 至 +12 EV，纵轴为线性输出相对 SDR 白的倍数。白线是 512 点独立中性轴，不受图像、曝光、异常着色影响。青灰线为未压缩线性参考，到达峰值处停止。分布图逐像素读取 A 的实际输出，sRGB 模式下外框为当前范围，HDR 时另画 SDR 内框。
- 目录缩略图只用于导航，浮点图有独立自动曝光。离屏 `--snapshot` 固定为 1440 × 900 SDR 工作台截图，不能用来测量 HDR 输出。

## 实现与验证

`ui::desk` 提供控件、数值编辑和命中几何。布局只读业务状态，渲染提交后才发布该帧命中表，拖动保留按下时的轨道。静止时没有连续绘制。窗口、解码任务和 GPU 均由工作台持有。工具与原仓库互相独立。

`laser_wgpu::overlay` 是可选的面板后端，复用 `render2d`、`render2d_gpu::Frame2d` 和引擎字体。仅支持矩形及单色矢量字形，使用 Box 分块。独立或有序包含的图层直接积分，重叠图层消费扫描器生成的有符号颜色跳变表。圆角按圆弓面积计算。工作台未开放通用路径、分区或 Mitchell 联合重建。未改变引擎默认滤波器。

```powershell
cargo test --locked -p drt_workbench -p ui -p laser_wgpu --features laser_wgpu/overlay -- --include-ignored --test-threads=1
```

包括需要 GPU 的上游参考向量、诊断、热重载、A/B、分布投影、输出编码、模拟 HDR 和布局命中验证。来源与许可沿用原项目，见 [参考登记](references/README.md)、[许可证](LICENSE) 和 [第三方声明](THIRD_PARTY_LICENSES/)。Blender AgX 与 Filmic 的 LUT 单独许可标记为 NOASSERTION，分发前需核对。
