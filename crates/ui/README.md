# 即时 UI 与二维绘制

应用持有业务模型、每个视图的 `Ui` 和 `UiStorage`、字体系统与可复用的 `Frame2d`。界面构建不依赖窗口或 Vulkan，纯绘图可以直接从 `DrawList` 开始。

| 模块 | 职责 |
| --- | --- |
| [input](../input/src/lib.rs) | 输入校验、来源、时间与顺序。启用 `laser_window/input` 后可用 `PrimaryPointer` 转换 winit 主指针事件 |
| [geometry2d](../geometry2d/src/lib.rs) | 排版和绘制共用的逻辑坐标与半开矩形和有向路径段 |
| [text](../text/src/lib.rs) | 固定字体集、文字布局、字形轮廓和文档编辑 |
| [ui](src/lib.rs) | 对已发布快照路由、描述控件、计算布局和生成候选 |
| [render2d](../render2d/src/scene.rs) | 连续图元和有序绘制流，使用预乘线性 sRGB |
| [render2d_gpu](../render2d_gpu/src/lib.rs) | 48 字节实例、分块索引、轮廓分带、[Slang 顶点和片元入口](../render2d_gpu/shaders/render2d.slang) |
| [laser_vulkan](../laser_vulkan/src/overlay.rs) | 设备和队列、缓冲复用、同步、图形管线和显示附件 |

## 提交顺序

1. 将平台事件送入 `InputHub`，通过 `Ui::route_item` 依序更新模型。页面、交互区域或坐标空间失效时取消对应交互。失效期间拒绝新命中，旧捕获仍须释放或显式取消。
2. 调用 `TextSystem::begin_epoch` 保留已发布的文字布局。通过 `Ui::begin` 描述控件，在 `UiBuilder::background` 绘制背景。完成构建后可在 `Candidate::canvas` 追加前景。
3. 将 `candidate.draw()`、字体系统、物理尺寸和每逻辑像素的物理像素数传给 `Frame2d::prepare`。输入和绘制必须使用相同缩放。当前 Vulkan 路径支持矩形、圆角、边框、平行四边形、闭合路径和字形，外部图片返回 `Error::Image`。
4. 启用 `laser_vulkan/overlay`，在自有设备的测光显示目标上调用 `RayDispatch::set_overlay`。前帧 fence 完成后复制实例、分块索引与新增字形。字形曲线与分带索引存放在连续缓冲的持久前缀，同代只追加，更换字体系统或超出保留预算时换代。跳帧不会消耗尚未复制的增量。动态路径存放在前缀之后，每帧重写。
5. 启用 overlay 的测光管线将显示变换结果写入线性 BT.709 RGBA16F。UI 在此附件上预乘混合，最后通过一次计算调度输出 sRGB 编码的 RGBA8。显示截图包含 UI，HDR 和重建历史保持独立。
6. 收到 `FrameStatus::Submitted` 才发布匹配视图与空间的 `ScheduledVisual`。跳帧丢弃候选，目标重建还需使旧布局失效。已排定呈现并不保证屏幕已显示。

## 颜色和精度

[颜色类型](../color/src/display.rs)在显示变换两侧区分参考域。三维场景使用 SceneLinearBt709 或 SceneLinearBt2020。重建输出换原色后仍是场景值。[DRT](../drt/shaders/drt.slang)把场景输入变成 DisplayLinearBt709，显示端使用 D65 白点，1.0 对应 SDR 参考白。两种参考域没有隐式转换。

二维图元使用直通编码色 Srgb8 或直通显示线性色 DisplayLinearBt709 构造预乘颜色。旧名 LinearBt709 仍指显示参考色。UI 与 render2d 的 Color 是 PremulLinearBt709 的别名。曝光与辉光只影响三维背景。

```rust
use ui::{Color, DisplayLinearBt709, Opacity, Srgb8};

let base = DisplayLinearBt709::from(Srgb8([180, 140, 96]));
let face: Color = base.scaled(1.18).with_opacity(Opacity::new(0.8).unwrap());
let label = Color::srgb8(255, 255, 255, 192);
```

常用入口 with_alpha 和 opacity 仍接受浮点数，提交时统一校验。Coverage 描述区域的几何覆盖比例，Opacity 描述覆盖区域内的不透明度，Transmittance 描述剩余背景比例。三者都是单标量。一般绘制只需给颜色，几何覆盖和透射由渲染器计算。

