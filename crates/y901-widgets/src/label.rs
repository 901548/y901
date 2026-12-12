//! 官方组件：文本标签。
//!
//! 只做一件事：把一段文字画出来。它是"如何写一个 Widget"的最小样本。

use std::sync::Arc;

use y901_ui::{
    Color, Constraints, EventCtx, EventResult, FlexItem, LaidOutText, LiveRegion, MountCtx, Pos,
    Rect, RenderCtx, Role, Semantics, Size, TextLayoutCache, TextMetrics, TextStyle, UiEvent,
    Widget,
};

/// 静态文本；挂上 `Signal` 后由数据源驱动更新。
pub struct TextLabel {
    id: String,
    /// 预算好的 FNV-1a key（避免每次布局重算字符串哈希）。
    key: u64,
    text: String,
    /// 可选的响应式来源：挂载后由 Signal 驱动文本。
    signal: Option<y901_ui::Signal<String>>,
    color: Color,
    /// 是否加粗（UI 字重层级）。
    ///
    /// **为何只加粗不加字号**：`TextStyle` 目前没有 `size` 字段
    /// （字号来自全局 `FontConfig.size`），加字号需动框架度量链路与像素基准。
    /// 加粗只影响刷字字形选择，**不改度量口径**；但字形变粗会使
    /// `measure_text` 的宽度**变大**（见 `measure()`）。
    bold: bool,
    /// **字号**（逻辑像素）；`None` = 引擎默认字号。
    ///
    /// 与 `bold` 一样，它同时影响**度量**与**绘制** —— 两处必须同源
    /// （见 `to_text_style()`），否则宽度按默认算、绘制按实际字号画，布局错位。
    size: Option<f32>,
    item: FlexItem,
    rect: Rect,
    /// **是否按可用宽度折行**。
    ///
    /// 默认关闭：原有行为是「一行画到底，溢出由父容器裁」。开启后 `measure` 的高度
    /// 变为「行数 × 行高」，`render` 用与 `measure` 相同的公式逐行绘制。
    wrap: bool,
    /// 无障碍实时区域级别。`Off` = 普通静态文本（默认）。
    ///
    /// 状态行这类"内容会变、但不该抢焦点"的文本应设为 `Polite`：
    /// 文本变化后由平台发 live region 事件，读屏器才会主动播报。
    live: LiveRegion,
    layout_cache: TextLayoutCache,
}

impl TextLabel {
    /// 新建静态文本标签。
    ///
    /// 输入：`id`（树内唯一）、`text`（初始文本）。
    /// 返回：未挂载的组件；不带 Signal（文本不会自动更新）。
    /// 副作用：无。
    pub fn new(id: impl Into<String>, text: impl Into<String>) -> Self {
        let id = id.into();
        let key = y901_ui::layout::id_key(&id);
        Self {
            id,
            key,
            text: text.into(),
            signal: None,
            color: Color::WHITE,
            bold: false,
            size: None,
            item: FlexItem::default(),
            rect: Rect::ZERO,
            wrap: false,
            live: LiveRegion::Off,
            layout_cache: TextLayoutCache::new(),
        }
    }

    /// 绑定一个 `Signal<String>`：值变化 → 框架自动标脏重绘。
    pub fn bind(mut self, signal: y901_ui::Signal<String>) -> Self {
        self.text = signal.get();
        self.signal = Some(signal);
        self
    }

    /// 当前应显示的文本（优先取 Signal）。
    fn current_text(&self) -> String {
        match &self.signal {
            Some(sig) => sig.get(),
            None => self.text.clone(),
        }
    }

    /// 覆盖文字颜色。
    ///
    /// 返回：自身。副作用：无（下次绘制生效；颜色不进脏区计算，
    /// 因此单独改颜色需要调用方自行 `invalidate`）。
    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    /// 加粗文本（字重层级）。
    ///
    /// 返回：自身。副作用：无（下次绘制/布局生效）。
    /// **注意**：加粗后字形变宽，`measure()` 返回的宽度会变大，
    /// 若容器宽度刚好卡着，可能引入截断（由使用方评估）。
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    /// 设置字号（逻辑像素）。
    ///
    /// 返回：自身。副作用：无（下次布局/绘制生效）。
    /// 字号变大会使 `measure()` 返回的宽高都变大。
    pub fn size(mut self, px: f32) -> Self {
        self.size = Some(px);
        self
    }

