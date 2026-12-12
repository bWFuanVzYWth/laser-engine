//! NVIDIA Streamline DLSS Ray Reconstruction。宿主提供设备、相机常量以及已同步的 Vulkan 图像。
//! Windows x86-64 的 `dlss-rr` feature 提供 SDK 会话；数据契约也可用于离线准备。
#[cfg(all(windows, target_arch = "x86_64", feature = "dlss-rr"))]
mod runtime;
#[cfg(all(windows, target_arch = "x86_64", feature = "dlss-rr"))]
pub use runtime::{Hooking, Process, Runtime};

mod camera;
pub use camera::perspective_frame;
use std::ffi::CStr;

/// 宿主的 Streamline 身份；字符串仅在本次初始化调用期间借用。
#[derive(Clone, Copy, Debug)]
pub struct Application<'a> {
    /// 自定义引擎版本；非空，由 SDK 诊断使用。
    pub engine_version: &'a CStr,
    /// 宿主项目 UUID；非空，按 NVIDIA 项目身份要求提供。
    pub project_id: &'a CStr,
}

/// Bridge 或 SDK 错误，保留原始返回值与同步日志。
#[derive(Debug, thiserror::Error)]
#[error("Streamline ({code}): {detail}")]
pub struct Error {
    /// 原始 SDK 返回值；负值也可能来自 bridge。
    pub code: i32,
    /// 本次调用的 bridge 诊断的独立副本。
    pub detail: String,
}

/// RR 输入比例档位；最终尺寸以 SDK optimal settings 为准。
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(clippy::enum_variant_names, reason = "保留 DLSS 标准档位名称")]
pub enum Quality {
    /// 原生分辨率重建。
    Dlaa = 0,
    /// 质量档。
    Quality = 1,
    /// 平衡档。
    Balanced = 2,
    /// 性能档，输入宽高通常为输出的一半。
    #[default]
    Performance = 3,
    /// 超级性能档。
    UltraPerformance = 4,
}

impl TryFrom<u32> for Quality {
    type Error = Error;

    fn try_from(value: u32) -> Result<Self, Error> {
        match value {
            0 => Ok(Self::Dlaa),
            1 => Ok(Self::Quality),
            2 => Ok(Self::Balanced),
            3 => Ok(Self::Performance),
            4 => Ok(Self::UltraPerformance),
            _ => Err(Error {
                code: -1,
                detail: format!("invalid RR quality: {value}"),
            }),
        }
    }
}

/// SDK evaluate 失败；异常后宿主必须丢弃整个命令缓冲。
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct EvaluationFailure {
    /// 原始 bridge 或 SDK 错误。
    #[from]
    pub source: Error,
}

impl EvaluationFailure {
    /// SDK 抛出异常，命令缓冲可能仅部分录制，禁止提交。
    pub const fn unsafe_recording(&self) -> bool {
        self.source.code == -100
    }
}

/// 借用同一活动宿主设备及 graphics/compute queue 的原始句柄。
#[repr(C)]
pub struct Init {
    /// `VkInstance`。
    pub instance: u64,
    /// 实际选用的 `VkPhysicalDevice`。
    pub physical_device: u64,
    /// `VkDevice`。
    pub device: u64,
    /// 同时支持 graphics/compute 的 queue family。
    pub queue_family: u32,
    /// 上述 family 内的 queue index。
    pub queue_index: u32,
}

/// 单 mip/layer、单样本 Vulkan image；GENERAL，usage 含 STORAGE|SAMPLED。
///
/// 只描述借用，不保活对象。全零值只可用于未提交给 SDK 的 specular distance。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Resource {
    /// `VkImage`。
    pub image: u64,
    /// 对应 `VkImageView`。
    pub view: u64,
    /// backing `VkDeviceMemory`；可由 SDK 按图像句柄处理。
    pub memory: u64,
    /// 图像宽度。
    pub width: u32,
    /// 图像高度。
    pub height: u32,
    /// `VkFormat` 原始值。
    pub format: u32,
    /// `VkImageLayout` 原始值，当前仅接受 GENERAL。
    pub layout: u32,
    /// 实际创建 usage 的位集。
    pub usage: u32,
    /// 必须为零。
    pub reserved: u32,
}

/// RR 使用的图像。所有输入为 configure 返回的尺寸，output 为所请求的最终尺寸。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FrameImages {
    /// 待重建的线性 HDR 颜色，RGBA16F。
    pub noisy: Resource,
    /// 正的视图空间深度，R32F。
    pub depth: Resource,
    /// 以输入像素计的 previous-current 位移，RG16F 或 RG32F。
    pub motion: Resource,
    /// RGB 为世界空间法线，alpha 为线性粗糙度，RGBA16F。
    pub normal_roughness: Resource,
    /// 漫反射反照率，RGBA16F。
    pub diffuse_albedo: Resource,
    /// 镜面反照率，RGBA16F。
    pub specular_albedo: Resource,
    /// 独立的输出图像，RGBA16F。
    pub output: Resource,
    /// 与源 bridge 的距离槽 ABI 对齐。显式镜面运动模式使用默认零值。
    pub specular_hit_distance: Resource,
    /// 显式镜面运动，单位同 motion，RG16F 或 RG32F。
    pub specular_motion: Resource,
    /// 反射光路第一个非镜面交点的线性反照率，RGBA16F 或 RGBA32F；默认零资源表示未提供。
    pub reflected_albedo: Resource,
}

