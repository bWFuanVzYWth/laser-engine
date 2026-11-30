//! 覆盖交换的准备、校验、提交与撤销。
use super::*;

/// 整批校验后的独占发布阶段；借用原patch切片，不复制场景或分配暂存。
///
/// GPU提交成功后调用[`Self::commit`]；提交失败或取消时直接丢弃，覆盖和代号均不变。
pub struct PatchPublication<'a, 'p, R> {
    state: &'a mut State<R>,
    patches: &'p [Patch],
    generation: u64,
    last_use: u64,
}
impl<R> PatchPublication<'_, '_, R> {
    /// 借用所有待确认变化投影后的可见资源，独占发布阶段内该视图保持稳定。
    /// 用它重建完整场景时，调用方须把所有待确认变化纳入同一批提交。
    pub fn prepared_visible(&self) -> impl Iterator<Item = (Handle, Chunk, &R)> {
        self.state.prepared_visible()
    }

    /// 发布整批已准备覆盖；不分配、不返回错误，不代替外部GPU完成证明。
    pub fn commit(self) {
        self.commit_with(|_, _| {});
    }

    /// 整批校验成功且外部提交完成后，每个替换项在旧资源退役前转移所有权。
    /// 回调只移动已结束旧访问的资源，不得失败或 panic。放弃本次发布不会执行任何转移。
    pub fn commit_with(self, mut transfer: impl FnMut(&mut R, &mut R)) {
        for (index, patch) in self.patches.iter().enumerate() {
            let pending = self
                .state
                .pending(patch.token)
                .expect("独占发布阶段保持家族锁和唯一token");
            let generation = self.generation + index as u64 + 1;
            self.state.generation = generation;
            if matches!(pending.kind, Kind::Replace) {
                self.state.transfer_replacement(patch.token, &mut transfer);
            }
            self.state
                .publish_pending(pending, generation, self.last_use);
        }
    }
}

impl<R> State<R> {
    /// 在任何外部发布前校验整批patch和代号余量，成功后保持本状态独占到提交或取消。
    ///
    /// 规划器生成的事务还须符合当前需求根域与细分方向。
    /// 新资源/接缝须已准备；last_use语义同[`Self::publish`]。空批合法。
    /// 在已校验节点上标记重复 token，整批 B 项的校验和标记清理均为 O(B)，无需分配。
    /// 有效不同token的家族由既有锁保证互不重叠，不能借伪造子节点token重复发布家族。
    /// # Errors
    /// 任一patch过期/失效、输入重复或代号不足时整批不修改覆盖、退役队列或代号。
    pub fn prepare_publication<'a, 'p>(
        &'a mut self,
        patches: &'p [Patch],
        last_use: u64,
    ) -> Result<PatchPublication<'a, 'p, R>, StateError> {
        let mut marked = 0;
        let validation = patches.iter().try_for_each(|patch| {
            self.validated_pending(patch.token)?;
            let node = self.node_mut(patch.token.handle)?;
            if node.publication_checked {
                return Err(StateError::Transition);
            }
            node.publication_checked = true;
            marked += 1;
            Ok(())
        });
        // 独占借用期间槽不会复用；任何校验结果都先恢复已访问的前缀。
        for patch in &patches[..marked] {
            self.slots[patch.token.handle.index]
                .node
                .as_mut()
                .expect("validated patch")
                .publication_checked = false;
        }
        validation?;
        let count = u64::try_from(patches.len()).map_err(|_| StateError::GenerationExhausted)?;
        self.generation
            .checked_add(count)
            .ok_or(StateError::GenerationExhausted)?;
        let generation = self.generation;
        Ok(PatchPublication {
            state: self,
            patches,
            generation,
            last_use,
        })
    }

    /// 准备启用根节点，或补齐现有分支中已完成的一个缺口。
    pub fn prepare_activate(&mut self, handle: Handle) -> Result<Patch, StateError> {
        self.prepare(handle, Kind::Activate, false)
    }

    pub(crate) fn prepare_activate_planned(&mut self, handle: Handle) -> Result<Patch, StateError> {
        self.prepare(handle, Kind::Activate, true)
    }

    /// 为已完成的编辑结果预留退役容量，发布前保持旧可见资源。
    pub fn prepare_replace(&mut self, handle: Handle) -> Result<Patch, StateError> {
        self.prepare(handle, Kind::Replace, false)
    }

    pub(crate) fn prepare_replace_planned(&mut self, handle: Handle) -> Result<Patch, StateError> {
        self.prepare(handle, Kind::Replace, true)
    }

