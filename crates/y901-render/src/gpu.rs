//! 平台无关的 GPU 场景记录层。
//!
//! 本模块把 `RenderCtx` 的绘制调用转换成与 D3D11 后端同布局的实例流，
//! 并负责字形图集脏区、图片纹理引用计数与按纹理切分批次。它不包含任何
//! OpenGL / WebGL / D3D 类型：WebGL2 与 X11 EGL 共用这一份场景语义。
//!
//! 文本度量与字形光栅化仍由 [`SoftBackend`] 持有的 [`FontEngine`] 完成。
//! [`GpuCanvas`] 只借用该引擎，因此同一棵树在 CPU 回退与 GPU 路径上的
//! 字体、字号、基线和换行结果来自同一份实现。

use std::collections::HashMap;
use std::sync::Arc;

use y901_ui::image::{ImageStyle, TextureId};
use y901_ui::theme::Theme;
use y901_ui::{
    Color, FontGeneration, FontMetrics, Pos, Rect, RenderCtx, ShapedLineLayout, ShapedLineMetrics,
    Size, TextDirection, TextMetrics, TextRun, TextStyle,
};

use crate::font::{glyph_top, strike_through_y, DirtyRect, FontEngine};
use crate::render_state::RenderState;
use crate::soft::SoftBackend;

/// WebGL2 / GLES3 共用的实例化场景顶点着色器。
///
/// 每个实例画 6 个顶点（两个三角形），实例数据是 6 个 `vec4`，共 96 字节。
pub const GLSL_SCENE_VERTEX: &str = r#"#version 300 es
layout(location = 0) in vec4 a_pos_size;
layout(location = 1) in vec4 a_uv;
layout(location = 2) in vec4 a_color;
layout(location = 3) in vec4 a_color_end;
layout(location = 4) in vec4 a_gradient;
layout(location = 5) in vec4 a_params;

uniform vec2 u_viewport;

out vec2 v_uv;
out vec4 v_color;
out vec4 v_color_end;
out vec4 v_gradient;
out vec4 v_params;
out vec2 v_local;
out vec2 v_size;
out float v_solid;

const vec2 kCorners[6] = vec2[6](
    vec2(0.0, 0.0),
    vec2(1.0, 0.0),
    vec2(0.0, 1.0),
    vec2(1.0, 0.0),
    vec2(1.0, 1.0),
    vec2(0.0, 1.0)
);

void main() {
    vec2 corner = kCorners[gl_VertexID % 6];
    vec2 pixel = a_pos_size.xy + corner * a_pos_size.zw;
    vec2 ndc = vec2(
        pixel.x / u_viewport.x * 2.0 - 1.0,
        1.0 - pixel.y / u_viewport.y * 2.0
    );
    v_uv = a_uv.xy + corner * (a_uv.zw - a_uv.xy);
    v_color = a_color;
    v_color_end = a_color_end;
    v_gradient = a_gradient;
    v_params = a_params;
    v_local = corner;
    v_size = a_pos_size.zw;
    v_solid = (a_uv.x == a_uv.z && a_uv.y == a_uv.w) ? 1.0 : 0.0;
    gl_Position = vec4(ndc, 0.0, 1.0);
}
"#;

/// WebGL2 / GLES3 共用的实例化场景片元着色器。
///
/// 纯色、SDF 圆角/描边、渐变、字形图集与图片纹理都在这里分支。
pub const GLSL_SCENE_FRAGMENT: &str = r#"#version 300 es
precision highp float;

uniform sampler2D u_atlas;
uniform sampler2D u_image;
uniform float u_gamma;
uniform int u_image_mode;

in vec2 v_uv;
in vec4 v_color;
in vec4 v_color_end;
in vec4 v_gradient;
in vec4 v_params;
in vec2 v_local;
in vec2 v_size;
in float v_solid;

out vec4 out_color;

void main() {
    float sdf_cov = 1.0;
    if (v_params.x > 0.0 || v_params.z > 0.0) {
        vec2 half_size = v_size * 0.5;
        vec2 p = v_local * v_size - half_size;
        float r = clamp(v_params.x, 0.0, min(half_size.x, half_size.y));
        vec2 q = abs(p) - half_size + r;
        float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
        float soft = max(v_params.y, 0.001);
        if (v_params.z > 0.0) {
            float w = v_params.z;
            sdf_cov = clamp(0.5 - (abs(d) - w * 0.5) / soft, 0.0, 1.0);
        } else {
            sdf_cov = clamp(0.5 - d / soft, 0.0, 1.0);
        }
        if (sdf_cov <= 0.0) {
            discard;
        }
    }

    if (u_image_mode != 0) {
        vec4 tex = texture(u_image, v_uv);
        float a = v_color.a * tex.a;
        out_color = vec4(v_color.rgb * tex.rgb * a, a) * v_params.w;
        return;
    }
    if (v_gradient.z > 0.5) {
        vec2 px = v_local * v_size;
        float t = clamp(dot(px, v_gradient.xy) + v_gradient.w, 0.0, 1.0);
        vec4 c = mix(v_color, v_color_end, t);
        out_color = vec4(c.rgb * c.a, c.a) * sdf_cov * v_params.w;
        return;
    }
    if (v_solid > 0.5) {
        out_color = vec4(v_color.rgb * v_color.a, v_color.a) * sdf_cov * v_params.w;
        return;
    }
    vec3 cov = clamp(texture(u_atlas, v_uv).rgb, 0.0, 1.0);
    cov = pow(cov, vec3(u_gamma));
    float a = v_color.a * dot(cov, vec3(1.0 / 3.0));
    out_color = vec4(v_color.rgb * v_color.a * cov, a) * sdf_cov * v_params.w;
}
"#;

/// 一个 GPU 绘制实例（轴对齐四边形）。
///
/// 字段顺序与 D3D11 后端的 `Instance` 完全一致：96 字节 = 24 个 `f32`。
/// WebGL2 / GLES3 后端按 6 个 `vec4` 属性读取它。
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuInstance {
    /// 左上角像素坐标。
    pub pos: [f32; 2],
    /// 像素尺寸。
    pub size: [f32; 2],
    /// 图集 UV 矩形 `[u0, v0, u1, v1]`；`xy == zw` 表示纯色/渐变。
    pub uv_rect: [f32; 4],
    /// 主色（渐变起点、字形颜色）。
    pub color: [f32; 4],
    /// 渐变终点色。
    pub color_end: [f32; 4],
    /// `(dir.x, dir.y, mode, offset)`；mode=1 表示线性渐变。
    pub gradient: [f32; 4],
    /// `(radius, softness, stroke_width, opacity)`。
    pub params: [f32; 4],
}

const _: () = assert!(core::mem::size_of::<GpuInstance>() == 96);

/// 把连续实例直接暴露为 GLES3 / WebGL2 可上传的字节视图。
///
/// `GpuInstance` 是 `#[repr(C)]` 且只含 `f32`，编译期断言保证布局为 96 字节。
/// 返回的字节按主机端字节序排列，与 `glBufferData` / `bufferData` 的原生浮点
/// 布局一致；本函数不复制、不分配。
pub fn instances_as_bytes(instances: &[GpuInstance]) -> &[u8] {
    // SAFETY: `GpuInstance` 的字段全是已初始化的 `f32`，没有引用、指针或无效位模式；
    // `repr(C)` + 96 字节断言保证切片是连续的 24 个 `f32`。`u8` 对齐要求为 1，
    // 因此从实例切片起始地址按字节读取整个切片是合法的，且返回生命周期受入参约束。
    unsafe {
        core::slice::from_raw_parts(
            instances.as_ptr().cast::<u8>(),
            core::mem::size_of_val(instances),
        )
    }
}

impl GpuInstance {
    /// 纯色或字形实例。
    pub fn solid(pos: [f32; 2], size: [f32; 2], uv_rect: [f32; 4], color: [f32; 4]) -> Self {
        Self {
            pos,
            size,
            uv_rect,
            color,
            color_end: color,
            gradient: [0.0, 0.0, 0.0, 0.0],
            params: [0.0, 1.0, 0.0, 1.0],
        }
    }

    /// 圆角矩形实例。
    pub fn round_rect(pos: [f32; 2], size: [f32; 2], color: [f32; 4], radius: f32) -> Self {
        let r = radius.clamp(0.0, size[0].min(size[1]) * 0.5);
        let mut inst = Self::solid(pos, size, [0.0; 4], color);
        inst.params = [r, 1.0, 0.0, 1.0];
        inst
    }

    /// 圆角 + 线性渐变实例。
    pub fn gradient_round_rect(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
        radius: f32,
    ) -> Self {
        let mut inst = Self::gradient_rect(pos, size, from, to, dir);
        let r = radius.clamp(0.0, size[0].min(size[1]) * 0.5);
        inst.params = [r, 1.0, 0.0, 1.0];
        inst
    }

    /// 圆角描边实例。
    pub fn round_stroke(
        pos: [f32; 2],
        size: [f32; 2],
        color: [f32; 4],
        width: f32,
        radius: f32,
    ) -> Self {
        let r = radius.clamp(0.0, size[0].min(size[1]) * 0.5);
        let mut inst = Self::solid(pos, size, [0.0; 4], color);
        inst.params = [r, 1.0, width.max(0.0), 1.0];
        inst
    }

    /// 线性渐变实例。
    pub fn gradient_rect(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
    ) -> Self {
        Self::gradient_rect_with_basis(pos, size, pos, size, from, to, dir)
    }

