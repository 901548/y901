//! 图表控件：折线图与柱形图。
//!
//! 两个控件共享同一套数据域、刻度、网格与裁剪约定：
//! - `NaN` / `Infinity` 不参与数据域计算，也不会生成几何或绘制调用；
//! - 空数据、单点与全部相等的数据都会得到有限且非退化的坐标域；
//! - 柱形图的坐标域始终包含零基线；
//! - 折线图的显式 `min` / `max` 提示值与全部有限数据共同参与坐标域计算；
//! - 所有图元都裁剪到控件矩形与绘图区内部，线段使用有步数上限的 DDA 采样。
//!
//! 控件只负责可视化：不读文件、不发起网络请求，也不把图表像素当作唯一信息源。
//! 语义面通过 [`Role::IMAGE`] 暴露名称、数据摘要与坐标域。

use y901_ui::layout::LayoutCache;
use y901_ui::theme::{Theme, ThemeTokens};
use y901_ui::widget::FlexItem;
use y901_ui::{
    Color, Constraints, EventCtx, EventResult, Pos, Rect, RenderCtx, Role, Semantics, Size, State,
    TextMetrics, TextStyle, TypographyStyle, UiEvent, Widget,
};

const DEFAULT_WIDTH: f32 = 320.0;
const DEFAULT_HEIGHT: f32 = 200.0;
const TICK_INTERVALS: usize = 4;
const MAX_DDA_STEPS: usize = 16_384;
const MIN_PLOT_WIDTH: f32 = 16.0;

/// 一条图表数据序列。
#[derive(Clone, Debug, PartialEq)]
pub struct ChartSeries {
    /// 图例与语义摘要使用的序列名称；空字符串表示不显示图例项。
    pub label: String,
    /// 按索引排列的采样值；非有限值会在域计算与绘制时被忽略。
    pub values: Vec<f64>,
    /// 显式序列颜色；`None` 时从当前主题的多序列调色板中取色。
    pub color: Option<Color>,
}

impl ChartSeries {
    /// 创建数据序列。
    ///
    /// 输入：`label`（序列名称）与任意可迭代的 `f64` 采样值。
    /// 非有限值会原样保存在 `values` 中，但不会污染坐标域或绘制几何。
    pub fn new(label: impl Into<String>, values: impl IntoIterator<Item = f64>) -> Self {
        Self {
            label: label.into(),
            values: values.into_iter().collect(),
            color: None,
        }
    }

    /// 设置显式序列颜色（构建器）。
    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// 状态相等比较：把成对的 `NaN` 视为相同，避免相同数据反复报告“已变化”。
    fn equivalent(&self, other: &Self) -> bool {
        self.label == other.label
            && self.values.len() == other.values.len()
            && self
                .values
                .iter()
                .zip(other.values.iter())
                .all(|(a, b)| f64_equivalent(*a, *b))
            && color_equivalent(self.color, other.color)
    }
}

fn f64_equivalent(a: f64, b: f64) -> bool {
    a == b || (a.is_nan() && b.is_nan())
}

