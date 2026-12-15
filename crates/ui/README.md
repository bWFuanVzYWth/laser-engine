# 即时 UI 与二维绘制

应用持有业务模型、每个视图的 `Ui` 和 `UiStorage`、字体系统与可复用的 `Frame2d`。界面构建不依赖窗口或 Vulkan，纯绘图可以直接从 `DrawList` 开始。

| 模块 | 职责 |
| --- | --- |
| [input](../input/src/lib.rs) | 输入校验、来源、时间与顺序。启用 `laser_window/input` 后可用 `PrimaryPointer` 转换 winit 主指针事件 |
| [geometry2d](../geometry2d/src/lib.rs) | 排版和绘制共用的逻辑坐标与半开矩形和有向路径段 |
| [text](../text/src/lib.rs) | 固定字体集、文字布局、字形轮廓和文档编辑 |
| [ui](src/lib.rs) | 对已发布快照路由、描述控件、计算布局和生成候选 |
| [render2d](../render2d/src/scene.rs) | 连续图元和有序绘制流，使用预乘线性 sRGB |
| [render2d_gpu](../render2d_gpu/src/lib.rs) | 48 字节实例、相邻裁剪批次、轮廓分带、[Slang 顶点和片元入口](../render2d_gpu/shaders/render2d.slang) |
| [laser_vulkan](../laser_vulkan/src/overlay.rs) | 设备和队列、缓冲复用、同步、图形管线和显示附件 |

## 提交顺序

1. 将平台事件送入 `InputHub`，通过 `Ui::route_item` 依序更新模型。页面、交互区域或坐标空间失效时取消对应交互。失效期间拒绝新命中，旧捕获仍须释放或显式取消。
2. 调用 `TextSystem::begin_epoch` 保留已发布的文字布局。通过 `Ui::begin` 描述控件，在 `UiBuilder::background` 绘制背景。完成构建后可在 `Candidate::canvas` 追加前景。
3. 将 `candidate.draw()`、字体系统、物理尺寸和每逻辑像素的物理像素数传给 `Frame2d::prepare`。输入和绘制必须使用相同缩放。当前 Vulkan 路径支持矩形、圆角、边框、平行四边形、闭合路径和字形，外部图片返回 `Error::Image`。
4. 启用 `laser_vulkan/overlay`，在自有设备的测光显示目标上调用 `RayDispatch::set_overlay`。前帧 fence 完成后复制实例与新增字形。字形曲线与分带索引存放在连续缓冲的持久前缀，同代只追加，更换字体系统或超出保留预算时换代。跳帧不会消耗尚未复制的增量。动态路径存放在前缀之后，每帧重写。
5. 启用 overlay 的测光管线将显示变换结果写入线性 BT.709 RGBA16F。UI 在此附件上预乘混合，最后通过一次计算调度输出 sRGB 编码的 RGBA8。显示截图包含 UI，HDR 和重建历史保持独立。
6. 收到 `FrameStatus::Submitted` 才发布匹配视图与空间的 `ScheduledVisual`。跳帧丢弃候选，目标重建还需使旧布局失效。已排定呈现并不保证屏幕已显示。

## 颜色和精度

[颜色类型](../color/src/display.rs)区分直通编码色 Srgb8、直通显示线性色 LinearBt709 和预乘显示线性色 PremulLinearBt709。UI 与 render2d 的 Color 都是最后一种类型，内部通道私有。采用 BT.709 原色与 D65 白点，1.0 对应 SDR 参考白，透明度始终线性。场景线性辐射值须先做显示变换。

```rust
use ui::{Color, LinearBt709, Srgb8};

let base = LinearBt709::from(Srgb8([180, 140, 96]));
let face: Color = base.scaled(1.18).with_alpha(0.8);
let label = Color::srgb8(255, 255, 255, 192);
```

亮度和透明度分别由 scaled 与 opacity 控制。调色板保留字节精度。CPU 和着色器颜色运算为 FP32，跨绘制存储用 FP16，最终 SDR 编码时裁剪到显示范围。每像素新增 8 字节合成存储。未启用 overlay 或使用自定义显示程序时保留原输出契约。

## 解析面积覆盖

[Canvas::fill_path](../render2d/src/scene.rs) 默认使用非零绕数，fill_path_with_rule 也支持奇偶规则。OutlineSegment 采用逻辑像素，支持直线、二次和三次 Bézier。填充轮廓连续且显式闭合，stroke_path 支持开放路径、圆头和圆角连接。

共享边界的相邻简单色块用 fill_partition 一次提交。各面可共用曲线，内部必须互斥。片元对所有面的预乘颜色按覆盖面积求和后只混合一次。透明叠放使用独立绘制命令。

[文字](../text/src/outline.rs)保留无 hint 的 Swash 轮廓和排版亚像素位置。字号和 DPI 变化时复用字形几何。无轮廓字形只保留排版进距，暂不支持彩色 Emoji。

[CPU](../render2d_gpu/src/glyph.rs)以双精度在 x 和 y 极值处分段，按水平带登记单调曲线。[GPU](../render2d_gpu/shaders/path.slang)对字形和通用路径使用同一套有向面积积分。[矩形与直线](../render2d_gpu/shaders/coverage.slang)使用专门的面积公式。硬件 scissor 仅作粗剔除，片元使用浮点裁剪框与像素的交集作为积分区域。

[画质检查、测量方法和已知限制](QUALITY.md)

## 验证

```powershell
cargo test -p input -p geometry2d -p text -p render2d -p render2d_gpu -p ui -p laser_window --all-features
cargo check -p laser_vulkan --features overlay
# 需要 Vulkan RT 和验证层。可指定已有目录 LASER_UI_PROBES 导出 1× 和 8× 原始测试图。
cargo test -p laser_vulkan --features overlay --lib overlay_quality -- --ignored
```

输入、文字、控件与二维绘制代码由 simple_engine 的 ed33c3e 迁移而来，沿用各 crate 的 GPL-3.0-only 许可。固定字体见[字体来源与许可](../../assets/fonts/README.md)。
