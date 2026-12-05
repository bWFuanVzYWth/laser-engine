# NVIDIA Streamline · DLSS Ray Reconstruction

Windows x86-64，Vulkan 1.3。引擎通过 `--features streamline` 导出 `laser_engine::streamline`。SDK 锁定 Streamline 2.14.16 和 DLSS 310.9.16，RR 使用 preset F。

## 构建和运行

从仓库根目录运行以下 PowerShell 命令。安装器将 SDK 放到 `target/streamline/`，也可用绝对路径 `STREAMLINE_SDK` 指定已有安装。构建时校验文件 SHA-256 和 NVIDIA DLL 签名。

```powershell
./crates/streamline/setup.ps1
cargo check --locked -p laser_engine --features vulkan,streamline
cargo test --locked -p streamline --features gpu-tests
cargo bench --locked -p streamline --features gpu-tests --bench reconstruction
```

发布时将四个运行库及随附许可证与应用放在一起。也可用安装器的 `-VerifyOnly -DeployTo <目录>` 部署，并通过 `Process::from_directory` 显式加载该目录。

## 接入渲染循环

1. 宿主提供项目 UUID 和引擎版本，在一个线程上独占进程的 Streamline 生命周期。early 模式先创建 `Process`，再从 `interposer_path()` 加载 Vulkan。manual 模式使用宿主的 Vulkan loader。
2. 按 `DEVICE_EXTENSIONS` 及其文档创建逻辑设备，选择同时支持 graphics 和 compute 的队列。`BorrowedDevice::streamline_init(queue_index)` 可把现有的设备描述传给 `Process::attach`。
3. 向 `Runtime::configure` 传入输出尺寸和质量档，按返回尺寸分配输入图。将线性 HDR、正视图深度、两路运动、法线和粗糙度、两路反照率填入 `FrameImages`。RR 写入独立的 RGBA16F 输出，供后续曝光和显示转换读取。
4. 按 `Frame` 契约提供无 jitter 矩阵和以输入像素计的运动。宿主负责图像的 GENERAL 布局和前后访问依赖。`FrameImages::reflected_albedo` 可附带反射光路首个非镜面交点的反照率（RGBA16F／RGBA32F）；调用 `evaluate` 可附带输入尺寸的 R8_UNORM 显露掩码（1 表示历史失效）。命令和图像须保活至提交完成。
5. 切换档位、取消录制或求值失败后，等待已提交工作，重配并在下一帧重置历史。`unsafe_recording()` 表示必须丢弃整个命令缓冲。退出时依次等待 GPU、关闭 Runtime、关闭 Process、销毁设备。

GPU 回归在一个进程中从 DLAA 切换到 Quality，覆盖有无显露掩码并逐像素检查 HDR 读回。用 `STREAMLINE_TEST_MANUAL=1` 在独立测试进程中复测 manual 模式。基准对 1080p Quality 的预热后录制、提交与队列等待计时。

Vulkan 普通验证与同步验证可分别复测。开启 `VK_LAYER_VALIDATE_SYNC=1` 时，本机 RTX 4090 在 310.9.1 和 310.9.16 上均报告 NGX 私有图像的已知同步诊断。[上游相关问题](https://github.com/NVIDIA-RTX/Streamline/issues/126)

渲染器与 GPU 测试共用 `is_ngx_clear_sync_diagnostic`：仅忽略同时包含
`vkCmdClearColorImage(): WRITE_AFTER_WRITE`、`[nv.ngx.dlssd.resource]` 和
`vkCmdPipelineBarrier[nv.ngx.dlssd.Evaluate]` 的诊断，仍输出完整原消息。
应用图像、其它访问冲突、布局及生命周期错误继续令验证失败。测试覆盖此例外的识别边界。

