use crate::write::dense_chunks::DenseFrame;
use verus_std_ext::vec_ops;
use vstd::prelude::*;

pub use super::frontier::BuildFrame;

verus! {

/// 实例独占祖先帧、dense 深度累积器及局部导入编号翻译表。
/// 翻译表按最大单棵局部树保留容量；编号只借用节点，构造引用仍由池管理。
/// 每次退出清空长度而不缩容，不持有跨事务的节点引用。
#[derive(Default)]
pub struct WriteScratch {
    pub(super) frames: Vec<BuildFrame>,
    pub(super) dense: Vec<DenseFrame>,
    pub(super) imported: super::built::ImportScratch,
    #[cfg(test)]
    pub(super) work: WriteWork,
}

impl WriteScratch {
    /// 创建空缓冲，不申请堆容量。
    pub(crate) const fn new() -> (result: Self)
        ensures
            result.empty(),
        no_unwind
    {
        Self {
            frames: vec_ops::new(),
            dense: vec_ops::new(),
            imported: super::built::ImportScratch::new(),
            #[cfg(test)]
            work: WriteWork { opened_prefixes: 0, max_depth: 0 },
        }
    }
}

impl WriteScratch {
    pub(crate) fn clear(&mut self)
        ensures
            final(self).empty(),
    {
        self.frames.clear();
        self.dense.clear();
        self.imported.clear();
    }
}

} // verus!
impl WriteScratch {
    /// 堆后备的保留字节，不包含 `Self` 头部或 allocator 元数据。
    pub fn retained_bytes(&self) -> usize {
        self.frames.capacity() * size_of::<BuildFrame>()
            + self.dense.capacity() * size_of::<DenseFrame>()
            + self.imported.retained_bytes()
    }
}

#[cfg(verus_only)]
mod proof {
    //! scratch 仅保存借用描述，空状态不持有任何节点引用。
    use super::*;
    use vstd::prelude::*;
    verus! {

impl WriteScratch {
    pub(crate) open(in crate::write) spec fn empty(&self) -> bool {
        self.frames@.len() == 0 && self.dense@.len() == 0 && self.imported.empty()
    }

    pub(crate) open(in crate::write) spec fn routing_empty(&self) -> bool {
        self.frames@.len() == 0
    }
}

} // verus!
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct WriteWork {
    pub opened_prefixes: usize,
    pub max_depth: usize,
}

#[cfg(test)]
impl WriteScratch {
    pub(super) fn record_frame(&mut self) {
        self.work.opened_prefixes += 1;
        self.work.max_depth = self.work.max_depth.max(self.frames.len());
    }
}