    /// 准备移除一个可见叶；设置目标后只能移除需求根域之外的叶。
    ///
    /// 退出需求域允许逐叶回收，不必为释放远处资源重新构建父网格。
    pub fn prepare_remove(&mut self, handle: Handle) -> Result<Patch, StateError> {
        self.prepare(handle, Kind::Remove, false)
    }

    /// 八子节点都完成且整个家族未编辑失效时，准备替换父叶；发布前仍显示父叶。
    pub fn prepare_split(&mut self, handle: Handle) -> Result<Patch, StateError> {
        self.prepare(handle, Kind::Split, false)
    }

    pub(crate) fn prepare_split_planned(&mut self, handle: Handle) -> Result<Patch, StateError> {
        self.prepare(handle, Kind::Split, true)
    }

    /// 父资源完成且八子节点均为未刷新的可见叶、整个家族未失效时，准备反向替换。
    /// 发布前八子节点继续组成当前覆盖。
    pub fn prepare_merge(&mut self, handle: Handle) -> Result<Patch, StateError> {
        self.prepare(handle, Kind::Merge, false)
    }

    pub(crate) fn prepare_merge_planned(&mut self, handle: Handle) -> Result<Patch, StateError> {
        self.prepare(handle, Kind::Merge, true)
    }

    fn prepare(&mut self, handle: Handle, kind: Kind, planned: bool) -> Result<Patch, StateError> {
        let node = self.node(handle).ok_or(StateError::StaleHandle)?;
        if node.pending.is_some() {
            return Err(StateError::PendingPatch);
        }
        let chunk = node.chunk;
        let family = node.children;
        let valid = match kind {
            Kind::Replace => {
                node.topology == Topology::Leaf
                    && matches!(node.phase, ResourcePhase::Replacement { .. })
                    && !node.invalidated
            }
            Kind::Activate => {
                self.can_activate(handle)
                    && node.topology == Topology::Detached
                    && matches!(node.phase, ResourcePhase::Ready(_))
                    && !node.invalidated
            }
            Kind::Remove => {
                ((node.parent.is_none() && self.target.is_none())
                    || self.outside_target_root(node.chunk))
                    && node.topology == Topology::Leaf
                    && matches!(node.phase, ResourcePhase::Visible(_))
            }
            Kind::Split => {
                node.topology == Topology::Leaf
                    && matches!(node.phase, ResourcePhase::Visible(_))
                    && node.presentation_index.is_none()
                    && (planned || !node.invalidated)
            }
            Kind::Merge => {
                node.topology == Topology::Branch
                    && matches!(node.phase, ResourcePhase::Ready(_))
                    && !node.invalidated
            }
        };
        if !valid {
            return Err(StateError::Transition);
        }
        let retired = kind.retired();
        let mut child_chunks = [chunk; 8];
        if matches!(kind, Kind::Split | Kind::Merge) {
            for (index, child) in family.into_iter().enumerate() {
                let child = child.ok_or(StateError::Transition)?;
                let node = self.node(child).ok_or(StateError::StaleHandle)?;
                if node.pending.is_some() {
                    return Err(StateError::PendingPatch);
                }
                if node.parent != Some(handle)
                    || !node.ready_for_exchange(matches!(kind, Kind::Split), planned)
                {
                    return Err(StateError::Transition);
                }
                child_chunks[index] = node.chunk;
            }
        }
        if retired > self.available_retirements() {
            return Err(StateError::RetirementFull);
        }
        let token = PatchToken {
            handle,
            generation: self.next_generation()?,
        };
        let children = if matches!(kind, Kind::Split | Kind::Merge) {
            family
        } else {
            [None; 8]
        };
        let node = self.node_mut(handle)?;
        node.pending = Some(token);
        node.patch = Some(kind);
        node.patch_planned = planned;
        for child in children.into_iter().flatten() {
            self.node_mut(child)?.pending = Some(token);
        }
        for h in std::iter::once(handle).chain(children.into_iter().flatten()) {
            self.schedule.discard(h);
        }
        self.retired_reserved += retired;
        self.pending_patches += 1;
        self.prepared_version = token.generation;
        let change = match kind {
            Kind::Replace => Change::Replace(chunk),
            Kind::Activate => Change::Activate(chunk),
            Kind::Remove => Change::Remove(chunk),
            Kind::Split => Change::Split {
                parent: chunk,
                children: child_chunks,
            },
            Kind::Merge => Change::Merge {
                parent: chunk,
                children: child_chunks,
            },
        };
        Ok(Patch { token, change })
    }