    fn gradient_rect_with_basis(
        pos: [f32; 2],
        size: [f32; 2],
        basis_pos: [f32; 2],
        basis_size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
    ) -> Self {
        let len2 = dir[0] * dir[0] + dir[1] * dir[1];
        if len2 <= f32::EPSILON
            || size[0] <= 0.0
            || size[1] <= 0.0
            || basis_size[0] <= 0.0
            || basis_size[1] <= 0.0
        {
            return Self::solid(pos, size, [0.0; 4], from);
        }
        let mut t_min = f32::MAX;
        let mut t_max = f32::MIN;
        for (cx, cy) in [
            (0.0, 0.0),
            (basis_size[0], 0.0),
            (0.0, basis_size[1]),
            (basis_size[0], basis_size[1]),
        ] {
            let t = (cx * dir[0] + cy * dir[1]) / len2;
            t_min = t_min.min(t);
            t_max = t_max.max(t);
        }
        let span = t_max - t_min;
        if span <= f32::EPSILON {
            return Self::solid(pos, size, [0.0; 4], from);
        }
        let gx = dir[0] / (len2 * span);
        let gy = dir[1] / (len2 * span);
        let offset_x = pos[0] - basis_pos[0];
        let offset_y = pos[1] - basis_pos[1];
        Self {
            pos,
            size,
            uv_rect: [0.0; 4],
            color: from,
            color_end: to,
            gradient: [gx, gy, 1.0, offset_x * gx + offset_y * gy - t_min / span],
            params: [0.0, 1.0, 0.0, 0.0],
        }
    }
}

/// 图集脏矩形（像素坐标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasUpdate {
    /// 左上角 X。
    pub x: u32,
    /// 左上角 Y。
    pub y: u32,
    /// 宽。
    pub w: u32,
    /// 高。
    pub h: u32,
}

impl AtlasUpdate {
    fn from_dirty(d: DirtyRect) -> Self {
        Self {
            x: d.x,
            y: d.y,
            w: d.width,
            h: d.height,
        }
    }

    /// 脏区是否非空且完全落在 `atlas_size × atlas_size` 内。
    ///
    /// 字体引擎的脏区理论上天然合法，但 GPU 上传会直接把它变成
    /// `texSubImage2D` 的偏移/尺寸；跨后端统一在这里做边界判定，
    /// 避免某个后端的越界或 0 尺寸更新污染 GL/D3D 状态。
    pub fn is_in_bounds(self, atlas_size: u32) -> bool {
        self.w > 0
            && self.h > 0
            && self.x < atlas_size
            && self.y < atlas_size
            && self
                .x
                .checked_add(self.w)
                .is_some_and(|right| right <= atlas_size)
            && self
                .y
                .checked_add(self.h)
                .is_some_and(|bottom| bottom <= atlas_size)
    }
}

/// 一帧的字形图集增量快照。
///
/// **唯一生产入口**是 [`AtlasDelta::commit`]：它从 `FontEngine` 消耗一次脏区，
/// 过滤非法矩形，并把"覆盖整张图集"归一化为 `reset = true`。
/// 后端不得再调用 `take_dirty()`，也不得重新排序、合并或过滤已经提交的矩形。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AtlasDelta {
    /// 图集边长（像素）。
    pub size: u32,
    /// 是否整张重建；为 `true` 时必须忽略 `updates`。
    pub reset: bool,
    /// 本帧需要上传的脏矩形，顺序与字体引擎产出顺序一致。
    pub updates: Vec<AtlasUpdate>,
}

impl AtlasDelta {
    /// 从字体引擎提交本帧图集增量。
    ///
    /// 这是**唯一**允许调用 [`FontEngine::take_dirty`] 的入口。调用一次后，
    /// 同一引擎的脏区队列即为空；下一帧必须重新光栅化才会产生新脏区。
    pub fn commit(font: &mut dyn FontEngine) -> Self {
        let (reset, dirty) = font.take_dirty();
        let size = font.atlas_size();
        Self::from_parts(
            size,
            reset,
            dirty.into_iter().map(AtlasUpdate::from_dirty).collect(),
        )
    }

    /// 从已有矩形构造并归一化。
    ///
    /// 规则：
    /// - `reset = true` 时清空 `updates`；
    /// - 过滤零尺寸、越界和 `u32::MAX` 溢出的矩形；
    /// - 唯一一条覆盖整张图集的矩形归一化为 `reset = true`；
    /// - 其余情况保留原有顺序。
    pub fn from_parts(size: u32, reset: bool, mut updates: Vec<AtlasUpdate>) -> Self {
        if reset {
            updates.clear();
        } else {
            updates.retain(|update| update.is_in_bounds(size));
            if updates.len() == 1 {
                let only = updates[0];
                if only.x == 0 && only.y == 0 && only.w == size && only.h == size {
                    return Self {
                        size,
                        reset: true,
                        updates: Vec::new(),
                    };
                }
            }
        }
        Self {
            size,
            reset,
            updates,
        }
    }
}

/// 本帧新建或需要重新上传的图片纹理。
#[derive(Clone, Debug)]
pub struct ImageUpload {
    /// 后端分配的稳定纹理 id（从 1 开始）。
    pub id: u64,
    /// 宽。
    pub width: u32,
    /// 高。
    pub height: u32,
    /// RGBA8 像素。`Arc` 让上传记录与场景内部存储共享，不复制图像。
    pub rgba: Arc<[u8]>,
}

/// 一帧的 GPU 元数据，由 [`GpuScene::finish`] 产出。
#[derive(Clone, Debug, Default)]
pub struct GpuFrameMeta {
    /// 图集边长（像素）。
    pub atlas_size: u32,
    /// 图集是否整张重建（字体切换 / 上下文恢复）。
    pub atlas_reset: bool,
    /// 本帧需要上传的图集脏区。
    pub atlas_updates: Vec<AtlasUpdate>,
    /// 本帧新建或需要重传的图片纹理。
    pub image_uploads: Vec<ImageUpload>,
    /// 本帧释放的图片纹理 id。
    pub released_images: Vec<u64>,
    /// 本帧实例数（诊断）。
    pub instance_count: usize,
}

/// 按纹理切分后的绘制批次。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuBatch {
    /// 起始实例下标。
    pub start: u32,
    /// 实例数量。
    pub count: u32,
    /// `None` = 字形图集；`Some(id)` = 图片纹理。
    pub image: Option<u64>,
}

struct ImageTexture {
    width: u32,
    height: u32,
    rgba: Arc<[u8]>,
    refs: u32,
}

/// GPU 场景状态：实例流、图集脏区、图片纹理与裁剪/变换/透明度栈。
pub struct GpuScene {
    viewport: Size,
    instances: Vec<GpuInstance>,
    image_marks: Vec<(usize, usize, u64)>,
    images: HashMap<u64, ImageTexture>,
    next_texture: u64,
    pending_uploads: Vec<u64>,
    pending_releases: Vec<u64>,
    force_reupload: bool,
    state: RenderState,
    clear_color: Color,
    frame: u64,
}

impl GpuScene {
    /// 新建空场景。默认主题与软后端一致（`DARK`）。
    pub fn new(theme: Option<Theme>) -> Self {
        Self {
            viewport: Size::new(0.0, 0.0),
            instances: Vec::new(),
            image_marks: Vec::new(),
            images: HashMap::new(),
            next_texture: 0,
            pending_uploads: Vec::new(),
            pending_releases: Vec::new(),
            force_reupload: false,
            state: RenderState::new(theme.unwrap_or(Theme::DARK)),
            clear_color: Color::rgba(0.02, 0.02, 0.03, 1.0),
            frame: 0,
        }
    }

    /// 设置逻辑视口尺寸（设备像素）。平台层每次布局后调用。
    pub fn set_viewport(&mut self, width: u32, height: u32) {
        self.viewport = Size::new(width.max(1) as f32, height.max(1) as f32);
    }

    /// 当前视口。
    pub fn viewport(&self) -> Size {
        self.viewport
    }

    /// 清屏色。与 `SoftBackend` 的固定清屏色保持一致。
    pub fn clear_color(&self) -> Color {
        self.clear_color
    }

    /// 当前主题。
    pub fn theme(&self) -> &Theme {
        self.state.theme()
    }

    /// 切换主题。
    pub fn set_theme(&mut self, theme: Theme) {
        self.state.set_theme(theme);
    }

    /// 本帧实例。
    pub fn instances(&self) -> &[GpuInstance] {
        &self.instances
    }

    /// 按图片纹理切分的绘制批次；调用方必须按顺序提交，不能重排。
    pub fn batches(&self) -> Vec<GpuBatch> {
        self.batches_iter().collect()
    }

