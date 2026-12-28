//! # y901-ui
//!
//! Y901 的框架层：**不认识 D3D11，不认识 PTY，不认识 Win32，也不认识任何业务**。
//!
//! 三层结构：
//!
//! ```text
//! y901-ui      框架：Widget trait / UiTree / Flex 布局 / 事件路由 / RPC
//! y901-widgets 组件：只实现 Widget，互不认识
//! y901-app     应用：Win32 窗口 + D3D11 后端（实现 RenderCtx）+ 启动
//! ```
//!
//! 平台能力通过两个 trait 注入：
//! - [`widget::TextMetrics`]：布局期要的字体度量
//! - [`widget::RenderCtx`]：渲染期的画布
//!
//! 框架对二者的实现一无所知，所以同一棵树既能画到 D3D11，
//! 也能画到测试用的记录器里。
//!
//! ## 最小例子
//!
//! ```no_run
//! use y901_ui::{Axis, Flex, UiTree};
//!
//! let root = Flex::column("root")
//!     .push(Box::new(Flex::row("toolbar").flex_item(y901_ui::FlexItem::fixed(0.0, 32.0))))
//!     .push(Box::new(Flex::row("content").flex_item(y901_ui::FlexItem::fill())));
//!
//! let mut tree = UiTree::new(Box::new(root));
//! // tree.layout(viewport, &metrics);
//! // tree.render(&mut backend);
//! ```

#![deny(missing_docs)]
pub mod animation;
/// 平台无关的同步文本剪贴板端口。
pub mod clipboard;
/// 字形集群边界与光标吸附（复杂文本编辑的正确性基础）。
pub mod cluster;
pub mod color;
pub mod command;
pub mod event;
pub mod fasthash;
pub mod geometry;
pub mod grid;
pub mod image;
pub mod invalidate;
pub mod json;
pub mod layout;
/// 比例字形排版：UAX #14 断行、bidi 段落、UAX #29 字素簇与 LRU 布局缓存。
pub mod proportional;
pub mod query;
/// 应用级快捷键绑定与匹配。
pub mod shortcut;
pub mod signal;
pub mod state;
pub mod text;
/// 段落级 Bidi 解析、行级视觉 run 与稳定的 run 合成 shaping。
pub mod text_bidi;
/// 可复用的文本编辑会话、选区和结果契约。
pub mod text_edit;
/// 控件面向的文本布局契约、行盒与单元格兼容策略。
pub mod text_layout;
/// IME 周围文本、选区修订号与平台能力只读契约。
pub mod text_store;
pub mod theme;
/// 一次性 UI 任务、相对定时器与取消令牌。
pub mod timer;
pub mod tree;
/// Typography 基础类型：字体选择轴、度量与字体 generation 契约。
pub mod typography;
pub mod widget;
/// 折行（按可用宽度把一段文字切成多行）。
pub mod wrap;

pub use clipboard::{Clipboard, MemoryClipboard, NullClipboard};
pub use cluster::{cluster_boundaries, is_combining_mark, next_boundary, prev_boundary, snap};
pub use color::{Color, TextStyle};
pub use command::Command;
pub use event::{
    DispatchOutcome, DragPayload, DropTarget, DroppedFile, EventPhase, EventResult, FocusSource,
    Key, Modifiers, MouseButton, PointerCapture, PointerId, PointerKind, ScrollDelta, ScrollSource,
    UiEvent,
};
pub use geometry::{place_popup, Affine2D, Edges, Pos, Rect, Size};
pub use invalidate::{InvalidationHandle, PendingInvalidation};
pub use json::Json;
pub use layout::{flex_arrange, flex_measure, layout_tree, Flex, Stack};
pub use proportional::{
    bidi_paragraph_direction, line_break_opportunities, min_content_width,
    min_content_width_directional, min_content_width_typography, ProportionalEngine,
    WrapProbeStrategy,
};
pub use query::{run as query_nodes, Query};
pub use shortcut::{Shortcut, ShortcutConflict};
pub use signal::{batch, Invalidation, Signal, Subscription};
pub use text::{
    Composition, CompositionAttribute, CompositionAttributeRange, CompositionClauseRange,
    TextBuffer,
};
pub use text_bidi::{
    clip_line_runs, direction_for_level, shape_line_runs, shape_line_runs_with_caret_stops,
    shape_line_runs_with_visual_stops, BidiParagraph,
};
pub use text_edit::{DocumentSelection, EditOutcome, TextEdit};
pub use text_layout::{
    rectangular_selection_ranges, rectangular_selection_rects, selection_change_dirty_rects,
    CaretRect, CellGridEngine, LaidOutText, LineBox, LineBoxGeometry, LineHeight,
    RectangularSelection, TextAlign, TextLayoutCache, TextLayoutEngine, TextLayoutOptions,
    TextMeasurement,
};
pub use text_store::{
    TextStoreCapabilities, TextStoreDeleteRequest, TextStoreReplaceRequest, TextStoreRevision,
    TextStoreSnapshot,
};
pub use theme::{State, Style, Theme};
pub use timer::{CancelToken, Timer, UiTask};
pub use tree::{
    hash_semantics, Announcement, AnnouncementPriority, DebugInspectNode, DirtyRegion, FocusError,
    NativePopupLayer, NativePopupStack, NativePopupSurface, NodeInfo, PopupFocusOwner,
    PopupHosting, PopupImeAnchor, PopupPointerOwner, UiTree, ANNOUNCEMENT_ASSERTIVE_ID,
    ANNOUNCEMENT_POLITE_ID, DEBUG_INSPECT_MAX_NODES,
};
pub use typography::{
    FontFallback, FontFamily, FontGeneration, FontLanguage, FontLanguageParseError, FontMetrics,
    FontPolicy, FontStretch, FontStyle, FontWeight, TypographyStyle,
};
pub use widget::MountCtx;
pub use widget::VisualCaretStop;
pub use widget::{
    ink_margin_for, AbsolutePlacement, ActionSpec, Align, Axis, Axis2, BlendMode, Constraints,
    Cursor, Dimension, EventCtx, FlexItem, InputKind, Justify, LayerMask, LayerSpec,
    LayoutDirection, LiveRegion, MaskMode, PopupKind, RenderCtx, Role, Semantics, ShapedLineLayout,
    ShapedLineMetrics, TextAssociationCompleteness, TextCaret, TextClusterOwnership, TextDirection,
    TextFragmentOwnership, TextGlyph, TextGlyphAssociation, TextGlyphOwnership, TextGraphemeSpan,
    TextLayoutCompleteness, TextLayoutReport, TextLayoutReportLookup, TextMetrics,
    TextMissingGlyphDiagnostic, TextMissingGlyphReason, TextOwnershipAvailability,
    TextOwnershipCompleteness, TextRun, TextSelectionSemantics, TextSourceCompleteness, Visibility,
    Widget, AA_SAMPLES, DEFAULT_DOUBLE_CLICK_WINDOW, GRADIENT_STEPS,
};
pub use wrap::{
    is_paragraph_separator, logical_line_count, paragraph_ranges, wrap, wrap_with_options,
    WrapMode, WrapOptions, WrappedLine,
};