    fn can_activate(&self, handle: Handle) -> bool {
        let Some(node) = self.node(handle) else {
            return false;
        };
        match node.parent {
            None => true,
            Some(parent) => self.node(parent).is_some_and(|parent| {
                parent.topology == Topology::Branch
                    && parent.pending.is_none()
                    && parent.children.contains(&Some(handle))
            }),
        }
    }

    pub(crate) fn outside_target_root(&self, chunk: Chunk) -> bool {
        let Some(target) = self.target else {
            return false;
        };
        let shift = self.config.max_lod() - chunk.lod;
        let root = Chunk {
            coord: chunk.coord.map(|value| value >> shift),
            lod: self.config.max_lod(),
        };
        !self.config.contains_root(root, target)
    }

    pub(super) fn pending(&self, token: PatchToken) -> Result<Pending, StateError> {
        let node = self.node(token.handle).ok_or(StateError::StalePatch)?;
        let kind = node.patch.ok_or(StateError::StalePatch)?;
        if node.pending != Some(token) {
            return Err(StateError::StalePatch);
        }
        let children = if matches!(kind, Kind::Split | Kind::Merge) {
            // 家族锁阻止预留或释放子槽，读取唯一拓扑即可恢复本次事务。
            for child in node.children {
                let child = child.ok_or(StateError::StalePatch)?;
                if !self
                    .node(child)
                    .is_some_and(|node| node.pending == Some(token))
                {
                    return Err(StateError::StalePatch);
                }
            }
            node.children
        } else {
            [None; 8]
        };
        Ok(Pending {
            token,
            kind,
            children,
        })
    }

    /// 撤销待确认变化，释放节点锁与预留容量，资源保持原状。
    ///
    /// 撤销前宿主须结束对未发布资源的接缝准备访问；随后它们可能被回收。
    pub fn reject_patch(&mut self, token: PatchToken) -> Result<(), StateError> {
        let pending = self.pending(token)?;
        self.prepared_version = self.next_generation()?;
        self.unlock(pending);
        Ok(())
    }

    fn unlock(&mut self, pending: Pending) {
        let root = self.slots[pending.token.handle.index]
            .node
            .as_mut()
            .expect("已锁定节点");
        root.pending = None;
        root.patch = None;
        root.patch_planned = false;
        root.patch_invalidated = false;
        let chunk = root.chunk;
        self.retired_reserved -= pending.kind.retired();
        self.pending_patches -= 1;
        if matches!(pending.kind, Kind::Remove) && self.outside_target_root(chunk) {
            self.wake_one(pending.token.handle);
        } else {
            self.wake(pending.token.handle);
        }
        for child in pending.children.into_iter().flatten() {
            self.slots[child.index]
                .node
                .as_mut()
                .expect("已锁定子节点")
                .pending = None;
            self.wake_one(child);
        }
    }

    /// 宿主准备好最终覆盖、接缝和可用GPU资源后，在同一帧边界原子发布完整变化。
    ///
    /// `last_use` 是旧可见资源最后一次可能被 GPU 使用的提交值。宿主须将
    /// [`Patch::change`] 对应的渲染集合与接缝一同应用；本方法只维护覆盖拓扑，
    /// 不查询GPU。新资源须已完成所需准备，或由宿主提交依赖保证首次使用时可用；
    /// 构建/上传失败、未知源和压力等待都应继续显示旧覆盖，不得提前publish占位。
    /// 准备时已经预留全部释放槽，因此有效代号不会因队列满而部分发布。
    /// 家族锁不保护相邻家族；宿主须按最终邻接准备接缝，邻接变化后重新准备。
    /// 锁定家族任一节点编辑失效，或目标返回待移除区域时，返回
    /// [`StateError::Transition`]，不修改覆盖、退役队列或释放锁；
    /// 宿主应丢弃尚未启用的新绘制集合，并调用 [`Self::reject_patch`]。
    pub fn publish(&mut self, token: PatchToken, last_use: u64) -> Result<(), StateError> {
        self.publish_with(token, last_use, |_, _| {})
    }