    /// **按可用宽度折行**（默认关）。
    ///
    /// 开启后 `measure` 的高度 = 行数 × 行高，`render` 逐行绘制；
    /// 关闭时保持「一行画到底，溢出由父容器裁」的老行为。
    pub fn wrap(mut self, on: bool) -> Self {
        self.wrap = on;
        self
    }

    /// 标记为无障碍实时区域（默认 `Off`）。
    ///
    /// 只影响无障碍树；视觉不变。`Polite` 让读屏器在空闲时播报变化，
    /// `Assertive` 会打断当前朗读 —— 状态行通常用 `Polite`。
    pub fn live(mut self, live: LiveRegion) -> Self {
        self.live = live;
        self
    }

    /// 设置 flex 伸缩参数。
    ///
    /// 返回：自身。副作用：无（父容器测量时读取）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.item = item;
        self
    }

    /// **本控件的文本样式**。
    ///
    /// 为何提取成方法：`measure()` 与 `render()` **必须用同一份样式**。
    /// 两处各写一份的后果是——漏传 `bold` 就宽度少算，
    /// 漏传 `size` 就行高不足，都是"布局与绘制分家"。
    fn to_text_style(&self) -> TextStyle {
        let mut ts = TextStyle::fg(self.color);
        if self.bold {
            ts = ts.bold();
        }
        if let Some(px) = self.size {
            ts = ts.size(px);
        }
        ts
    }

    /// 取（或更新）当前宽度下的比例排版结果。
    ///
    /// 宽度按 `wrap` 语义规范化：非有限或非正数等价于"不自动折行"，
    /// 与 `y901_ui::wrap` 及 `ProportionalEngine` 保持一致。
    fn layout_for_width(&mut self, metrics: &dyn TextMetrics, width: f32) -> Arc<LaidOutText> {
        let text = self.current_text();
        let style = self.to_text_style();
        self.layout_cache
            .layout_shared(metrics, &text, &style, width)
    }

    /// 当前应显示的文本（**分配一个新 `String`**）。
    ///
    /// 返回：绑定了 Signal 时取 Signal 的当前值，否则取内部文本。
    /// 副作用：无（但每次调用都会克隆，不要在渲染循环里反复调）。
    pub fn text(&self) -> String {
        self.current_text()
    }

    /// 直接替换内部文本（**不影响已绑定的 Signal**）。
    ///
    /// 输入：任意文本。返回：无。
    /// 副作用：改内部字段，**不**标记布局失效、**不**触发重绘——
    /// 挂载后调用需要调用方自己 `tree.mark_layout_dirty(id)` + `invalidate(id)`。
    /// 若绑定了 Signal，`text()` 仍会返回 Signal 的值（内部字段被忽略）。
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.layout_cache.clear();
    }
}

impl Widget for TextLabel {
    fn id(&self) -> &str {
        &self.id
    }

    fn role(&self) -> Role {
        Role::TEXT
    }

    /// 本标签自己字号的墨迹溢出（脏区外扩用）。
    ///
    /// 必须按**自身** `style` 算：`.size(48)` 的溢出是 13.9px，而框架树级默认
    /// （16px）只有 4.63px —— 用默认值标脏时大字号文本的局部重绘会留残影。
    fn ink_overflow(&self, metrics: &dyn TextMetrics) -> Option<f32> {
        Some(y901_ui::ink_margin_for(metrics, &self.to_text_style()))
    }

    fn flex(&self) -> FlexItem {
        self.item
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        c: Constraints,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        // 高度仍用行高：`line_height` 是 1em 行框，而 hhea 的 ascent+descent
        // 在本机 CJK 字体上是 1.33em（实测 16px 行：行高 16 而 ink_bounds 深度 21.28）。
        // 直接拿墨迹深度定高会让所有标签高 33%，属于"修一个脏区、赔掉整站密度"。
        //
        // 墨迹外溢的正确落点是脏区扩张（`TextMetrics::ink_bounds` 已提供该数据，
        // 见 STATUS.md 的 P1-5 记录）；`UiTree` 的全部局部标脏路径已按墨迹外扩。
        //
        // 折行开启时使用可用宽度；关闭时宽度传 0（只保留显式 `\n`，不自动折）。
        // 两条路径都消费比例引擎的行盒，保证 measure 与 render 同源。
        let width = if self.wrap { c.max.w } else { 0.0 };
        let layout = self.layout_for_width(metrics, width);
        c.constrain(layout.size)
    }

