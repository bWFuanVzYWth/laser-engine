//! 经根身份校验后借用只读视图，批射线共用同一份视图。
use crate::{
    DagView, Error, HashDag, HitBehavior, LevelView, Ray, RaySample, RaycastResult, RootId,
};

#[cfg(test)]
#[path = "raycast_tests.rs"]
mod tests;

impl HashDag {
    pub(crate) fn view(&self, root: RootId) -> Result<DagView<'_>, Error> {
        let root = self.root_child(root)?;
        Ok(DagView {
            root,
            levels: self.pools.each_ref().map(|pool| {
                let (values, masks) = pool.arrays();
                LevelView { values, masks }
            }),
        })
    }

    /// 沿 root 遍历一条射线，使用与 [`Self::raycast_batch`] 相同的内核。
    ///
    /// 方向在校验后归一化，体素坐标范围为每轴 `0..2^20`。均匀叶只回调一次；
    /// 返回 [`HitBehavior::Pass`] 跳过整个叶。root 内的方向与距离量化为 40 bit 小数，
    /// 边界时间相等时按 X、Y、Z 顺序推进；极小非零方向保留一个量化单位。
    /// 单条最多访问 8192 个均匀叶，之后仍需继续则返回 [`crate::AbortReason::SafetyExhausted`]。
    /// 非有限、负射程及无效方向由 [`RaycastResult::InvalidInput`] 表达；
    /// 射程还须满足 [`Ray::max_t`] 的数值支持域。
    ///
    /// # Errors
    ///
    /// root 属于其他实例或已失效时返回错误，且不调用 predicate；节点损坏由
    /// [`RaycastResult::Aborted`] 表达，不与 root 生命周期错误混用。
    pub fn raycast<F>(&self, root: RootId, ray: Ray, predicate: F) -> Result<RaycastResult, Error>
    where
        F: FnMut(RaySample) -> HitBehavior,
    {
        Ok(self.view(root)?.raycast(ray, predicate))
    }

    /// 按输入顺序完整遍历每条射线，将结果写入调用者持有的等长 output。
    ///
    /// 先校验 root 与长度；失败时不修改 output、不调用 predicate。单条非法输入写入
    /// [`RaycastResult::InvalidInput`] 后继续后续射线。回调携带输入下标，同一条射线完成后
    /// 才处理下一条；不分配、不调度，不重排有状态回调。每条射线只保留深度有界的祖先缓存。
    /// DDA 的均匀叶跳过、距离与轴序约定见 [`Self::raycast`]。
    ///
    /// # Errors
    ///
    /// root 属于其他实例、已失效或 output 长度不等于 rays 长度时返回错误。
    pub fn raycast_batch<F>(
        &self,
        root: RootId,
        rays: &[Ray],
        output: &mut [RaycastResult],
        mut predicate: F,
    ) -> Result<(), Error>
    where
        F: FnMut(usize, RaySample) -> HitBehavior,
    {
        let view = self.view(root)?;
        if output.len() != rays.len() {
            return Err(Error::InvalidInput);
        }
        for (index, (ray, result)) in rays.iter().zip(output.iter_mut()).enumerate() {
            *result = view.raycast(*ray, |sample| predicate(index, sample));
        }
        Ok(())
    }
}
