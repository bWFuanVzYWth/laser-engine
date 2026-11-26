//! 提供表面反射模型的求值、概率密度和反弹方向采样。调用方提供随机样本。

/// 包含预编译模块 brdf.slang-module 的目录。
pub const SHADER_DIR: &str = env!("OUT_DIR");
