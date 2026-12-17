//! 与后端无关的线性资源、计算任务和提交状态。调用方确定顺序，不构建运行时依赖图。
mod stream;
pub use stream::{Buffer, BufferView, Count, Source, Storage, Stream};

/// 直接组数或间接命令。规划时可用相对偏移，录制前解析到所属缓冲区。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch<A = u32> {
    Direct([u32; 3]),
    Indirect(A),
}

/// 阶段写入的后继可见性。互斥输出可推迟至共同屏障。专用消费者由后端扩展。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Publish<X = std::convert::Infallible> {
    Compute,
    ComputeWrite,
    Commands,
    Draw,
    Fragment,
    Independent,
    Extension(X),
}

impl Publish {
    /// 将通用的可见性要求嵌入带后端扩展的执行计划。
    pub fn portable<X>(self) -> Publish<X> {
        match self {
            Self::Compute => Publish::Compute,
            Self::ComputeWrite => Publish::ComputeWrite,
            Self::Commands => Publish::Commands,
            Self::Draw => Publish::Draw,
            Self::Fragment => Publish::Fragment,
            Self::Independent => Publish::Independent,
            Self::Extension(x) => match x {},
        }
    }
}

/// 一次计算的显式读写集。输入为只读引用，写入区间应由调用方独占。
/// 只描述顺序流中的一项，设备内可见性与跨帧缓存发布分别处理。
pub struct Stage<K, I, O, A = u32, X = std::convert::Infallible> {
    pub kernel: K,
    pub inputs: I,
    pub outputs: O,
    pub launch: Launch<A>,
    pub publish: Publish<X>,
}

/// 把一维元素范围分为有序派发。每批首项按元素计，末批由着色器检查范围。
pub fn batches<const WIDTH: u32>(
    range: std::ops::Range<u32>,
) -> impl Iterator<Item = (u32, [u32; 3])> {
    const {
        assert!(WIDTH > 0 && WIDTH <= 1024);
    }
    let end = range.end;
    range
        .step_by((WIDTH * 65535) as usize)
        .map(move |first| (first, [(end - first).div_ceil(WIDTH).min(65535), 1, 1]))
}

/// 单个可重用槽的发布状态。仅在对应提交成功完成后允许复用。
/// 管理者独占槽，须在重写前等待上一提交，失败或放弃时丢弃候选。
#[derive(Default, Debug, PartialEq, Eq)]
enum State {
    #[default]
    Empty,
    Prepared,
    Recorded,
    Submitted,
    Complete,
}
/// 缓存槽的唯一发布凭据。外部无法直接构造已完成状态。
#[derive(Default, Debug)]
pub struct Publication(State);
impl Publication {
    /// 准备成功后标记候选。上一提交尚未完成时不得重写同一槽。
    pub fn prepared(&mut self) {
        assert_ne!(self.0, State::Submitted);
        self.0 = State::Prepared;
    }
    /// 撤销尚未发布的结果。资源所有者仍须等待任何已提交的访问完成。
    pub fn discard(&mut self) {
        self.0 = State::Empty;
    }
    /// 跳过录制时撤销尚未提交的命令。
    pub fn skip_recording(&mut self) {
        if self.0 == State::Recorded {
            self.discard();
        }
    }

    /// 将已准备结果纳入命令。重复录制尚未提交的同一候选不改变其状态。
    pub fn recorded(&mut self) {
        if self.0 == State::Prepared {
            self.0 = State::Recorded;
        }
    }
    /// 仅在队列提交成功后调用。
    pub fn submitted(&mut self) {
        if self.0 == State::Recorded {
            self.0 = State::Submitted;
        }
    }
    /// 队列所有者确认该槽对应的完成信号后调用。
    pub fn completed(&mut self) {
        if self.0 == State::Submitted {
            self.0 = State::Complete;
        }
    }
    /// 消费上一结果并清空槽。准备中途退出不会重新发布旧内容。
    pub fn take_completed(&mut self) -> bool {
        if self.0 == State::Submitted {
            return false;
        }
        std::mem::take(&mut self.0) == State::Complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Debug)]
    struct Bytes(u64);
    impl Storage for Bytes {
        fn byte_len(&self) -> u64 {
            self.0
        }
    }

    #[test]
    fn views_respect_logical_ranges_and_alignment() {
        let b = Buffer::<[u32; 3], _>::new(Bytes(128), 5).unwrap();
        let v = b.view().slice(1..4).unwrap().slice(1..3).unwrap();
        assert_eq!((v.offset(), v.bytes()), (24, 24));
        assert!(b.view().slice(5..5).unwrap().is_empty());
        assert!(b.view().slice(5..6).is_none());
        assert!(
            b.view()
                .slice(std::ops::Range { start: 3, end: 2 })
                .is_none()
        );
        assert!(BufferView::<u32, _>::new(&Bytes(12), 1, 1).is_none());
        assert!(BufferView::<u32, _>::new(&Bytes(u64::MAX), u64::MAX - 3, 1).is_none());
        assert!(Buffer::<(), _>::new(Bytes(1), 1).is_err());
        assert!(Buffer::<u32, _>::new(Bytes(3), 1).is_err());
    }

    #[test]
    fn independent_count_and_source() {
        let raw = Bytes(16);
        let v = BufferView::<u32, _>::new(&raw, 0, 4).unwrap();
        let data = [0u32; 4];
        for host in [false, true] {
            let source = || {
                if host {
                    Source::Host(&data)
                } else {
                    Source::Device(v)
                }
            };
            let make = |n, len| {
                Stream::new(
                    source(),
                    Count::Indirect {
                        value: v.slice(0..len).unwrap(),
                        upper_bound: n,
                    },
                )
            };
            assert!(make(5, 1).is_none());
            assert!(make(4, 2).is_none());
            assert!(make(0, 0).is_none());
            assert_eq!(make(4, 1).unwrap().count().upper_bound(), 4);
            assert!(Stream::new(source(), Count::Known(5)).is_none());
            assert!(Stream::new(source(), Count::Known(0)).is_some());
        }
    }

    #[test]
    fn dispatches_partition_the_suffix() {
        let n = 65535 * 64;
        assert_eq!(batches::<64>(5..5).count(), 0);
        assert!(batches::<64>(7..7 + n + 65).eq([(7, [65535, 1, 1]), (7 + n, [2, 1, 1])]));
        assert_eq!(batches::<64>(u32::MAX - 1..u32::MAX).count(), 1);
    }

    #[test]
    fn only_a_completed_submission_publishes_once() {
        for flags in 0..16 {
            let mut p = Publication::default();
            if flags & 1 != 0 {
                p.prepared();
            }
            if flags & 2 != 0 {
                p.recorded();
            }
            if flags & 4 != 0 {
                p.submitted();
            }
            if flags & 8 != 0 {
                p.completed();
            }
            assert_eq!(p.take_completed(), flags == 15);
            assert!(!p.take_completed());
        }
        let mut p = Publication::default();
        p.prepared();
        p.recorded();
        p.skip_recording();
        p.submitted();
        p.completed();
        assert!(!p.take_completed());
        p.prepared();
        p.recorded();
        p.submitted();
        assert!(!p.take_completed());
        p.completed();
        assert!(p.take_completed());
        p.prepared();
        p.recorded();
        p.discard();
        p.submitted();
        p.completed();
        assert!(!p.take_completed());
    }
}
