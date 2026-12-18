//! 只跟踪可复用内容。提交在途时即使放弃内容，队列所有者也必须等完成信号后才能重写或释放。
use vstd::prelude::*;

verus! {

/// 单个可重用槽的发布状态。仅在对应提交成功完成后允许复用。
/// 管理者独占槽，须在重写前等待上一提交，失败或放弃时丢弃候选。
#[derive(Default, Debug, PartialEq, Eq)]
pub enum State {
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
    pub closed spec fn phase(&self) -> State {
        self.0
    }

    /// 准备成功后标记候选。上一提交尚未完成时不得重写同一槽。
    pub fn prepared(&mut self)
        requires
            !(old(self).phase() is Submitted),
        ensures
            final(self).phase() == State::Prepared,
    {
        assert!(!matches!(self.0, State::Submitted));
        self.0 = State::Prepared;
    }

    /// 撤销尚未发布的结果。资源所有者仍须等待任何已提交的访问完成。
    pub fn discard(&mut self)
        ensures
            final(self).phase() == State::Empty,
    {
        self.0 = State::Empty;
    }

    /// 跳过录制时撤销尚未提交的命令。
    pub fn skip_recording(&mut self)
        ensures
            final(self).phase() == if old(self).phase() is Recorded {
                State::Empty
            } else {
                old(self).phase()
            },
    {
        if matches!(self.0, State::Recorded) {
            self.discard();
        }
    }

    /// 将已准备结果纳入命令。重复录制尚未提交的同一候选不改变其状态。
    pub fn recorded(&mut self)
        ensures
            final(self).phase() == if old(self).phase() is Prepared {
                State::Recorded
            } else {
                old(self).phase()
            },
    {
        if matches!(self.0, State::Prepared) {
            self.0 = State::Recorded;
        }
    }

    /// 仅在队列提交成功后调用。
    pub fn submitted(&mut self)
        ensures
            final(self).phase() == if old(self).phase() is Recorded {
                State::Submitted
            } else {
                old(self).phase()
            },
    {
        if matches!(self.0, State::Recorded) {
            self.0 = State::Submitted;
        }
    }

    /// 队列所有者确认该槽对应的完成信号后调用。
    pub fn completed(&mut self)
        ensures
            final(self).phase() == if old(self).phase() is Submitted {
                State::Complete
            } else {
                old(self).phase()
            },
    {
        if matches!(self.0, State::Submitted) {
            self.0 = State::Complete;
        }
    }

    /// 消费上一结果并清空槽。准备中途退出不会重新发布旧内容。
    pub fn take_completed(&mut self) -> (reuse: bool)
        ensures
            reuse == (old(self).phase() is Complete),
            final(self).phase() == if old(self).phase() is Submitted {
                State::Submitted
            } else {
                State::Empty
            },
    {
        if matches!(self.0, State::Submitted) {
            return false;
        }
        let ready = matches!(self.0, State::Complete);
        self.0 = State::Empty;
        ready
    }
}

} // verus!
