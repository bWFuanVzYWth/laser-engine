# 即时 UI 与二维绘制

应用持有业务模型、每个视图的 `Ui` 和 `UiStorage`、字体系统与可复用的 `Frame2d`。界面构建不依赖窗口或 Vulkan，纯绘图可以直接从 `DrawList` 开始。

| 模块 | 职责 |
| --- | --- |
| [input](../input/src/lib.rs) | 输入校验、来源、时间与顺序。启用 `laser_window/input` 后可用 `PrimaryPointer` 转换 winit 主指针事件 |
| [geometry2d](../geometry2d/src/lib.rs) | 排版和绘制共用的逻辑坐标与半开矩形和有向路径段 |
| [text](../text/src/lib.rs) | 固定字体集、文字布局、字形轮廓和文档编辑 |
| [ui](src/lib.rs) | 对已发布快照路由、描述控件、计算布局和生成候选 |
| [render2d](../render2d/src/scene.rs) | 连续图元和有序绘制流，使用预乘线性 sRGB |
| [render2d_gpu](../render2d_gpu/src/lib.rs) | 64 字节实例、相邻裁剪批次、轮廓分带、[Slang 顶点和片元入口](../render2d_gpu/shaders/render2d.slang) |
| [laser_vulkan](../laser_vulkan/src/overlay.rs) | 设备和队列、缓冲复用、同步、图形管线和显示附件 |

## 提交顺序

1. 将平台事件送入 `InputHub`，通过 `Ui::route_item` 依序更新模型。页面、交互区域或坐标空间失效时取消对应交互。失效期间拒绝新命中，旧捕获仍须释放或显式取消。
2. 调用 `TextSystem::begin_epoch` 保留已发布的文字布局。通过 `Ui::begin` 描述控件，在 `UiBuilder::background` 绘制背景。完成构建后可在 `Candidate::canvas` 追加前景。
3. 将 `candidate.draw()`、字体系统、物理尺寸和每逻辑像素的物理像素数传给 `Frame2d::prepare`。输入和绘制必须使用相同缩放。当前 Vulkan 路径支持矩形、圆角、边框、平行四边形、闭合路径和字形，外部图片返回 `Error::Image`。
4. 启用 `laser_vulkan/overlay`，在自有设备的测光显示目标上调用 `RayDispatch::set_overlay`。前帧 fence 完成后复制实例与新增字形。字形曲线与分带索引存放在连续缓冲的持久前缀，同代只追加，更换字体系统或超出保留预算时换代。跳帧不会消耗尚未复制的增量。动态路径存放在前缀之后，每帧重写。
5. 场景显示变换通过 UNORM 视图写入 sRGB 编码结果。UI 使用同一图像的 sRGB 附件视图做线性混合。显示截图包含 UI，HDR 和重建历史保持独立。
6. 收到 `FrameStatus::Submitted` 才发布匹配视图与空间的 `ScheduledVisual`。跳帧丢弃候选，目标重建还需使旧布局失效。已排定呈现并不保证屏幕已显示。

## 解析面积覆盖

[Canvas::fill_path](../render2d/src/scene.rs) 接收逻辑像素坐标下的 OutlineSegment 切片，支持直线、二次和三次 Bézier。轮廓连续并显式闭合，外环同向，孔洞反向。调用方负责消除重叠和自交。每次调用生成一条按原顺序混合的填充命令。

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
