//! 将 build.rs 生成的材质程序绑定到当前场景的能力键。
//!
//! 模板可以使用 OPENPBR_FLOW 和 OPENPBR_VARIANT 产生专用入口。应用的构建脚本决定入口、
//! payload、descriptor ABI 和设备变体，运行时根据实际绑定的能力键选择已编译产物。

use crate::{FlowError, FlowKey, FlowPlan};

/// 能力计划或程序表错误。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// callable 数量或能力计划不满足公共约定。
    #[error(transparent)]
    Flow(#[from] FlowError),
    /// 当前绑定需要的能力键缺少预编译入口。
    #[error("缺少排序索引 {index} 的材质程序")]
    Missing {
        /// 该键在能力计划里的排序索引。
        index: usize,
    },
}

/// 一代材质绑定的能力计划及按键排序的预编译产物。
pub struct ProgramSet<'a, Key = FlowKey> {
    plan: FlowPlan<Key>,
    artifacts: Vec<&'a [u8]>,
}

impl<'a, Key: Copy + Ord> ProgramSet<'a, Key> {
    /// 按能力键去重并借用每个预编译入口。相同键只查询一次，按键升序调用查询函数。
    ///
    /// 调用方提供与模板 ABI 相符的字节。返回值借用这些字节，资源管理器在整代管线准备
    /// 成功后发布。键可以携带应用自定义的离散材质变体。
    ///
    /// # Errors
    /// 唯一键数量超限或所需入口缺失时返回错误。
    pub fn bind(
        bindings: impl IntoIterator<Item = Key>,
        mut compiled: impl FnMut(Key) -> Option<&'a [u8]>,
    ) -> Result<Self, Error> {
        let plan = FlowPlan::new(bindings)?;
        let artifacts = plan
            .keys()
            .iter()
            .enumerate()
            .map(|(index, &key)| compiled(key).ok_or(Error::Missing { index }))
            .collect::<Result<_, _>>()?;
        Ok(Self { plan, artifacts })
    }

    /// 输入绑定到排序程序表的映射。shader 索引和 SBT 使用同一份计划。
    pub const fn plan(&self) -> &FlowPlan<Key> {
        &self.plan
    }

    /// 按能力计划升序排列的预编译产物。
    pub fn artifacts(&self) -> &[&'a [u8]] {
        &self.artifacts
    }

    /// 比较能力键和程序字节，用于识别可复用的管线。
    pub fn same_code(&self, previous: &Self) -> bool {
        self.plan.keys() == previous.plan.keys() && self.artifacts == previous.artifacts
    }
}

#[cfg(test)]
#[path = "program_tests.rs"]
mod tests;