    fn is_width_dependent_height(&self) -> bool {
        self.wrap
    }

    fn height_for_width(
        &mut self,
        metrics: &dyn TextMetrics,
        width: f32,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) -> Option<f32> {
        if !self.wrap || !width.is_finite() {
            return None;
        }
        Some(self.layout_for_width(metrics, width).size.h)
    }

    fn min_content_size(
        &mut self,
        metrics: &dyn TextMetrics,
        cache: &mut y901_ui::layout::LayoutCache,
    ) -> Size {
        if !self.wrap {
            return self.max_content_size(metrics, cache);
        }
        let text = self.current_text();
        let style = self.to_text_style();
        let width = y901_ui::min_content_width(metrics, &text, &style);
        let layout = self.layout_for_width(metrics, width);
        Size::new(width, layout.size.h)
    }

    /// 向下转型：Host 运行时调 `set_text` 的唯一路径（UiTree 不暴露具体类型）。
    fn cache_key(&self) -> Option<u64> {
        Some(self.key)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
    fn arrange(
        &mut self,
        rect: Rect,
        metrics: &dyn TextMetrics,
        _cache: &mut y901_ui::layout::LayoutCache,
    ) {
        if self.wrap && rect.w > 0.0 {
            let _ = self.layout_for_width(metrics, rect.w);
        }
        self.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, event: &UiEvent) -> EventResult {
        // 对外暴露动作，谁调都行，组件不关心调用者
        if let UiEvent::Action { name, args } = event {
            if name == "set_text" {
                if let Some(text) = args.get("text").and_then(|v| v.as_str()) {
                    self.text = text.to_string();
                    self.layout_cache.clear();
                    return EventResult::Relayout;
                }
            }
            if name == "set_color" {
                let Some(raw) = args.get("color").and_then(|v| v.as_str()) else {
                    // 参数缺失：不处理（网关会因 !handled 返回 400）
                    return EventResult::Ignored;
                };
                let Ok(color) = parse_color(raw) else {
                    // 格式非法：同样交给网关报 400（不静默改成默认色）
                    return EventResult::Ignored;
                };
                self.color = color;
                return EventResult::Redraw;
            }
        }
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return;
        }
        let style = self.to_text_style();
        let text = self.current_text();
        let width = if self.wrap { self.rect.w } else { 0.0 };
        let layout = self.layout_for_width(ctx, width);
        // **垂直居中**：按整个行盒块的高度居中；容器比行盒矮时保持贴顶（不上溢）。
        let top = self.rect.y + ((self.rect.h - layout.size.h) * 0.5).max(0.0);
        for line in &layout.lines {
            if line.start >= line.end {
                continue;
            }
            let visible_end = trim_trailing_whitespace(&text, line.start, line.end);
            if visible_end <= line.start {
                continue;
            }
            let line_text = text.get(line.start..visible_end).unwrap_or("");
            if line_text.is_empty() {
                continue;
            }
            let pos = Pos::new(self.rect.x, top + line.top);
            if visible_end == line.end {
                ctx.draw_text_line(pos, line_text, &style, &line.runs, line.direction);
            } else {
                let runs = y901_ui::clip_line_runs(&line.runs, visible_end - line.start);
                ctx.draw_text_line(pos, line_text, &style, &runs, line.direction);
            }
        }
    }

    fn semantics(&self) -> Semantics {
        Semantics::default()
            .exposed(true)
            .label(self.current_text())
            .value(self.current_text())
            .live(self.live)
            // 历史 bug：这里原本是 `.action("set_text")`（InputKind::None），
            // 但 event 里读的是 `args.text` —— 声明与实现不符，
            // 网关会以 "expects None argument" 拒绝任何带参数的 set_text。
            .action_spec("set_text", y901_ui::InputKind::Text)
            // 颜色是"视觉属性"，但外部工具改它属于**有副作用的状态变更**，
            // 因此声明为动作（走 invoke + if_rev），格式见 `parse_color`。
            .action_spec_named("set_color", y901_ui::InputKind::Text, "color")
    }