    /// 与 [`Self::batches`] 语义相同，但不分配批次 `Vec`。
    ///
    /// 后端每帧都要遍历批次；列表页/图片页的批次数量可能随图片数量增长，
    /// 热路径不应为了这段只读序列额外分配。顺序仍是严格的实例提交顺序：
    /// 图集 gap → 图片批次 → 图集 gap …
    pub fn batches_iter(&self) -> impl Iterator<Item = GpuBatch> + '_ {
        let marks = &self.image_marks;
        let instance_count = self.instances.len();
        let mut cursor = 0usize;
        let mut mark_index = 0usize;
        std::iter::from_fn(move || {
            while mark_index < marks.len() {
                let (start, count, id) = marks[mark_index];
                if start > cursor {
                    let batch = GpuBatch {
                        start: cursor as u32,
                        count: (start - cursor) as u32,
                        image: None,
                    };
                    cursor = start;
                    return Some(batch);
                }
                mark_index += 1;
                let end = start.saturating_add(count).max(cursor);
                cursor = end;
                if count > 0 {
                    return Some(GpuBatch {
                        start: start as u32,
                        count: count as u32,
                        image: Some(id),
                    });
                }
            }
            if cursor < instance_count {
                let batch = GpuBatch {
                    start: cursor as u32,
                    count: (instance_count - cursor) as u32,
                    image: None,
                };
                cursor = instance_count;
                return Some(batch);
            }
            None
        })
    }

    /// 某个批次对应的实例切片。
    ///
    /// GLES3 / WebGL2 的 `drawArraysInstanced` 没有 D3D11 的 `StartInstance`
    /// 参数；后端必须先把该批次实例上传到 buffer 起点，再按切片长度绘制。
    /// 这里统一做边界收敛，避免后端自行算 `start + count` 时越界。
    pub fn batch_instances(&self, batch: GpuBatch) -> &[GpuInstance] {
        let start = batch.start as usize;
        let end = start
            .saturating_add(batch.count as usize)
            .min(self.instances.len());
        self.instances.get(start..end).unwrap_or(&[])
    }

    /// 某张图片纹理的尺寸与 RGBA 像素。
    pub fn image(&self, id: u64) -> Option<(u32, u32, &[u8])> {
        self.images
            .get(&id)
            .map(|t| (t.width, t.height, t.rgba.as_ref()))
    }

    /// 所有仍存活的图片 id。
    pub fn live_images(&self) -> Vec<u64> {
        self.images.keys().copied().collect()
    }

    /// 请求下一帧重新上传全部图片纹理（GPU 上下文恢复后调用）。
    pub fn request_image_reupload_all(&mut self) {
        self.force_reupload = true;
    }

    /// 开始一帧：清空实例、清空逐帧状态栈，并压入视口基座裁剪。
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.instances.clear();
        self.image_marks.clear();
        self.state.clear_frame_stacks();
        self.state
            .push_clip(Rect::new(0.0, 0.0, self.viewport.w, self.viewport.h));
    }

    fn push_instance(&mut self, mut inst: GpuInstance) {
        inst.params[3] = self.state.current_opacity();
        self.instances.push(inst);
    }

    fn push_image_instance(&mut self, inst: GpuInstance, image: u64) {
        let start = self.instances.len();
        self.push_instance(inst);
        if let Some(last) = self.image_marks.last_mut() {
            if last.0 + last.1 == start && last.2 == image {
                last.1 += 1;
                return;
            }
        }
        self.image_marks.push((start, 1, image));
    }

    fn upload_texture(&mut self, width: u32, height: u32, rgba: &[u8]) -> TextureId {
        let Some(need) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return TextureId::INVALID;
        };
        if width == 0 || height == 0 || rgba.len() < need {
            return TextureId::INVALID;
        }
        self.next_texture += 1;
        let id = self.next_texture;
        let bytes: Arc<[u8]> = Arc::from(&rgba[..need]);
        self.images.insert(
            id,
            ImageTexture {
                width,
                height,
                rgba: Arc::clone(&bytes),
                refs: 1,
            },
        );
        self.pending_uploads.push(id);
        TextureId(id)
    }

    fn retain_texture(&mut self, id: TextureId) {
        if let Some(tex) = self.images.get_mut(&id.0) {
            tex.refs = tex.refs.saturating_add(1);
        }
    }

    fn release_texture(&mut self, id: TextureId) {
        let free = match self.images.get_mut(&id.0) {
            Some(tex) => {
                tex.refs = tex.refs.saturating_sub(1);
                tex.refs == 0
            }
            None => false,
        };
        if free {
            self.images.remove(&id.0);
            self.pending_uploads.retain(|upload| *upload != id.0);
            self.pending_releases.push(id.0);
        }
    }

    /// 结束一帧：取走字体图集脏区、图片上传/释放事件。
    ///
    /// `font` 必须是本帧 [`GpuCanvas`] 使用的同一个 `FontEngine`。
    pub fn finish(&mut self, font: &mut dyn FontEngine) -> GpuFrameMeta {
        let atlas = AtlasDelta::commit(font);

        if self.force_reupload {
            self.pending_uploads.extend(self.images.keys().copied());
            self.pending_uploads.sort_unstable();
            self.pending_uploads.dedup();
            self.force_reupload = false;
        }
        let image_uploads = self
            .pending_uploads
            .drain(..)
            .filter_map(|id| {
                self.images.get(&id).map(|tex| ImageUpload {
                    id,
                    width: tex.width,
                    height: tex.height,
                    rgba: Arc::clone(&tex.rgba),
                })
            })
            .collect();
        let released_images = self.pending_releases.drain(..).collect();

        GpuFrameMeta {
            atlas_size: atlas.size,
            atlas_reset: atlas.reset,
            atlas_updates: atlas.updates,
            image_uploads,
            released_images,
            instance_count: self.instances.len(),
        }
    }

    /// 当前场景帧号（诊断）。
    pub fn frame(&self) -> u64 {
        self.frame
    }
}

/// `RenderCtx` 的 GPU 实现：记录实例流，字形由 `soft` 持有的引擎光栅化。
pub struct GpuCanvas<'a> {
    soft: &'a mut SoftBackend,
    scene: &'a mut GpuScene,
}

/// 一次按字号绘制所需的完整参数（避免热路径函数参数过多）。
#[derive(Clone, Copy)]
struct SizedGlyph<'a> {
    x: f32,
    y: f32,
    span: f32,
    ch: char,
    style: &'a TextStyle,
    px: f32,
    ascent: f32,
    cell_w: f32,
}

impl<'a> GpuCanvas<'a> {
    /// 借用字体/度量提供者与场景状态。
    pub fn new(soft: &'a mut SoftBackend, scene: &'a mut GpuScene) -> Self {
        Self { soft, scene }
    }

    fn current_scale(&self) -> f32 {
        self.scene.state.current_scale()
    }

    fn map_point(&self, p: Pos) -> Pos {
        let mut x = p.x;
        let mut y = p.y;
        for (o, s) in self.scene.state.transforms().iter().rev() {
            x = o.x + (x - o.x) * s;
            y = o.y + (y - o.y) * s;
        }
        Pos::new(x, y)
    }

    fn map_rect(&self, r: Rect) -> Rect {
        if self.scene.state.transforms_empty() {
            return r;
        }
        let a = self.map_point(Pos::new(r.x, r.y));
        let b = self.map_point(Pos::new(r.right(), r.bottom()));
        Rect::new(a.x, a.y, (b.x - a.x).max(0.0), (b.y - a.y).max(0.0))
    }

    fn clip_rect(&self, rect: Rect) -> Rect {
        let viewport = Rect::new(0.0, 0.0, self.scene.viewport.w, self.scene.viewport.h);
        let mut out = rect.intersect(viewport);
        if let Some(clip) = self.scene.state.current_clip() {
            out = out.intersect(clip);
        }
        out
    }

    fn fill_rect_device(&mut self, rect: Rect, color: Color) {
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.scene.push_instance(GpuInstance::solid(
            [r.x, r.y],
            [r.w, r.h],
            [0.0; 4],
            [color.r, color.g, color.b, color.a],
        ));
    }

    fn push_glyph_sized(&mut self, glyph: SizedGlyph<'_>) {
        let SizedGlyph {
            x,
            y,
            span,
            ch,
            style,
            px,
            ascent,
            cell_w,
        } = glyph;
        let atlas_size = self.soft.font_atlas().1 as f32;
        if atlas_size <= 0.0 {
            return;
        }
        let picked = match self.soft.font_engine_mut().glyph_at_size(ch, px) {
            Some(g) if g.width > 0 && g.height > 0 => Some((
                g.width,
                g.height,
                g.bearing_x,
                g.bearing_y,
                g.atlas_x,
                g.atlas_y,
                g.advance,
            )),
            _ => None,
        };
        let Some((gw, gh, gbx, gby, gax, gay, gadv)) = picked else {
            return;
        };
        let offset_x = glyph_offset(span, cell_w, gadv, self.soft.proportional_text());
        let top = glyph_top(y, ascent, gby as f32, gh as f32);
        // `draw_text_sized` 已经把 origin 映射到设备坐标；这里不能再映射一次，
        // 否则缩放动画下文本会按 `p → o + (p−o)·s²` 偏移。
        let pos = snap_glyph_pos(Pos::new(x + offset_x + gbx as f32, top));
        let size = [gw as f32, gh as f32];
        let uv = [
            gax as f32 / atlas_size,
            gay as f32 / atlas_size,
            (gax + gw) as f32 / atlas_size,
            (gay + gh) as f32 / atlas_size,
        ];
        let rgba = [style.fg.r, style.fg.g, style.fg.b, style.fg.a];
        let Some(clip) = self.scene.state.current_clip() else {
            return;
        };
        let Some(quad) = clip_quad(pos, size, uv, clip) else {
            return;
        };
        self.scene.push_instance(GpuInstance {
            pos: [quad.pos.x, quad.pos.y],
            size: quad.size,
            uv_rect: quad.uv,
            color: rgba,
            ..Default::default()
        });
        if style.bold {
            self.scene.push_instance(GpuInstance {
                pos: [quad.pos.x + 1.0, quad.pos.y],
                size: quad.size,
                uv_rect: quad.uv,
                color: rgba,
                ..Default::default()
            });
        }
    }

