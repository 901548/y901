//! 几何原语。全部用 f32 逻辑像素，DPI 缩放由后端在变换里处理。

#[derive(Clone, Copy, Debug, Default, PartialEq)]
/// 应用层座标：（x, y）以客户区左上角为原点。为什么与 Size 分开：位置和尺寸的语义不同，混用会让布局代码难读。
pub struct Pos {
    /// X 坐标（像素）。
    pub x: f32,
    /// Y 坐标（像素）。
    pub y: f32,
}

impl Pos {
    /// 构造一个点。
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
/// 尺寸。为什么不用（w, h）元组：尺寸会被四处传递（测量/布局/裁剪/缓存），命名字段比 .0/.1 安全。
pub struct Size {
    /// 宽。
    pub w: f32,
    /// 高。
    pub h: f32,
}

impl Size {
    /// 零尺寸；作为「尚未布局」的初始值。
    pub const ZERO: Size = Size { w: 0.0, h: 0.0 };

    /// 构造一个尺寸。
    pub const fn new(w: f32, h: f32) -> Self {
        Self { w, h }
    }

    /// 逐轴取较大值；容器求内容包围盒时用。
    pub fn max(self, other: Size) -> Size {
        Size::new(self.w.max(other.w), self.h.max(other.h))
    }

    /// 逐轴取较小值；求两个约束的交集时用。
    pub fn min(self, other: Size) -> Size {
        Size::new(self.w.min(other.w), self.h.min(other.h))
    }
}

/// 轴对齐矩形：左上角 + 尺寸。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// 矩形左上角 X。
    pub x: f32,
    /// 矩形左上角 Y。
    pub y: f32,
    /// 宽；可以为 0（空矩形），负值视为空。
    pub w: f32,
    /// 高。
    pub h: f32,
}

impl Rect {
    /// 零矩形；`is_empty()` 为真，用于「尚未布局「。
    pub const ZERO: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    };

    /// 构造一个矩形。
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// 以原点为左上角、给定尺寸的矩形。
    pub const fn from_size(size: Size) -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: size.w,
            h: size.h,
        }
    }

    /// 右边界 = x + w（**不含**）；半开区间避免相邻区域重叠。
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    /// 下边界 = y + h（不含）。
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// 转成尺寸。
    pub fn size(&self) -> Size {
        Size::new(self.w, self.h)
    }

    /// 点是否在矩形内（右/下边界不含）。命中测试与裁剪都用这一套语义。
    pub fn contains(&self, p: Pos) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// 是否完全包含另一个矩形（边界相等也算包含）。
    ///
    /// 用途：脏区合并（被包含就不用再添加；包含了别人就删掉别人）。
    pub fn contains_rect(&self, other: Rect) -> bool {
        if other.is_empty() {
            return true;
        }
        if self.is_empty() {
            return false;
        }
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    /// 求交集；不相交时返回空矩形（而不是 panic）。
    pub fn intersect(&self, other: Rect) -> Rect {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        Rect::new(x, y, (r - x).max(0.0), (b - y).max(0.0))
    }

    /// 是否为空（宽或高 ≤ 0）。
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    /// 两个矩形的并集（包围盒）。空矩形按"不参与"处理。
    ///
    /// 返回：覆盖两者的最小矩形；两者都为空时返回空矩形。
    /// 用途：控件收缩/滚动时，旧区域和新区域**都要重绘**，
    /// 只重绘新区域会留下旧内容的残影。
    pub fn union(&self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    /// 按四边内缩；内缩后可能为空，调用方需自行判断。
    pub fn inset(&self, edges: Edges) -> Rect {
        Rect::new(
            self.x + edges.left,
            self.y + edges.top,
            (self.w - edges.left - edges.right).max(0.0),
            (self.h - edges.top - edges.bottom).max(0.0),
        )
    }
}

/// 四边内边距。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edges {
    /// 上边距。
    pub top: f32,
    /// 右边距。
    pub right: f32,
    /// 下边距。
    pub bottom: f32,
    /// 左边距。
    pub left: f32,
}

impl Edges {
    /// 零边距。
    pub const ZERO: Edges = Edges {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    /// 四边相等。
    pub const fn all(v: f32) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    /// 水平/垂直各一个值。
    pub const fn symmetric(h: f32, v: f32) -> Self {
        Self {
            top: v,
            right: h,
            bottom: v,
            left: h,
        }
    }

    /// 水平总占用（左+右）；计算子控件可用宽度时用。
    pub fn horizontal(&self) -> f32 {
        self.left + self.right
    }

    /// 垂直总占用（上+下）。
    pub fn vertical(&self) -> f32 {
        self.top + self.bottom
    }
}

/// 二维仿射变换矩阵。
///
/// 采用二维齐次坐标约定：
///
/// ```text
/// | a  c  tx |   | x |   | a*x + c*y + tx |
/// | b  d  ty | * | y | = | b*x + d*y + ty |
/// | 0  0   1 |   | 1 |   |       1         |
/// ```
///
/// 这与屏幕坐标系（x 向右、y 向下）一致：正角度旋转会把 +x 转向 +y，视觉上
/// 为顺时针。该类型只描述几何；图层隔离与采样由渲染后端实现。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine2D {
    /// 矩阵第一行第一列（x 轴主缩放/旋转项）。
    pub a: f32,
    /// 矩阵第二行第一列（x 对 y 的贡献）。
    pub b: f32,
    /// 矩阵第一行第二列（y 对 x 的贡献）。
    pub c: f32,
    /// 矩阵第二行第二列（y 轴主缩放/旋转项）。
    pub d: f32,
    /// x 方向平移。
    pub tx: f32,
    /// y 方向平移。
    pub ty: f32,
}

