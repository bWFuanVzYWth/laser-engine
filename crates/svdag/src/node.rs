//! CPU 与 GPU 共用的 64 叉节点

pub struct NodeValues {
    words: [u32; 64],
}

impl NodeValues {
    pub const fn words(&self) -> &[u32; 64] {
        &self.words
    }
}

pub struct NodeMask {
    words: [u32; 2],
}

impl NodeMask {
    pub const fn words(&self) -> &[u32; 2] {
        &self.words
    }
}
