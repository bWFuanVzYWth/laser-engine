//! 将场景线性 RGB 转为显示颜色。Slang 的 drt 模块重导出各变换；Prime 的编码入口直接返回 color::Bt709。
//! DisplayTransform::spirv 使用固定 SDR 校准。Vulkan 渲染器的 RayOutput::AutoExposure
//! 以未曝光的 BT.709 film 测光，set_exposure 可调整手动倍率、Prime 曲线和自动测光强度。

pub mod exposure;
pub mod prime_drt;
pub use prime_drt::{PrimeDrtParameters, PrimeDrtSettings};

/// 包含预编译模块 drt.slang-module 的目录。
pub const SHADER_DIR: &str = env!("OUT_DIR");

/// 默认显示转换的计算着色器，输入线性 HDR，输出 sRGB RGBA8。
pub const DISPLAY_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/display.spv"));
/// 可直接用于 Vulkan RGBA32F film 到 sRGB RGBA8 的显示变换。
#[derive(Default, Clone, Copy)]
pub enum DisplayTransform {
    #[default]
    Aces2,
    Clamp,
    Reinhard,
    PrimeDrt,
}

impl DisplayTransform {
    /// 返回对应显示转换的 SPIR-V 计算着色器。
    pub const fn spirv(self) -> &'static [u8] {
        match self {
            Self::Aces2 => DISPLAY_SPV,
            Self::PrimeDrt => include_bytes!(concat!(env!("OUT_DIR"), "/display_prime.spv")),
            Self::Reinhard => include_bytes!(concat!(env!("OUT_DIR"), "/display_reinhard.spv")),
            Self::Clamp => include_bytes!(concat!(env!("OUT_DIR"), "/display_clamp.spv")),
        }
    }
    /// 自动曝光后写入显示线性 BT.709 RGBA16F，供 UI 合成。重建输入为线性 BT.2020。
    pub const fn linear_metered_spirv(self, rr: bool) -> &'static [u8] {
        macro_rules! variant {
            ($name:literal) => {
                if rr {
                    include_bytes!(concat!(env!("OUT_DIR"), "/", $name, "_linear_rr.spv"))
                } else {
                    include_bytes!(concat!(env!("OUT_DIR"), "/", $name, "_linear.spv"))
                }
            };
        }
        match self {
            Self::PrimeDrt => variant!("display_prime"),
            Self::Reinhard => variant!("display_reinhard"),
            Self::Clamp => variant!("display_clamp"),
            Self::Aces2 => variant!("display"),
        }
    }
    /// 使用曝光状态及主机标定的显示入口。绑定 1/2 与固定曝光相同，另需 80 字节推送常量。
    pub const fn metered_spirv(self) -> &'static [u8] {
        match self {
            Self::PrimeDrt => {
                include_bytes!(concat!(env!("OUT_DIR"), "/display_prime_metered.spv"))
            }
            Self::Reinhard => {
                include_bytes!(concat!(env!("OUT_DIR"), "/display_reinhard_metered.spv"))
            }
            Self::Clamp => include_bytes!(concat!(env!("OUT_DIR"), "/display_clamp_metered.spv")),
            Self::Aces2 => include_bytes!(concat!(env!("OUT_DIR"), "/display_metered.spv")),
        }
    }
    /// 使用左上原点、线性 BT.2020 RGBA16F 重建结果的自动曝光显示入口。
    pub const fn reconstruction_spirv(self) -> &'static [u8] {
        match self {
            Self::PrimeDrt => {
                include_bytes!(concat!(env!("OUT_DIR"), "/display_prime_rr.spv"))
            }
            Self::Reinhard => {
                include_bytes!(concat!(env!("OUT_DIR"), "/display_reinhard_rr.spv"))
            }
            Self::Clamp => include_bytes!(concat!(env!("OUT_DIR"), "/display_clamp_rr.spv")),
            Self::Aces2 => include_bytes!(concat!(env!("OUT_DIR"), "/display_rr.spv")),
        }
    }
}

/// 显示着色器是否包含非语义调试指令。
pub const DISPLAY_DEBUG_INFO: bool = cfg!(shader_debug_info);

/// 将不透明显示线性 BT.709 RGBA16F 编码到 sRGB 字节，绑定 1 输入、绑定 2 输出。
pub const ENCODE_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/encode.spv"));