    /// 验证替换后，将旧资源的可复用所有权转移给候选，再发布。
    ///
    /// 仅 [`Change::Replace`] 调用 `transfer(current, next)`；其他变化与 [`Self::publish`]
    /// 相同。所有可返回的错误及发布代号预留均先于回调，失败不会调用回调或修改资源。
    /// 回调返回后无额外失败边界；旧资源剩余部分仍按 `last_use` 退役。
    ///
    /// 回调只能进行不会失败的所有权重组。宿主须先结束被转移部分的全部旧消费者，
    /// 包括 GPU；`last_use` 仍约束未转移部分，不能替代此完成证明。回调不得 panic；
    /// 若它 panic，资源可能已部分转移，调用者必须销毁此 State，不能继续发布或回滚。
    /// 该资源语义与外部完成条件由实际宿主维护，不由覆盖拓扑校验或本接口证明。
    pub fn publish_with(
        &mut self,
        token: PatchToken,
        last_use: u64,
        transfer: impl FnOnce(&mut R, &mut R),
    ) -> Result<(), StateError> {
        let pending = self.validated_pending(token)?;
        let version = self.next_generation()?;
        if matches!(pending.kind, Kind::Replace) {
            self.transfer_replacement(token, transfer);
        }
        self.publish_pending(pending, version, last_use);
        Ok(())
    }

    fn transfer_replacement(&mut self, token: PatchToken, transfer: impl FnOnce(&mut R, &mut R)) {
        let phase = &mut self.slots[token.handle.index]
            .node
            .as_mut()
            .expect("已验证替换节点")
            .phase;
        let ResourcePhase::Replacement { current, next } = phase else {
            unreachable!("已验证替换资源");
        };
        transfer(current, next);
    }

    /// 提交 GPU 变化前检查编辑与需求域是否仍允许本次发布，不改变状态。
    ///
    /// 检查后至 [`Self::publish`] 之间，宿主应在同一所有者内避免再提交编辑或新目标。
    pub fn validate_patch(&self, token: PatchToken) -> Result<(), StateError> {
        self.validated_pending(token).map(|_| ())
    }