fn color_equivalent(a: Option<Color>, b: Option<Color>) -> bool {
    fn channel_eq(a: f32, b: f32) -> bool {
        a == b || (a.is_nan() && b.is_nan())
    }
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            channel_eq(a.r, b.r)
                && channel_eq(a.g, b.g)
                && channel_eq(a.b, b.b)
                && channel_eq(a.a, b.a)
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChartKind {
    Line,
    Bar,
}

impl ChartKind {
    fn as_str(self) -> &'static str {
        match self {
            ChartKind::Line => "line",
            ChartKind::Bar => "bar",
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            ChartKind::Line => "Line",
            ChartKind::Bar => "Bar",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ValueDomain {
    min: f64,
    max: f64,
}

impl ValueDomain {
    fn fallback() -> Self {
        Self { min: 0.0, max: 1.0 }
    }

    /// 把单一有限值扩成包含该值、有限且严格非退化的坐标域。
    fn degenerate(value: f64) -> Self {
        if value == 0.0 {
            return Self {
                min: -1.0,
                max: 1.0,
            };
        }

        let delta = value.abs() * 0.1;
        let low = value - delta;
        let high = value + delta;
        if delta > 0.0 && low.is_finite() && high.is_finite() && low < high {
            return Self {
                min: low,
                max: high,
            };
        }

        // 极限量级下加上 padding 可能溢出，或乘 0.1 会下溢：
        // 用向零收缩的一半宽度作为有限兜底，值本身仍位于闭区间内。
        if value > 0.0 {
            let low = value * 0.5;
            if low < value {
                return Self {
                    min: low,
                    max: value,
                };
            }
        } else {
            let high = value * 0.5;
            if value < high {
                return Self {
                    min: value,
                    max: high,
                };
            }
        }

        Self {
            min: -1.0,
            max: 1.0,
        }
    }

    /// 将有限数值归一化到 `0.0..=1.0`；超出域的值夹到边界。
    ///
    /// 对 `[-f64::MAX, f64::MAX]` 这种宽度会溢出的域，改走按最大绝对值缩放的
    /// 路径，避免 `(value - min) / (max - min)` 产生 `inf / inf = NaN`。
    fn normalized(&self, value: f64) -> Option<f64> {
        if !value.is_finite()
            || !self.min.is_finite()
            || !self.max.is_finite()
            || self.min >= self.max
        {
            return None;
        }

        let width = self.max - self.min;
        let direct = if width.is_finite() && width > 0.0 {
            let numerator = value - self.min;
            numerator
                .is_finite()
                .then_some(numerator / width)
                .filter(|ratio| ratio.is_finite())
        } else {
            None
        };
        let ratio = match direct {
            Some(ratio) => ratio,
            None => {
                let scale = self.min.abs().max(self.max.abs());
                if !scale.is_finite() || scale <= 0.0 {
                    return None;
                }
                let min = self.min / scale;
                let max = self.max / scale;
                let scaled_width = max - min;
                if !scaled_width.is_finite() || scaled_width <= 0.0 {
                    return None;
                }
                let scaled = value / scale;
                if !scaled.is_finite() {
                    return None;
                }
                (scaled - min) / scaled_width
            }
        };
        ratio.is_finite().then_some(ratio.clamp(0.0, 1.0))
    }

    /// 域内按比例 `t`（`0..=1`）插值；保证返回有限值。
    fn interpolate(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        let width = self.max - self.min;
        if width.is_finite() && width > 0.0 {
            let value = self.min + width * t;
            if value.is_finite() {
                return value;
            }
        }
        let low = self.min * (1.0 - t);
        let high = self.max * t;
        let combined = low + high;
        if low.is_finite() && high.is_finite() && combined.is_finite() {
            combined
        } else if t <= 0.5 {
            self.min
        } else {
            self.max
        }
    }
}

#[derive(Clone, Debug)]
struct ChartBase {
    id: String,
    label: String,
    series: Vec<ChartSeries>,
    min: Option<f64>,
    max: Option<f64>,
    item: FlexItem,
    typography: Option<TypographyStyle>,
    disabled: bool,
    rect: Rect,
}

impl ChartBase {
    fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: String::new(),
            series: Vec::new(),
            min: None,
            max: None,
            item: FlexItem::default(),
            typography: None,
            disabled: false,
            rect: Rect::ZERO,
        }
    }

    fn measure(&self, metrics: &dyn TextMetrics, constraints: Constraints) -> Size {
        let scale = normalize_scale(metrics.scale());
        let width = scaled_len(DEFAULT_WIDTH, scale);
        let mut height = scaled_len(DEFAULT_HEIGHT, scale);
        if let Some(typography) = &self.typography {
            let line_height = finite_nonneg(metrics.line_height_styled(typography));
            let minimum = line_height + scaled_len(72.0, scale);
            if minimum.is_finite() {
                height = height.max(minimum);
            }
        }
        constraints.constrain(Size::new(width, height))
    }

    fn finite_point_count(&self) -> usize {
        self.series
            .iter()
            .map(|series| {
                series
                    .values
                    .iter()
                    .filter(|value| value.is_finite())
                    .count()
            })
            .sum()
    }

    fn active_series_count(&self) -> usize {
        self.series
            .iter()
            .filter(|series| series.values.iter().any(|value| value.is_finite()))
            .count()
    }

    /// 最大“最后有限值下标 + 1”；尾部非有限值不占横轴位置。
    fn series_extent(&self) -> usize {
        self.series
            .iter()
            .map(|series| {
                series
                    .values
                    .iter()
                    .rposition(|value| value.is_finite())
                    .map_or(0, |index| index + 1)
            })
            .max()
            .unwrap_or(0)
    }

    fn line_domain(&self) -> ValueDomain {
        let mut bounds: Option<(f64, f64)> = None;
        let mut include = |value: f64| {
            if !value.is_finite() {
                return;
            }
            bounds = Some(match bounds {
                Some((low, high)) => (low.min(value), high.max(value)),
                None => (value, value),
            });
        };
        for series in &self.series {
            for &value in &series.values {
                include(value);
            }
        }
        if let Some(min) = self.min {
            include(min);
        }
        if let Some(max) = self.max {
            include(max);
        }
        match bounds {
            None => ValueDomain::fallback(),
            Some((low, high)) if low == high => ValueDomain::degenerate(low),
            Some((low, high)) => ValueDomain {
                min: low,
                max: high,
            },
        }
    }

    fn bar_domain(&self) -> ValueDomain {
        let mut bounds: Option<(f64, f64)> = None;
        let mut include = |value: f64| {
            if !value.is_finite() {
                return;
            }
            bounds = Some(match bounds {
                Some((low, high)) => (low.min(value), high.max(value)),
                None => (value, value),
            });
        };
        include(0.0);
        for series in &self.series {
            for &value in &series.values {
                include(value);
            }
        }
        if let Some(min) = self.min {
            include(min);
        }
        if let Some(max) = self.max {
            include(max);
        }
        match bounds {
            Some((low, high)) if low < high => ValueDomain {
                min: low,
                max: high,
            },
            _ => {
                // `include(0.0)` 保证 low <= 0 <= high；low == high 只能发生在
                // 全零/空数据时，此时用 [0, 1] 给柱形图一个可见的正向上界。
                ValueDomain::fallback()
            }
        }
    }

    fn semantics(&self, kind: ChartKind) -> Semantics {
        let domain = match kind {
            ChartKind::Line => self.line_domain(),
            ChartKind::Bar => self.bar_domain(),
        };
        let series_count = self.series.len();
        let active_series = self.active_series_count();
        let points = self.finite_point_count();
        let semantic_label = if self.label.trim().is_empty() {
            let labels: Vec<&str> = self
                .series
                .iter()
                .filter_map(|series| {
                    let label = series.label.trim();
                    (!label.is_empty()).then_some(label)
                })
                .collect();
            if labels.is_empty() {
                format!("{} chart", kind.display_name())
            } else {
                labels.join(", ")
            }
        } else {
            self.label.clone()
        };
        let value = if points == 0 {
            "no data".to_string()
        } else {
            format!("{active_series} series, {points} finite values")
        };
        let description = format!(
            "{} chart with {series_count} series and {points} finite values",
            kind.display_name()
        );
        Semantics::default()
            .exposed(true)
            .label(semantic_label)
            .description(description)
            .value(value)
            .prop("kind", kind.as_str())
            .prop("series", series_count.to_string())
            .prop("active_series", active_series.to_string())
            .prop("points", points.to_string())
            .prop("domain_min", format_chart_number(domain.min))
            .prop("domain_max", format_chart_number(domain.max))
            .disabled(self.disabled)
    }
}

/// 折线图控件。
///
/// 每个有限采样值按其在 [`ChartSeries::values`] 中的下标映射到横轴。序列中的
/// 非有限值会在该位置断开折线，避免跨越缺失区间画出一条误导性的连线；尾部
/// 连续的非有限值不占横轴范围。单点序列会绘制一个可见标记。
#[derive(Clone, Debug)]
pub struct LineChart {
    base: ChartBase,
}

impl LineChart {
    /// 创建空折线图；`id` 在树内必须唯一。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            base: ChartBase::new(id),
        }
    }

    /// 设置无障碍名称（构建器）。
    ///
    /// 未设置或为空白时，语义标签会回退为非空的序列名称列表；没有有效序列
    /// 名称时回退为 `"Line chart"`。不会使用内部 id。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.base.label = text.into();
        self
    }

    /// 设置 Flex 尺寸约束（构建器）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.base.item = item;
        self
    }

    /// 设置图例与刻度文字的完整 Typography 样式（构建器）。
    ///
    /// 设置后图例与刻度的度量、行高和绘制都走 styled hook；未设置时保持
    /// legacy [`TextStyle`] 路径。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.base.typography = Some(style);
        self
    }

    /// 添加显式下界提示值（构建器）。
    ///
    /// 非有限值会被忽略。合法有限值会与全部有限数据一起参与坐标域计算，
    /// 因而不会裁掉其他有限数据。运行时修改使用 [`Self::set_min`]。
    pub fn min(mut self, value: f64) -> Self {
        if value.is_finite() {
            self.base.min = Some(value);
        }
        self
    }

    /// 添加上界提示值（构建器）。
    ///
    /// 非有限值会被忽略。合法有限值会与全部有限数据一起参与坐标域计算，
    /// 因而不会裁掉其他有限数据。运行时修改使用 [`Self::set_max`]。
    pub fn max(mut self, value: f64) -> Self {
        if value.is_finite() {
            self.base.max = Some(value);
        }
        self
    }

    /// 追加一条序列（构建器）。
    pub fn series(mut self, series: ChartSeries) -> Self {
        self.base.series.push(series);
        self
    }

    /// 替换全部序列（构建器）。
    pub fn series_list(mut self, series: impl IntoIterator<Item = ChartSeries>) -> Self {
        self.base.series = series.into_iter().collect();
        self
    }

    /// 禁用控件（构建器）。
    ///
    /// 禁用后仍保留图表内容，但绘制按主题 `disabled_opacity` 弱化，语义面标记
    /// 为禁用。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.base.disabled = disabled;
        self
    }

    /// 运行时切换禁用状态；返回状态是否真的发生变化。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.base.disabled == disabled {
            return false;
        }
        self.base.disabled = disabled;
        true
    }

    /// 运行时设置下界提示值；`None` 或非有限值表示清除提示。
    ///
    /// 返回提示值是否发生变化。
    pub fn set_min(&mut self, value: Option<f64>) -> bool {
        let next = value.filter(|value| value.is_finite());
        if self.base.min == next {
            return false;
        }
        self.base.min = next;
        true
    }

    /// 运行时设置上界提示值；`None` 或非有限值表示清除提示。
    ///
    /// 返回提示值是否发生变化。
    pub fn set_max(&mut self, value: Option<f64>) -> bool {
        let next = value.filter(|value| value.is_finite());
        if self.base.max == next {
            return false;
        }
        self.base.max = next;
        true
    }

    /// 读取指定下标的序列；越界返回 `None`。
    pub fn series_at(&self, index: usize) -> Option<&ChartSeries> {
        self.base.series.get(index)
    }

    /// 替换全部序列；与现有序列表等价时返回 `false`。
    pub fn set_series(&mut self, series: impl IntoIterator<Item = ChartSeries>) -> bool {
        let next: Vec<ChartSeries> = series.into_iter().collect();
        let same = self.base.series.len() == next.len()
            && self
                .base
                .series
                .iter()
                .zip(next.iter())
                .all(|(current, replacement)| current.equivalent(replacement));
        if same {
            return false;
        }
        self.base.series = next;
        true
    }

    /// 替换指定下标序列；越界或内容等价时返回 `false`。
    pub fn replace_series(&mut self, index: usize, series: ChartSeries) -> bool {
        let Some(current) = self.base.series.get_mut(index) else {
            return false;
        };
        if current.equivalent(&series) {
            return false;
        }
        *current = series;
        true
    }

    /// 清空全部序列；原本为空时返回 `false`。
    pub fn clear_series(&mut self) -> bool {
        if self.base.series.is_empty() {
            return false;
        }
        self.base.series.clear();
        true
    }

    /// 当前自动坐标域 `(min, max)`。
    ///
    /// 返回的上下界始终有限且严格 `min < max`。全部有限数据、显式提示值都会被
    /// 包含；非有限数据被忽略；空数据返回 `(0.0, 1.0)`。
    pub fn domain(&self) -> (f64, f64) {
        let domain = self.base.line_domain();
        (domain.min, domain.max)
    }
}

impl Widget for LineChart {
    fn id(&self) -> &str {
        &self.base.id
    }

    fn role(&self) -> Role {
        Role::IMAGE
    }

    fn flex(&self) -> FlexItem {
        self.base.item
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        self.base.measure(metrics, constraints)
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.base.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.base.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        render_chart(&self.base, ctx, ChartKind::Line);
    }

    fn semantics(&self) -> Semantics {
        self.base.semantics(ChartKind::Line)
    }

    fn is_disabled(&self) -> bool {
        self.base.disabled
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

/// 柱形图控件。
///
/// 多个序列在同一下标位置按组并排绘制。正值从零基线向上、负值向下；零值不产生
/// 零高度柱形。坐标域始终包含零，非有限采样值不占柱形也不参与域计算。
#[derive(Clone, Debug)]
pub struct BarChart {
    base: ChartBase,
}

impl BarChart {
    /// 创建空柱形图；`id` 在树内必须唯一。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            base: ChartBase::new(id),
        }
    }

