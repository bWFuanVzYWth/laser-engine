> 历史实验记录。逐格细分及其分带、重排开关已移除，当前执行路径见[有序边事件](jump.md)。

# 直边透明遮罩的分带积分

第 9 个场景 crossing 包含六个半透明平行四边形，相邻图层相差 1/1024 像素。旧通用合成对两个无法判同的变化遮罩沿坐标轴反复二分，深度上限为 16。两次 Nsight 抓帧中 mitchell_main 分别耗时 83.57 和 79.17 ms，平均每 warp 只有 3.13 个活跃线程。约 41.5% 的 PC 样本落在屏障等待，不能把它直接解释为耗时比例。

以下测量对应分带初版。当前复现该版需另设 LASER_NESTED=0，保留新版按行分块。

## 算法和适用范围

GPU 在每个积分单元内保留与单元相交的线性半平面。条带边界由直线与格壁以及直线之间的交点确定。条带内部边界顺序固定，各段宽度随高度线性变化，因此中线宽度乘以条带高就是该段面积。按绘制顺序合成该段上恒定的线性预乘颜色，再按面积加权。格内计算用 FP32，之后沿用原有滤波、量化和显示流程。

- Box 在片元中处理 1 像素单元，首次需要时创建 sweep_box_main 管线。Mitchell 在 sweep_main 中处理边长 1/4 像素的子格，保持原有负瓣和 4×4 子格重建。
- 默认对包含平行四边形的通用批次尝试分带。纯矩形、独立路径、面积和字形复用等已有专用调度优先。当前只支持平行四边形与无圆角、无描边的填充矩形，以及矩形裁剪。尚未覆盖任意路径中的直线段。
- 块引用超过 32 个、含不支持的图元、没有平行四边形或单元内超过 16 个有效约束时，进入[通用合成与局部关系判定](amplification.md)。容量按约束计数，几何上重复的约束也占用槽位。
- 设有效约束数为 E，候选内部高度事件至多 2E + E(E−1)/2，每条带最多 E+1 个横向区间。当前实现逐次扫描寻找下一事件，最坏工作量仍随边数快速增长，但不由最小间距决定。超限回退仍可能很慢。接近平行和退化的情形受 FP32 交点误差限制。

## 4K 复测

RTX 4090，release，3840×2160。原实现、重排、分带各跑一轮再逆序一轮，每轮预热 16 帧，采样 64 帧。计时包含整个 overlay 的 GPU 工作。完整记录见 [CSV](sweep-4k.csv)。

| crossing | GPU P50 ms | GPU P95 ms | GPU P99 ms | 整帧 P50 ms |
|---|---:|---:|---:|---:|
| Mitchell 旧细分 | 61.738 | 78.313 | 206.081 | 62.670 |
| Mitchell 重排 | 16.358 | 17.450 | 18.028 | 16.900 |
| Mitchell 分带 | 1.189 | 1.504 | 1.546 | 1.543 |
| Box 旧细分 | 11.790 | 17.159 | 17.487 | 12.246 |
| Box 分带 | 0.494 | 0.502 | 0.504 | 0.818 |

短测每轮预热 5 帧、记录 24 帧，包含全部九个场景。除 crossing 外两种滤波器的其余八个场景各自的末帧哈希均与基线一致。text 使用 phase，其他场景静态。存在显著计时波动，短测 crossing 分带 P50 为 2.563 ms。加长复测中 text 的同一条 Packed 路径 GPU P50 分别为 0.591 和 0.587 ms，P95 分别为 0.643 和 0.922 ms。无法据此判断其他场景的细小性能差异。Box 在 defer 配置下仍用旧片元积分器。

crossing 的末帧哈希改变。overlay_sweep 独立采用 FP64 凸多边形裁剪，按交集上的 source-over 递推颜色积分，检查 32×32 全部像素的线性 RGB。测试覆盖重合、间距 1/1024 和 1/16、真实交叉、反向基向量、不同颜色和透明度、裁剪及平移后的原场景长边。Box 峰值小于 0.00049，Mitchell 小于 0.00044。另对 17、33 层重复遮罩与旧版做回退对照。没有对 4K 全图逐像素跑 FP64。

## 复现

运行 target/release/examples/overlay.exe，参数 `--scene crossing --filter mitchell`，或将滤波器换成 box。Nsight 环境变量每次使用一行。

- 分带 `LASER_SWEEP=1;LASER_DEFER=0;LASER_SPATIAL=1;LASER_LOCAL=0;LASER_AXIS=packed;LASER_GLYPH=1;LASER_STAMP=1`
- 旧细分 `LASER_SWEEP=0;LASER_DEFER=0;LASER_SPATIAL=1;LASER_LOCAL=0;LASER_AXIS=packed;LASER_GLYPH=1;LASER_STAMP=1`
- 重排 `LASER_SWEEP=0;LASER_DEFER=1;LASER_SPATIAL=1;LASER_LOCAL=0;LASER_AXIS=packed;LASER_GLYPH=1;LASER_STAMP=1`

离屏 bench 使用相同环境变量，额外设置 `LASER_SCENE=crossing;LASER_CACHE=0;LASER_WARMUP=16;LASER_FRAMES=64`。
