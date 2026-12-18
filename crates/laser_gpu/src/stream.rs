use crate::ranges;
use bytemuck::Pod;
use std::{marker::PhantomData, ops::Range};

/// 后端报告可访问的逻辑字节数，不含池中多余的分配容量。
pub trait Storage {
    /// 可用于绑定的连续字节数。
    fn byte_len(&self) -> u64;
}

/// 持有后端分配及其类型化前缀，元素类型须匹配设备端步长。
pub struct Buffer<T, B> {
    raw: B,
    len: u32,
    element: PhantomData<T>,
}
impl<T: Pod, B: Storage> Buffer<T, B> {
    /// 检查逻辑长度，失败时交还原资源。
    pub fn new(raw: B, len: u32) -> Result<Self, B> {
        if BufferView::<T, _>::new(&raw, 0, len).is_none() {
            return Err(raw);
        }
        Ok(Self {
            raw,
            len,
            element: PhantomData,
        })
    }
    /// 借用完整的逻辑范围。
    pub fn view(&self) -> BufferView<'_, T, B> {
        BufferView {
            raw: &self.raw,
            offset: 0,
            len: self.len,
            element: PhantomData,
        }
    }
    /// 将存储归还给资源所有者。调用方负责等待所有已录制使用完成。
    pub fn into_inner(self) -> B {
        self.raw
    }
}

/// 不持有设备地址。逻辑身份由借用的后端资源和字节范围决定。
/// 录制结束后的设备生存期由提交所有者延续到完成信号。
pub struct BufferView<'a, T, B> {
    raw: &'a B,
    offset: u64,
    len: u32,
    element: PhantomData<T>,
}
impl<T, B> Copy for BufferView<'_, T, B> {}
impl<T, B> Clone for BufferView<'_, T, B> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<'a, T: Pod, B: Storage> BufferView<'a, T, B> {
    /// offset 为字节偏移，len 为元素数。后端另行检查绑定对齐和设备归属。
    pub fn new(raw: &'a B, offset: u64, len: u32) -> Option<Self> {
        if !offset.is_multiple_of(align_of::<T>() as u64) {
            return None;
        }
        ranges::fits_bytes(offset, len, size_of::<T>() as u64, raw.byte_len()).then_some(Self {
            raw,
            offset,
            len,
            element: PhantomData,
        })
    }
    /// 子范围的两端均按元素计。
    pub fn slice(self, range: Range<u32>) -> Option<Self> {
        let (offset, len) = ranges::subrange(
            self.offset,
            self.len,
            size_of::<T>() as u64,
            range.start,
            range.end,
        )?;
        Some(Self {
            offset,
            len,
            ..self
        })
    }
    /// 原始存储只供后端绑定。
    pub fn storage(self) -> &'a B {
        self.raw
    }
    /// 相对存储起点的字节偏移。
    pub fn offset(self) -> u64 {
        self.offset
    }
    /// 视图的字节长度。
    pub fn bytes(self) -> u64 {
        self.len as u64 * size_of::<T>() as u64
    }
    /// 视图的元素数。
    pub fn len(self) -> u32 {
        self.len
    }
    /// 空范围不得触发读取。
    pub fn is_empty(self) -> bool {
        self.len == 0
    }
}

/// 数据与生成方式无关。设备视图可来自常驻分配或先前的计算输出。
pub enum Source<'a, T, B> {
    Host(&'a [T]),
    Device(BufferView<'a, T, B>),
}
/// 间接数量由生产者写入一个 u32。生产者须保证实际数量不超过上界。
pub enum Count<'a, B> {
    Known(u32),
    Indirect {
        value: BufferView<'a, u32, B>,
        upper_bound: u32,
    },
}
impl<B> Count<'_, B> {
    /// 用于分配和检查，不读回设备数量。
    pub fn upper_bound(&self) -> u32 {
        match self {
            Self::Known(n) => *n,
            Self::Indirect { upper_bound, .. } => *upper_bound,
        }
    }
}
/// 已验证来源范围的只读实例流，顺序由生产者确定。
pub struct Stream<'a, T, B> {
    source: Source<'a, T, B>,
    count: Count<'a, B>,
}
impl<'a, T: Pod, B: Storage> Stream<'a, T, B> {
    /// 不允许零步长或截断主机长度。
    pub fn host(data: &'a [T]) -> Option<Self> {
        Self::new(
            Source::Host(data),
            Count::Known(data.len().try_into().ok()?),
        )
    }
    /// 独立指定来源与数量，只检查静态容量，间接槽须恰好为一个元素。
    pub fn new(source: Source<'a, T, B>, count: Count<'a, B>) -> Option<Self> {
        let len = match &source {
            Source::Device(v) => v.len() as usize,
            Source::Host(s) => s.len(),
        };
        let slot = match &count {
            Count::Known(_) => None,
            Count::Indirect { value, .. } => Some(value.len()),
        };
        if !ranges::accepts(size_of::<T>(), len, count.upper_bound(), slot) {
            return None;
        }
        Some(Self { source, count })
    }
    /// 保留设备数量及其边界。
    pub fn count(&self) -> &Count<'a, B> {
        &self.count
    }
    /// 视图可长于实际数量，消费者须遵从 count。
    pub fn source(&self) -> &Source<'a, T, B> {
        &self.source
    }
}
