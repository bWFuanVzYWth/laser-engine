//! CPU 与 GPU 共用的 64 叉节点

pub struct NodeValues {
    words: [u32; 64],
}

impl NodeValues {
    /// 借用节点的 64 个原始值。
    pub const fn words(&self) -> &[u32; 64] {
        &self.words
    }
}

pub struct NodeMask {
    words: [u32; 2],
}

impl NodeMask {
    /// 借用表示 64 位节点掩码的两个字。
    pub const fn words(&self) -> &[u32; 2] {
        &self.words
    }
}
