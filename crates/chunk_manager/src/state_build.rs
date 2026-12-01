//! 区块构建和刷新请求的发起、完成与取消。
use super::*;

impl<R> State<R> {
    /// 发起一个空资源节点的构建；重复请求返回原有代号。
    pub fn request(&mut self, handle: Handle) -> Result<Build, StateError> {
        self.request_inner(handle, true)
    }

    pub(crate) fn request_planned(&mut self, handle: Handle) -> Result<Build, StateError> {
        self.request_inner(handle, false)
    }

    fn request_inner(&mut self, handle: Handle, wake_self: bool) -> Result<Build, StateError> {
        let node = self.node(handle).ok_or(StateError::StaleHandle)?;
        if node.pending.is_some() {
            return Err(StateError::PendingPatch);
        }
        if let ResourcePhase::Requested(ticket) = node.phase {
            return Ok(Build {
                ticket,
                chunk: node.chunk,
            });
        }
        if !matches!(node.phase, ResourcePhase::Empty) {
            return Err(StateError::Transition);
        }
        let chunk = node.chunk;
        let ticket = Ticket {
            handle,
            generation: self.next_generation()?,
        };
        self.node_mut(handle)?.phase = ResourcePhase::Requested(ticket);
        self.node_mut(handle)?.invalidated = false;
        self.pending_requests += 1;
        if wake_self {
            self.wake(handle);
        }
        Ok(Build { ticket, chunk })
    }

    /// 为可见叶发起编辑刷新，保留旧资源至完整替换发布。
    pub fn request_refresh(&mut self, handle: Handle) -> Result<Build, StateError> {
        self.request_refresh_inner(handle, true)
    }

    pub(crate) fn request_refresh_planned(&mut self, handle: Handle) -> Result<Build, StateError> {
        self.request_refresh_inner(handle, false)
    }

    fn request_refresh_inner(
        &mut self,
        handle: Handle,
        wake_self: bool,
    ) -> Result<Build, StateError> {
        let node = self.node(handle).ok_or(StateError::StaleHandle)?;
        if node.pending.is_some() {
            return Err(StateError::PendingPatch);
        }
        if let ResourcePhase::Refreshing { ticket, .. } = node.phase {
            return Ok(Build {
                ticket,
                chunk: node.chunk,
            });
        }
        if !matches!(node.phase, ResourcePhase::Visible(_)) {
            return Err(StateError::Transition);
        }
        let chunk = node.chunk;
        let ticket = Ticket {
            handle,
            generation: self.next_generation()?,
        };
        let node = self.node_mut(handle)?;
        let ResourcePhase::Visible(current) =
            std::mem::replace(&mut node.phase, ResourcePhase::Empty)
        else {
            unreachable!("已验证可见资源")
        };
        node.phase = ResourcePhase::Refreshing { current, ticket };
        node.invalidated = false;
        self.pending_requests += 1;
        if wake_self {
            self.wake(handle);
        }
        Ok(Build { ticket, chunk })
    }

    /// 接受匹配请求的完成结果；过期结果连同错误原样返还。
    ///
    /// 完成表示宿主已得到完整有效的构建资源，构建过程不再异步访问它；
    /// 不改变当前可见覆盖。数据未知、未加载、失败或容量压力不能用空占位资源完成，
    /// 只有确知真实为空的输入才允许完成空几何；这些源语义由宿主建立，State不解释R。
    /// 未发布资源允许立即进入释放队列；接缝/GPU准备中的访问须在发布或撤销前结束。
    pub fn complete(&mut self, ticket: Ticket, resource: R) -> Result<(), Rejected<R>> {
        if !self.node(ticket.handle).is_some_and(
            |node| matches!(node.phase, ResourcePhase::Requested(current) | ResourcePhase::Refreshing { ticket: current, .. } if current == ticket),
        ) {
            return Err(Rejected {
                error: StateError::StaleTicket,
                resource,
            });
        }
        let node = self.slots[ticket.handle.index]
            .node
            .as_mut()
            .expect("已验证节点");
        node.phase = match std::mem::replace(&mut node.phase, ResourcePhase::Empty) {
            ResourcePhase::Requested(_) => ResourcePhase::Ready(resource),
            ResourcePhase::Refreshing { current, .. } => ResourcePhase::Replacement {
                current,
                next: resource,
            },
            _ => unreachable!("已验证请求"),
        };
        self.pending_requests -= 1;
        if matches!(node.phase, ResourcePhase::Replacement { .. }) {
            // 替换发布后才可合并家族，届时解锁会唤醒父节点。
            self.wake_one(ticket.handle);
        } else {
            self.wake(ticket.handle);
        }
        Ok(())
    }

    /// 刷新结果与可见版本相同，保留资源并结束请求。若期间再次失效，返回 false，
    /// 保留下次刷新的标记。初建或过期的票据不能确认一个可见版本。
    pub fn complete_unchanged(&mut self, ticket: Ticket) -> Result<bool, StateError> {
        let node = self
            .node_mut(ticket.handle)
            .map_err(|_| StateError::StaleTicket)?;
        if !matches!(node.phase, ResourcePhase::Refreshing { ticket: active, .. } if active == ticket)
        {
            return Err(StateError::StaleTicket);
        }
        let ResourcePhase::Refreshing { current, .. } =
            std::mem::replace(&mut node.phase, ResourcePhase::Empty)
        else {
            unreachable!()
        };
        node.phase = ResourcePhase::Visible(current);
        let clean = !node.invalidated;
        self.pending_requests -= 1;
        self.wake(ticket.handle);
        Ok(clean)
    }

    /// 失败后保留旧可见资源；没有旧资源时恢复为空，后续规划可重试。
    pub fn fail(&mut self, ticket: Ticket) -> Result<(), StateError> {
        self.fail_request(ticket, false)
    }

    pub(crate) fn cancel_outside(&mut self, ticket: Ticket) -> Result<(), StateError> {
        self.fail_request(ticket, true)
    }

    fn fail_request(&mut self, ticket: Ticket, outside: bool) -> Result<(), StateError> {
        let node = self
            .node_mut(ticket.handle)
            .map_err(|_| StateError::StaleTicket)?;
        if !matches!(node.phase, ResourcePhase::Requested(current) | ResourcePhase::Refreshing { ticket: current, .. } if current == ticket)
        {
            return Err(StateError::StaleTicket);
        }
        node.phase = match std::mem::replace(&mut node.phase, ResourcePhase::Empty) {
            ResourcePhase::Requested(_) => ResourcePhase::Empty,
            ResourcePhase::Refreshing { current, .. } => {
                node.invalidated = true;
                ResourcePhase::Visible(current)
            }
            _ => unreachable!("已验证请求"),
        };
        self.pending_requests -= 1;
        self.wake_cleanup(ticket.handle, outside);
        Ok(())
    }

    /// 取消一个请求；之后到达的完成结果会返还其资源。
    pub fn cancel(&mut self, ticket: Ticket) -> Result<(), StateError> {
        self.fail(ticket)
    }
}