    /// 校验单项待发布事务并借用其可见资源增量，不枚举或复制完整覆盖。
    ///
    /// 返回最多九项，先删除旧叶，再插入新叶；编辑替换只返回同身份的新资源。
    /// 宿主可用它维护仅含键/句柄的视图；资源所有权始终属于本状态。
    /// 借用结束后若发生编辑、目标或邻接变化，提交前仍须重新校验并准备最终 cut。
    /// 过期或失效事务与 [`Self::validate_patch`] 返回相同错误，失败不修改状态。
    pub fn patch_resources(
        &self,
        token: PatchToken,
    ) -> Result<crate::PatchResources<'_, R>, StateError> {
        let pending = self.validated_pending(token)?;
        let mut entries = [(token.handle, false); 9];
        let len = match pending.kind {
            Kind::Activate | Kind::Replace => {
                entries[0] = (token.handle, true);
                1
            }
            Kind::Remove => 1,
            Kind::Split => {
                for (entry, child) in entries[1..].iter_mut().zip(pending.children) {
                    *entry = (child.expect("已验证八子家族"), true);
                }
                9
            }
            Kind::Merge => {
                for (entry, child) in entries[..8].iter_mut().zip(pending.children) {
                    *entry = (child.expect("已验证八子家族"), false);
                }
                entries[8] = (token.handle, true);
                9
            }
        };
        Ok(crate::PatchResources {
            state: self,
            entries,
            next: 0,
            len,
        })
    }

    fn validated_pending(&self, token: PatchToken) -> Result<Pending, StateError> {
        let pending = self.pending(token)?;
        let node = self.node(token.handle).expect("已锁定节点");
        if node.patch_invalidated && !matches!(pending.kind, Kind::Remove) {
            return Err(StateError::Transition);
        }
        if matches!(pending.kind, Kind::Remove) {
            if self.target.is_some() && !self.outside_target_root(node.chunk) {
                return Err(StateError::Transition);
            }
        } else if node.patch_planned {
            let target = self.target.expect("规划已有目标");
            let wanted = match pending.kind {
                Kind::Split => self.config.should_split(node.chunk, target),
                Kind::Merge => !self.config.should_split(node.chunk, target),
                Kind::Replace => {
                    !self.config.should_split(node.chunk, target)
                        && node.parent.is_none_or(|p| {
                            self.node(p).is_some_and(|parent| {
                                self.config.should_split(parent.chunk, target)
                            })
                        })
                }
                _ => true,
            };
            if !wanted || self.outside_target_root(node.chunk) {
                return Err(StateError::Transition);
            }
        }
        Ok(pending)
    }

    fn publish_pending(&mut self, pending: Pending, version: u64, last_use: u64) {
        let token = pending.token;
        match pending.kind {
            Kind::Replace => {
                let node = self.slots[token.handle.index]
                    .node
                    .as_mut()
                    .expect("已锁定节点");
                let ResourcePhase::Replacement { current, next } =
                    std::mem::replace(&mut node.phase, ResourcePhase::Empty)
                else {
                    unreachable!("已验证替换资源")
                };
                node.phase = ResourcePhase::Visible(next);

                self.push_retired(current, last_use);
            }
            Kind::Activate => {
                self.make_visible(token.handle);
            }
            Kind::Remove => {
                self.retire_visible(token.handle, last_use);
                self.slots[token.handle.index]
                    .node
                    .as_mut()
                    .expect("已锁定节点")
                    .topology = Topology::Detached;
            }
            Kind::Split => {
                self.retire_visible(token.handle, last_use);
                self.slots[token.handle.index]
                    .node
                    .as_mut()
                    .expect("已锁定节点")
                    .topology = Topology::Branch;
                for child in pending.children.into_iter().flatten() {
                    self.make_visible(child);
                }
            }
            Kind::Merge => {
                for child in pending.children.into_iter().flatten() {
                    self.retire_visible(child, last_use);
                    self.slots[child.index]
                        .node
                        .as_mut()
                        .expect("已锁定子节点")
                        .topology = Topology::Detached;
                }
                self.make_visible(token.handle);
            }
        }
        {
            match pending.kind {
                Kind::Split => {
                    for h in pending.children.into_iter().flatten() {
                        self.wait_for_present(h);
                    }
                }
                Kind::Merge | Kind::Activate => self.wait_for_present(token.handle),
                _ => {}
            }
        }
        self.coverage_version = version;
        self.prepared_version = version;
        self.unlock(pending);
    }

    fn wait_for_present(&mut self, h: Handle) {
        let index = self.presented_leaves.len();
        let n = self.node_mut(h).expect("published leaf");
        if n.presentation_index.is_none() && (n.chunk.lod != 0 || n.parent.is_some()) {
            n.presentation_index = Some(index);
            self.presented_leaves.push(h);
        }
    }

    fn make_visible(&mut self, handle: Handle) {
        let node = self.slots[handle.index].node.as_mut().expect("已锁定节点");
        let ResourcePhase::Ready(resource) =
            std::mem::replace(&mut node.phase, ResourcePhase::Empty)
        else {
            unreachable!("发布前已验证资源状态")
        };
        node.phase = ResourcePhase::Visible(resource);
        node.topology = Topology::Leaf;
    }

    fn retire_visible(&mut self, handle: Handle, after: u64) {
        let node = self.slots[handle.index].node.as_mut().expect("已锁定节点");
        let ResourcePhase::Visible(resource) =
            std::mem::replace(&mut node.phase, ResourcePhase::Empty)
        else {
            unreachable!("发布前已验证资源状态")
        };
        node.invalidated = false;

        self.push_retired(resource, after);
    }
}

