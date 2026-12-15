//! 描述可重复执行，事件处理与发布留在入口之外。
use crate::*;
use render2d::{
    DrawList,
    text::{TextLayout, TextSystem, TextSystemId},
};

type Describe<I> = fn(&I, &mut UiBuilder<'_, '_>, &mut TextSystem) -> Result<(), BuildError>;
struct Published<I> {
    input: I,
    info: BuildInfo,
    font: TextSystemId,
    visual: VisualId,
}

/// 独占一个视图。输入相等必须涵盖模型、样式、时间与资源版本等全部描述依赖。
/// 描述函数只能写构建器和文字临时数据，不得推进业务、读取全局状态或依赖执行次数。
pub struct View<I> {
    ui: Ui,
    storage: UiStorage,
    describe: Describe<I>,
    enabled: bool,
    published: Option<Published<I>>,
}

impl<I: Eq> View<I> {
    /// 固定无捕获描述函数，默认每帧执行。
    pub fn new(view: ViewId, limits: Limits, describe: Describe<I>) -> Result<Self, BuildError> {
        Ok(Self {
            ui: Ui::new(view, limits)?,
            storage: UiStorage::new(limits)?,
            describe,
            enabled: false,
            published: None,
        })
    }
    /// 启用相同输入的描述复用。关闭即释放输入快照。
    pub fn set_cache_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.invalidate();
        }
    }
    /// 强制下次重建，不改变路由依据。
    pub fn invalidate(&mut self) {
        self.published = None;
    }
    /// 当前交互状态和已发布布局。
    pub fn ui(&self) -> &Ui {
        &self.ui
    }
    /// 进入事件或状态修改阶段，保守使描述失效。
    pub fn ui_mut(&mut self) -> &mut Ui {
        self.invalidate();
        &mut self.ui
    }
    /// 生成候选或借用已发布场景。丢弃新候选后下次重新计算。
    pub fn describe(
        &mut self,
        input: I,
        info: BuildInfo,
        text: &mut TextSystem,
    ) -> Result<ViewFrame<'_, I>, BuildError> {
        let font = text.id();
        if let Some(old) = &self.published
            && old.input == input
            && old.info == info
            && old.font == font
            && self
                .ui
                .text_layouts()
                .all(|layout| text.resolve(layout).is_some())
        {
            return Ok(ViewFrame(State::Reuse(
                &self.ui,
                &self.storage.draw,
                old.visual,
                info.space,
            )));
        }
        self.invalidate();
        let mut builder = self.ui.begin(&mut self.storage, info)?;
        (self.describe)(&input, &mut builder, text)?;
        let candidate = builder.finish_with_text(text)?;
        let next = self.enabled.then(|| Published {
            input,
            info,
            font,
            visual: candidate.visual_id(),
        });
        Ok(ViewFrame(State::New(candidate, &mut self.published, next)))
    }
}

enum State<'a, I> {
    Reuse(&'a Ui, &'a DrawList, VisualId, SpaceEpoch),
    New(
        Candidate<'a, 'a>,
        &'a mut Option<Published<I>>,
        Option<Published<I>>,
    ),
}
/// 与一次排定操作对应的只读场景。复用时保持原快照身份。
pub struct ViewFrame<'a, I>(State<'a, I>);
impl<I> ViewFrame<'_, I> {
    /// 是否跳过了本次描述和布局。
    pub fn reused(&self) -> bool {
        matches!(self.0, State::Reuse(..))
    }
    /// 用于二维编译的有序场景。
    pub fn draw(&self) -> &DrawList {
        match &self.0 {
            State::Reuse(_, d, ..) => d,
            State::New(c, ..) => c.draw(),
        }
    }
    /// 本帧语义预览。关闭发现时返回空。
    pub fn semantics(&self) -> Option<SemanticSnapshot<'_>> {
        match &self.0 {
            State::Reuse(ui, ..) => ui.semantics(),
            State::New(c, ..) => c.semantics(),
        }
    }
    /// 排定视觉所需身份。
    pub fn visual_id(&self) -> VisualId {
        match &self.0 {
            State::Reuse(_, _, id, _) => *id,
            State::New(c, ..) => c.visual_id(),
        }
    }
    /// 跨文字代次需要保留的布局。
    pub fn text_layouts(&self) -> impl Iterator<Item = &TextLayout> {
        let (ui, candidate) = match &self.0 {
            State::Reuse(ui, ..) => (Some(*ui), None),
            State::New(c, ..) => (None, Some(c)),
        };
        ui.into_iter()
            .flat_map(Ui::text_layouts)
            .chain(candidate.into_iter().flat_map(|c| c.text_layouts()))
    }
    /// 仅在视觉排定后发布。复用不重复协调交互或发送取消通知。
    pub fn publish(
        self,
        scheduled: ScheduledVisual,
        cancels: &mut CancelBuffer,
    ) -> Result<(), PublishError> {
        match self.0 {
            State::Reuse(ui, _, visual, space) => {
                if scheduled.visual != visual
                    || scheduled.view != ui.view
                    || scheduled.space != space
                {
                    return Err(PublishError::WrongVisual);
                }
            }
            State::New(c, slot, next) => {
                let before = cancels.len();
                let same_space = !c.ui.initialized || c.ui.snapshot.space == scheduled.space;
                c.publish(scheduled, cancels)?;
                if same_space && cancels.len() == before {
                    *slot = next;
                }
            }
        }
        Ok(())
    }
}