    fn push_glyph(&mut self, x: f32, y: f32, span: f32, ch: char, color: Color, bold: bool) {
        let atlas_size = self.soft.font_atlas().1 as f32;
        if atlas_size <= 0.0 {
            return;
        }
        let ascent = self.soft.text_ascent();
        let scale = self.current_scale();
        let Some(sel) = self.soft.font_engine_mut().glyph_at_scale(ch, scale) else {
            return;
        };
        if sel.w == 0 || sel.h == 0 {
            return;
        }

        let k = scale.max(1e-6);
        let offset_x = glyph_offset(
            span,
            self.soft.cell_size().w,
            sel.advance,
            self.soft.proportional_text(),
        );
        let slot_h = sel.slot.height.max(1) as f32;
        let level_k = sel.h as f32 / slot_h;
        let bear_x_l0 = sel.slot.bearing_x * level_k;
        let bear_y_l0 = sel.slot.bearing_y * level_k;
        // 调用方传入的已经是映射后的设备坐标（见 `draw_text`）。
        let origin = Pos::new(x, y);
        let target = [
            (sel.w as f32 * k).round().max(1.0),
            (sel.h as f32 * k).round().max(1.0),
        ];
        let slot_size = [sel.slot.width as f32, sel.slot.height as f32];
        let one_to_one = sel.level > 0
            && (slot_size[0] - target[0]).abs() <= 1.0
            && (slot_size[1] - target[1]).abs() <= 1.0;
        let (size, bear_x_final, bear_y_final) = if one_to_one {
            (slot_size, sel.slot.bearing_x, sel.slot.bearing_y)
        } else {
            (target, bear_x_l0 * k, bear_y_l0 * k)
        };
        let top = glyph_top(origin.y, ascent * k, bear_y_final, size[1]);
        let pos = snap_glyph_pos(Pos::new(origin.x + (offset_x + bear_x_final) * k, top));
        let uv = [
            sel.slot.atlas_x as f32 / atlas_size,
            sel.slot.atlas_y as f32 / atlas_size,
            (sel.slot.atlas_x + sel.slot.width) as f32 / atlas_size,
            (sel.slot.atlas_y + sel.slot.height) as f32 / atlas_size,
        ];
        let rgba = [color.r, color.g, color.b, color.a];
        let Some(clip) = self.scene.state.current_clip() else {
            return;
        };
        let Some(quad) = clip_quad(pos, size, uv, clip) else {
            return;
        };
        self.scene.push_instance(GpuInstance {
            pos: [quad.pos.x, quad.pos.y],
            size: quad.size,
            uv_rect: quad.uv,
            color: rgba,
            ..Default::default()
        });
        if bold {
            self.scene.push_instance(GpuInstance {
                pos: [quad.pos.x + 1.0, quad.pos.y],
                size: quad.size,
                uv_rect: quad.uv,
                color: rgba,
                ..Default::default()
            });
        }
    }

    fn draw_text_sized(&mut self, origin: Pos, text: &str, style: &TextStyle, px: f32) -> f32 {
        let origin = self.map_point(origin);
        let scale = self.current_scale();
        let px_final = crate::font::physical_text_px(
            Some(px),
            self.soft.text_size_px(),
            self.soft.dpi_scale(),
            scale,
        );
        let (cell_w, cell_h) = crate::font::cell_metrics_for(px_final);
        let ascent = crate::font::ascent_at_size(
            self.soft.text_ascent(),
            self.soft.text_size_px(),
            px_final,
        );
        let visible_end = text.trim_end().len();
        let mut pen_x = origin.x;
        let start = pen_x;
        for (byte, ch) in text.char_indices() {
            let visible = byte < visible_end;
            let adv = self.soft.text_advance_for(ch, px_final, cell_w);
            if style.bg.a > 0.0 {
                self.fill_rect_device(Rect::new(pen_x, origin.y, adv, cell_h), style.bg);
            }
            if ch != ' ' {
                self.push_glyph_sized(SizedGlyph {
                    x: pen_x,
                    y: origin.y,
                    span: adv / cell_w.max(1e-6),
                    ch,
                    style,
                    px: px_final,
                    ascent,
                    cell_w,
                });
            }
            if style.underline && visible {
                self.fill_rect_device(
                    Rect::new(pen_x, origin.y + cell_h - 2.0, adv, 1.0),
                    style.fg,
                );
            }
            if style.strike_through && visible {
                self.fill_rect_device(
                    Rect::new(pen_x, origin.y + strike_through_y(cell_h), adv, 1.0),
                    style.fg,
                );
            }
            pen_x += adv;
        }
        pen_x - start
    }

    #[cfg(feature = "shaping")]
    #[allow(dead_code)]
    fn build_shaped_layout(
        &self,
        text: &str,
        px: f32,
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        self.build_shaped_layout_directional(text, px, TextDirection::Auto)
    }

    #[cfg(feature = "shaping")]
    fn build_shaped_layout_directional(
        &self,
        text: &str,
        px: f32,
        direction: TextDirection,
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        self.soft
            .shaped_layout_for_gpu_directional(text, px, direction)
    }

    #[cfg(feature = "shaping")]
    fn build_shaped_layout_with_runs(
        &self,
        text: &str,
        px: f32,
        runs: &[TextRun],
    ) -> Option<std::sync::Arc<crate::text::ShapedLayout>> {
        self.soft.shaped_layout_for_gpu_with_runs(text, px, runs)
    }

    #[cfg(feature = "shaping")]
    fn draw_text_shaped(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        style_px: Option<f32>,
    ) -> Option<f32> {
        self.draw_text_shaped_directional(origin, text, style, style_px, TextDirection::Auto)
    }

    #[cfg(feature = "shaping")]
    fn draw_text_shaped_directional(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        style_px: Option<f32>,
        direction: TextDirection,
    ) -> Option<f32> {
        let scale = self.current_scale();
        let px_final = crate::font::physical_text_px(
            style_px,
            self.soft.text_size_px(),
            self.soft.dpi_scale(),
            scale,
        );
        let layout = self.build_shaped_layout_directional(text, px_final, direction)?;
        Some(self.paint_shaped_layout(origin, text, style, px_final, &layout))
    }

    #[cfg(feature = "shaping")]
    fn draw_text_runs_shaped(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> Option<f32> {
        let scale = self.current_scale();
        let px_final = crate::font::physical_text_px(
            style.size,
            self.soft.text_size_px(),
            self.soft.dpi_scale(),
            scale,
        );
        let layout = self.build_shaped_layout_with_runs(text, px_final, runs)?;
        Some(self.paint_shaped_layout(origin, text, style, px_final, &layout))
    }

    #[cfg(feature = "shaping")]
    fn paint_shaped_layout(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        px_final: f32,
        layout: &crate::text::ShapedLayout,
    ) -> f32 {
        let origin = self.map_point(origin);
        let (cell_w, cell_h) = crate::font::cell_metrics_for(px_final);
        let ascent = crate::font::ascent_at_size(
            self.soft.text_ascent(),
            self.soft.text_size_px(),
            px_final,
        );
        let width = layout.width;
        let box_w = width.max(cell_w);
        if style.bg.a > 0.0 {
            self.fill_rect_device(Rect::new(origin.x, origin.y, box_w, cell_h), style.bg);
        }
        if style.underline {
            let decoration_w = layout.decoration_width(text);
            if decoration_w > 0.0 {
                self.fill_rect_device(
                    Rect::new(origin.x, origin.y + cell_h - 2.0, decoration_w, 1.0),
                    style.fg,
                );
            }
        }
        if style.strike_through {
            let decoration_w = layout.decoration_width(text);
            if decoration_w > 0.0 {
                self.fill_rect_device(
                    Rect::new(
                        origin.x,
                        origin.y + strike_through_y(cell_h),
                        decoration_w,
                        1.0,
                    ),
                    style.fg,
                );
            }
        }
        let atlas_size = self.soft.font_atlas().1 as f32;
        if atlas_size <= 0.0 {
            return width;
        }
        for g in &layout.glyphs {
            let picked = self
                .soft
                .font_engine_mut()
                .glyph_keyed_at(crate::text::GlyphKey::new(g.face, g.glyph), 0, px_final)
                .and_then(|gi| {
                    (gi.width > 0 && gi.height > 0).then_some((
                        gi.width,
                        gi.height,
                        gi.bearing_x,
                        gi.bearing_y,
                        gi.atlas_x,
                        gi.atlas_y,
                    ))
                });
            let Some((gw, gh, gbx, gby, gax, gay)) = picked else {
                continue;
            };
            let pos = Pos::new(
                (origin.x + g.x + gbx as f32).floor(),
                glyph_top(origin.y + g.y, ascent, gby as f32, gh as f32),
            );
            let size = [gw as f32, gh as f32];
            let uv = [
                gax as f32 / atlas_size,
                gay as f32 / atlas_size,
                (gax + gw) as f32 / atlas_size,
                (gay + gh) as f32 / atlas_size,
            ];
            let Some(clip) = self.scene.state.current_clip() else {
                continue;
            };
            let Some(quad) = clip_quad(pos, size, uv, clip) else {
                continue;
            };
            self.scene.push_instance(GpuInstance {
                pos: [quad.pos.x, quad.pos.y],
                size: quad.size,
                uv_rect: quad.uv,
                color: [style.fg.r, style.fg.g, style.fg.b, style.fg.a],
                ..Default::default()
            });
            if style.bold {
                self.scene.push_instance(GpuInstance {
                    pos: [quad.pos.x + 1.0, quad.pos.y],
                    size: quad.size,
                    uv_rect: quad.uv,
                    color: [style.fg.r, style.fg.g, style.fg.b, style.fg.a],
                    ..Default::default()
                });
            }
        }
        width
    }
}

impl TextMetrics for GpuCanvas<'_> {
    fn measure_text(&self, text: &str, style: &TextStyle) -> Size {
        self.soft.measure_text(text, style)
    }

    fn shaped_line(&self, text: &str, style: &TextStyle) -> Option<ShapedLineMetrics> {
        self.soft.shaped_line(text, style)
    }

    fn shaped_line_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineMetrics> {
        self.soft.shaped_line_directional(text, style, direction)
    }

    fn shaped_line_full(&self, text: &str, style: &TextStyle) -> Option<ShapedLineLayout> {
        self.soft.shaped_line_full(text, style)
    }

