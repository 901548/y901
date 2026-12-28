//! # y901-render
//!
//! **平台无关的渲染层**：纯 CPU 光栅化器 + 字形引擎契约 + 自研 TTF 实现。
//!
//! ## 为什么要抽这一层
//!
//! 三个平台的差异只在"窗口 + 事件 + 像素上屏"。渲染本身（矩形/圆角/渐变/字形）
//! 是一模一样的——抽出来之后，X11 与将来的 macOS 只需要写"`present(&[u8])`就行。
//!
//! ## 依赖约束（硬规则）
//!
//! - **不得依赖 `windows-sys`** —— 否则 X11/macOS 端根本编不过；
//! - 只依赖 `y901-ui`（`RenderCtx` 契约）与 `ttf-parser`（纯 Rust）。
//!
//! ## 层次
//!
//! ```text
//! y901-ui      ← RenderCtx / TextMetrics / Theme / Color
//!    ↑
//! y901-render  ← SoftBackend（光栅化） + FontEngine trait + MyFontEngine
//!    ↑                    ↑
//! y901-backend-win32      y901-backend-x11
//! （D3D11 + GDI 上屏）    （X11 上屏）
//! ```

#![deny(missing_docs)]
/// 图像缩放（mipmap 生成与采样）。
pub mod mip;
#[cfg(test)]
mod test_fonts;

/// 图集存储与 LRU 驱逐。
pub mod atlas;
/// 图集压力回归的共享阈值与 JSON 字段契约。
pub mod atlas_pressure;
/// 跨后端共享的 W3C 混合、遮罩与预乘合成本源实现。
pub mod composite;
// 模块自带 `//!` 文档；不要额外加 `///`，否则 intra-doc 链接会按 crate 根作用域解析。
#[doc(hidden)]
pub mod backend_font;
/// 字体管理（加载、指标、字形缓存）。
pub mod font;
/// 自研 TrueType 光栅器（不依赖 DirectWrite）。
pub mod font_engine;
/// 可分离高斯模糊的跨后端采样契约。
pub mod gaussian;
/// 平台无关的 GPU 场景记录层（WebGL2 / GLES3 共用）。
pub mod gpu;
/// 圆角矩形 SDF（与 D3D 着色器逐字对应）。
pub mod sdf;

/// 缺字替身映射（当前只有 U+2212 → '-')。
pub mod font_fallback;

/// 两个渲染后端共享的渲染状态（剪往栈 / 变换栈 / 主题 / 动画）。
pub mod render_state;
/// CPU 光栅后端（SoftBackend）。
pub mod soft;
#[cfg(test)]
mod supersample;
/// **文本 shaping / 双向文本 / 集群**（复杂文本的基础设施，S2）。
///
/// 默认构建只编译方向判定与集群切分；`shaping` feature 打开后才编译 rustybuzz 路径
/// （见 `crates/y901-render/Cargo.toml` 的注释：默认不改变 cell 路径的像素基线）。
pub mod text;

pub use font::{
    ascent_at_size, cell_metrics_for, decoration_width, physical_text_px, strike_through_y,
    DirtyRect, FontEngine, GlyphInfo,
};
pub use font_engine::{
    debug_ascii, default_test_font_path, glyph_geometry, load_font, platform_fallback_paths,
    polygon_area, rasterize_glyph, rasterize_glyph_phased, register_platform_fallback_faces,
    resolve_font_face, resolve_font_path, GlyphBitmap, GlyphGeometry, Line, MyFontEngine,
};
pub use gpu::{
    instances_as_bytes, plan_gpu_render_ops, plan_gpu_render_ops_with_blends,
    plan_gpu_render_ops_with_composites, AtlasDelta, AtlasUpdate, GpuBatch, GpuCanvas,
    GpuFrameMeta, GpuInstance, GpuLayer, GpuLayerComposite, GpuRenderOp, GpuScene, ImageUpload,
    GLSL_SCENE_FRAGMENT, GLSL_SCENE_VERTEX,
};
pub use soft::SoftBackend;
pub use text::{GlyphKey, ShapedGlyph, ShapedRun};
