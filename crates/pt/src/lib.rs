//! 提供路径追踪中的射线起点偏移、可见性连接、俄罗斯轮盘赌和轴对齐镜面链采样。
//! 积分循环、场景相交和光谱吞吐由调用方组织。

/// 包含预编译模块 pt.slang-module 的目录。
pub const SHADER_DIR: &str = env!("OUT_DIR");