    fn shaped_line_full_directional(
        &self,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> Option<ShapedLineLayout> {
        self.soft
            .shaped_line_full_directional(text, style, direction)
    }

    fn shaped_line_full_with_runs(
        &self,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> Option<(ShapedLineLayout, Vec<y901_ui::VisualCaretStop>)> {
        self.soft.shaped_line_full_with_runs(text, style, runs)
    }

    fn caret_x(&self, text: &str, offset: usize, style: &TextStyle) -> f32 {
        self.soft.caret_x(text, offset, style)
    }

    fn caret_offset(&self, text: &str, x: f32, style: &TextStyle) -> usize {
        self.soft.caret_offset(text, x, style)
    }

    fn line_height(&self, style: &TextStyle) -> f32 {
        self.soft.line_height(style)
    }

    fn baseline_offset(&self, style: &TextStyle) -> f32 {
        self.soft.baseline_offset(style)
    }

    fn ink_bounds(&self, style: &TextStyle) -> (f32, f32) {
        self.soft.ink_bounds(style)
    }

    fn scale(&self) -> f32 {
        self.soft.scale()
    }

    fn font_revision(&self) -> u64 {
        self.soft.font_revision()
    }

    fn font_generation(&self) -> FontGeneration {
        self.soft.font_generation()
    }

    fn font_metrics(&self, style: &TextStyle) -> FontMetrics {
        self.soft.font_metrics(style)
    }

    fn line_font_metrics(&self, text: &str, style: &TextStyle) -> FontMetrics {
        self.soft.line_font_metrics(text, style)
    }
}

impl RenderCtx for GpuCanvas<'_> {
    fn begin_frame(&mut self) {
        self.scene
            .set_viewport(self.soft.width(), self.soft.height());
        self.scene.begin_frame();
        self.soft.begin_text_frame();
    }

    fn draw_text_line(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
        direction: TextDirection,
    ) -> f32 {
        if runs.is_empty() {
            return self.draw_text_directional(origin, text, style, direction);
        }
        self.draw_text_runs(origin, text, style, runs)
    }

    fn draw_text_runs(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        runs: &[TextRun],
    ) -> f32 {
        if runs.is_empty() {
            return 0.0;
        }
        #[cfg(feature = "shaping")]
        if let Some(width) = self.draw_text_runs_shaped(origin, text, style, runs) {
            return width;
        }
        let mut pen_x = origin.x;
        for run in runs {
            let Some(slice) = text.get(run.range.clone()) else {
                continue;
            };
            if slice.is_empty() {
                continue;
            }
            pen_x +=
                self.draw_text_directional(Pos::new(pen_x, origin.y), slice, style, run.direction);
        }
        pen_x - origin.x
    }

    fn animation(&self, key: u64) -> f32 {
        self.scene.state.animation(key)
    }

    fn set_animations(&mut self, snapshot: &y901_ui::animation::AnimSnapshot) {
        self.scene.state.set_animations(snapshot);
    }

    fn push_transform(&mut self, origin: Pos, scale: f32) {
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        self.scene.state.push_transform(origin, scale);
    }

    fn pop_transform(&mut self) {
        self.scene.state.pop_transform();
    }

    fn upload_texture(&mut self, width: u32, height: u32, rgba: &[u8]) -> TextureId {
        self.scene.upload_texture(width, height, rgba)
    }

    fn draw_image(&mut self, rect: Rect, texture: TextureId, style: ImageStyle) {
        if !texture.is_valid() {
            return;
        }
        let Some((tw, th, _)) = self.scene.image(texture.0) else {
            return;
        };
        let rect = self.map_rect(rect);
        let (dst, src) = style.layout(rect, tw, th);
        if dst.w <= 0.0 || dst.h <= 0.0 || src.w <= 0.0 || src.h <= 0.0 {
            return;
        }
        let area = match style.clip {
            Some(clip) => dst.intersect(clip),
            None => dst,
        };
        let area = self.clip_rect(area);
        if area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let sx0 = src.x + (area.x - dst.x) / dst.w * src.w;
        let sy0 = src.y + (area.y - dst.y) / dst.h * src.h;
        let sx1 = sx0 + area.w / dst.w * src.w;
        let sy1 = sy0 + area.h / dst.h * src.h;
        let (fw, fh) = (tw.max(1) as f32, th.max(1) as f32);
        let uv = [sx0 / fw, sy0 / fh, sx1 / fw, sy1 / fh];
        let tint = style.tint.unwrap_or(Color::WHITE);
        self.scene.push_image_instance(
            GpuInstance::solid(
                [area.x, area.y],
                [area.w, area.h],
                uv,
                [tint.r, tint.g, tint.b, tint.a],
            ),
            texture.0,
        );
    }

    fn retain_texture(&mut self, id: TextureId) {
        if id.is_valid() {
            self.scene.retain_texture(id);
        }
    }

    fn release_texture(&mut self, id: TextureId) {
        if id.is_valid() {
            self.scene.release_texture(id);
        }
    }

    fn is_hovered(&self, id: &str) -> bool {
        self.scene.state.is_hovered(id)
    }

    fn set_hovered(&mut self, id: Option<&str>) {
        self.scene.state.set_hovered(id);
    }

    fn background_color(&self) -> Color {
        self.scene.state.background_color()
    }

    fn size(&self) -> Size {
        self.scene.viewport
    }

    fn theme(&self) -> &Theme {
        self.scene.theme()
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        let rect = self.map_rect(rect);
        self.fill_rect_device(rect, color);
    }

    fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32) {
        if !width.is_finite() || width <= 0.0 || rect.is_empty() {
            return;
        }
        let width = width.max(1.0);
        self.fill_rect(Rect::new(rect.x, rect.y, rect.w, width), color);
        self.fill_rect(
            Rect::new(rect.x, rect.bottom() - width, rect.w, width),
            color,
        );
        self.fill_rect(Rect::new(rect.x, rect.y, width, rect.h), color);
        self.fill_rect(
            Rect::new(rect.right() - width, rect.y, width, rect.h),
            color,
        );
    }

    fn draw_text(&mut self, origin: Pos, text: &str, style: &TextStyle) -> f32 {
        #[cfg(feature = "shaping")]
        if crate::text::needs_shaping(text) {
            let px = style.size.filter(|p| p.is_finite() && *p > 0.0);
            if let Some(width) = self.draw_text_shaped(origin, text, style, px) {
                return width;
            }
        }
        if let Some(px) = style.size {
            if px.is_finite() && px > 0.0 {
                return self.draw_text_sized(origin, text, style, px);
            }
        }
        let origin = self.map_point(origin);
        let scale = self.current_scale();
        let cell_w = self.soft.cell_size().w;
        let cell_h = self.soft.cell_size().h;
        let base_px = self.soft.text_size_px();
        let visible_end = text.trim_end().len();
        let mut pen_x = origin.x;
        let start = pen_x;
        for (byte, ch) in text.char_indices() {
            let visible = byte < visible_end;
            let span = self.soft.text_cell_span(ch) as f32;
            let adv = self.soft.text_advance_for(ch, base_px, cell_w) * scale;
            if style.bg.a > 0.0 {
                self.fill_rect_device(Rect::new(pen_x, origin.y, adv, cell_h), style.bg);
            }
            if ch != ' ' {
                self.push_glyph(pen_x, origin.y, span, ch, style.fg, style.bold);
            }
            if style.underline && visible {
                self.fill_rect_device(
                    Rect::new(pen_x, origin.y + cell_h - 2.0, adv, 1.0),
                    style.fg,
                );
            }
            if style.strike_through && visible {
                self.fill_rect_device(
                    Rect::new(pen_x, origin.y + strike_through_y(cell_h), adv, 1.0),
                    style.fg,
                );
            }
            pen_x += adv;
        }
        pen_x - start
    }

    fn draw_text_directional(
        &mut self,
        origin: Pos,
        text: &str,
        style: &TextStyle,
        direction: TextDirection,
    ) -> f32 {
        if direction == TextDirection::Auto {
            return self.draw_text(origin, text, style);
        }
        #[cfg(feature = "shaping")]
        {
            let px = style.size.filter(|p| p.is_finite() && *p > 0.0);
            if let Some(width) =
                self.draw_text_shaped_directional(origin, text, style, px, direction)
            {
                return width;
            }
        }
        self.draw_text(origin, text, style)
    }

    fn fill_round_rect(&mut self, rect: Rect, color: Color, radius: f32) {
        let rect = self.map_rect(rect);
        let radius = if self.scene.state.transforms_empty() {
            radius
        } else {
            radius * self.current_scale()
        };
        let Some(r) = (!rect.is_empty()).then(|| self.clip_rect(rect)) else {
            return;
        };
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        if radius <= 0.5 {
            self.fill_rect_device(r, color);
            return;
        }
        self.scene.push_instance(GpuInstance::round_rect(
            [r.x, r.y],
            [r.w, r.h],
            [color.r, color.g, color.b, color.a],
            radius,
        ));
    }

    fn fill_gradient_round_rect(
        &mut self,
        rect: Rect,
        from: Color,
        to: Color,
        dir: (f32, f32),
        radius: f32,
    ) {
        let rect = self.map_rect(rect);
        let radius = if self.scene.state.transforms_empty() {
            radius
        } else {
            radius * self.current_scale()
        };
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        if radius <= 0.5 {
            self.scene
                .push_instance(GpuInstance::gradient_rect_with_basis(
                    [r.x, r.y],
                    [r.w, r.h],
                    [rect.x, rect.y],
                    [rect.w, rect.h],
                    [from.r, from.g, from.b, from.a],
                    [to.r, to.g, to.b, to.a],
                    [dir.0, dir.1],
                ));
            return;
        }
        let mut inst = GpuInstance::gradient_rect_with_basis(
            [r.x, r.y],
            [r.w, r.h],
            [rect.x, rect.y],
            [rect.w, rect.h],
            [from.r, from.g, from.b, from.a],
            [to.r, to.g, to.b, to.a],
            [dir.0, dir.1],
        );
        inst.params = [radius.clamp(0.0, r.w.min(r.h) * 0.5), 1.0, 0.0, 1.0];
        self.scene.push_instance(inst);
    }