/// 一次 RR 录制；无 jitter 行主序矩阵乘行向量。
///
/// 图像顺序：noisy/depth/motion/normal+roughness/diffuse/specular/output/distance/specularMotion/reflectedAlbedo。
/// output 使用输出尺寸，其余使用 SDK optimal 输入尺寸。颜色、albedo、normal+roughness
/// 为 RGBA16F；可选 reflectedAlbedo 另支持 RGBA32F。depth/distance 为 R32F，两路 motion 各支持 RG16F 和 RG32F；depth 是正 view-Z。
/// 运动为左上原点、输入像素 previous-current，不含 jitter；显式 specular motion 必需，
/// distance 可全零，当前 bridge 永不同时 tag distance 与 specular motion。
#[repr(C)]
#[derive(Clone)]
pub struct Frame {
    /// 正在录制的 `VkCommandBuffer`。
    pub command: u64,
    /// 宿主帧编号；SDK frame token 仍由进程统一获取。
    pub index: u32,
    /// 非零重置历史；仅接受 0 或 1。
    pub reset: u32,
    /// 负的实际主射线偏移，单位为输入像素。
    pub jitter: [f32; 2],
    /// 正的近裁剪距离。
    pub near_plane: f32,
    /// 大于近面的远裁剪距离。
    pub far_plane: f32,
    /// 垂直 FOV，弧度，属于 `(0, PI)`。
    pub fov: f32,
    /// 正的相机宽高比。
    pub aspect: f32,
    /// 与矩阵使用同一世界锚点的相机位置。
    pub position: [f32; 3],
    /// 相机世界上向量。
    pub up: [f32; 3],
    /// 相机世界右向量。
    pub right: [f32; 3],
    /// 相机世界前向量。
    pub forward: [f32; 3],
    /// 世界到 view 的无 jitter 变换。
    pub world_to_view: [f32; 16],
    /// view 到世界变换。
    pub view_to_world: [f32; 16],
    /// view 到 clip 的无 jitter 投影。
    pub view_to_clip: [f32; 16],
    /// clip 到 view 的逆投影。
    pub clip_to_view: [f32; 16],
    /// 当前 clip 到前帧 clip 的变换。
    pub clip_to_previous: [f32; 16],
    /// 前帧 clip 到当前 clip 的逆变换。
    pub previous_to_clip: [f32; 16],
    /// 参与本次重建的宿主图像，须保留至 GPU 完成。
    pub images: FrameImages,
}

/// Vulkan 1.3 图形/计算设备须启用的扩展。另启用 timelineSemaphore、descriptorIndexing、
/// bufferDeviceAddress、synchronization2、shaderStorageImageExtendedFormats 和
/// shaderStorageImageWriteWithoutFormat 和 privateData。
pub const DEVICE_EXTENSIONS: [&CStr; 4] = [
    c"VK_NVX_binary_import",
    c"VK_NVX_image_view_handle",
    c"VK_KHR_push_descriptor",
    c"VK_KHR_buffer_device_address",
];

/// 仅识别 NGX 私有图像清除的已知同步诊断（NVIDIA-RTX/Streamline#126）。
/// 调用者仍须输出原消息；应用图像及其它同步、布局或生命周期错误不得忽略。
pub fn is_ngx_clear_sync_diagnostic(message: &str) -> bool {
    message.contains("vkCmdClearColorImage(): WRITE_AFTER_WRITE")
        && message.contains("[nv.ngx.dlssd.resource]")
        && message.contains("vkCmdPipelineBarrier[nv.ngx.dlssd.Evaluate]")
}

/// 将构建脚本部署到当前 profile 目录的签名库放到 Cargo 测试程序旁。
/// 测试进程须在首次创建 Streamline 会话之前调用，发布程序不需要此步骤。
#[cfg(all(windows, feature = "dlss-rr"))]
pub fn deploy_test_runtime() -> std::io::Result<()> {
    // Cargo 的独立测试可执行文件有时位于 build/<crate>/<hash>/out。
    // Streamline 按模块位置加载签名 DLL；复用构建脚本已部署到 profile 的副本。
    let exe = std::env::current_exe()?;
    let dir = exe.parent().unwrap();
    let profile = dir
        .ancestors()
        .skip(1)
        .find(|p| p.join("sl.interposer.dll").is_file())
        .unwrap_or(dir);
    if profile != dir {
        // SDK 更新后旧测试目录仍可能含 DLL；每次使用当前构建部署的版本。
        for name in [
            "sl.common.dll",
            "sl.dlss_d.dll",
            "nvngx_dlssd.dll",
            "sl.interposer.dll",
        ] {
            let source = profile.join(name);
            let target = dir.join(name);
            if std::fs::read(&source)? != std::fs::read(&target).unwrap_or_default() {
                std::fs::copy(source, target)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ngx_exception_does_not_hide_application_or_other_sync_errors() {
        let known = "vkCmdClearColorImage(): WRITE_AFTER_WRITE hazard detected on \
            VkImage 0x92[nv.ngx.dlssd.resource] after \
            vkCmdPipelineBarrier[nv.ngx.dlssd.Evaluate]";
        assert!(is_ngx_clear_sync_diagnostic(known));
        for message in [
            known.replace("[nv.ngx.dlssd.resource]", "[app.rr.motion]"),
            known.replace("WRITE_AFTER_WRITE", "READ_AFTER_WRITE"),
            known.replace("nv.ngx.dlssd.Evaluate", "app.render"),
        ] {
            assert!(!is_ngx_clear_sync_diagnostic(&message));
        }
    }

    #[test]
    fn frame_abi_and_quality_modes() {
        assert_eq!(size_of::<Init>(), 32);
        assert_eq!(size_of::<Resource>(), 48);
        assert_eq!(size_of::<Frame>(), 952);
        assert_eq!(std::mem::offset_of!(Frame, images), 472);
        for i in 0..5 {
            assert_eq!(Quality::try_from(i).unwrap() as u32, i);
        }
        assert!(Quality::try_from(5).is_err());
    }
}
