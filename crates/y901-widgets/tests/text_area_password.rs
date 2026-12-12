//! `TextArea` 的密码模式：像素、语义、IME 与命中排版必须使用同一套掩码。

use y901_ui::{
    Color, Constraints, EventCtx, Pos, Rect, RenderCtx, Size, TextMetrics, TextStyle, UiEvent,
    Widget,
};
use y901_widgets::TextArea;

struct Mono;

impl TextMetrics for Mono {
    fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
        let mut width = 0.0;
        for ch in text.chars() {
            // 与 TextArea 单测同口径：CJK 16px，其余 8px。`*` 因而比汉字窄。
            width += if (ch as u32) >= 0x2E80 { 16.0 } else { 8.0 };
        }
        Size::new(width, 16.0)
    }

    fn line_height(&self, _style: &TextStyle) -> f32 {
        16.0
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

#[derive(Default)]
struct Recorder {
    texts: Vec<String>,
}

impl TextMetrics for Recorder {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        Mono.measure_text(text, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        Mono.line_height(style)
    }

    fn scale(&self) -> f32 {
        1.0
    }
}

impl RenderCtx for Recorder {
    fn size(&self) -> Size {
        Size::new(400.0, 200.0)
    }

    fn fill_rect(&mut self, _rect: Rect, _color: Color) {}

    fn stroke_rect(&mut self, _rect: Rect, _color: Color, _width: f32) {}

    fn draw_text(&mut self, _origin: Pos, text: &str, style: &TextStyle) -> f32 {
        self.texts.push(text.to_string());
        self.measure_text(text, style).w
    }

    fn push_clip(&mut self, _rect: Rect) {}

    fn pop_clip(&mut self) {}
}

fn arrange(area: &mut TextArea, width: f32, height: f32) {
    let mut cache = y901_ui::layout::LayoutCache::new();
    Widget::measure(
        area,
        &Mono,
        Constraints::loose(Size::new(width, height)),
        &mut cache,
    );
    Widget::arrange(area, Rect::new(0.0, 0.0, width, height), &Mono, &mut cache);
}

fn focus(area: &mut TextArea) {
    let mut ctx = EventCtx::new(None, Size::new(240.0, 120.0));
    let _ = Widget::event(area, &mut ctx, &UiEvent::Focus(true));
}

fn render_texts(area: &mut TextArea) -> Vec<String> {
    let mut recorder = Recorder::default();
    Widget::render(area, &mut recorder);
    recorder.texts
}

#[test]
fn password_masks_every_rendered_character_but_keeps_newlines_structural() {
    let mut area = TextArea::new("secret")
        .password(true)
        .with_text("hunter2 中\n第二行");
    arrange(&mut area, 240.0, 120.0);

    let texts = render_texts(&mut area);
    let joined = texts.join("");
    assert!(
        !joined.contains("hunter2")
            && !joined.contains('中')
            && !joined.contains('第')
            && !joined.contains('二')
            && !joined.contains('行'),
        "密码正文不得画出任何原文：{texts:?}"
    );
    assert!(
        joined.chars().all(|ch| ch == '*'),
        "密码正文每个可见字符都必须是 `*`：{texts:?}"
    );
    let expected = area.text().chars().filter(|ch| *ch != '\n').count();
    assert_eq!(
        joined.chars().count(),
        expected,
        "掩码个数必须等于可见字符数（不含换行）：{texts:?}"
    );
}

#[test]
fn password_masks_ime_preedit() {
    let mut area = TextArea::new("secret").password(true);
    arrange(&mut area, 240.0, 120.0);
    focus(&mut area);
    let mut ctx = EventCtx::new(None, Size::new(240.0, 120.0));
    let _ = Widget::event(&mut area, &mut ctx, &UiEvent::Compose("中文".to_string()));

    let texts = render_texts(&mut area);
    let joined = texts.concat();
    assert!(
        texts.iter().all(|text| text.chars().all(|ch| ch == '*')),
        "IME 预编辑的每个字形都必须被掩码，不得暴露拼音/汉字：{texts:?}"
    );
    assert_eq!(
        joined.chars().filter(|ch| *ch == '*').count(),
        2,
        "两个预编辑码点应画两个 `*`：{texts:?}"
    );
}

#[test]
fn password_masks_value_and_state_but_text_getter_keeps_original() {
    let area = TextArea::new("secret")
        .label("敏感备注")
        .password(true)
        .with_text("hunter2\n中文");
    let sem = Widget::semantics(&area);

    assert_eq!(sem.label, "敏感备注", "显式名字不能被密码模式覆盖");
    assert!(sem.sensitive, "密码模式必须设置 sensitive");
    assert!(
        sem.value.chars().all(|ch| ch == '*' || ch == '\n'),
        "value 只允许掩码与结构换行：{:?}",
        sem.value
    );
    assert_eq!(
        sem.value, "*******\n**",
        "7 个 ASCII + 换行 + 2 个汉字应得到对应掩码"
    );
    assert_eq!(
        sem.state.get("text").and_then(|value| value.as_str()),
        Some("*******\n**"),
        "state.text 必须与 value 同步打码"
    );
    assert!(!format!("{sem:?}").contains("hunter2"));
    assert_eq!(area.text(), "hunter2\n中文", "Host 仍必须能读到原文");
}

#[test]
fn password_without_label_keeps_name_empty() {
    let area = TextArea::new("secret").password(true).with_text("hunter2");
    let sem = Widget::semantics(&area);
    assert_eq!(sem.label, "", "未显式命名时不能伪造 password label");
    assert!(!format!("{sem:?}").contains("hunter2"));
}

#[test]
fn password_relayout_and_hit_testing_use_mask_width_not_plaintext_width() {
    let cjk = "中".repeat(20);

    let mut plain = TextArea::new("plain").with_text(cjk.clone());
    arrange(&mut plain, 104.0, 200.0);
    assert_eq!(
        plain.visual_line_count(),
        4,
        "明文 20 个 16px 汉字在 88px 内应排成 4 行"
    );

    let mut masked = TextArea::new("masked").password(true).with_text(cjk);
    arrange(&mut masked, 104.0, 200.0);
    assert_eq!(
        masked.visual_line_count(),
        2,
        "密码模式按 8px 的 `*` 排版，20 个字符应只占 2 行"
    );

    // 两字、各 8px 的掩码行：在第二颗星中间点击应落到末尾。
    // 若仍按汉字 16px 命中，则同一坐标只会落在第一个字之前。
    let mut clickable = TextArea::new("click").password(true).with_text("中文");
    arrange(&mut clickable, 240.0, 100.0);
    let mut ctx = EventCtx::new(None, Size::new(240.0, 100.0));
    let _ = Widget::event(
        &mut clickable,
        &mut ctx,
        &UiEvent::MouseDown {
            pos: Pos::new(20.0, 12.0),
            button: y901_ui::MouseButton::Left,
            modifiers: Default::default(),
        },
    );
    assert_eq!(
        clickable.cursor(),
        clickable.text().len(),
        "点击坐标必须按掩码宽度映射，而不是按汉字宽度"
    );
}

#[test]
fn set_password_switches_masking_at_runtime() {
    let mut area = TextArea::new("secret").with_text("hunter2");
    let before = Widget::semantics(&area);
    assert_eq!(before.value, "hunter2");
    assert!(!before.sensitive);

    area.set_password(true);
    let masked = Widget::semantics(&area);
    assert_eq!(masked.value, "*******");
    assert!(masked.sensitive);

    area.set_password(false);
    let restored = Widget::semantics(&area);
    assert_eq!(restored.value, "hunter2");
    assert!(!restored.sensitive);
}