调色板保留字节精度。CPU 颜色与 GPU 块内合成使用 FP32，显示线性附件使用 FP16，最终 SDR 编码时裁剪到显示范围。未启用 overlay 或使用自定义显示程序时保留原输出契约。

## 重建滤波器

`Frame2d::default()` 使用 Mitchell–Netravali，B 与 C 均为 1/3，支持半径为 2 个物理像素。需要清晰的像素边界或节省 GPU 时间时，可在准备帧前选择 Box。

```rust
use render2d_gpu::{Frame2d, ReconstructionFilter};

let mut frame = Frame2d::default();
frame.set_filter(ReconstructionFilter::Box);
```

切换滤波器会使已准备的帧失效。再次调用 prepare 后即可提交，持久字形缓存仍然有效。voxel_demo 使用 `--ui-filter box` 或 `--ui-filter mitchell` 切换。

[Mitchell 计算着色器](../render2d_gpu/shaders/mitchell.slang)按 8×8 输出像素组织工作组，先在每个 1/4×1/4 像素的子区域内解析覆盖并合成，再用分段三次核的区间积分分别沿水平、竖直方向重建。每个子区域内以平均预乘颜色近似连续信号。FP32 累积，组内缓存和块输出使用 RGBA16F。负权重保留到合成，最终显示编码时裁剪。视口边界延拓最外侧子区域，内部裁剪边缘也会受到滤波影响。三维背景保持原有重建。

Box 直接在单位像素上积分，无需滤波计算调度。两者使用同一套几何、可见性和颜色管线。

## 子像素遮挡

[分块准备](../render2d_gpu/src/tiles.rs)将裁剪后的图元放进 16×16 物理像素块，同块内跨批次保持登记顺序。每个非空块占 16 字节块头，每个块与图元的关联占 8 字节，每个裁剪批次占 16 字节。块表逐帧上传，不影响字形缓存。

[片元合成](../render2d_gpu/shaders/composite.slang)从前到后累积预乘色和剩余透射率。若只有一层在区域内部变化，直接使用解析面积。相同遮罩或能确认互补的单条路径边界分别维护内外透射率。其余冲突优先沿裁剪或矩形边界切分，再沿长轴二分。各子区域按面积求和，一个像素只与三维背景混合一次。背景本身是已重建的单像素颜色。

## 解析面积覆盖

[Canvas::fill_path](../render2d/src/scene.rs) 默认使用非零绕数，fill_path_with_rule 也支持奇偶规则。OutlineSegment 采用逻辑像素，支持直线、二次和三次 Bézier。填充轮廓连续且显式闭合，stroke_path 支持开放路径、圆头和圆角连接。

共享边界的相邻简单色块用 fill_partition 一次提交。各面可共用曲线，内部必须互斥。片元对所有面的预乘颜色按覆盖面积求和后只混合一次。透明叠放使用独立绘制命令。

[文字](../text/src/outline.rs)保留无 hint 的 Swash 轮廓和排版亚像素位置。字号和 DPI 变化时复用字形几何。无轮廓字形只保留排版进距，暂不支持彩色 Emoji。

[CPU](../render2d_gpu/src/glyph.rs)以双精度在 x 和 y 极值处分段，按水平带登记单调曲线。[GPU](../render2d_gpu/shaders/path.slang)对字形和通用路径使用同一套有向面积积分。[矩形与直线](../render2d_gpu/shaders/coverage.slang)使用专门的面积公式。每条命令按自己的浮点裁剪框与子区域求交。

[画质检查、测量方法和已知限制](QUALITY.md)

## 验证

```powershell
cargo test -p input -p geometry2d -p text -p render2d -p render2d_gpu -p ui -p laser_window --all-features
cargo check -p laser_vulkan --features overlay
# 需要 Vulkan RT 和验证层。可指定已有目录 LASER_UI_PROBES 导出 1× 和 8× 原始测试图。
cargo test -p laser_vulkan --features overlay --lib overlay_quality -- --ignored
```

输入、文字、控件与二维绘制代码由 simple_engine 的 ed33c3e 迁移而来，沿用各 crate 的 GPL-3.0-only 许可。固定字体见[字体来源与许可](../../assets/fonts/README.md)。
