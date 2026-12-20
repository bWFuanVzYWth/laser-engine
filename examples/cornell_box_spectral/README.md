# 光谱 Cornell Box

四波长 PT 在实测表的 400–700 nm 区间内按条件 PBRT CDF 采样，使用[数字移位](../../crates/sampling/README.md#光谱采样保证)分层。四个通道共享几何与散射方向。

## 原始漫反射方块

```powershell
cargo run --release -p cornell_box_spectral
```

## 玻璃兔与龙

```powershell
cargo run --release -p cornell_box_spectral --bin cornell_box_glass
```

玻璃示例沿用 Cornell 房间、相机与顶灯，把近处矮块换成斯坦福兔，把后方高块换成斯坦福龙。
两者都是折射率 1.52 的透明实心玻璃。路径追踪采样 Fresnel 反射、折射和全反射，
通过真实折射路径估计玻璃投影内的透射光和焦散。 [资产来源与处理](../../scenes/cornell_box/assets/README.md)

窗口按 R 重置累积，Esc 退出。离屏输出支持 PNG 和线性 EXR。

```powershell
cargo run --release -p cornell_box_spectral --bin cornell_box_glass -- --headless --frames 2048 --output target/cornell-glass.png
```

使用 `--geometric-normals` 可与 `spectral_caustics --scene cornell-glass` 采用相同的玻璃边界。
四波长 PT 本身的采样与路径终止策略各自保留。 [Cornell 玻璃场景的 PT 与 VCM](../spectral_caustics/README.md#玻璃兔与龙)
