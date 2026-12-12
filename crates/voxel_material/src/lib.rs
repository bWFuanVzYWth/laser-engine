//! 体素材质的线性 MERS 通道、介质目录和发光重要性采样。
pub mod features;
mod plane;
pub use plane::{DEFAULT_AUX, Level, Material, Plane, blend_mers};
mod emitter_alias;
pub use emitter_alias::{skin_alias, snapshot_alias};
mod presets;
pub use presets::{Atlas, Medium, Sheet, Sprite};

/// 着色器的原始数据解码与图集采样模块。
pub const SHADER_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/shaders");

/// 一份线性材质样本。归一化后的四个通道可分别过滤，alpha 表示薄层散射权重。
pub struct Mers {
    pub metalness: f64,
    pub emission: f64,
    pub roughness: f64,
    pub subsurface: f64,
}
impl Mers {
    /// 返回按 MERS 约定排列的线性通道。
    pub fn channels(self) -> [f64; 4] {
        [
            self.metalness,
            self.emission,
            self.roughness,
            self.subsurface,
        ]
    }
}