impl Default for Affine2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2D {
    /// 恒等变换。
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    /// 直接从矩阵分量构造。
    pub const fn new(a: f32, b: f32, c: f32, d: f32, tx: f32, ty: f32) -> Self {
        Self { a, b, c, d, tx, ty }
    }

    /// 纯平移。
    pub const fn translation(dx: f32, dy: f32) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, dx, dy)
    }

    /// 以原点为中心的独立轴缩放。
    pub const fn scale(sx: f32, sy: f32) -> Self {
        Self::new(sx, 0.0, 0.0, sy, 0.0, 0.0)
    }

    /// 以原点为中心旋转 `radians` 弧度（屏幕坐标下正值为视觉顺时针）。
    pub fn rotation(radians: f32) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self::new(cos, sin, -sin, cos, 0.0, 0.0)
    }

    /// 绕 `origin` 旋转。
    pub fn rotation_about(radians: f32, origin: Pos) -> Self {
        Self::translation(-origin.x, -origin.y)
            .then(Self::rotation(radians))
            .then(Self::translation(origin.x, origin.y))
    }

    /// 以原点为中心的错切；`kx` 让 x 随 y 偏移，`ky` 让 y 随 x 偏移。
    pub const fn skew(kx: f32, ky: f32) -> Self {
        Self::new(1.0, ky, kx, 1.0, 0.0, 0.0)
    }

    /// 以 `origin` 为中心按 `scale` 均匀缩放。
    ///
    /// 该构造与 [`crate::RenderCtx::push_transform`] 的旧语义逐项一致：
    /// `p' = origin + (p - origin) * scale`。
    pub fn uniform_scale_about(origin: Pos, scale: f32) -> Self {
        Self::new(
            scale,
            0.0,
            0.0,
            scale,
            origin.x * (1.0 - scale),
            origin.y * (1.0 - scale),
        )
    }

    /// 所有分量是否为有限值。
    pub fn is_finite(&self) -> bool {
        self.a.is_finite()
            && self.b.is_finite()
            && self.c.is_finite()
            && self.d.is_finite()
            && self.tx.is_finite()
            && self.ty.is_finite()
    }

    /// 线性部分行列式。
    pub fn determinant(&self) -> f32 {
        self.a * self.d - self.b * self.c
    }

    /// 是否存在数值上可靠的可逆矩阵。
    ///
    /// 非有限矩阵或行列式绝对值不超过 `1e-12` 时返回 `None`，调用方应按
    /// fail closed 处理，而不是生成发散坐标。
    pub fn inverse(&self) -> Option<Self> {
        if !self.is_finite() {
            return None;
        }
        let det = self.determinant();
        if !det.is_finite() || det.abs() <= 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        let a = self.d * inv;
        let b = -self.b * inv;
        let c = -self.c * inv;
        let d = self.a * inv;
        let tx = -(a * self.tx + c * self.ty);
        let ty = -(b * self.tx + d * self.ty);
        let result = Self::new(a, b, c, d, tx, ty);
        result.is_finite().then_some(result)
    }

    /// 组合变换：先应用 `self`，再应用 `next`。
    ///
    /// 即 `p' = next(self(p))`。按此顺序链式调用符合阅读方向：
    /// `translation(...).then(rotation(...))` 表示先平移后旋转。
    pub fn then(self, next: Self) -> Self {
        Self::new(
            next.a * self.a + next.c * self.b,
            next.b * self.a + next.d * self.b,
            next.a * self.c + next.c * self.d,
            next.b * self.c + next.d * self.d,
            next.a * self.tx + next.c * self.ty + next.tx,
            next.b * self.tx + next.d * self.ty + next.ty,
        )
    }

    /// 变换一个点。
    pub fn transform_point(&self, point: Pos) -> Pos {
        Pos::new(
            self.a * point.x + self.c * point.y + self.tx,
            self.b * point.x + self.d * point.y + self.ty,
        )
    }

    /// 变换矩形的四个角并返回其轴对齐包围盒。
    ///
    /// 输入非有限、空矩形、或任一变换结果非有限时返回 `None`。
    pub fn transform_rect_bounds(&self, rect: Rect) -> Option<Rect> {
        if !self.is_finite()
            || !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.is_empty()
        {
            return None;
        }
        let corners = [
            self.transform_point(Pos::new(rect.x, rect.y)),
            self.transform_point(Pos::new(rect.right(), rect.y)),
            self.transform_point(Pos::new(rect.x, rect.bottom())),
            self.transform_point(Pos::new(rect.right(), rect.bottom())),
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for point in corners {
            if !point.x.is_finite() || !point.y.is_finite() {
                return None;
            }
            min_x = min_x.min(point.x);
            min_y = min_y.min(point.y);
            max_x = max_x.max(point.x);
            max_y = max_y.max(point.y);
        }
        let result = Rect::new(min_x, min_y, max_x - min_x, max_y - min_y);
        (result.right().is_finite() && result.bottom().is_finite()).then_some(result)
    }
}