#[cfg(test)]
mod publication_tests {
    //! 整批覆盖发布的取消、输入失败和代号耗尽边界。
    use super::*;
    fn pending_roots() -> (State<u32>, [Patch; 2]) {
        let mut state = State::new(crate::Config::new(1, 4).unwrap());
        let patches = [0, 1].map(|x| {
            let handle = state.reserve_root(Chunk::new([x, 0, 0], 0)).unwrap();
            let build = state.request(handle).unwrap();
            state.complete(build.ticket, x as u32).unwrap();
            state.prepare_activate(handle).unwrap()
        });
        (state, patches)
    }
    #[test]
    fn canceled_publication_preserves_pending_cover_and_generation() {
        let (mut state, patches) = pending_roots();
        let generation = state.generation;
        {
            let _uncommitted = state.prepare_publication(&patches, 0).unwrap();
        }
        assert_eq!(state.generation, generation);
        assert_eq!(state.visible().count(), 0);
        state.prepare_publication(&patches, 0).unwrap().commit();
        assert_eq!(state.visible().count(), 2);
    }
    #[test]
    fn one_bad_candidate_keeps_the_whole_cover_unpublished() {
        let (mut state, patches) = pending_roots();
        state.invalidate(patches[1].token.handle).unwrap();
        let generation = state.generation;
        assert!(matches!(
            state.prepare_publication(&patches, 0),
            Err(StateError::Transition)
        ));
        assert_eq!(state.generation, generation);
        assert_eq!(state.visible().count(), 0);
        assert!(state.pending(patches[0].token).is_ok());
    }
    #[test]
    fn duplicate_tokens_are_rejected_before_publishing_anything() {
        let (mut state, patches) = pending_roots();
        let generation = state.generation;
        assert!(matches!(
            state.prepare_publication(&[patches[0], patches[0]], 0),
            Err(StateError::Transition)
        ));
        assert_eq!(state.generation, generation);
        assert_eq!(state.visible().count(), 0);
        state.prepare_publication(&patches, 0).unwrap().commit();
        assert_eq!(state.visible().count(), 2);
    }
    #[test]
    fn generation_exhaustion_is_checked_for_the_entire_batch() {
        let (mut state, patches) = pending_roots();
        state.generation = u64::MAX - 1;
        assert!(matches!(
            state.prepare_publication(&patches, 0),
            Err(StateError::GenerationExhausted)
        ));
        assert_eq!(state.generation, u64::MAX - 1);
        assert_eq!(state.visible().count(), 0);
        assert!(state.pending(patches[0].token).is_ok());
    }
    #[test]
    fn forged_child_token_cannot_publish_the_same_family_twice() {
        let mut state = State::new(crate::Config::new(2, 4).unwrap());
        let parent = state.reserve_root(Chunk::new([0; 3], 1)).unwrap();
        let build = state.request(parent).unwrap();
        state.complete(build.ticket, 1).unwrap();
        let active = state.prepare_activate(parent).unwrap();
        state.publish(active.token, 0).unwrap();
        state.presented();
        let children: [_; 8] = std::array::from_fn(|octant| {
            let child = state.reserve_child(parent, octant).unwrap();
            let build = state.request(child).unwrap();
            state.complete(build.ticket, 2).unwrap();
            child
        });
        let split = state.prepare_split(parent).unwrap();
        let forged = Patch {
            token: PatchToken {
                handle: children[0],
                generation: split.token.generation,
            },
            change: Change::Activate(Chunk::new([0; 3], 0)),
        };
        let generation = state.generation;
        assert!(state.prepare_publication(&[split, forged], 0).is_err());
        assert_eq!(state.generation, generation);
        assert_eq!(state.visible().count(), 1);
        state.prepare_publication(&[split], 0).unwrap().commit();
        assert_eq!(state.visible().count(), 8);
    }
}

#[cfg(test)]
mod transfer_tests {
    //! 替换提交的独占资源转移及旧消费者完成边界。
    use super::*;

    fn replacing() -> (State<Vec<u32>>, Handle, Patch) {
        let mut state = State::new(crate::Config::new(1, 4).unwrap());
        let handle = state.reserve_root(Chunk::new([0; 3], 0)).unwrap();
        let build = state.request(handle).unwrap();
        state.complete(build.ticket, vec![7, 8]).unwrap();
        let patch = state.prepare_activate(handle).unwrap();
        state.publish(patch.token, 0).unwrap();
        let build = state.request_refresh(handle).unwrap();
        state.complete(build.ticket, Vec::new()).unwrap();
        let patch = state.prepare_replace(handle).unwrap();
        (state, handle, patch)
    }

    #[test]
    fn transfer_moves_allocation_and_retires_remainder_at_last_use() {
        let (mut state, handle, patch) = replacing();
        let pointer = state.resource(handle).unwrap().as_ptr();
        state
            .publish_with(patch.token, 9, |old, next| {
                std::mem::swap(old, next);
            })
            .unwrap();
        assert_eq!(state.resource(handle).unwrap().as_ptr(), pointer);
        assert_eq!(state.resource(handle).unwrap(), &[7, 8]);
        assert!(state.take_retired(8).is_none());
        assert_eq!(state.take_retired(9), Some(Vec::new()));
    }

    #[test]
    fn invalidated_candidate_does_not_call_transfer_or_change_old_resource() {
        let (mut state, handle, patch) = replacing();
        state.invalidate(handle).unwrap();
        let mut called = false;
        assert_eq!(
            state.publish_with(patch.token, 0, |_, _| called = true),
            Err(StateError::Transition)
        );
        assert!(!called);
        assert_eq!(state.resource(handle).unwrap(), &[7, 8]);
        assert!(state.replacement(handle).unwrap().is_empty());
        state.reject_patch(patch.token).unwrap();
        assert!(state.is_visible(handle));
    }
}