    /// 设置无障碍名称（构建器）。
    ///
    /// 未设置或为空白时，语义标签会回退为非空的序列名称列表；没有有效序列
    /// 名称时回退为 `"Bar chart"`。不会使用内部 id。
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.base.label = text.into();
        self
    }

    /// 设置 Flex 尺寸约束（构建器）。
    pub fn flex_item(mut self, item: FlexItem) -> Self {
        self.base.item = item;
        self
    }

    /// 设置图例与刻度文字的完整 Typography 样式（构建器）。
    ///
    /// 设置后图例与刻度的度量、行高和绘制都走 styled hook；未设置时保持
    /// legacy [`TextStyle`] 路径。
    pub fn typography(mut self, style: TypographyStyle) -> Self {
        self.base.typography = Some(style);
        self
    }

    /// 添加显式下界提示值（构建器）。
    ///
    /// 非有限值会被忽略。合法有限值参与坐标域计算，同时坐标域仍强制包含零。
    pub fn min(mut self, value: f64) -> Self {
        if value.is_finite() {
            self.base.min = Some(value);
        }
        self
    }

    /// 添加上界提示值（构建器）。
    ///
    /// 非有限值会被忽略。合法有限值参与坐标域计算，同时坐标域仍强制包含零。
    pub fn max(mut self, value: f64) -> Self {
        if value.is_finite() {
            self.base.max = Some(value);
        }
        self
    }

    /// 追加一条序列（构建器）。
    pub fn series(mut self, series: ChartSeries) -> Self {
        self.base.series.push(series);
        self
    }

    /// 替换全部序列（构建器）。
    pub fn series_list(mut self, series: impl IntoIterator<Item = ChartSeries>) -> Self {
        self.base.series = series.into_iter().collect();
        self
    }

    /// 禁用控件（构建器）。
    ///
    /// 禁用后仍保留图表内容，但绘制按主题 `disabled_opacity` 弱化，语义面标记
    /// 为禁用。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.base.disabled = disabled;
        self
    }

    /// 运行时切换禁用状态；返回状态是否真的发生变化。
    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        if self.base.disabled == disabled {
            return false;
        }
        self.base.disabled = disabled;
        true
    }

    /// 运行时设置下界提示值；`None` 或非有限值表示清除提示。
    ///
    /// 返回提示值是否发生变化。
    pub fn set_min(&mut self, value: Option<f64>) -> bool {
        let next = value.filter(|value| value.is_finite());
        if self.base.min == next {
            return false;
        }
        self.base.min = next;
        true
    }

    /// 运行时设置上界提示值；`None` 或非有限值表示清除提示。
    ///
    /// 返回提示值是否发生变化。
    pub fn set_max(&mut self, value: Option<f64>) -> bool {
        let next = value.filter(|value| value.is_finite());
        if self.base.max == next {
            return false;
        }
        self.base.max = next;
        true
    }

    /// 读取指定下标的序列；越界返回 `None`。
    pub fn series_at(&self, index: usize) -> Option<&ChartSeries> {
        self.base.series.get(index)
    }

    /// 替换全部序列；与现有序列表等价时返回 `false`。
    pub fn set_series(&mut self, series: impl IntoIterator<Item = ChartSeries>) -> bool {
        let next: Vec<ChartSeries> = series.into_iter().collect();
        let same = self.base.series.len() == next.len()
            && self
                .base
                .series
                .iter()
                .zip(next.iter())
                .all(|(current, replacement)| current.equivalent(replacement));
        if same {
            return false;
        }
        self.base.series = next;
        true
    }

    /// 替换指定下标序列；越界或内容等价时返回 `false`。
    pub fn replace_series(&mut self, index: usize, series: ChartSeries) -> bool {
        let Some(current) = self.base.series.get_mut(index) else {
            return false;
        };
        if current.equivalent(&series) {
            return false;
        }
        *current = series;
        true
    }

    /// 清空全部序列；原本为空时返回 `false`。
    pub fn clear_series(&mut self) -> bool {
        if self.base.series.is_empty() {
            return false;
        }
        self.base.series.clear();
        true
    }

    /// 当前自动坐标域 `(min, max)`。
    ///
    /// 返回的上下界始终有限、严格 `min < max` 且包含零；全部有限数据与显式
    /// 提示值也会被包含；非有限数据被忽略；空数据返回 `(0.0, 1.0)`。
    pub fn domain(&self) -> (f64, f64) {
        let domain = self.base.bar_domain();
        (domain.min, domain.max)
    }
}

impl Widget for BarChart {
    fn id(&self) -> &str {
        &self.base.id
    }

    fn role(&self) -> Role {
        Role::IMAGE
    }

    fn flex(&self) -> FlexItem {
        self.base.item
    }

    fn measure(
        &mut self,
        metrics: &dyn TextMetrics,
        constraints: Constraints,
        _cache: &mut LayoutCache,
    ) -> Size {
        self.base.measure(metrics, constraints)
    }

    fn arrange(&mut self, rect: Rect, _metrics: &dyn TextMetrics, _cache: &mut LayoutCache) {
        self.base.rect = rect;
    }

    fn rect(&self) -> Rect {
        self.base.rect
    }

    fn event(&mut self, _ctx: &mut EventCtx, _event: &UiEvent) -> EventResult {
        EventResult::Ignored
    }

    fn render(&mut self, ctx: &mut dyn RenderCtx) {
        render_chart(&self.base, ctx, ChartKind::Bar);
    }

    fn semantics(&self) -> Semantics {
        self.base.semantics(ChartKind::Bar)
    }

    fn is_disabled(&self) -> bool {
        self.base.disabled
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

#[derive(Debug)]
struct ChartPaint<'a> {
    inner: Rect,
    plot: Rect,
    domain: ValueDomain,
    gutter: f32,
    label_gap: f32,
    text_line_h: f32,
    text_color: Color,
    tick_color: Color,
    ticks: Vec<(String, f32)>,
    legend: Vec<(usize, &'a ChartSeries)>,
}

fn normalize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn finite_nonneg(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

fn scaled_len(logical: f32, scale: f32) -> f32 {
    let logical = finite_nonneg(logical);
    let scaled = logical * scale;
    if scaled.is_finite() {
        scaled
    } else {
        f32::MAX
    }
}

fn valid_rect(rect: Rect) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
        && rect.right().is_finite()
        && rect.bottom().is_finite()
}

fn clamped_stroke_width(logical: f32, scale: f32, maximum: f32) -> f32 {
    let maximum = finite_nonneg(maximum);
    if maximum <= 0.0 {
        return 0.0;
    }
    let minimum = scaled_len(1.0, scale).min(maximum);
    scaled_len(finite_nonneg(logical).max(1.0), scale).clamp(minimum, maximum)
}

fn chart_line_height(
    ctx: &dyn RenderCtx,
    color: Color,
    typography: Option<&TypographyStyle>,
    scale: f32,
) -> f32 {
    let raw = match typography {
        Some(typography) => ctx.line_height_styled(typography),
        None => ctx.line_height(&TextStyle::fg(color)),
    };
    if raw.is_finite() && raw > 0.0 {
        raw
    } else {
        scaled_len(14.0, scale).max(1.0)
    }
}

fn measure_chart_text(
    ctx: &dyn RenderCtx,
    text: &str,
    color: Color,
    typography: Option<&TypographyStyle>,
) -> Size {
    let measured = match typography {
        Some(typography) => ctx.measure_text_styled(text, typography),
        None => ctx.measure_text(text, &TextStyle::fg(color)),
    };
    Size::new(finite_nonneg(measured.w), finite_nonneg(measured.h))
}

fn draw_chart_text(
    ctx: &mut dyn RenderCtx,
    origin: Pos,
    text: &str,
    color: Color,
    typography: Option<&TypographyStyle>,
) {
    if text.is_empty() || !origin.x.is_finite() || !origin.y.is_finite() {
        return;
    }
    if let Some(typography) = typography {
        let style = crate::style::typography_text_style(typography, color);
        ctx.draw_text_styled(origin, text, &style, typography);
    } else {
        ctx.draw_text(origin, text, &TextStyle::fg(color));
    }
}

fn format_chart_number(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let magnitude = value.abs();
    if !(1.0e-3..1.0e6).contains(&magnitude) {
        return format!("{value:.3e}");
    }
    let decimals = if magnitude >= 100.0 {
        1
    } else if magnitude >= 10.0 {
        2
    } else if magnitude >= 1.0 {
        3
    } else {
        4
    };
    trim_decimal_zeros(format!("{value:.decimals$}"))
}

fn trim_decimal_zeros(mut formatted: String) -> String {
    if formatted.contains('.') {
        while formatted.ends_with('0') {
            formatted.pop();
        }
        if formatted.ends_with('.') {
            formatted.pop();
        }
    }
    if formatted.is_empty() || formatted == "-0" {
        "0".to_string()
    } else {
        formatted
    }
}

fn series_color(theme: &Theme, index: usize, explicit: Option<Color>) -> Color {
    if let Some(color) = explicit.filter(|color| {
        color.r.is_finite() && color.g.is_finite() && color.b.is_finite() && color.a.is_finite()
    }) {
        return color;
    }
    match index % 8 {
        0 => theme.info_color(),
        1 => theme.success_color(),
        2 => theme.warning_color(),
        3 => theme.error_color(),
        4 if theme.is_dark() => Color::from_rgb8(0xA7, 0x8B, 0xFA),
        4 => Color::from_rgb8(0x6D, 0x28, 0xD9),
        5 if theme.is_dark() => Color::from_rgb8(0x22, 0xD3, 0xEE),
        5 => Color::from_rgb8(0x0E, 0x74, 0x90),
        6 if theme.is_dark() => Color::from_rgb8(0xF4, 0x72, 0xB6),
        6 => Color::from_rgb8(0xBE, 0x18, 0x5D),
        _ if theme.is_dark() => Color::from_rgb8(0x94, 0xA3, 0xB8),
        _ => Color::from_rgb8(0x47, 0x55, 0x69),
    }
}

fn build_paint_layout<'a>(
    base: &'a ChartBase,
    ctx: &dyn RenderCtx,
    domain: ValueDomain,
) -> Option<ChartPaint<'a>> {
    let rect = base.rect;
    if !valid_rect(rect) {
        return None;
    }
    let scale = normalize_scale(ctx.scale());
    let theme = *ctx.theme();
    let tokens = *theme.tokens();
    let pad = scaled_len(tokens.spacing.md, scale);
    if !(rect.w > pad * 2.0 && rect.h > pad * 2.0) {
        return None;
    }
    let inner = Rect::new(
        rect.x + pad,
        rect.y + pad,
        rect.w - pad * 2.0,
        rect.h - pad * 2.0,
    );
    if !valid_rect(inner) || inner.w < scaled_len(8.0, scale) || inner.h < scaled_len(8.0, scale) {
        return None;
    }

