//! 离线 PT 与 VCM 共用的主射线、像素采样和渐进式累积。
#![forbid(unsafe_code)]

/// 包含预编译 offline_pt Slang 模块的目录。
pub const SHADER_DIR: &str = env!("OUT_DIR");

/// 已计入当前图像的每像素样本数。调用方在提交成功后采用下一计数。
#[derive(Clone, Copy, Default)]
pub struct SampleCount(u64);

impl SampleCount {
    /// 返回当前的每像素样本数。
    pub fn get(self) -> u64 {
        self.0
    }

    /// 按低字、高字顺序提供 Slang 采样与累积使用的计数。
    pub fn words(self) -> [u32; 2] {
        [self.0 as u32, (self.0 >> 32) as u32]
    }

    /// 返回计入一个样本后的计数，计数器耗尽时返回空值。
    pub fn next_sample(self) -> Option<Self> {
        self.advance(1)
    }

    /// 返回计入一批样本后的计数，计数器耗尽时返回空值。
    pub fn advance(self, count: u32) -> Option<Self> {
        self.0.checked_add(u64::from(count)).map(Self)
    }
}