    fn on_mount(&mut self, ctx: &mut MountCtx) {
        // bind() 之后无需手动订阅：挂载时自动接上失效队列
        if let Some(sig) = &self.signal {
            sig.subscribe(ctx.id.clone(), ctx.invalidation.clone());
        }
    }

    fn on_unmount(&mut self) {
        if let Some(sig) = &self.signal {
            sig.unsubscribe(&self.id);
        }
    }
}

fn trim_trailing_whitespace(text: &str, start: usize, end: usize) -> usize {
    let mut end = end.min(text.len()).max(start);
    while end > start {
        let Some((offset, ch)) = text[start..end].char_indices().next_back() else {
            break;
        };
        if !ch.is_whitespace() {
            break;
        }
        end = start + offset;
    }
    end
}

impl TextLabel {
    /// 用 Signal 的当前值刷新快照文本。
    pub fn refresh(&mut self) {
        if let Some(sig) = &self.signal {
            self.text = sig.get();
        }
    }
}

/// 解析颜色字符串：**只支持 `#rrggbb` 与 `#rrggbbaa`**。
///
/// 输入：`"#ff0000"`（RGB）或 `"#ff000080"`（RGBA，最后两位是 alpha）。
/// 返回：`Color`（分量 0..=1）。
/// 失败：长度不是 7/9、缺 `#`、含非 hex 字符 → `Err(说明支持格式的字符串)`。
///
/// 设计取舍：不支持命名颜色（`"red"`）与 `rgba(...)` 函数式写法——
/// 多一种格式就多一条解析分支与一类边界，而外部工具生成 hex 很容易。
#[doc(hidden)]
pub fn parse_color(raw: &str) -> Result<Color, String> {
    let err = || "颜色格式必须是 #rrggbb 或 #rrggbbaa（例如 #ff0000 / #ff000080）".to_string();
    let hex = raw.strip_prefix('#').ok_or_else(err)?;
    let byte = |i: usize| -> Result<u8, String> {
        u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| err())
    };
    match hex.len() {
        6 => Ok(Color::rgba(
            byte(0)? as f32 / 255.0,
            byte(2)? as f32 / 255.0,
            byte(4)? as f32 / 255.0,
            1.0,
        )),
        8 => Ok(Color::rgba(
            byte(0)? as f32 / 255.0,
            byte(2)? as f32 / 255.0,
            byte(4)? as f32 / 255.0,
            byte(6)? as f32 / 255.0,
        )),
        _ => Err(err()),
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::*;
    use y901_ui::layout::LayoutCache;

    struct Mono;
    impl TextMetrics for Mono {
        fn measure_text(&self, t: &str, _s: &TextStyle) -> Size {
            Size::new(t.chars().count() as f32 * 10.0, 16.0)
        }
        fn line_height(&self, _s: &TextStyle) -> f32 {
            16.0
        }
        fn scale(&self) -> f32 {
            1.0
        }
    }

    fn measure(label: &mut TextLabel, max_w: f32) -> Size {
        let mut cache = LayoutCache::new();
        label.measure(
            &Mono,
            Constraints::loose(Size::new(max_w, 400.0)),
            &mut cache,
        )
    }

    #[derive(Default)]
    struct LineRecorder {
        lines: Vec<String>,
    }

    impl TextMetrics for LineRecorder {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(text.chars().count() as f32 * 10.0, 16.0)
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            16.0
        }

        fn scale(&self) -> f32 {
            1.0
        }
    }

    impl RenderCtx for LineRecorder {
        fn size(&self) -> Size {
            Size::new(400.0, 200.0)
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

        fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

        fn draw_text(&mut self, _pos: Pos, text: &str, _style: &TextStyle) -> f32 {
            self.lines.push(text.to_string());
            text.chars().count() as f32 * 10.0
        }

        fn push_clip(&mut self, _rect: Rect) {}

        fn pop_clip(&mut self) {}
    }

    #[test]
    fn wrapping_is_off_by_default() {
        let mut l = TextLabel::new("a", "aaaaa bbbbb ccccc");
        let s = measure(&mut l, 60.0);
        assert_eq!(s.h, 16.0, "默认不折行：高度仍是单行");
    }

    #[test]
    fn wrap_grows_height_by_line_count() {
        // 每词 5 字符 = 50px；宽度 60 → 3 行。
        let mut l = TextLabel::new("a", "aaaaa bbbbb ccccc").wrap(true);
        let s = measure(&mut l, 60.0);
        assert_eq!(s.h, 48.0, "3 行 × 16px");
        assert!(s.w <= 60.0, "宽度不应超过可用宽度，实得 {}", s.w);
    }

    #[test]
    fn short_text_is_unaffected_by_wrap_flag() {
        let mut l = TextLabel::new("a", "hi").wrap(true);
        let s = measure(&mut l, 200.0);
        assert_eq!((s.w, s.h), (20.0, 16.0), "放得下就不折");
    }

    #[test]
    fn width_dependent_height_contract_is_enabled_by_wrap() {
        let plain = TextLabel::new("a", "aaaaa bbbbb").wrap(false);
        assert!(!plain.is_width_dependent_height());

        let mut wrapped = TextLabel::new("a", "aaaaa bbbbb ccccc").wrap(true);
        assert!(wrapped.is_width_dependent_height());
        let mut cache = LayoutCache::new();
        let measured = wrapped.measure(
            &Mono,
            Constraints::loose(Size::new(60.0, 400.0)),
            &mut cache,
        );
        assert_eq!(
            wrapped.height_for_width(&Mono, 60.0, &mut cache),
            Some(measured.h),
            "height_for_width 必须与同宽度的首次测量一致"
        );
    }

    #[test]
    fn min_and_max_content_use_real_break_opportunities() {
        let mut label = TextLabel::new("a", "aa superlongword").wrap(true);
        let mut cache = LayoutCache::new();
        let min = label.min_content_size(&Mono, &mut cache);
        let max = label.max_content_size(&Mono, &mut cache);

        assert_eq!(min.w, 130.0, "min-content 应取最长不可断词宽度");
        assert_eq!(min.h, 32.0, "按 min-content 排入时应折成两行");
        assert_eq!(max.w, 160.0, "max-content 是整段单行自然宽度");
        assert_eq!(max.h, 16.0);
        assert!(min.w < max.w);
    }

    #[test]
    fn infinite_width_never_wraps_even_when_enabled() {
        let mut l = TextLabel::new("a", "aaaaa bbbbb ccccc").wrap(true);
        let mut cache = LayoutCache::new();
        let s = l.measure(
            &Mono,
            Constraints::loose(Size::new(f32::INFINITY, 400.0)),
            &mut cache,
        );
        assert_eq!(s.h, 16.0, "无限宽 = 不折（滚动内容常用）");
    }

    #[test]
    fn explicit_newlines_count_as_lines_when_wrapping() {
        let mut l = TextLabel::new("a", "ab\ncd\nef").wrap(true);
        let s = measure(&mut l, 200.0);
        assert_eq!(s.h, 48.0, "3 个显式行");
    }

    #[test]
    fn label_wrap_uses_shared_cjk_kinsoku_rules() {
        let mut label = TextLabel::new("a", "中文，中文").wrap(true);
        let size = measure(&mut label, 20.0);
        let mut cache = LayoutCache::new();
        label.arrange(Rect::new(0.0, 0.0, 20.0, size.h), &Mono, &mut cache);

        let mut recorder = LineRecorder::default();
        label.render(&mut recorder);
        assert!(
            recorder
                .lines
                .iter()
                .all(|line| !y901_ui::wrap::line_starts_forbidden(line)),
            "Label 行首不得是收尾标点：{:?}",
            recorder.lines
        );
        assert_eq!(recorder.lines.concat(), "中文，中文");
        assert_eq!(
            recorder.lines.len() as f32 * 16.0,
            size.h,
            "Label 的测量行数与绘制行数必须同源"
        );
    }

    #[test]
    fn live_region_is_off_by_default_and_can_be_enabled() {
        let plain = TextLabel::new("plain", "状态");
        assert_eq!(
            plain.semantics().live,
            LiveRegion::Off,
            "普通文本不应主动播报"
        );

        let status = TextLabel::new("status", "已保存").live(LiveRegion::Polite);
        assert_eq!(
            status.semantics().live,
            LiveRegion::Polite,
            "状态行应能显式标记为 polite live region"
        );
    }
}