    fn stroke_round_rect(&mut self, rect: Rect, color: Color, width: f32, radius: f32) {
        if width <= 0.0 {
            return;
        }
        let rect = self.map_rect(rect);
        let (radius, width) = if self.scene.state.transforms_empty() {
            (radius, width)
        } else {
            let s = self.current_scale();
            (radius * s, width * s)
        };
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.scene.push_instance(GpuInstance::round_stroke(
            [r.x, r.y],
            [r.w, r.h],
            [color.r, color.g, color.b, color.a],
            width,
            radius,
        ));
    }

    fn fill_gradient_rect_dir(&mut self, rect: Rect, from: Color, to: Color, dir: (f32, f32)) {
        let rect = self.map_rect(rect);
        let r = self.clip_rect(rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        self.scene
            .push_instance(GpuInstance::gradient_rect_with_basis(
                [r.x, r.y],
                [r.w, r.h],
                [rect.x, rect.y],
                [rect.w, rect.h],
                [from.r, from.g, from.b, from.a],
                [to.r, to.g, to.b, to.a],
                [dir.0, dir.1],
            ));
    }

    fn push_opacity(&mut self, opacity: f32) {
        self.scene.state.push_opacity(opacity);
    }

    fn pop_opacity(&mut self) {
        self.scene.state.pop_opacity();
    }

    fn push_clip(&mut self, rect: Rect) {
        let clipped = match self.scene.state.current_clip() {
            Some(outer) => rect.intersect(outer),
            None => rect,
        };
        self.scene.state.push_clip(clipped);
    }

    fn pop_clip(&mut self) {
        self.scene.state.pop_clip();
    }
}

#[derive(Debug)]
struct ClippedQuad {
    pos: Pos,
    size: [f32; 2],
    uv: [f32; 4],
}

fn clip_quad(pos: Pos, size: [f32; 2], uv: [f32; 4], clip: Rect) -> Option<ClippedQuad> {
    if size[0] <= 0.0 || size[1] <= 0.0 {
        return None;
    }
    let quad = Rect::new(pos.x, pos.y, size[0], size[1]);
    // 绝大多数字形在视口/脏区内：完全包含时 UV 不需要重映射，
    // 直接返回原四边形可省掉两次除法和四次插值。
    if clip.contains_rect(quad) {
        return Some(ClippedQuad { pos, size, uv });
    }
    let inter = quad.intersect(clip);
    if inter.is_empty() {
        return None;
    }
    let sx = inter.w / quad.w;
    let sy = inter.h / quad.h;
    let du = uv[2] - uv[0];
    let dv = uv[3] - uv[1];
    let ox = (inter.x - quad.x) / quad.w;
    let oy = (inter.y - quad.y) / quad.h;
    Some(ClippedQuad {
        pos: Pos::new(inter.x, inter.y),
        size: [inter.w, inter.h],
        uv: [
            uv[0] + du * ox,
            uv[1] + dv * oy,
            uv[0] + du * (ox + sx),
            uv[1] + dv * (oy + sy),
        ],
    })
}

fn snap_glyph_pos(p: Pos) -> Pos {
    Pos::new(p.x.round(), p.y.round())
}

fn glyph_offset(span: f32, cell_w: f32, advance: f32, proportional: bool) -> f32 {
    if proportional {
        // CPU 比例字体的字形直接落在 pen 位置；GPU 不能再把窄字在格子里居中，
        // 否则同一行越往后横向偏移越大。
        0.0
    } else {
        (span * cell_w - advance) * 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use y901_ui::image::TextureId;

    struct EmptyFont;

    impl FontEngine for EmptyFont {
        fn glyph(&mut self, _ch: char) -> Option<&crate::GlyphInfo> {
            None
        }
        fn cell_span(&self, _ch: char) -> u32 {
            1
        }
        fn atlas(&self) -> &[u8] {
            &[]
        }
        fn atlas_size(&self) -> u32 {
            0
        }
        fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
            (false, Vec::new())
        }
        fn begin_frame(&mut self) {}
        fn ascent(&self) -> f32 {
            12.0
        }
        fn cell_width(&self) -> f32 {
            8.0
        }
        fn cell_height(&self) -> f32 {
            16.0
        }
    }

    struct GlyphFont {
        atlas: Vec<u8>,
        glyph: crate::font::GlyphInfo,
    }

    impl GlyphFont {
        fn new() -> Self {
            Self {
                atlas: vec![255; 64 * 64 * 4],
                glyph: crate::font::GlyphInfo {
                    width: 8,
                    height: 8,
                    bearing_x: 0,
                    bearing_y: 0,
                    advance: 8.0,
                    atlas_x: 0,
                    atlas_y: 0,
                    last_used: 0,
                    ink: 1.0,
                    mips: [None; 3],
                },
            }
        }
    }

    impl FontEngine for GlyphFont {
        fn glyph(&mut self, _ch: char) -> Option<&crate::GlyphInfo> {
            Some(&self.glyph)
        }
        fn cell_span(&self, _ch: char) -> u32 {
            1
        }
        fn atlas(&self) -> &[u8] {
            &self.atlas
        }
        fn atlas_size(&self) -> u32 {
            64
        }
        fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
            (false, Vec::new())
        }
        fn begin_frame(&mut self) {}
        fn ascent(&self) -> f32 {
            12.0
        }
        fn cell_width(&self) -> f32 {
            8.0
        }
        fn cell_height(&self) -> f32 {
            16.0
        }
    }

    fn canvas() -> (SoftBackend, GpuScene) {
        let soft = SoftBackend::new(320, 200, Box::new(EmptyFont), Size::new(8.0, 16.0), None)
            .expect("soft");
        (soft, GpuScene::new(None))
    }

    fn glyph_canvas() -> (SoftBackend, GpuScene) {
        let soft =
            SoftBackend::new_headless(320, 200, Box::new(GlyphFont::new()), Size::new(8.0, 16.0))
                .expect("soft");
        (soft, GpuScene::new(None))
    }

    #[test]
    fn instance_layout_matches_d3d11() {
        assert_eq!(core::mem::size_of::<GpuInstance>(), 96);
        assert_eq!(core::mem::offset_of!(GpuInstance, pos), 0);
        assert_eq!(core::mem::offset_of!(GpuInstance, uv_rect), 16);
        assert_eq!(core::mem::offset_of!(GpuInstance, gradient), 64);
        assert_eq!(core::mem::offset_of!(GpuInstance, params), 80);

        let instance = GpuInstance::solid(
            [1.5, 2.25],
            [3.0, 4.0],
            [0.0, 0.1, 0.2, 0.3],
            [0.4, 0.5, 0.6, 0.7],
        );
        let bytes = instances_as_bytes(core::slice::from_ref(&instance));
        assert_eq!(
            bytes.as_ptr(),
            (&instance as *const GpuInstance).cast::<u8>(),
            "必须直接借用实例内存，不能复制到临时缓冲"
        );
        let floats: Vec<f32> = instance
            .pos
            .into_iter()
            .chain(instance.size)
            .chain(instance.uv_rect)
            .chain(instance.color)
            .chain(instance.color_end)
            .chain(instance.gradient)
            .chain(instance.params)
            .collect();
        assert_eq!(bytes.len(), 96);
        assert_eq!(bytes.len(), floats.len() * core::mem::size_of::<f32>());
        for (chunk, value) in bytes.chunks_exact(4).zip(floats) {
            assert_eq!(
                chunk,
                &value.to_ne_bytes(),
                "字节视图必须与 GpuInstance 的字段顺序完全一致"
            );
        }
        assert!(instances_as_bytes(&[]).is_empty());
    }

