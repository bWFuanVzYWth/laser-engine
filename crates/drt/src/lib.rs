//! 将场景线性颜色映射到显示范围。调用方通过 color 完成后续编码。

/// 包含预编译模块 drt.slang-module 的目录。
pub const SHADER_DIR: &str = env!("OUT_DIR");

/// 默认显示转换的计算着色器，输入线性 HDR，输出 sRGB RGBA8。
pub const DISPLAY_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/display.spv"));
#[derive(Default, Clone, Copy)]
pub enum DisplayTransform {
    #[default]
    Aces2,
    Clamp,
}

impl DisplayTransform {
    /// 返回对应显示转换的 SPIR-V 计算着色器。
    pub fn spirv(self) -> &'static [u8] {
        match self {
            Self::Aces2 => DISPLAY_SPV,
            Self::Clamp => include_bytes!(concat!(env!("OUT_DIR"), "/display_clamp.spv")),
        }
    }
}

/// 显示着色器是否包含非语义调试指令。
pub const DISPLAY_DEBUG_INFO: bool = cfg!(shader_debug_info);