    let text_color = theme.style(Role::TEXT, State::Normal).fg;
    let tick_color = theme.muted_text_color();
    let text_line_h = chart_line_height(ctx, tick_color, base.typography.as_ref(), scale);
    let label_gap = scaled_len(tokens.spacing.xs, scale);

    let legend_items: Vec<(usize, &'a ChartSeries)> = base
        .series
        .iter()
        .enumerate()
        .filter(|(_, series)| !series.label.trim().is_empty())
        .collect();
    let legend_advance = text_line_h + label_gap;
    let can_show_legend = !legend_items.is_empty()
        && legend_advance.is_finite()
        && inner.h > legend_advance + scaled_len(24.0, scale);
    let legend_h = if can_show_legend { legend_advance } else { 0.0 };
    let plot_height = inner.h - legend_h;
    if plot_height < scaled_len(8.0, scale) {
        return None;
    }

    let show_y_labels = plot_height >= text_line_h * 1.5;
    let intervals = if !show_y_labels {
        TICK_INTERVALS
    } else if plot_height >= text_line_h * 5.0 {
        4
    } else if plot_height >= text_line_h * 3.0 {
        2
    } else {
        1
    };
    let tick_values: Vec<(String, f64)> = (0..=intervals)
        .map(|step| {
            let fraction = step as f64 / intervals as f64;
            (format_chart_number(domain.interpolate(fraction)), fraction)
        })
        .collect();

    let gutter = if show_y_labels {
        let max_label_width = tick_values
            .iter()
            .map(|(text, _)| measure_chart_text(ctx, text, tick_color, base.typography.as_ref()).w)
            .fold(0.0_f32, f32::max);
        let desired = max_label_width + label_gap;
        let minimum_plot = scaled_len(MIN_PLOT_WIDTH, scale);
        if desired > 0.0
            && desired.is_finite()
            && minimum_plot.is_finite()
            && inner.w > desired + minimum_plot
        {
            desired
        } else {
            0.0
        }
    } else {
        0.0
    };

    let plot = Rect::new(
        inner.x + gutter,
        inner.y + legend_h,
        inner.w - gutter,
        plot_height,
    );
    if !valid_rect(plot) {
        return None;
    }

    let ticks = tick_values
        .into_iter()
        .map(|(text, fraction)| {
            let y = plot.bottom() - plot.h * fraction as f32;
            (text, y.clamp(plot.y, plot.bottom()))
        })
        .collect();
    let legend = if can_show_legend {
        legend_items
    } else {
        Vec::new()
    };
    Some(ChartPaint {
        inner,
        plot,
        domain,
        gutter,
        label_gap,
        text_line_h,
        text_color,
        tick_color,
        ticks,
        legend,
    })
}

fn paint_chart_background(
    ctx: &mut dyn RenderCtx,
    rect: Rect,
    theme: &Theme,
    tokens: ThemeTokens,
    scale: f32,
) {
    let radius = scaled_len(tokens.radius.md, scale).min(rect.w.min(rect.h) * 0.5);
    let background = theme.style(Role::PANEL, State::Normal).bg;
    ctx.fill_round_rect(rect, background, radius);
    let border_width = scaled_len(tokens.border.width, scale).min(rect.w.min(rect.h) * 0.5);
    if border_width > 0.0 {
        ctx.stroke_round_rect(rect, theme.divider_color(), border_width, radius);
    }
}

fn draw_legend(
    base: &ChartBase,
    ctx: &mut dyn RenderCtx,
    layout: &ChartPaint<'_>,
    theme: &Theme,
    scale: f32,
) {
    if layout.legend.is_empty() {
        return;
    }
    let line_height = layout.text_line_h;
    let swatch_min = scaled_len(6.0, scale);
    let swatch_max = scaled_len(12.0, scale);
    let swatch = (line_height * 0.6).clamp(swatch_min, swatch_max);
    let mut x = layout.inner.x;
    for (index, series) in &layout.legend {
        let label_size = measure_chart_text(
            ctx,
            &series.label,
            layout.text_color,
            base.typography.as_ref(),
        );
        let advance = swatch + layout.label_gap + label_size.w;
        if !advance.is_finite() || !x.is_finite() || advance > layout.inner.right() - x {
            break;
        }
        let color = series_color(theme, *index, series.color);
        let swatch_y = layout.inner.y + ((line_height - swatch) * 0.5).max(0.0);
        let swatch_rect = Rect::new(x, swatch_y, swatch, swatch);
        if valid_rect(swatch_rect) {
            let radius = (2.0 * scale).min(swatch * 0.5);
            ctx.fill_round_rect(swatch_rect, color, radius);
        }
        let text_x = x + swatch + layout.label_gap;
        let text_y = layout.inner.y + ((line_height - label_size.h) * 0.5).max(0.0);
        draw_chart_text(
            ctx,
            Pos::new(text_x, text_y),
            &series.label,
            layout.text_color,
            base.typography.as_ref(),
        );
        x += advance + layout.label_gap * 1.5;
        if !x.is_finite() {
            break;
        }
    }
}

fn draw_grid(
    ctx: &mut dyn RenderCtx,
    layout: &ChartPaint<'_>,
    theme: &Theme,
    tokens: ThemeTokens,
    scale: f32,
) {
    let plot = layout.plot;
    let plot_min = plot.w.min(plot.h);
    let width = clamped_stroke_width(tokens.border.width, scale, plot_min * 0.5);
    if width <= 0.0 {
        return;
    }
    let alpha = if theme.is_high_contrast() { 0.55 } else { 0.24 };
    let color = Color::rgba(
        layout.tick_color.r,
        layout.tick_color.g,
        layout.tick_color.b,
        alpha,
    );
    let max_top = plot.bottom() - width;
    for (_, y) in &layout.ticks {
        if !y.is_finite() {
            continue;
        }
        let top = (y - width * 0.5).clamp(plot.y, max_top);
        let rect = Rect::new(plot.x, top, plot.w, width);
        if valid_rect(rect) {
            ctx.fill_rect(rect, color);
        }
    }
}

fn draw_axes(ctx: &mut dyn RenderCtx, layout: &ChartPaint<'_>, tokens: ThemeTokens, scale: f32) {
    let plot = layout.plot;
    let plot_min = plot.w.min(plot.h);
    let width = clamped_stroke_width(tokens.border.emphasis, scale, plot_min);
    if width <= 0.0 {
        return;
    }
    let color = Color::rgba(
        layout.tick_color.r,
        layout.tick_color.g,
        layout.tick_color.b,
        0.85,
    );
    let left = Rect::new(plot.x, plot.y, width, plot.h);
    let bottom = Rect::new(plot.x, plot.bottom() - width, plot.w, width);
    if valid_rect(left) {
        ctx.fill_rect(left, color);
    }
    if valid_rect(bottom) {
        ctx.fill_rect(bottom, color);
    }
}

fn draw_tick_labels(base: &ChartBase, ctx: &mut dyn RenderCtx, layout: &ChartPaint<'_>) {
    if layout.gutter <= 0.0 {
        return;
    }
    for (text, y) in &layout.ticks {
        let size = measure_chart_text(ctx, text, layout.tick_color, base.typography.as_ref());
        if size.w <= 0.0 || size.h <= 0.0 {
            continue;
        }
        let x = layout.plot.x - layout.label_gap - size.w;
        if !x.is_finite() {
            continue;
        }
        let max_top = (layout.inner.bottom() - size.h).max(layout.inner.y);
        let top = (y - size.h * 0.5).clamp(layout.inner.y, max_top);
        draw_chart_text(
            ctx,
            Pos::new(x, top),
            text,
            layout.tick_color,
            base.typography.as_ref(),
        );
    }
}

#[derive(Clone, Copy, Debug)]
struct LineSegment {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

fn clip_segment_to_rect(segment: LineSegment, bounds: Rect) -> Option<LineSegment> {
    if !segment.x0.is_finite()
        || !segment.y0.is_finite()
        || !segment.x1.is_finite()
        || !segment.y1.is_finite()
        || !valid_rect(bounds)
    {
        return None;
    }

    let x0 = segment.x0 as f64;
    let y0 = segment.y0 as f64;
    let x1 = segment.x1 as f64;
    let y1 = segment.y1 as f64;
    let min_x = bounds.x as f64;
    let max_x = bounds.right() as f64;
    let min_y = bounds.y as f64;
    let max_y = bounds.bottom() as f64;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    let constraints = [
        (-dx, x0 - min_x),
        (dx, max_x - x0),
        (-dy, y0 - min_y),
        (dy, max_y - y0),
    ];
    for (p, q) in constraints {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let ratio = q / p;
        if p < 0.0 {
            if ratio > t1 {
                return None;
            }
            if ratio > t0 {
                t0 = ratio;
            }
        } else {
            if ratio < t0 {
                return None;
            }
            if ratio < t1 {
                t1 = ratio;
            }
        }
    }
    if t0 > t1 {
        return None;
    }
    let clipped = LineSegment {
        x0: (x0 + dx * t0) as f32,
        y0: (y0 + dy * t0) as f32,
        x1: (x0 + dx * t1) as f32,
        y1: (y0 + dy * t1) as f32,
    };
    (clipped.x0.is_finite()
        && clipped.y0.is_finite()
        && clipped.x1.is_finite()
        && clipped.y1.is_finite())
    .then_some(clipped)
}

fn draw_pixel_rect(
    ctx: &mut dyn RenderCtx,
    bounds: Rect,
    center_x: f32,
    center_y: f32,
    size: f32,
    color: Color,
) {
    if !center_x.is_finite() || !center_y.is_finite() || !size.is_finite() || size <= 0.0 {
        return;
    }
    let size = size.min(bounds.w.min(bounds.h));
    if size <= 0.0 {
        return;
    }
    let half = size * 0.5;
    let rect = Rect::new(center_x - half, center_y - half, size, size).intersect(bounds);
    if valid_rect(rect) {
        ctx.fill_rect(rect, color);
    }
}

fn draw_segment(
    ctx: &mut dyn RenderCtx,
    bounds: Rect,
    segment: LineSegment,
    color: Color,
    thickness: f32,
) {
    if !thickness.is_finite() || thickness <= 0.0 {
        return;
    }
    let Some(clipped) = clip_segment_to_rect(segment, bounds) else {
        return;
    };
    let dx = clipped.x1 - clipped.x0;
    let dy = clipped.y1 - clipped.y0;
    let distance = dx.abs().max(dy.abs());
    if !distance.is_finite() {
        return;
    }
    if distance <= 0.0 {
        draw_pixel_rect(ctx, bounds, clipped.x0, clipped.y0, thickness, color);
        return;
    }

    let samples = (distance.ceil() as usize).clamp(1, MAX_DDA_STEPS);
    let dx = dx as f64;
    let dy = dy as f64;
    let start_x = clipped.x0 as f64;
    let start_y = clipped.y0 as f64;
    for sample in 0..=samples {
        let t = sample as f64 / samples as f64;
        let x = (start_x + dx * t).round() as f32;
        let y = (start_y + dy * t).round() as f32;
        draw_pixel_rect(ctx, bounds, x, y, thickness, color);
    }
}

fn draw_line_data(
    ctx: &mut dyn RenderCtx,
    layout: &ChartPaint<'_>,
    base: &ChartBase,
    theme: &Theme,
    tokens: ThemeTokens,
    scale: f32,
) {
    let extent = base.series_extent();
    if extent == 0 {
        return;
    }
    let plot = layout.plot;
    let plot_min = plot.w.min(plot.h);
    let line_width = clamped_stroke_width(tokens.border.emphasis, scale, plot_min * 0.5);
    if line_width <= 0.0 {
        return;
    }
    let marker_max = scaled_len(6.0, scale).min(plot_min);
    let marker_min = scaled_len(2.0, scale).min(marker_max);
    let marker_size = (line_width * 1.8).clamp(marker_min, marker_max);

    for (series_index, series) in base.series.iter().enumerate() {
        let color = series_color(theme, series_index, series.color);
        let mut previous: Option<(usize, f32, f32)> = None;
        for (index, raw) in series.values.iter().copied().enumerate().take(extent) {
            if !raw.is_finite() {
                previous = None;
                continue;
            }
            let Some(fraction) = layout.domain.normalized(raw) else {
                previous = None;
                continue;
            };
            let x = if extent == 1 {
                plot.x + plot.w * 0.5
            } else {
                plot.x + plot.w * (index as f64 / (extent - 1) as f64) as f32
            };
            let y = plot.bottom() - plot.h * fraction as f32;
            if !x.is_finite() || !y.is_finite() {
                previous = None;
                continue;
            }
            let x = x.clamp(plot.x, plot.right());
            let y = y.clamp(plot.y, plot.bottom());
            if let Some((_, previous_x, previous_y)) =
                previous.filter(|&(previous_index, _, _)| index == previous_index.saturating_add(1))
            {
                draw_segment(
                    ctx,
                    plot,
                    LineSegment {
                        x0: previous_x,
                        y0: previous_y,
                        x1: x,
                        y1: y,
                    },
                    color,
                    line_width,
                );
            }
            draw_pixel_rect(ctx, plot, x, y, marker_size, color);
            previous = Some((index, x, y));
        }
    }
}

fn draw_bar_data(
    ctx: &mut dyn RenderCtx,
    layout: &ChartPaint<'_>,
    base: &ChartBase,
    theme: &Theme,
    tokens: ThemeTokens,
    scale: f32,
) {
    let extent = base.series_extent();
    if extent == 0 {
        return;
    }
    let plot = layout.plot;
    let active: Vec<(usize, Color)> = base
        .series
        .iter()
        .enumerate()
        .filter(|(_, series)| {
            series
                .values
                .iter()
                .take(extent)
                .any(|value| value.is_finite())
        })
        .map(|(index, series)| (index, series_color(theme, index, series.color)))
        .collect();
    if active.is_empty() {
        return;
    }

    let group_width = plot.w / extent as f32;
    if !group_width.is_finite() || group_width <= 0.0 {
        return;
    }
    let group_pad = (group_width * 0.12)
        .min(scaled_len(6.0, scale))
        .min(group_width * 0.2);
    let usable = group_width - group_pad * 2.0;
    if !usable.is_finite() || usable <= 0.0 {
        return;
    }

    let desired_gap = scaled_len(tokens.spacing.xs, scale);
    let total_gap = if active.len() > 1 {
        let raw_gap = desired_gap * (active.len() - 1) as f32;
        if raw_gap.is_finite() {
            raw_gap.min(usable * 0.35)
        } else {
            usable * 0.35
        }
    } else {
        0.0
    };
    let bar_width = (usable - total_gap) / active.len() as f32;
    if !bar_width.is_finite() || bar_width <= 0.0 {
        return;
    }
    let bar_gap = if active.len() > 1 {
        total_gap / (active.len() - 1) as f32
    } else {
        0.0
    };

    let zero_fraction = layout.domain.normalized(0.0).unwrap_or(0.0);
    let zero_y = (plot.bottom() - plot.h * zero_fraction as f32).clamp(plot.y, plot.bottom());
    let min_bar_height = scaled_len(1.0, scale).min(plot.h);

    for group in 0..extent {
        let group_x = plot.x + plot.w * (group as f64 / extent as f64) as f32;
        if !group_x.is_finite() {
            continue;
        }
        for (slot, (series_index, color)) in active.iter().enumerate() {
            let Some(value) = base
                .series
                .get(*series_index)
                .and_then(|series| series.values.get(group))
                .copied()
                .filter(|value| value.is_finite())
            else {
                continue;
            };
            let Some(fraction) = layout.domain.normalized(value) else {
                continue;
            };
            let value_y = (plot.bottom() - plot.h * fraction as f32).clamp(plot.y, plot.bottom());
            if !value_y.is_finite() {
                continue;
            }
            let (mut top, mut bottom) = if value >= 0.0 {
                (value_y, zero_y)
            } else {
                (zero_y, value_y)
            };
            if bottom < top {
                std::mem::swap(&mut top, &mut bottom);
            }
            if value != 0.0 && bottom - top < min_bar_height {
                if value > 0.0 {
                    top = (bottom - min_bar_height).max(plot.y);
                } else {
                    bottom = (top + min_bar_height).min(plot.bottom());
                }
            }
            let height = bottom - top;
            if !height.is_finite() || height <= 0.0 {
                continue;
            }
            let x = group_x + group_pad + slot as f32 * (bar_width + bar_gap);
            if !x.is_finite() {
                continue;
            }
            let rect = Rect::new(x, top, bar_width, height).intersect(plot);
            if valid_rect(rect) {
                ctx.fill_rect(rect, *color);
            }
        }
    }
}

fn render_chart(base: &ChartBase, ctx: &mut dyn RenderCtx, kind: ChartKind) {
    let rect = base.rect;
    if !valid_rect(rect) {
        return;
    }
    let scale = normalize_scale(ctx.scale());
    let theme = *ctx.theme();
    let tokens = *theme.tokens();
    let domain = match kind {
        ChartKind::Line => base.line_domain(),
        ChartKind::Bar => base.bar_domain(),
    };

    if base.disabled {
        ctx.push_opacity(tokens.disabled_alpha());
    }
    ctx.push_clip(rect);
    paint_chart_background(ctx, rect, &theme, tokens, scale);
    if let Some(layout) = build_paint_layout(base, ctx, domain) {
        draw_legend(base, ctx, &layout, &theme, scale);
        ctx.push_clip(layout.plot);
        draw_grid(ctx, &layout, &theme, tokens, scale);
        match kind {
            ChartKind::Line => draw_line_data(ctx, &layout, base, &theme, tokens, scale),
            ChartKind::Bar => draw_bar_data(ctx, &layout, base, &theme, tokens, scale),
        }
        draw_axes(ctx, &layout, tokens, scale);
        ctx.pop_clip();
        draw_tick_labels(base, ctx, &layout);
    }
    ctx.pop_clip();
    if base.disabled {
        ctx.pop_opacity();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    struct TestMetrics {
        theme: Theme,
        scale: f32,
        line_h: f32,
        styled_line_h: Option<f32>,
    }

    impl Default for TestMetrics {
        fn default() -> Self {
            Self {
                theme: Theme::DARK,
                scale: 1.0,
                line_h: 14.0,
                styled_line_h: None,
            }
        }
    }

    impl TextMetrics for TestMetrics {
        fn measure_text(&self, text: &str, _style: &TextStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 7.0 * self.scale,
                self.line_h * self.scale,
            )
        }

        fn measure_text_styled(&self, text: &str, _style: &TypographyStyle) -> Size {
            Size::new(
                text.chars().count() as f32 * 7.0 * self.scale,
                self.styled_line_h.unwrap_or(self.line_h * self.scale),
            )
        }

        fn line_height(&self, _style: &TextStyle) -> f32 {
            self.line_h * self.scale
        }

        fn line_height_styled(&self, _style: &TypographyStyle) -> f32 {
            self.styled_line_h.unwrap_or(self.line_h * self.scale)
        }

        fn scale(&self) -> f32 {
            self.scale
        }

        fn theme_tokens(&self) -> ThemeTokens {
            *self.theme.tokens()
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct RecordedFill {
        rect: Rect,
        color: Color,
        radius: f32,
        opacity: f32,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct RecordedStroke {
        rect: Rect,
        color: Color,
        width: f32,
        radius: f32,
        opacity: f32,
    }

    struct Recorder {
        metrics: TestMetrics,
        fills: Vec<RecordedFill>,
        strokes: Vec<RecordedStroke>,
        texts: Vec<(String, Pos, Color)>,
        clips: Vec<Rect>,
        clip_pushes: usize,
        clip_mismatch: bool,
        opacity_stack: Vec<f32>,
        opacity_pushes: Vec<f32>,
        opacity_mismatch: bool,
    }

    impl Recorder {
        fn new(metrics: TestMetrics) -> Self {
            Self {
                metrics,
                fills: Vec::new(),
                strokes: Vec::new(),
                texts: Vec::new(),
                clips: Vec::new(),
                clip_pushes: 0,
                clip_mismatch: false,
                opacity_stack: Vec::new(),
                opacity_pushes: Vec::new(),
                opacity_mismatch: false,
            }
        }

        fn current_opacity(&self) -> f32 {
            self.opacity_stack.iter().copied().product()
        }
    }

    impl TextMetrics for Recorder {
        fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
            self.metrics.measure_text(text, style)
        }

        fn measure_text_styled(&self, text: &str, style: &TypographyStyle) -> Size {
            self.metrics.measure_text_styled(text, style)
        }

        fn line_height(&self, style: &TextStyle) -> f32 {
            self.metrics.line_height(style)
        }

        fn line_height_styled(&self, style: &TypographyStyle) -> f32 {
            self.metrics.line_height_styled(style)
        }

        fn scale(&self) -> f32 {
            self.metrics.scale()
        }

        fn theme_tokens(&self) -> ThemeTokens {
            self.metrics.theme_tokens()
        }
    }

    impl RenderCtx for Recorder {
        fn size(&self) -> Size {
            Size::new(640.0, 480.0)
        }

        fn fill_rect(&mut self, rect: Rect, color: Color) {
            let opacity = self.current_opacity();
            self.fills.push(RecordedFill {
                rect,
                color,
                radius: 0.0,
                opacity,
            });
        }

        fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
            let opacity = self.current_opacity();
            self.fills.push(RecordedFill {
                rect,
                color,
                radius,
                opacity,
            });
        }

        fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
            let opacity = self.current_opacity();
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius: 0.0,
                opacity,
            });
        }

        fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
            let opacity = self.current_opacity();
            self.strokes.push(RecordedStroke {
                rect,
                color,
                width,
                radius,
                opacity,
            });
        }

        fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
            self.texts.push((text.to_string(), origin, style.fg));
            self.metrics.measure_text(text, style).w
        }

        fn push_clip(&mut self, rect: Rect) {
            self.clip_pushes += 1;
            self.clips.push(rect);
        }

        fn pop_clip(&mut self) {
            if self.clips.pop().is_none() {
                self.clip_mismatch = true;
            }
        }

        fn push_opacity(&mut self, opacity: f32) {
            self.opacity_pushes.push(opacity);
            self.opacity_stack.push(opacity);
        }

        fn pop_opacity(&mut self) {
            if self.opacity_stack.pop().is_none() {
                self.opacity_mismatch = true;
            }
        }

        fn theme(&self) -> &Theme {
            &self.metrics.theme
        }
    }

    fn arrange_chart<W: Widget>(chart: &mut W, metrics: &TestMetrics, rect: Rect) {
        let mut cache = LayoutCache::new();
        chart.arrange(rect, metrics, &mut cache);
    }

    fn assert_paint_balanced(recorder: &Recorder, outer: Rect) {
        assert!(recorder.clips.is_empty(), "clip stack must be balanced");
        assert!(!recorder.clip_mismatch, "clip pop without matching push");
        assert!(
            recorder.opacity_stack.is_empty(),
            "opacity stack must be balanced"
        );
        assert!(!recorder.opacity_mismatch);
        assert!(
            recorder.clip_pushes >= 1,
            "paint must clip to the widget rect"
        );
        for fill in &recorder.fills {
            assert!(valid_rect(fill.rect), "invalid fill rect: {fill:?}");
            assert!(
                outer.contains_rect(fill.rect),
                "fill escaped the outer rect: {fill:?}"
            );
            assert!(fill.radius.is_finite() && fill.radius >= 0.0);
            assert!(fill.opacity.is_finite() && (0.0..=1.0).contains(&fill.opacity));
            assert!(fill.color.r.is_finite());
            assert!(fill.color.g.is_finite());
            assert!(fill.color.b.is_finite());
            assert!(fill.color.a.is_finite());
        }
        for stroke in &recorder.strokes {
            assert!(valid_rect(stroke.rect), "invalid stroke rect: {stroke:?}");
            assert!(outer.contains_rect(stroke.rect));
            assert!(stroke.width.is_finite() && stroke.width > 0.0);
            assert!(stroke.radius.is_finite() && stroke.radius >= 0.0);
            assert!(stroke.opacity.is_finite() && (0.0..=1.0).contains(&stroke.opacity));
        }
        for (_, origin, _) in &recorder.texts {
            assert!(origin.x.is_finite() && origin.y.is_finite());
        }
    }

    fn render_line(chart: &mut LineChart, metrics: TestMetrics, rect: Rect) -> Recorder {
        arrange_chart(chart, &metrics, rect);
        let mut recorder = Recorder::new(metrics);
        chart.render(&mut recorder);
        assert_paint_balanced(&recorder, rect);
        recorder
    }

    fn render_bar(chart: &mut BarChart, metrics: TestMetrics, rect: Rect) -> Recorder {
        arrange_chart(chart, &metrics, rect);
        let mut recorder = Recorder::new(metrics);
        chart.render(&mut recorder);
        assert_paint_balanced(&recorder, rect);
        recorder
    }

    #[test]
    fn chart_series_constructor_and_color_builder_preserve_data() {
        let series = ChartSeries::new("temperature", [1.0, f64::NAN, 3.0]).color(Color::WHITE);
        assert_eq!(series.label, "temperature");
        assert_eq!(series.values.len(), 3);
        assert!(series.values[1].is_nan());
        assert_eq!(series.color, Some(Color::WHITE));

        assert_eq!(
            series_color(&Theme::DARK, 0, Some(Color::rgba(f32::NAN, 0.0, 0.0, 1.0))),
            Theme::DARK.info_color(),
            "invalid explicit color must fall back to the theme palette"
        );
        assert_eq!(
            series_color(&Theme::DARK, 0, Some(Color::WHITE)),
            Color::WHITE
        );
    }

    #[test]
    fn line_domain_ignores_non_finite_and_includes_explicit_bounds() {
        let chart = LineChart::new("line")
            .series(ChartSeries::new("s", [f64::NAN, 2.0, f64::INFINITY, -1.0]))
            .min(-4.0)
            .max(7.0);
        assert_eq!(chart.domain(), (-4.0, 7.0));

        let reversed = LineChart::new("reversed")
            .series(ChartSeries::new("s", [1.0]))
            .min(8.0)
            .max(-3.0);
        assert_eq!(reversed.domain(), (-3.0, 8.0));

        let only_nonfinite = LineChart::new("empty").series(ChartSeries::new(
            "s",
            [f64::NAN, f64::INFINITY, f64::NEG_INFINITY],
        ));
        assert_eq!(only_nonfinite.domain(), (0.0, 1.0));

        let explicit_only = LineChart::new("explicit").min(-2.0).max(5.0);
        assert_eq!(explicit_only.domain(), (-2.0, 5.0));

        let invalid_hints = LineChart::new("invalid")
            .series(ChartSeries::new("s", [-3.0, 4.0]))
            .min(f64::NAN)
            .max(f64::INFINITY);
        assert_eq!(invalid_hints.domain(), (-3.0, 4.0));
    }

    #[test]
    fn line_domains_are_non_degenerate_for_equal_and_extreme_values() {
        for value in [0.0, 5.0, -7.5, f64::MAX, f64::MIN_POSITIVE] {
            let chart = LineChart::new("equal").series(ChartSeries::new("s", [value, value]));
            let (low, high) = chart.domain();
            assert!(
                low.is_finite() && high.is_finite() && low < high,
                "equal value {value:e} produced degenerate domain ({low}, {high})"
            );
            assert!(low <= value && value <= high);
            let domain = ValueDomain {
                min: low,
                max: high,
            };
            let normalized = domain.normalized(value).expect("value must normalize");
            assert!(normalized.is_finite() && (0.0..=1.0).contains(&normalized));
        }

        let extreme =
            LineChart::new("extreme").series(ChartSeries::new("s", [-f64::MAX, f64::MAX]));
        let (low, high) = extreme.domain();
        assert_eq!((low, high), (-f64::MAX, f64::MAX));
        let domain = ValueDomain {
            min: low,
            max: high,
        };
        assert_eq!(domain.normalized(-f64::MAX), Some(0.0));
        assert_eq!(domain.normalized(f64::MAX), Some(1.0));
        let middle = domain.normalized(0.0).expect("zero must normalize");
        assert!(middle.is_finite() && (middle - 0.5).abs() < 1e-12);
    }

    #[test]
    fn bar_domains_always_include_zero_and_handle_degenerate_ranges() {
        let positive = BarChart::new("positive").series(ChartSeries::new("s", [2.0, 4.0]));
        assert_eq!(positive.domain(), (0.0, 4.0));

        let negative = BarChart::new("negative").series(ChartSeries::new("s", [-4.0, -2.0]));
        assert_eq!(negative.domain(), (-4.0, 0.0));

        let mixed = BarChart::new("mixed").series(ChartSeries::new("s", [-2.0, 3.0]));
        assert_eq!(mixed.domain(), (-2.0, 3.0));

        let equal_positive =
            BarChart::new("equal-positive").series(ChartSeries::new("s", [3.0, 3.0]));
        assert_eq!(equal_positive.domain(), (0.0, 3.0));

        let equal_negative =
            BarChart::new("equal-negative").series(ChartSeries::new("s", [-3.0, -3.0]));
        assert_eq!(equal_negative.domain(), (-3.0, 0.0));

        let charts = [
            BarChart::new("empty"),
            BarChart::new("non-finite").series(ChartSeries::new("s", [f64::NAN, f64::INFINITY])),
            BarChart::new("zero").series(ChartSeries::new("s", [0.0, -0.0])),
        ];
        for chart in charts {
            let (low, high) = chart.domain();
            assert_eq!((low, high), (0.0, 1.0));
            assert!(low.is_finite() && high.is_finite() && low < high);
        }

        let explicit = BarChart::new("explicit")
            .series(ChartSeries::new("s", [1.0]))
            .min(2.0)
            .max(5.0);
        assert_eq!(explicit.domain(), (0.0, 5.0));
    }

    #[test]
    fn measure_respects_constraints_scale_and_typography() {
        let mut cache = LayoutCache::new();
        let metrics = TestMetrics::default();
        let mut chart = LineChart::new("measure");

        assert_eq!(
            chart.measure(
                &metrics,
                Constraints::loose(Size::new(1000.0, 1000.0)),
                &mut cache,
            ),
            Size::new(320.0, 200.0)
        );

        let scaled = TestMetrics {
            scale: 2.0,
            ..TestMetrics::default()
        };
        assert_eq!(
            chart.measure(
                &scaled,
                Constraints::loose(Size::new(2000.0, 2000.0)),
                &mut cache,
            ),
            Size::new(640.0, 400.0)
        );
        assert_eq!(
            chart.measure(
                &metrics,
                Constraints::tight(Size::new(120.0, 80.0)),
                &mut cache,
            ),
            Size::new(120.0, 80.0)
        );

        let styled = TestMetrics {
            styled_line_h: Some(180.0),
            ..TestMetrics::default()
        };
        let mut with_typography = BarChart::new("styled").typography(TypographyStyle::default());
        let measured = with_typography.measure(
            &styled,
            Constraints::loose(Size::new(1000.0, 1000.0)),
            &mut cache,
        );
        assert_eq!(measured.w, 320.0);
        assert_eq!(measured.h, 252.0);
        assert!(measured.w.is_finite() && measured.h.is_finite());

        let invalid_scale = TestMetrics {
            scale: f32::NAN,
            ..TestMetrics::default()
        };
        assert_eq!(
            chart.measure(
                &invalid_scale,
                Constraints::loose(Size::new(1000.0, 1000.0)),
                &mut cache,
            ),
            Size::new(320.0, 200.0)
        );
    }

    #[test]
    fn line_render_clips_all_geometry_and_ignores_non_finite_data() {
        let rect = Rect::new(10.0, 20.0, 300.0, 180.0);
        let mut chart = LineChart::new("line")
            .series(ChartSeries::new("Alpha", [0.0, f64::NAN, 10.0]))
            .series(ChartSeries::new("Beta", [5.0, 5.0]).color(Color::WHITE));
        let recorder = render_line(&mut chart, TestMetrics::default(), rect);

        assert_eq!(recorder.clip_pushes, 2, "outer clip + plot clip expected");
        assert!(recorder
            .fills
            .iter()
            .any(|fill| fill.color == Theme::DARK.info_color()));
        assert!(recorder.fills.iter().any(|fill| fill.color == Color::WHITE));
        assert!(recorder.texts.iter().any(|(text, _, _)| text == "Alpha"));
        assert!(recorder.texts.iter().any(|(text, _, _)| text == "Beta"));
        assert!(
            recorder.texts.len() > 2,
            "legend and tick labels must be drawn"
        );

        let mut empty = LineChart::new("empty");
        let empty_recorder = render_line(&mut empty, TestMetrics::default(), rect);
        let mut all_non_finite = LineChart::new("all-nan").series(
            ChartSeries::new("", [f64::NAN, f64::INFINITY, f64::NEG_INFINITY]).color(Color::WHITE),
        );
        let nan_recorder = render_line(&mut all_non_finite, TestMetrics::default(), rect);
        assert_eq!(
            empty_recorder.fills, nan_recorder.fills,
            "non-finite values must not change any filled geometry"
        );
        assert_eq!(empty_recorder.strokes, nan_recorder.strokes);
        assert_eq!(empty_recorder.texts, nan_recorder.texts);

        let mut extreme =
            LineChart::new("extreme").series(ChartSeries::new("", [-f64::MAX, 0.0, f64::MAX]));
        let extreme_recorder = render_line(&mut extreme, TestMetrics::default(), rect);
        assert_eq!(extreme_recorder.clip_pushes, 2);

        let mut zero = LineChart::new("zero");
        arrange_chart(&mut zero, &TestMetrics::default(), Rect::ZERO);
        let mut zero_recorder = Recorder::new(TestMetrics::default());
        zero.render(&mut zero_recorder);
        assert!(zero_recorder.fills.is_empty());
        assert!(zero_recorder.strokes.is_empty());
        assert!(zero_recorder.clips.is_empty());
        assert!(zero_recorder.opacity_stack.is_empty());
    }

    #[test]
    fn bar_render_draws_bars_ignores_non_finite_and_respects_disabled_opacity() {
        let rect = Rect::new(10.0, 20.0, 300.0, 180.0);
        let custom = Color::rgba(0.2, 0.4, 0.6, 1.0);
        let mut chart = BarChart::new("bars")
            .series(ChartSeries::new("", [2.0, -1.0, 0.0, f64::NAN, 4.0]).color(custom));
        let recorder = render_bar(&mut chart, TestMetrics::default(), rect);
        assert_eq!(recorder.clip_pushes, 2);
        let bar_fills = recorder
            .fills
            .iter()
            .filter(|fill| fill.color == custom)
            .count();
        assert!(
            bar_fills >= 3,
            "three non-zero finite values should produce bars, got {bar_fills}"
        );

        let mut non_finite = BarChart::new("nan-bars").series(
            ChartSeries::new("", [f64::NAN, f64::INFINITY, f64::NEG_INFINITY]).color(custom),
        );
        let nan_recorder = render_bar(&mut non_finite, TestMetrics::default(), rect);
        assert!(
            !nan_recorder.fills.iter().any(|fill| fill.color == custom),
            "non-finite-only series must not draw a bar"
        );

        let mut disabled = BarChart::new("disabled")
            .disabled(true)
            .series(ChartSeries::new("", [1.0, 2.0]).color(custom));
        let disabled_recorder = render_bar(&mut disabled, TestMetrics::default(), rect);
        let disabled_alpha = Theme::DARK.tokens().disabled_alpha();
        assert_eq!(disabled_recorder.opacity_pushes, vec![disabled_alpha]);
        assert!(disabled_recorder
            .fills
            .iter()
            .all(|fill| fill.opacity == disabled_alpha));
        assert!(disabled_recorder
            .strokes
            .iter()
            .all(|stroke| stroke.opacity == disabled_alpha));
    }

    #[test]
    fn semantics_exposes_image_summary_domain_and_disabled_state() {
        let chart = LineChart::new("trend")
            .label("Revenue")
            .series(ChartSeries::new("Q1", [1.0, 2.0, f64::NAN]))
            .series(ChartSeries::new("Q2", [3.0]));
        let semantics = chart.semantics();
        assert_eq!(chart.role(), Role::IMAGE);
        assert_eq!(semantics.label, "Revenue");
        assert_eq!(
            semantics.description,
            "Line chart with 2 series and 3 finite values"
        );
        assert_eq!(semantics.value, "2 series, 3 finite values");
        assert!(semantics.exposed_to_ai);
        assert!(!semantics.disabled);
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "kind" && value == "line"));
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "series" && value == "2"));
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "active_series" && value == "2"));
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "points" && value == "3"));
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "domain_min" && value == "1"));
        assert!(semantics
            .props
            .iter()
            .any(|(key, value)| key == "domain_max" && value == "3"));

        let mut disabled = chart.disabled(true);
        assert!(disabled.is_disabled());
        assert!(disabled.semantics().disabled);
        assert!(disabled.set_disabled(false));
        assert!(!disabled.set_disabled(false));
        assert!(!disabled.is_disabled());

        let bar = BarChart::new("sales").series(ChartSeries::new("Sales", [1.0, 2.0]));
        let bar_semantics = bar.semantics();
        assert_eq!(bar.role(), Role::IMAGE);
        assert_eq!(
            bar_semantics.label, "Sales",
            "missing explicit label falls back to human-readable series names"
        );
        assert_eq!(
            bar_semantics.description,
            "Bar chart with 1 series and 2 finite values"
        );
        assert_eq!(bar_semantics.value, "1 series, 2 finite values");
        assert!(bar_semantics
            .props
            .iter()
            .any(|(key, value)| key == "kind" && value == "bar"));

        let empty = BarChart::new("empty");
        let empty_semantics = empty.semantics();
        assert_eq!(empty_semantics.label, "Bar chart");
        assert_eq!(empty_semantics.value, "no data");
        assert!(empty_semantics.exposed_to_ai);
        assert!(!empty_semantics.description.is_empty());

        let blank_line = LineChart::new("blank")
            .label("   ")
            .series(ChartSeries::new("", [1.0, 2.0]));
        assert_eq!(blank_line.semantics().label, "Line chart");
    }

    #[test]
    fn widget_contract_and_runtime_series_updates_stay_consistent() {
        let flex = FlexItem::fixed(400.0, 240.0);
        let q1 = ChartSeries::new("Q1", [1.0, 2.0, f64::NAN]);
        let q2 = ChartSeries::new("Q2", [3.0]);
        let mut chart = LineChart::new("trend")
            .label("Revenue")
            .flex_item(flex)
            .series(ChartSeries::new("old", [9.0]))
            .series_list([q1.clone(), q2.clone()]);

        assert_eq!(chart.id(), "trend");
        assert_eq!(chart.role(), Role::IMAGE);
        assert_eq!(chart.flex(), flex);
        assert_eq!(
            chart.series_at(0).map(|series| series.label.as_str()),
            Some("Q1")
        );
        assert_eq!(
            chart.series_at(1).map(|series| series.label.as_str()),
            Some("Q2")
        );
        assert!(chart.series_at(2).is_none());
        assert!(
            !chart.set_series([q1, q2]),
            "equivalent NaN data is not a change"
        );

        assert!(chart.replace_series(1, ChartSeries::new("Q2", [7.0, 8.0])));
        assert_eq!(
            chart.series_at(1).map(|series| series.values.clone()),
            Some(vec![7.0, 8.0])
        );
        assert!(!chart.replace_series(1, ChartSeries::new("Q2", [7.0, 8.0])));
        assert!(!chart.replace_series(99, ChartSeries::new("missing", [0.0])));

        assert!(chart.set_min(Some(0.0)));
        assert!(!chart.set_min(Some(0.0)));
        assert!(chart.set_min(None));
        assert!(!chart.set_min(None));
        assert!(chart.set_max(Some(10.0)));
        assert!(!chart.set_max(Some(10.0)));

        assert!(chart.clear_series());
        assert!(chart.series_at(0).is_none());
        assert!(!chart.clear_series());

        assert!(chart.set_disabled(true));
        assert!(!chart.set_disabled(true));
        assert!(chart.set_disabled(false));

        let mut event_ctx = EventCtx::new(None, Size::new(640.0, 480.0));
        assert_eq!(
            chart.event(&mut event_ctx, &UiEvent::Tick),
            EventResult::Ignored
        );
        let rect = Rect::new(1.0, 2.0, 300.0, 180.0);
        arrange_chart(&mut chart, &TestMetrics::default(), rect);
        assert_eq!(chart.rect(), rect);
        assert!(chart
            .as_any_mut()
            .expect("LineChart supports downcast")
            .is::<LineChart>());

        let mut bars = BarChart::new("bars");
        assert_eq!(bars.id(), "bars");
        assert_eq!(bars.role(), Role::IMAGE);
        assert_eq!(bars.series_at(0).map(|series| series.label.as_str()), None);
        assert!(bars
            .as_any_mut()
            .expect("BarChart supports downcast")
            .is::<BarChart>());
    }

    #[test]
    fn segment_clipping_and_number_formatting_stay_finite() {
        let bounds = Rect::new(10.0, 20.0, 100.0, 60.0);
        let outside = LineSegment {
            x0: 0.0,
            y0: 0.0,
            x1: 5.0,
            y1: 5.0,
        };
        assert!(clip_segment_to_rect(outside, bounds).is_none());

        let crossing = LineSegment {
            x0: 0.0,
            y0: 50.0,
            x1: 200.0,
            y1: 50.0,
        };
        let clipped = clip_segment_to_rect(crossing, bounds).expect("segment crosses plot");
        assert!((clipped.x0 - 10.0).abs() < 1e-4);
        assert!((clipped.x1 - 110.0).abs() < 1e-4);
        assert!((clipped.y0 - 50.0).abs() < 1e-4);
        assert!((clipped.y1 - 50.0).abs() < 1e-4);

        let non_finite = LineSegment {
            x0: f32::NAN,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
        };
        assert!(clip_segment_to_rect(non_finite, bounds).is_none());

        let domain = ValueDomain {
            min: -f64::MAX,
            max: f64::MAX,
        };
        let start = domain.normalized(-f64::MAX).expect("start maps");
        let middle = domain.normalized(0.0).expect("middle maps");
        let end = domain.normalized(f64::MAX).expect("end maps");
        assert!(start.is_finite() && start.abs() < 1e-12);
        assert!(middle.is_finite() && (middle - 0.5).abs() < 1e-12);
        assert!(end.is_finite() && (end - 1.0).abs() < 1e-12);
        let interpolated = domain.interpolate(0.5);
        assert!(interpolated.is_finite() && interpolated.abs() < 1e-12);

        assert_eq!(format_chart_number(0.0), "0");
        assert_eq!(format_chart_number(-0.0), "0");
        assert_eq!(format_chart_number(5.0), "5");
        assert_eq!(format_chart_number(12.5), "12.5");
        assert!(format_chart_number(1.0e9).contains('e'));
        assert_eq!(format_chart_number(f64::NAN), "");
    }
}