/// 把一个弹层（菜单/浮层）摆在锚点旁，**不选出父边界**。
///
/// 输入：`anchor`（触发控件的屏幕矩形）、`size`（弹层尺寸）、
/// `bounds`（允许的父区域）。
/// 返回：弹层应放的矩形。
///
/// 规则：
/// 1. 默认贴在锚点**下方**、左对齐；
/// 2. 下方放不下 → **向上翻转**（放在锚点上方）；
/// 3. 右侧放不下 → **向左平移**；
/// 4. 仍然超出父边界 → 夹到边界内（宁可贴边也不能超出）。
///
/// 为什么要抽成纯函数：命中矩形必须与绘制矩形**完全一致**，
/// 否则会出现"看不见但理论上可点"的区域；把摆放逻辑独立出来可以单测。
pub fn place_popup(anchor: Rect, size: Size, bounds: Rect) -> Rect {
    let w = size.w.min(bounds.w.max(0.0));
    let h = size.h.min(bounds.h.max(0.0));

    // 横向：先左对齐，放不下再左移，最后夹到边界
    let mut x = anchor.x;
    if x + w > bounds.right() {
        x = anchor.right() - w;
    }
    if x < bounds.x {
        x = bounds.x;
    }
    if x + w > bounds.right() {
        x = bounds.right() - w;
    }

    // 纵向：先在下方，放不下翻到上方，再夹到边界
    let mut y = anchor.bottom();
    if y + h > bounds.bottom() {
        y = anchor.y - h;
    }
    if y < bounds.y {
        y = bounds.y;
    }
    if y + h > bounds.bottom() {
        y = bounds.bottom() - h;
    }

    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod affine_tests {
    use super::{Affine2D, Pos, Rect};

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-5
    }

    #[test]
    fn identity_and_uniform_scale_match_legacy_transform_semantics() {
        let p = Pos::new(3.0, -2.0);
        assert_eq!(Affine2D::IDENTITY.transform_point(p), p);
        let scale = Affine2D::uniform_scale_about(Pos::new(8.0, 4.0), 2.0);
        let mapped = scale.transform_point(p);
        assert!(close(mapped.x, 8.0 + (3.0 - 8.0) * 2.0));
        assert!(close(mapped.y, 4.0 + (-2.0 - 4.0) * 2.0));
    }

    #[test]
    fn rotation_matches_screen_clockwise_coordinates() {
        let rotated = Affine2D::rotation(std::f32::consts::FRAC_PI_2);
        let p = rotated.transform_point(Pos::new(1.0, 0.0));
        assert!(close(p.x, 0.0) && close(p.y, 1.0));
    }

    #[test]
    fn then_composes_in_application_order() {
        let transform = Affine2D::translation(10.0, 0.0).then(Affine2D::scale(2.0, 3.0));
        let p = transform.transform_point(Pos::new(1.0, 2.0));
        assert!(close(p.x, 22.0) && close(p.y, 6.0));
    }

    #[test]
    fn inverse_round_trips_points_and_rejects_singular_matrices() {
        let transform = Affine2D::rotation_about(0.7, Pos::new(12.0, -3.0))
            .then(Affine2D::scale(1.5, 0.75))
            .then(Affine2D::translation(4.0, 9.0));
        let inverse = transform.inverse().expect("非奇异矩阵必须可逆");
        let original = Pos::new(17.0, 5.0);
        let roundtrip = inverse.transform_point(transform.transform_point(original));
        assert!(close(roundtrip.x, original.x) && close(roundtrip.y, original.y));
        assert!(Affine2D::scale(0.0, 1.0).inverse().is_none());
        assert!(Affine2D::new(f32::NAN, 0.0, 0.0, 1.0, 0.0, 0.0)
            .inverse()
            .is_none());
    }

    #[test]
    fn transformed_rect_returns_axis_aligned_aabb() {
        let rect = Rect::new(0.0, 0.0, 10.0, 20.0);
        let rotated = Affine2D::rotation(std::f32::consts::FRAC_PI_2)
            .transform_rect_bounds(rect)
            .expect("旋转后的包围盒");
        assert!(close(rotated.x, -20.0));
        assert!(close(rotated.y, 0.0));
        assert!(close(rotated.w, 20.0));
        assert!(close(rotated.h, 10.0));
        assert!(Affine2D::scale(1.0, 1.0)
            .transform_rect_bounds(Rect::ZERO)
            .is_none());
    }
}