    #[test]
    fn opacity_is_baked_into_every_instance() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_opacity(0.5);
            c.fill_rect(Rect::new(1.0, 2.0, 3.0, 4.0), Color::WHITE);
            c.push_opacity(0.5);
            c.fill_rect(Rect::new(5.0, 6.0, 7.0, 8.0), Color::rgb(1.0, 0.0, 0.0));
        }
        assert_eq!(scene.instances().len(), 2);
        assert_eq!(scene.instances()[0].params[3], 0.5);
        assert_eq!(scene.instances()[1].params[3], 0.25);
    }

    #[test]
    fn clips_rectangles_before_emitting() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(10.0, 10.0, 20.0, 20.0));
            c.fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
        }
        let i = scene.instances()[0];
        assert_eq!(i.pos, [10.0, 10.0]);
        assert_eq!(i.size, [20.0, 20.0]);
    }

    #[test]
    fn gradient_instance_normalises_along_rect() {
        let i = GpuInstance::gradient_rect(
            [0.0, 0.0],
            [100.0, 10.0],
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [1.0, 0.0],
        );
        assert_eq!(i.gradient[2], 1.0);
        assert!((i.gradient[0] - 0.01).abs() < 1e-6);
        assert_eq!(i.gradient[3], 0.0);
    }

    #[test]
    fn clipped_gradient_preserves_basis_phase() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(50.0, 0.0, 50.0, 100.0));
            c.fill_gradient_rect_dir(
                Rect::new(0.0, 0.0, 100.0, 100.0),
                Color::rgb(0.0, 0.0, 0.0),
                Color::rgb(1.0, 1.0, 1.0),
                (1.0, 0.0),
            );
        }
        assert_eq!(scene.instances().len(), 1);
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [50.0, 0.0]);
        assert_eq!(inst.size, [50.0, 100.0]);
        assert!((inst.gradient[0] - 0.01).abs() < 1e-6);
        assert!((inst.gradient[3] - 0.5).abs() < 1e-6);
        let visible_left_t = 0.0 * inst.gradient[0] + 0.0 * inst.gradient[1] + inst.gradient[3];
        let visible_right_t = 50.0 * inst.gradient[0] + inst.gradient[3];
        assert!((visible_left_t - 0.5).abs() < 1e-6);
        assert!((visible_right_t - 1.0).abs() < 1e-6);
    }

    #[test]
    fn diagonal_clipped_gradient_offsets_both_axes() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(25.0, 50.0, 25.0, 25.0));
            c.fill_gradient_rect_dir(
                Rect::new(0.0, 0.0, 100.0, 100.0),
                Color::BLACK,
                Color::WHITE,
                (1.0, 1.0),
            );
        }
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [25.0, 50.0]);
        assert_eq!(inst.size, [25.0, 25.0]);
        assert!((inst.gradient[0] - 0.005).abs() < 1e-6);
        assert!((inst.gradient[1] - 0.005).abs() < 1e-6);
        let origin_t = inst.gradient[3];
        assert!((origin_t - 0.375).abs() < 1e-6);
        let far_t = 25.0 * inst.gradient[0] + 25.0 * inst.gradient[1] + inst.gradient[3];
        assert!((far_t - 0.625).abs() < 1e-6);
    }

    #[test]
    fn clipped_gradient_round_rect_keeps_basis_and_radius() {
        let (mut soft, mut scene) = canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_clip(Rect::new(50.0, 0.0, 50.0, 100.0));
            c.fill_gradient_round_rect(
                Rect::new(0.0, 0.0, 100.0, 100.0),
                Color::BLACK,
                Color::WHITE,
                (1.0, 0.0),
                12.0,
            );
        }
        let inst = scene.instances()[0];
        assert_eq!(inst.pos, [50.0, 0.0]);
        assert_eq!(inst.size, [50.0, 100.0]);
        assert!((inst.gradient[0] - 0.01).abs() < 1e-6);
        assert!((inst.gradient[3] - 0.5).abs() < 1e-6);
        assert_eq!(inst.params[0], 12.0);
    }

    #[test]
    fn texture_refcount_and_release_are_tracked() {
        let mut scene = GpuScene::new(None);
        let id = scene.upload_texture(2, 2, &[255; 16]);
        assert!(id.is_valid());
        scene.retain_texture(id);
        scene.release_texture(id);
        assert!(scene.image(id.0).is_some());
        scene.release_texture(id);
        assert!(scene.image(id.0).is_none());
        let mut font = EmptyFont;
        let meta = scene.finish(&mut font);
        assert_eq!(meta.released_images, vec![id.0]);
    }

    #[test]
    fn image_batches_preserve_submission_order() {
        let (mut soft, mut scene) = canvas();
        let id = scene.upload_texture(1, 1, &[1, 2, 3, 4]);
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.fill_rect(Rect::new(0.0, 0.0, 1.0, 1.0), Color::WHITE);
            c.draw_image(Rect::new(1.0, 0.0, 1.0, 1.0), id, ImageStyle::default());
            c.fill_rect(Rect::new(2.0, 0.0, 1.0, 1.0), Color::rgb(1.0, 0.0, 0.0));
        }
        let batches = scene.batches();
        assert_eq!(
            scene.batches_iter().collect::<Vec<_>>(),
            batches,
            "无分配迭代器必须与 Vec 版本产生完全相同的有序批次"
        );
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0].image, None);
        assert_eq!(batches[1].image, Some(id.0));
        assert_eq!(batches[2].image, None);
        for batch in &batches {
            assert_eq!(
                scene.batch_instances(*batch).len(),
                batch.count as usize,
                "批次切片长度必须与 count 一致"
            );
        }
        assert_eq!(scene.batch_instances(batches[1])[0].pos[0], 1.0);
        assert_eq!(
            batches.iter().map(|b| b.count).sum::<u32>(),
            scene.instances().len() as u32
        );
    }

    #[test]
    fn adjacent_images_with_the_same_texture_share_one_batch() {
        let (mut soft, mut scene) = canvas();
        let id = scene.upload_texture(1, 1, &[1, 2, 3, 4]);
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.draw_image(Rect::new(0.0, 0.0, 1.0, 1.0), id, ImageStyle::default());
            c.draw_image(Rect::new(1.0, 0.0, 1.0, 1.0), id, ImageStyle::default());
        }
        let batches = scene.batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].image, Some(id.0));
        assert_eq!(scene.batch_instances(batches[0]).len(), 2);
    }

    fn first_glyph_x(style: &TextStyle) -> f32 {
        let (mut soft, mut scene) = glyph_canvas();
        {
            let mut c = GpuCanvas::new(&mut soft, &mut scene);
            c.begin_frame();
            c.push_transform(Pos::new(0.0, 0.0), 0.8);
            c.draw_text(Pos::new(100.0, 60.0), "M", style);
            c.pop_transform();
        }
        scene.instances().first().expect("应产生字形实例").pos[0]
    }

    #[test]
    fn sized_text_transform_is_not_applied_twice() {
        let x = first_glyph_x(&TextStyle::default().size(16.0));
        assert!(
            (x - 80.0).abs() <= 1.0,
            "显式字号文本应落在设备坐标 x≈80，实际 {x}"
        );
    }

    #[test]
    fn cell_text_transform_is_not_applied_twice() {
        let x = first_glyph_x(&TextStyle::default());
        assert!(
            (x - 80.0).abs() <= 1.0,
            "cell 文本应落在设备坐标 x≈80，实际 {x}"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn shaped_draw_width_matches_soft_measure() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let font = crate::test_fonts::latin();
        let engine = crate::MyFontEngine::new(font, 16.0, cell).expect("engine");
        let mut soft = SoftBackend::new_headless(800, 80, Box::new(engine), cell).expect("soft");
        let mut scene = GpuScene::new(None);
        let style = TextStyle::default().size(16.0);

        for text in ["hello שלום", "שלום مرحبا", "abc中文مرحبا"] {
            let measured = soft.measure_text(text, &style).w;
            let drawn = {
                let mut canvas = GpuCanvas::new(&mut soft, &mut scene);
                canvas.begin_frame();
                canvas.draw_text(Pos::new(8.0, 8.0), text, &style)
            };
            assert!(
                (measured - drawn).abs() < 0.5,
                "{text}: GPU shaped 绘制宽度 {drawn} 与 Soft 度量 {measured} 不一致"
            );
        }
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn gpu_shaped_layout_reuses_soft_cache() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let font = crate::test_fonts::latin();
        let engine = crate::MyFontEngine::new(font, 16.0, cell).expect("engine");
        let mut soft = SoftBackend::new_headless(800, 80, Box::new(engine), cell).expect("soft");
        let mut scene = GpuScene::new(None);
        let canvas = GpuCanvas::new(&mut soft, &mut scene);

        let first = canvas
            .build_shaped_layout("hello שלום", 16.0)
            .expect("首次 shaping");
        let second = canvas
            .build_shaped_layout("hello שלום", 16.0)
            .expect("缓存命中");
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "GPU shaped 文本必须复用 Soft 的布局缓存，而不是每帧重新 shaping"
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn gpu_directional_layout_isolated_for_neutral_punctuation() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let font = crate::test_fonts::latin();
        let engine = crate::MyFontEngine::new(font, 16.0, cell).expect("engine");
        let mut soft = SoftBackend::new_headless(800, 80, Box::new(engine), cell).expect("soft");
        let mut scene = GpuScene::new(None);
        let canvas = GpuCanvas::new(&mut soft, &mut scene);

        let ltr = canvas
            .build_shaped_layout_directional("()", 16.0, TextDirection::Ltr)
            .expect("显式 LTR");
        let rtl = canvas
            .build_shaped_layout_directional("()", 16.0, TextDirection::Rtl)
            .expect("显式 RTL");
        assert!(!std::sync::Arc::ptr_eq(&ltr, &rtl));
        assert!(
            ltr.carets.windows(2).all(|pair| pair[0].x <= pair[1].x),
            "GPU LTR 布局光标应递增：{:?}",
            ltr.carets
        );
        assert!(
            rtl.carets.windows(2).all(|pair| pair[0].x >= pair[1].x),
            "GPU RTL 布局光标应递减：{:?}",
            rtl.carets
        );
    }

    #[cfg(feature = "shaping")]
    #[test]
    fn gpu_shaped_layout_misses_after_soft_set_font() {
        let (cw, ch) = crate::cell_metrics_for(16.0);
        let cell = Size::new(cw, ch);
        let font = crate::test_fonts::latin();
        let engine = crate::MyFontEngine::new(font, 16.0, cell).expect("engine");
        let mut soft = SoftBackend::new_headless(800, 80, Box::new(engine), cell).expect("soft");
        let mut scene = GpuScene::new(None);
        let text = "hello שלום";

        let first = {
            let canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas
                .build_shaped_layout(text, 16.0)
                .expect("首次 GPU shaping")
        };

        let replacement = crate::MyFontEngine::new(crate::test_fonts::latin_mono(), 16.0, cell)
            .expect("replacement engine");
        soft.set_font(Box::new(replacement), cell);

        let second = {
            let canvas = GpuCanvas::new(&mut soft, &mut scene);
            canvas
                .build_shaped_layout(text, 16.0)
                .expect("换字体后重新 GPU shaping")
        };
        assert!(
            !std::sync::Arc::ptr_eq(&first, &second),
            "SoftBackend::set_font 后 GPU shaped 路径不能再命中旧布局"
        );
    }

    struct DirtyFont {
        size: u32,
        reset: bool,
        dirty: Vec<DirtyRect>,
    }

    impl DirtyFont {
        fn new(size: u32, reset: bool, dirty: Vec<DirtyRect>) -> Self {
            Self { size, reset, dirty }
        }
    }

    impl FontEngine for DirtyFont {
        fn glyph(&mut self, _ch: char) -> Option<&crate::GlyphInfo> {
            None
        }
        fn cell_span(&self, _ch: char) -> u32 {
            1
        }
        fn atlas(&self) -> &[u8] {
            &[]
        }
        fn atlas_size(&self) -> u32 {
            self.size
        }
        fn take_dirty(&mut self) -> (bool, Vec<DirtyRect>) {
            (self.reset, std::mem::take(&mut self.dirty))
        }
        fn begin_frame(&mut self) {}
        fn ascent(&self) -> f32 {
            12.0
        }
        fn cell_width(&self) -> f32 {
            8.0
        }
        fn cell_height(&self) -> f32 {
            16.0
        }
    }

    #[test]
    fn finish_reports_atlas_dirty_once_and_resets_pending_state() {
        let mut scene = GpuScene::new(None);
        let mut font = DirtyFont::new(
            16,
            false,
            vec![DirtyRect {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            }],
        );
        let meta = scene.finish(&mut font);
        assert!(!meta.atlas_reset);
        assert_eq!(meta.atlas_size, 16);
        assert_eq!(
            meta.atlas_updates,
            vec![AtlasUpdate {
                x: 1,
                y: 2,
                w: 3,
                h: 4,
            }]
        );
        let meta = scene.finish(&mut font);
        assert_eq!(
            meta.atlas_updates.len(),
            0,
            "脏区是消耗式协议，只能提交一次"
        );
    }

    #[test]
    fn atlas_delta_reset_discards_updates() {
        let mut font = DirtyFont::new(
            16,
            true,
            vec![DirtyRect {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            }],
        );
        let delta = AtlasDelta::commit(&mut font);
        assert!(delta.reset);
        assert_eq!(delta.size, 16);
        assert!(delta.updates.is_empty(), "reset 帧的上传矩形必须为空");
    }

    #[test]
    fn atlas_delta_normalizes_full_rect_and_filters_invalid_rects() {
        let full = AtlasUpdate {
            x: 0,
            y: 0,
            w: 16,
            h: 16,
        };
        let delta = AtlasDelta::from_parts(16, false, vec![full]);
        assert!(delta.reset, "整张图集矩形必须归一化为 reset");
        assert!(delta.updates.is_empty());

        let valid = AtlasUpdate {
            x: 1,
            y: 2,
            w: 3,
            h: 4,
        };
        let delta = AtlasDelta::from_parts(
            16,
            false,
            vec![
                valid,
                AtlasUpdate { w: 0, ..valid },
                AtlasUpdate { x: 14, ..valid },
                AtlasUpdate {
                    x: u32::MAX,
                    ..valid
                },
            ],
        );
        assert!(!delta.reset);
        assert_eq!(delta.updates, vec![valid], "非法矩形必须在 producer 侧过滤");
    }

    #[test]
    fn invalid_texture_upload_is_rejected() {
        let mut scene = GpuScene::new(None);
        assert_eq!(scene.upload_texture(0, 1, &[]), TextureId::INVALID);
        assert_eq!(scene.upload_texture(2, 2, &[0; 3]), TextureId::INVALID);
    }

    #[test]
    fn atlas_updates_must_be_non_empty_and_in_bounds() {
        let ok = AtlasUpdate {
            x: 2,
            y: 3,
            w: 4,
            h: 5,
        };
        assert!(ok.is_in_bounds(16));
        assert!(!AtlasUpdate { w: 0, ..ok }.is_in_bounds(16));
        assert!(!AtlasUpdate { h: 0, ..ok }.is_in_bounds(16));
        assert!(!AtlasUpdate { x: 16, ..ok }.is_in_bounds(16));
        assert!(!AtlasUpdate { x: 13, ..ok }.is_in_bounds(16));
        assert!(!AtlasUpdate { x: u32::MAX, ..ok }.is_in_bounds(16));
    }

    fn clip_quad_reference(
        pos: Pos,
        size: [f32; 2],
        uv: [f32; 4],
        clip: Rect,
    ) -> Option<ClippedQuad> {
        if size[0] <= 0.0 || size[1] <= 0.0 {
            return None;
        }
        let quad = Rect::new(pos.x, pos.y, size[0], size[1]);
        let inter = quad.intersect(clip);
        if inter.is_empty() {
            return None;
        }
        let sx = inter.w / quad.w;
        let sy = inter.h / quad.h;
        let du = uv[2] - uv[0];
        let dv = uv[3] - uv[1];
        let ox = (inter.x - quad.x) / quad.w;
        let oy = (inter.y - quad.y) / quad.h;
        Some(ClippedQuad {
            pos: Pos::new(inter.x, inter.y),
            size: [inter.w, inter.h],
            uv: [
                uv[0] + du * ox,
                uv[1] + dv * oy,
                uv[0] + du * (ox + sx),
                uv[1] + dv * (oy + sy),
            ],
        })
    }

    fn assert_quad_close(actual: ClippedQuad, expected: ClippedQuad, context: &str) {
        let close = |a: f32, b: f32| (a - b).abs() <= 1e-5;
        assert!(
            close(actual.pos.x, expected.pos.x)
                && close(actual.pos.y, expected.pos.y)
                && close(actual.size[0], expected.size[0])
                && close(actual.size[1], expected.size[1])
                && actual
                    .uv
                    .iter()
                    .zip(expected.uv.iter())
                    .all(|(a, b)| close(*a, *b)),
            "{context}: 快路径与参考实现不一致\nactual={actual:?}\nexpected={expected:?}"
        );
    }

    #[test]
    fn clip_quad_fully_contained_is_identity() {
        let pos = Pos::new(8.0, 12.0);
        let size = [4.0, 6.0];
        let uv = [0.125, 0.25, 0.375, 0.5];
        let quad = clip_quad(pos, size, uv, Rect::new(0.0, 0.0, 100.0, 100.0))
            .expect("完全包含的字形必须保留");

        assert_eq!(quad.pos, pos);
        assert_eq!(quad.size, size);
        assert_eq!(quad.uv, uv);
    }

    #[test]
    fn clip_quad_partial_overlap_matches_reference() {
        let cases = [
            (
                Pos::new(90.0, 10.0),
                [20.0, 6.0],
                [0.1, 0.2, 0.3, 0.4],
                Rect::new(0.0, 0.0, 100.0, 100.0),
            ),
            (
                Pos::new(-4.0, 20.0),
                [10.0, 8.0],
                [0.0, 0.0, 1.0, 1.0],
                Rect::new(0.0, 0.0, 100.0, 100.0),
            ),
            (
                Pos::new(30.0, 30.0),
                [10.0, 10.0],
                [0.25, 0.25, 0.75, 0.75],
                Rect::new(35.0, 35.0, 1.0, 1.0),
            ),
        ];
        for (index, (pos, size, uv, clip)) in cases.into_iter().enumerate() {
            let fast = clip_quad(pos, size, uv, clip);
            let reference = clip_quad_reference(pos, size, uv, clip);
            match (fast, reference) {
                (Some(fast), Some(reference)) => {
                    assert_quad_close(fast, reference, &format!("partial case {index}"));
                }
                (None, None) => {}
                other => panic!("partial case {index}: 快路径/参考实现返回不一致: {other:?}"),
            }
        }
    }

    #[test]
    fn clip_quad_outside_is_none() {
        for pos in [
            Pos::new(-20.0, 10.0),
            Pos::new(100.0, 10.0),
            Pos::new(10.0, -20.0),
            Pos::new(10.0, 100.0),
        ] {
            assert!(
                clip_quad(
                    pos,
                    [8.0, 8.0],
                    [0.0, 0.0, 1.0, 1.0],
                    Rect::new(0.0, 0.0, 100.0, 100.0)
                )
                .is_none(),
                "完全在裁剪框外的字形必须被丢弃：{pos:?}"
            );
        }
    }

    #[test]
    fn clip_quad_grid_matches_reference() {
        let positions = [-12.0_f32, 0.0, 8.0, 48.0, 92.0, 100.0, 120.0];
        let sizes = [0.0_f32, 1.0, 4.0, 16.0];
        let clips = [
            Rect::new(0.0, 0.0, 100.0, 100.0),
            Rect::new(10.0, 20.0, 30.0, 40.0),
            Rect::new(-5.0, -5.0, 20.0, 200.0),
        ];
        for &x in &positions {
            for &y in &[positions[0], positions[2], positions[5]] {
                for &w in &sizes {
                    for &h in &[sizes[0], sizes[1], sizes[3]] {
                        for clip in clips {
                            let fast =
                                clip_quad(Pos::new(x, y), [w, h], [0.0, 0.0, 1.0, 1.0], clip);
                            let reference = clip_quad_reference(
                                Pos::new(x, y),
                                [w, h],
                                [0.0, 0.0, 1.0, 1.0],
                                clip,
                            );
                            match (fast, reference) {
                                (Some(fast), Some(reference)) => assert_quad_close(
                                    fast,
                                    reference,
                                    &format!("grid x={x} y={y} w={w} h={h} clip={clip:?}"),
                                ),
                                (None, None) => {}
                                other => {
                                    panic!("grid x={x} y={y} w={w} h={h} clip={clip:?}: {other:?}")
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
