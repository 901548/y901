//! 可选 WebGL2 上屏路径（feature `webgl`）。
//!
//! 软后端仍负责产出 BGRA 像素；这里把原始 BGRA 直接上传为纹理，由片元着色器
//! 在采样后交换 R/B，再用一个覆盖全屏的三角形带绘制。它不替代软光栅，只是把
//! `putImageData` 的全帧跨界拷贝换成 `texSubImage2D` + 一次 draw，并省掉
//! WebGL 路径上的 CPU 通道转换。
//!
//! **默认关闭**：WebGL2 上下文创建或 shader 编译失败时，
//! [`crate::present::Present`] 会回退 2D。运行时上下文丢失后不会改绑 2D
//!（同一个 canvas 的上下文类型不可更换）；恢复事件到达时会重建 shader /
//! program / VAO / texture，并让下一帧强制整帧上传。启用该 feature 的站点应把
//! `y901_renderer_probe()` 作为诊断，而不是假定 WebGL 一定成功。

use std::cell::Cell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;

use crate::bindings::HtmlCanvasElement;
use crate::present::{PixelRect, UploadPlan};

/// 顶点着色器：四个顶点覆盖 NDC 全屏，并把源纹理的第一行映射到屏幕顶部。
///
/// 软后端的像素缓冲区是自上而下；纹理的 `v=0` 对应上传数据的第一行。
pub const VERTEX_SHADER: &str = r#"#version 300 es
in vec2 a_pos;
out vec2 v_uv;
void main() {
    v_uv = vec2(a_pos.x * 0.5 + 0.5, 0.5 - a_pos.y * 0.5);
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

/// 片元着色器：采样原始 BGRA 纹理，交换 R/B 后输出 RGBA。
///
/// 软后端输出的是 BGRA；纹理字节按 RGBA 解释时 `c.r` 实际是 B、`c.b` 实际是 R。
/// 因此这里显式输出 `(c.b, c.g, c.r, c.a)`。`NEAREST` 过滤且不做混合，保证与
/// 2D `putImageData` 路径逐像素一致。
pub const FRAGMENT_SHADER: &str = r#"#version 300 es
precision mediump float;
uniform sampler2D u_tex;
in vec2 v_uv;
out vec4 out_color;
void main() {
    vec4 c = texture(u_tex, v_uv);
    out_color = vec4(c.b, c.g, c.r, c.a);
}
"#;

/// GPU 场景顶点着色器：每个实例 6 个顶点，6 个 `vec4` 属性共 96 字节。
pub const SCENE_VERTEX_SHADER: &str = y901_render::GLSL_SCENE_VERTEX;

/// GPU 场景片元着色器：与 D3D11 的 `ps_main` / `ps_image` 同语义。
pub const SCENE_FRAGMENT_SHADER: &str = y901_render::GLSL_SCENE_FRAGMENT;

const VERTICES: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];

const TRIANGLE_STRIP: u32 = 0x0005;
const TRIANGLES: u32 = 0x0004;
const VERTEX_SHADER_KIND: u32 = 0x8B31;
const FRAGMENT_SHADER_KIND: u32 = 0x8B30;
const COMPILE_STATUS: u32 = 0x8B81;
const LINK_STATUS: u32 = 0x8B82;
const ARRAY_BUFFER: u32 = 0x8892;
const STATIC_DRAW: u32 = 0x88E4;
const DYNAMIC_DRAW: u32 = 0x88E8;
const FLOAT: u32 = 0x1406;
const TEXTURE_2D: u32 = 0x0DE1;
const RGBA: u32 = 0x1908;
const UNSIGNED_BYTE: u32 = 0x1401;
const RGBA8: u32 = 0x8058;
const TEXTURE0: u32 = 0x84C0;
const TEXTURE1: u32 = 0x84C1;
const TEXTURE2: u32 = 0x84C2;
const TEXTURE3: u32 = 0x84C3;
const TEXTURE_MIN_FILTER: u32 = 0x2801;
const TEXTURE_MAG_FILTER: u32 = 0x2800;
const NEAREST: u32 = 0x2600;
const LINEAR: u32 = 0x2601;
const LINEAR_MIPMAP_LINEAR: u32 = 0x2703;
const TEXTURE_WRAP_S: u32 = 0x2802;
const TEXTURE_WRAP_T: u32 = 0x2803;
const CLAMP_TO_EDGE: u32 = 0x812F;
const UNPACK_ALIGNMENT: u32 = 0x0CF5;
const UNPACK_ROW_LENGTH: u32 = 0x0CF2;
const UNPACK_SKIP_PIXELS: u32 = 0x0CF4;
const UNPACK_SKIP_ROWS: u32 = 0x0CF3;
const DEPTH_TEST: u32 = 0x0B71;
const BLEND: u32 = 0x0BE2;
const FRAMEBUFFER: u32 = 0x8D40;
const COLOR_ATTACHMENT0: u32 = 0x8CE0;
const FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const ONE: u32 = 1;
const ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const COLOR_BUFFER_BIT: u32 = 0x4000;
const MAX_LAYER_DEPTH: usize = 8;

#[wasm_bindgen]
extern "C" {
    /// `WebGL2RenderingContext`。
    #[wasm_bindgen(js_name = "WebGL2RenderingContext")]
    pub type WebGl2RenderingContext;

    /// `canvas.getContext("webgl2")`。
    #[wasm_bindgen(method, structural, js_name = "getContext")]
    fn get_context_webgl2(this: &HtmlCanvasElement, kind: &str) -> Option<WebGl2RenderingContext>;

    /// WebGL shader 对象。
    #[wasm_bindgen(js_name = "WebGLShader")]
    type WebGlShader;
    /// WebGL program 对象。
    #[wasm_bindgen(js_name = "WebGLProgram")]
    type WebGlProgram;
    /// WebGL buffer 对象。
    #[wasm_bindgen(js_name = "WebGLBuffer")]
    type WebGlBuffer;
    /// WebGL texture 对象。
    #[wasm_bindgen(js_name = "WebGLTexture")]
    type WebGlTexture;
    /// WebGL vertex array 对象。
    #[wasm_bindgen(js_name = "WebGLVertexArrayObject")]
    type WebGlVertexArrayObject;
    /// WebGL framebuffer 对象。
    #[wasm_bindgen(js_name = "WebGLFramebuffer")]
    type WebGlFramebuffer;
    /// WebGL uniform location。
    #[wasm_bindgen(js_name = "WebGLUniformLocation")]
    type WebGlUniformLocation;

    #[wasm_bindgen(method, structural, js_name = "createShader")]
    fn create_shader(this: &WebGl2RenderingContext, kind: u32) -> Option<WebGlShader>;
    #[wasm_bindgen(method, structural, js_name = "shaderSource")]
    fn shader_source(this: &WebGl2RenderingContext, shader: &WebGlShader, source: &str);
    #[wasm_bindgen(method, structural, js_name = "compileShader")]
    fn compile_shader(this: &WebGl2RenderingContext, shader: &WebGlShader);
    #[wasm_bindgen(method, structural, js_name = "getShaderParameter")]
    fn get_shader_parameter(
        this: &WebGl2RenderingContext,
        shader: &WebGlShader,
        pname: u32,
    ) -> JsValue;
    #[wasm_bindgen(method, structural, js_name = "getShaderInfoLog")]
    fn get_shader_info_log(this: &WebGl2RenderingContext, shader: &WebGlShader) -> Option<String>;
    #[wasm_bindgen(method, structural, js_name = "deleteShader")]
    fn delete_shader(this: &WebGl2RenderingContext, shader: &WebGlShader);

    #[wasm_bindgen(method, structural, js_name = "createProgram")]
    fn create_program(this: &WebGl2RenderingContext) -> Option<WebGlProgram>;
    #[wasm_bindgen(method, structural, js_name = "attachShader")]
    fn attach_shader(this: &WebGl2RenderingContext, program: &WebGlProgram, shader: &WebGlShader);
    #[wasm_bindgen(method, structural, js_name = "linkProgram")]
    fn link_program(this: &WebGl2RenderingContext, program: &WebGlProgram);
    #[wasm_bindgen(method, structural, js_name = "deleteProgram")]
    fn delete_program(this: &WebGl2RenderingContext, program: &WebGlProgram);
    #[wasm_bindgen(method, structural, js_name = "getProgramParameter")]
    fn get_program_parameter(
        this: &WebGl2RenderingContext,
        program: &WebGlProgram,
        pname: u32,
    ) -> JsValue;
    #[wasm_bindgen(method, structural, js_name = "getProgramInfoLog")]
    fn get_program_info_log(
        this: &WebGl2RenderingContext,
        program: &WebGlProgram,
    ) -> Option<String>;
    #[wasm_bindgen(method, structural, js_name = "useProgram")]
    fn use_program(this: &WebGl2RenderingContext, program: &WebGlProgram);
    #[wasm_bindgen(method, structural, js_name = "getAttribLocation")]
    fn get_attrib_location(
        this: &WebGl2RenderingContext,
        program: &WebGlProgram,
        name: &str,
    ) -> i32;
    #[wasm_bindgen(method, structural, js_name = "getUniformLocation")]
    fn get_uniform_location(
        this: &WebGl2RenderingContext,
        program: &WebGlProgram,
        name: &str,
    ) -> Option<WebGlUniformLocation>;
    #[wasm_bindgen(method, structural, js_name = "uniform1i")]
    fn uniform1i(this: &WebGl2RenderingContext, location: &WebGlUniformLocation, value: i32);
    #[wasm_bindgen(method, structural, js_name = "uniform1f")]
    fn uniform1f(this: &WebGl2RenderingContext, location: &WebGlUniformLocation, value: f32);
    #[wasm_bindgen(method, structural, js_name = "uniform2f")]
    fn uniform2f(this: &WebGl2RenderingContext, location: &WebGlUniformLocation, x: f32, y: f32);

    #[wasm_bindgen(method, structural, js_name = "createBuffer")]
    fn create_buffer(this: &WebGl2RenderingContext) -> Option<WebGlBuffer>;
    #[wasm_bindgen(method, structural, js_name = "deleteBuffer")]
    fn delete_buffer(this: &WebGl2RenderingContext, buffer: &WebGlBuffer);
    #[wasm_bindgen(method, structural, js_name = "bindBuffer")]
    fn bind_buffer(this: &WebGl2RenderingContext, target: u32, buffer: &WebGlBuffer);
    #[wasm_bindgen(method, structural, js_name = "bufferData")]
    fn buffer_data_f32(this: &WebGl2RenderingContext, target: u32, data: &[f32], usage: u32);
    #[wasm_bindgen(method, structural, js_name = "bufferData")]
    fn buffer_data_bytes(this: &WebGl2RenderingContext, target: u32, data: &[u8], usage: u32);
    #[wasm_bindgen(method, structural, js_name = "createVertexArray")]
    fn create_vertex_array(this: &WebGl2RenderingContext) -> Option<WebGlVertexArrayObject>;
    #[wasm_bindgen(method, structural, js_name = "deleteVertexArray")]
    fn delete_vertex_array(this: &WebGl2RenderingContext, vertex_array: &WebGlVertexArrayObject);
    #[wasm_bindgen(method, structural, js_name = "bindVertexArray")]
    fn bind_vertex_array(this: &WebGl2RenderingContext, vertex_array: &WebGlVertexArrayObject);
    #[wasm_bindgen(method, structural, js_name = "enableVertexAttribArray")]
    fn enable_vertex_attrib_array(this: &WebGl2RenderingContext, index: u32);
    #[wasm_bindgen(method, structural, js_name = "vertexAttribPointer")]
    fn vertex_attrib_pointer_f32(
        this: &WebGl2RenderingContext,
        index: u32,
        size: i32,
        kind: u32,
        normalized: bool,
        stride: i32,
        offset: i32,
    );
    #[wasm_bindgen(method, structural, js_name = "vertexAttribDivisor")]
    fn vertex_attrib_divisor(this: &WebGl2RenderingContext, index: u32, divisor: u32);

    #[wasm_bindgen(method, structural, js_name = "createTexture")]
    fn create_texture(this: &WebGl2RenderingContext) -> Option<WebGlTexture>;
    #[wasm_bindgen(method, structural, js_name = "deleteTexture")]
    fn delete_texture(this: &WebGl2RenderingContext, texture: &WebGlTexture);
    #[wasm_bindgen(method, structural, js_name = "bindTexture")]
    fn bind_texture(this: &WebGl2RenderingContext, target: u32, texture: &WebGlTexture);
    #[wasm_bindgen(method, structural, js_name = "bindTexture")]
    fn bind_texture_optional(
        this: &WebGl2RenderingContext,
        target: u32,
        texture: Option<&WebGlTexture>,
    );
    #[wasm_bindgen(method, structural, js_name = "activeTexture")]
    fn active_texture(this: &WebGl2RenderingContext, texture: u32);
    #[wasm_bindgen(method, structural, js_name = "texParameteri")]
    fn tex_parameteri(this: &WebGl2RenderingContext, target: u32, pname: u32, value: i32);
    #[wasm_bindgen(method, structural, js_name = "pixelStorei")]
    fn pixel_storei(this: &WebGl2RenderingContext, pname: u32, value: i32);
    #[wasm_bindgen(method, structural, js_name = "texImage2D")]
    fn tex_image_2d_rgba8(
        this: &WebGl2RenderingContext,
        target: u32,
        level: i32,
        internal_format: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        kind: u32,
        pixels: &[u8],
    );
    #[wasm_bindgen(method, structural, js_name = "texImage2D")]
    #[allow(clippy::too_many_arguments)]
    fn tex_image_2d_rgba8_empty(
        this: &WebGl2RenderingContext,
        target: u32,
        level: i32,
        internal_format: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        kind: u32,
        pixels: JsValue,
    );
    #[wasm_bindgen(method, structural, js_name = "texSubImage2D")]
    fn tex_sub_image_2d_rgba8(
        this: &WebGl2RenderingContext,
        target: u32,
        level: i32,
        x_offset: i32,
        y_offset: i32,
        width: i32,
        height: i32,
        format: u32,
        kind: u32,
        pixels: &[u8],
    );
    #[wasm_bindgen(method, structural, js_name = "copyTexSubImage2D")]
    #[allow(clippy::too_many_arguments)]
    fn copy_tex_sub_image_2d(
        this: &WebGl2RenderingContext,
        target: u32,
        level: i32,
        x_offset: i32,
        y_offset: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    );

    #[wasm_bindgen(method, structural, js_name = "viewport")]
    fn viewport(this: &WebGl2RenderingContext, x: i32, y: i32, width: i32, height: i32);
    #[wasm_bindgen(method, structural, js_name = "enable")]
    fn enable(this: &WebGl2RenderingContext, capability: u32);
    #[wasm_bindgen(method, structural, js_name = "disable")]
    fn disable(this: &WebGl2RenderingContext, capability: u32);
    #[wasm_bindgen(method, structural, js_name = "blendFunc")]
    fn blend_func(this: &WebGl2RenderingContext, sfactor: u32, dfactor: u32);
    #[wasm_bindgen(method, structural, js_name = "clearColor")]
    fn clear_color(this: &WebGl2RenderingContext, red: f32, green: f32, blue: f32, alpha: f32);
    #[wasm_bindgen(method, structural, js_name = "clear")]
    fn clear(this: &WebGl2RenderingContext, mask: u32);
    #[wasm_bindgen(method, structural, js_name = "drawArrays")]
    fn draw_arrays(this: &WebGl2RenderingContext, mode: u32, first: i32, count: i32);
    #[wasm_bindgen(method, structural, js_name = "drawArraysInstanced")]
    fn draw_arrays_instanced(
        this: &WebGl2RenderingContext,
        mode: u32,
        first: i32,
        count: i32,
        instance_count: i32,
    );
    #[wasm_bindgen(method, structural, js_name = "isContextLost")]
    fn is_context_lost(this: &WebGl2RenderingContext) -> bool;
    #[wasm_bindgen(method, structural, js_name = "createFramebuffer")]
    fn create_framebuffer(this: &WebGl2RenderingContext) -> Option<WebGlFramebuffer>;
    #[wasm_bindgen(method, structural, js_name = "deleteFramebuffer")]
    fn delete_framebuffer(this: &WebGl2RenderingContext, framebuffer: &WebGlFramebuffer);
    #[wasm_bindgen(method, structural, js_name = "bindFramebuffer")]
    fn bind_framebuffer(
        this: &WebGl2RenderingContext,
        target: u32,
        framebuffer: Option<&WebGlFramebuffer>,
    );
    #[wasm_bindgen(method, structural, js_name = "framebufferTexture2D")]
    fn framebuffer_texture_2d(
        this: &WebGl2RenderingContext,
        target: u32,
        attachment: u32,
        textarget: u32,
        texture: Option<&WebGlTexture>,
        level: i32,
    );
    #[wasm_bindgen(method, structural, js_name = "checkFramebufferStatus")]
    fn check_framebuffer_status(this: &WebGl2RenderingContext, target: u32) -> u32;
}

/// 浏览器 WebGL 上下文事件与 GPU 资源重建状态。
///
/// 事件监听器由 `WasmState::install_listeners` 持有；渲染器自己也保留一份
/// `Rc` 句柄，用来判断恢复事件是否已经到达。监听器不能直接借用
/// `WasmState`（事件可能在一帧中途投递），所以这里只用 `Cell` 记录计数。
#[derive(Clone, Default)]
pub struct WebGlContextSignals {
    lost_events: Rc<Cell<u32>>,
    restored_events: Rc<Cell<u32>>,
}

impl WebGlContextSignals {
    /// 记录一次 `webglcontextlost`。
    pub fn record_lost(&self) {
        self.lost_events
            .set(self.lost_events.get().saturating_add(1));
    }

    /// 记录一次 `webglcontextrestored`。
    pub fn record_restored(&self) {
        self.restored_events
            .set(self.restored_events.get().saturating_add(1));
    }

    /// 累计丢失事件数。
    pub fn lost_events(&self) -> u32 {
        self.lost_events.get()
    }

    /// 累计恢复事件数。
    pub fn restored_events(&self) -> u32 {
        self.restored_events.get()
    }
}

/// 上下文状态快照（供只读验收探针使用）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WebGlContextStatus {
    /// 当前上下文不可用（丢失后尚未成功重建）。
    pub lost: bool,
    /// 累计 `webglcontextlost` 事件数。
    pub lost_events: u32,
    /// 累计 `webglcontextrestored` 事件数。
    pub restored_events: u32,
    /// shader / program / VAO / texture 成功重建次数（不含首次初始化）。
    pub rebuilds: u32,
}

struct BlitResources {
    program: WebGlProgram,
    vertex_array: WebGlVertexArrayObject,
    buffer: WebGlBuffer,
    texture: WebGlTexture,
}

struct LayerTarget {
    framebuffer: WebGlFramebuffer,
    texture: WebGlTexture,
}

struct SceneResources {
    program: WebGlProgram,
    vertex_array: WebGlVertexArrayObject,
    buffer: WebGlBuffer,
    atlas: WebGlTexture,
    atlas_size: u32,
    images: std::collections::HashMap<u64, WebGlTexture>,
    layer_targets: Vec<LayerTarget>,
    backdrop_target: Option<LayerTarget>,
    blur_target: Option<LayerTarget>,
    layer_target_size: (u32, u32),
    u_viewport: WebGlUniformLocation,
    u_gamma: WebGlUniformLocation,
    u_image_mode: WebGlUniformLocation,
    u_backdrop: WebGlUniformLocation,
    u_mask: WebGlUniformLocation,
}

struct GlResources {
    blit: BlitResources,
    scene: Option<SceneResources>,
}

/// WebGL2 呈现器。字段只在真实浏览器里可用；native 构建仅做编译与纯函数测试。
pub struct WebGlRenderer {
    gl: WebGl2RenderingContext,
    signals: WebGlContextSignals,
    resources: Option<GlResources>,
    size: (u32, u32),
    last_restore: u32,
    rebuilds: u32,
    resources_generation: u64,
    saw_loss: bool,
    error: Option<String>,
    scene_error: Option<String>,
}

/// 一帧实例化场景提交后的可观测计数。
///
/// `atlas_bytes` 是本帧实际写入字形纹理的字节数；首帧或图集重建时为整张图集，
/// 其余帧为脏矩形面积之和。实例/批次计数与 `GpuScene` 的最终提交一致。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneSubmitStats {
    /// 本帧上传的字形图集字节数。
    pub atlas_bytes: u64,
    /// 推进的实例数。
    pub instances: u32,
    /// 实际提交绘制的实例数（缺失图片纹理的批次会被跳过）。
    pub instances_drawn: u32,
    /// 实际绘制批次数。
    pub batches: u32,
}

impl WebGlRenderer {
    /// 创建上下文、编译上屏与场景 shader、建立实例缓冲和纹理。
    ///
    /// 场景 shader 失败时仍保留纹理上屏资源：调用方可用软后端继续渲染，
    /// 再由 WebGL 把整帧纹理送上屏。上下文本身不可用时才返回 `Err`。
    pub fn new(canvas: &HtmlCanvasElement) -> Result<Self, String> {
        let gl = canvas
            .get_context_webgl2("webgl2")
            .ok_or_else(|| "WebGL2 上下文不可用".to_string())?;
        if gl.is_context_lost() {
            return Err("WebGL2 上下文创建后立即丢失".to_string());
        }

        let signals = WebGlContextSignals::default();
        let mut renderer = Self {
            gl,
            signals,
            resources: None,
            size: (0, 0),
            last_restore: 0,
            rebuilds: 0,
            resources_generation: 0,
            saw_loss: false,
            error: None,
            scene_error: None,
        };
        renderer.create_resources()?;
        Ok(renderer)
    }

    /// 上下文信号句柄：由事件监听器写入，渲染器只读。
    pub fn signals(&self) -> WebGlContextSignals {
        self.signals.clone()
    }

    /// 当前上下文状态快照。
    pub fn context_status(&self) -> WebGlContextStatus {
        WebGlContextStatus {
            lost: self.needs_rebuild() || self.gl.is_context_lost(),
            lost_events: self.signals.lost_events(),
            restored_events: self.signals.restored_events(),
            rebuilds: self.rebuilds,
        }
    }

    /// 下一帧是否必须整帧重传（丢失、等待恢复或恢复后资源尚未重建）。
    pub fn needs_full_upload(&self) -> bool {
        self.needs_rebuild() || self.gl.is_context_lost()
    }

    /// 场景实例管线是否可用。
    pub fn scene_ready(&self) -> bool {
        !self.gl.is_context_lost()
            && !self.needs_rebuild()
            && self
                .resources
                .as_ref()
                .is_some_and(|resources| resources.scene.is_some())
    }

    /// 当前 WebGL2 上下文是否处于丢失状态。
    pub fn is_context_lost(&self) -> bool {
        self.gl.is_context_lost()
    }

    /// GPU 资源代次；上下文恢复并重建资源后会递增。
    pub fn resources_generation(&self) -> u64 {
        self.resources_generation
    }

    /// 场景 shader / 资源编译失败原因（纹理上屏回退仍可能可用）。
    pub fn scene_error(&self) -> Option<&str> {
        self.scene_error.as_deref()
    }

    /// 最近一次上下文/资源重建失败原因。
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref().or(self.scene_error.as_deref())
    }

    fn needs_rebuild(&self) -> bool {
        self.saw_loss
            || self.resources.is_none()
            || self.last_restore != self.signals.restored_events()
    }

    /// 在同一个 WebGL2 上下文对象上重建全部 GPU 资源。
    ///
    /// 上下文丢失后 shader / program / VAO / buffer / texture 都会失效，不能复用；
    /// 恢复后必须重新创建。上下文对象本身保持不变，因此不需要（也不能）重新
    /// `getContext`。
    fn create_resources(&mut self) -> Result<(), String> {
        let gl = &self.gl;
        let blit = create_blit_resources(gl)?;
        let (scene, scene_error) = match create_scene_resources(gl) {
            Ok(scene) => (Some(scene), None),
            Err(error) => {
                eprintln!("[y901] WebGL2 场景管线不可用，回退纹理上屏：{error}");
                (None, Some(error))
            }
        };

        self.resources = Some(GlResources { blit, scene });
        self.resources_generation = self.resources_generation.wrapping_add(1);
        self.scene_error = scene_error;
        self.size = (0, 0);
        self.saw_loss = false;
        self.last_restore = self.signals.restored_events();
        self.error = None;
        gl.pixel_storei(UNPACK_ALIGNMENT, 1);
        Ok(())
    }

    fn rebuild_after_loss(&mut self) -> Result<(), String> {
        self.create_resources()?;
        self.rebuilds = self.rebuilds.saturating_add(1);
        Ok(())
    }

    fn mark_lost(&mut self) {
        self.saw_loss = true;
        self.resources = None;
        self.size = (0, 0);
    }

    /// 上传本帧像素；返回 `true` 表示需要再调用 [`Self::draw`]。
    ///
    /// `Skip` 或上下文丢失时不发任何 GL 调用。
    pub fn upload(&mut self, pixels: &[u8], w: u32, h: u32, plan: &UploadPlan) -> bool {
        if self.gl.is_context_lost() {
            self.mark_lost();
            return false;
        }
        if self.needs_rebuild() {
            if let Err(error) = self.rebuild_after_loss() {
                self.error = Some(error);
                return false;
            }
        }
        let Some(resources) = self.resources.as_ref() else {
            return false;
        };
        let need = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if w == 0 || h == 0 || pixels.len() < need {
            return false;
        }
        self.gl.bind_texture(TEXTURE_2D, &resources.blit.texture);

        let size_changed = self.size != (w, h);
        if size_changed {
            self.reset_unpack_state();
            self.gl.tex_image_2d_rgba8(
                TEXTURE_2D,
                0,
                RGBA8 as i32,
                w as i32,
                h as i32,
                0,
                RGBA,
                UNSIGNED_BYTE,
                pixels,
            );
            self.size = (w, h);
            self.gl.viewport(0, 0, w as i32, h as i32);
            return true;
        }

        match plan {
            UploadPlan::Skip => false,
            UploadPlan::Full => {
                self.reset_unpack_state();
                self.gl.tex_sub_image_2d_rgba8(
                    TEXTURE_2D,
                    0,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    RGBA,
                    UNSIGNED_BYTE,
                    pixels,
                );
                true
            }
            UploadPlan::Rects(rects) => {
                for r in rects {
                    self.upload_rect(pixels, w, *r);
                }
                self.reset_unpack_state();
                !rects.is_empty()
            }
        }
    }

    /// 绘制覆盖全屏的纹理。
    pub fn draw(&self) {
        let Some(resources) = self.resources.as_ref() else {
            return;
        };
        if self.gl.is_context_lost() {
            return;
        }
        self.gl.use_program(&resources.blit.program);
        self.gl.bind_vertex_array(&resources.blit.vertex_array);
        self.gl.active_texture(TEXTURE0);
        self.gl.bind_texture(TEXTURE_2D, &resources.blit.texture);
        self.gl.draw_arrays(TRIANGLE_STRIP, 0, 4);
    }

    /// 用实例化 GPU 管线渲染一帧场景。
    ///
    /// `atlas` 是 CPU 字形图集（RGBA，RGB = 覆盖率），`meta` 描述图集脏区、
    /// 图片上传/释放事件。失败后调用方可回到软后端 + [`Self::upload`]。
    pub fn render_scene(
        &mut self,
        scene: &y901_render::GpuScene,
        atlas: &[u8],
        atlas_size: u32,
        meta: &y901_render::GpuFrameMeta,
        clear: y901_ui::Color,
    ) -> Result<SceneSubmitStats, String> {
        if self.gl.is_context_lost() {
            self.mark_lost();
            return Err("WebGL2 上下文已丢失".to_string());
        }
        if self.needs_rebuild() {
            // 不在场景路径里顺手重建：调用方需要先走一次 CPU/纹理上屏，
            // 让新上下文完成资源重建并触发图片纹理重传。这里返回可恢复错误。
            return Err("WebGL2 资源等待重建".to_string());
        }
        let Some(resources) = self.resources.as_mut() else {
            return Err("WebGL2 资源尚未创建".to_string());
        };
        let Some(scene_res) = resources.scene.as_mut() else {
            return Err(self
                .scene_error
                .clone()
                .unwrap_or_else(|| "WebGL2 场景管线不可用".to_string()));
        };

        release_images(&self.gl, scene_res, meta);
        let atlas_bytes = upload_atlas(&self.gl, scene_res, atlas, atlas_size, meta)?;
        upload_images(&self.gl, scene_res, meta)?;
        let viewport = scene.viewport();
        let layered = if scene.has_layers() {
            let ops = scene.render_ops();
            let required = y901_render::gpu::validate_gpu_layer_ops(
                scene.instances().len(),
                &ops,
                viewport.w.max(1.0),
                viewport.h.max(1.0),
                |id| scene_res.images.contains_key(&id),
            )
            .map_err(|reason| format!("WebGL2 图层指令无效：{reason}"))?;
            Some((ops, required))
        } else {
            None
        };
        for unit in [TEXTURE0, TEXTURE1, TEXTURE2, TEXTURE3] {
            self.gl.active_texture(unit);
            self.gl.bind_texture(TEXTURE_2D, &scene_res.atlas);
        }
        self.gl.active_texture(TEXTURE0);

        self.gl.bind_framebuffer(FRAMEBUFFER, None);
        self.gl.bind_vertex_array(&scene_res.vertex_array);
        self.gl.bind_buffer(ARRAY_BUFFER, &scene_res.buffer);
        self.gl.use_program(&scene_res.program);
        self.gl
            .uniform2f(&scene_res.u_viewport, viewport.w, viewport.h);
        self.gl.uniform1f(&scene_res.u_gamma, 1.0 / 2.2);
        self.gl.viewport(0, 0, viewport.w as i32, viewport.h as i32);
        self.gl.enable(BLEND);
        self.gl.blend_func(ONE, ONE_MINUS_SRC_ALPHA);
        self.gl.disable(DEPTH_TEST);
        self.gl.clear_color(
            clear.r.clamp(0.0, 1.0),
            clear.g.clamp(0.0, 1.0),
            clear.b.clamp(0.0, 1.0),
            clear.a.clamp(0.0, 1.0),
        );
        self.gl.clear(COLOR_BUFFER_BIT);

        if let Some((ops, required)) = layered {
            return render_layered_scene(
                &self.gl,
                scene_res,
                scene,
                viewport,
                atlas_bytes,
                required,
                &ops,
            );
        }

        let mut drawn_instances = 0u32;
        let mut drawn_batches = 0u32;
        for batch in scene.batches_iter() {
            if batch.count == 0 {
                continue;
            }
            match batch.image {
                Some(id) => {
                    let Some(texture) = scene_res.images.get(&id) else {
                        continue;
                    };
                    self.gl.active_texture(TEXTURE1);
                    self.gl.bind_texture(TEXTURE_2D, texture);
                    self.gl.uniform1i(&scene_res.u_image_mode, 1);
                }
                None => {
                    self.gl.active_texture(TEXTURE0);
                    self.gl.bind_texture(TEXTURE_2D, &scene_res.atlas);
                    self.gl.uniform1i(&scene_res.u_image_mode, 0);
                }
            }
            let instances = scene.batch_instances(batch);
            let bytes = y901_render::instances_as_bytes(instances);
            if bytes.is_empty() {
                continue;
            }
            // WebGL2 没有 StartInstance；每个批次必须重新上传自己的实例切片，
            // 否则所有批次都会从实例 0 开始画。实例本就是 96 字节的连续 `f32`
            // 布局，直接上传字节视图，避免逐字段展开到临时 `Vec<f32>`。
            self.gl.buffer_data_bytes(ARRAY_BUFFER, bytes, DYNAMIC_DRAW);
            self.gl.draw_arrays_instanced(
                TRIANGLES,
                0,
                6,
                instances.len().min(i32::MAX as usize) as i32,
            );
            drawn_instances =
                drawn_instances.saturating_add(instances.len().min(u32::MAX as usize) as u32);
            drawn_batches = drawn_batches.saturating_add(1);
        }
        Ok(SceneSubmitStats {
            atlas_bytes,
            instances: scene.instances().len().min(u32::MAX as usize) as u32,
            instances_drawn: drawn_instances,
            batches: drawn_batches,
        })
    }

    /// 是否已创建有效纹理尺寸。
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    fn upload_rect(&mut self, pixels: &[u8], w: u32, r: PixelRect) {
        self.gl.pixel_storei(UNPACK_ROW_LENGTH, w as i32);
        self.gl.pixel_storei(UNPACK_SKIP_PIXELS, r.x as i32);
        self.gl.pixel_storei(UNPACK_SKIP_ROWS, r.y as i32);
        self.gl.tex_sub_image_2d_rgba8(
            TEXTURE_2D,
            0,
            r.x as i32,
            r.y as i32,
            r.w as i32,
            r.h as i32,
            RGBA,
            UNSIGNED_BYTE,
            pixels,
        );
    }

    fn reset_unpack_state(&self) {
        self.gl.pixel_storei(UNPACK_ROW_LENGTH, 0);
        self.gl.pixel_storei(UNPACK_SKIP_PIXELS, 0);
        self.gl.pixel_storei(UNPACK_SKIP_ROWS, 0);
    }
}

fn delete_gl_resources(gl: &WebGl2RenderingContext, resources: GlResources) {
    let GlResources { blit, scene } = resources;
    gl.delete_texture(&blit.texture);
    gl.delete_buffer(&blit.buffer);
    gl.delete_vertex_array(&blit.vertex_array);
    gl.delete_program(&blit.program);
    if let Some(scene) = scene {
        for texture in scene.images.into_values() {
            gl.delete_texture(&texture);
        }
        for target in scene.layer_targets {
            gl.delete_framebuffer(&target.framebuffer);
            gl.delete_texture(&target.texture);
        }
        for target in [scene.backdrop_target, scene.blur_target]
            .into_iter()
            .flatten()
        {
            gl.delete_framebuffer(&target.framebuffer);
            gl.delete_texture(&target.texture);
        }
        gl.delete_texture(&scene.atlas);
        gl.delete_buffer(&scene.buffer);
        gl.delete_vertex_array(&scene.vertex_array);
        gl.delete_program(&scene.program);
    }
}

impl Drop for WebGlRenderer {
    fn drop(&mut self) {
        if let Some(resources) = self.resources.take() {
            if !self.gl.is_context_lost() {
                delete_gl_resources(&self.gl, resources);
            }
        }
    }
}

fn link_program(
    gl: &WebGl2RenderingContext,
    vertex_source: &str,
    fragment_source: &str,
    label: &str,
) -> Result<WebGlProgram, String> {
    let vertex = compile_shader(gl, VERTEX_SHADER_KIND, vertex_source)?;
    let fragment = match compile_shader(gl, FRAGMENT_SHADER_KIND, fragment_source) {
        Ok(fragment) => fragment,
        Err(error) => {
            gl.delete_shader(&vertex);
            return Err(error);
        }
    };
    let Some(program) = gl.create_program() else {
        gl.delete_shader(&vertex);
        gl.delete_shader(&fragment);
        return Err("createProgram 返回 null".to_string());
    };
    gl.attach_shader(&program, &vertex);
    gl.attach_shader(&program, &fragment);
    gl.link_program(&program);
    gl.delete_shader(&vertex);
    gl.delete_shader(&fragment);
    if !gl
        .get_program_parameter(&program, LINK_STATUS)
        .as_bool()
        .unwrap_or(false)
    {
        let log = gl
            .get_program_info_log(&program)
            .unwrap_or_else(|| "(no program log)".to_string());
        gl.delete_program(&program);
        return Err(format!("WebGL2 {label} linkProgram 失败：{log}"));
    }
    Ok(program)
}

fn cleanup_gl_objects(
    gl: &WebGl2RenderingContext,
    program: Option<&WebGlProgram>,
    vertex_array: Option<&WebGlVertexArrayObject>,
    buffer: Option<&WebGlBuffer>,
    texture: Option<&WebGlTexture>,
) {
    if let Some(texture) = texture {
        gl.delete_texture(texture);
    }
    if let Some(buffer) = buffer {
        gl.delete_buffer(buffer);
    }
    if let Some(vertex_array) = vertex_array {
        gl.delete_vertex_array(vertex_array);
    }
    if let Some(program) = program {
        gl.delete_program(program);
    }
}

fn create_blit_resources(gl: &WebGl2RenderingContext) -> Result<BlitResources, String> {
    let program = link_program(gl, VERTEX_SHADER, FRAGMENT_SHADER, "上屏")?;
    let a_pos = gl.get_attrib_location(&program, "a_pos");
    if a_pos < 0 {
        gl.delete_program(&program);
        return Err("WebGL2 找不到 a_pos attribute".to_string());
    }
    let Some(vertex_array) = gl.create_vertex_array() else {
        gl.delete_program(&program);
        return Err("createVertexArray 返回 null".to_string());
    };
    gl.bind_vertex_array(&vertex_array);
    let Some(buffer) = gl.create_buffer() else {
        cleanup_gl_objects(gl, Some(&program), Some(&vertex_array), None, None);
        return Err("createBuffer 返回 null".to_string());
    };
    gl.bind_buffer(ARRAY_BUFFER, &buffer);
    gl.buffer_data_f32(ARRAY_BUFFER, &VERTICES, STATIC_DRAW);
    gl.enable_vertex_attrib_array(a_pos as u32);
    gl.vertex_attrib_pointer_f32(a_pos as u32, 2, FLOAT, false, 0, 0);

    let Some(texture) = gl.create_texture() else {
        cleanup_gl_objects(gl, Some(&program), Some(&vertex_array), Some(&buffer), None);
        return Err("createTexture 返回 null".to_string());
    };
    gl.active_texture(TEXTURE0);
    gl.bind_texture(TEXTURE_2D, &texture);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST as i32);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST as i32);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_S, CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE as i32);

    let Some(uniform) = gl.get_uniform_location(&program, "u_tex") else {
        cleanup_gl_objects(
            gl,
            Some(&program),
            Some(&vertex_array),
            Some(&buffer),
            Some(&texture),
        );
        return Err("WebGL2 找不到 u_tex uniform".to_string());
    };
    gl.use_program(&program);
    gl.uniform1i(&uniform, 0);
    gl.disable(BLEND);
    gl.disable(DEPTH_TEST);
    gl.pixel_storei(UNPACK_ALIGNMENT, 1);

    Ok(BlitResources {
        program,
        vertex_array,
        buffer,
        texture,
    })
}

fn create_scene_resources(gl: &WebGl2RenderingContext) -> Result<SceneResources, String> {
    let program = link_program(gl, SCENE_VERTEX_SHADER, SCENE_FRAGMENT_SHADER, "场景")?;
    let Some(vertex_array) = gl.create_vertex_array() else {
        gl.delete_program(&program);
        return Err("createVertexArray 返回 null".to_string());
    };
    gl.bind_vertex_array(&vertex_array);
    let Some(buffer) = gl.create_buffer() else {
        cleanup_gl_objects(gl, Some(&program), Some(&vertex_array), None, None);
        return Err("createBuffer 返回 null".to_string());
    };
    gl.bind_buffer(ARRAY_BUFFER, &buffer);
    gl.buffer_data_f32(ARRAY_BUFFER, &[0.0; 24], DYNAMIC_DRAW);
    for i in 0..6u32 {
        gl.enable_vertex_attrib_array(i);
        gl.vertex_attrib_pointer_f32(i, 4, FLOAT, false, 96, (i * 16) as i32);
        gl.vertex_attrib_divisor(i, 1);
    }

    let Some(atlas) = gl.create_texture() else {
        cleanup_gl_objects(gl, Some(&program), Some(&vertex_array), Some(&buffer), None);
        return Err("createTexture 返回 null".to_string());
    };
    gl.active_texture(TEXTURE0);
    gl.bind_texture(TEXTURE_2D, &atlas);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, LINEAR as i32);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, LINEAR as i32);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_S, CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE as i32);
    gl.tex_image_2d_rgba8(
        TEXTURE_2D,
        0,
        RGBA8 as i32,
        1,
        1,
        0,
        RGBA,
        UNSIGNED_BYTE,
        &[0, 0, 0, 0],
    );

    let uniforms = (|| {
        Some((
            gl.get_uniform_location(&program, "u_viewport")?,
            gl.get_uniform_location(&program, "u_gamma")?,
            gl.get_uniform_location(&program, "u_image_mode")?,
            gl.get_uniform_location(&program, "u_atlas")?,
            gl.get_uniform_location(&program, "u_image")?,
            gl.get_uniform_location(&program, "u_backdrop")?,
            gl.get_uniform_location(&program, "u_mask")?,
        ))
    })();
    let Some((u_viewport, u_gamma, u_image_mode, u_atlas, u_image, u_backdrop, u_mask)) = uniforms
    else {
        cleanup_gl_objects(
            gl,
            Some(&program),
            Some(&vertex_array),
            Some(&buffer),
            Some(&atlas),
        );
        return Err("WebGL2 场景 uniform 不完整".to_string());
    };
    gl.use_program(&program);
    gl.uniform1i(&u_atlas, 0);
    gl.uniform1i(&u_image, 1);
    gl.uniform1i(&u_backdrop, 2);
    gl.uniform1i(&u_mask, 3);
    gl.enable(BLEND);
    gl.blend_func(ONE, ONE_MINUS_SRC_ALPHA);
    gl.disable(DEPTH_TEST);
    gl.pixel_storei(UNPACK_ALIGNMENT, 1);

    Ok(SceneResources {
        program,
        vertex_array,
        buffer,
        atlas,
        atlas_size: 0,
        images: std::collections::HashMap::new(),
        layer_targets: Vec::new(),
        backdrop_target: None,
        blur_target: None,
        layer_target_size: (0, 0),
        u_viewport,
        u_gamma,
        u_image_mode,
        u_backdrop,
        u_mask,
    })
}

fn upload_atlas(
    gl: &WebGl2RenderingContext,
    scene: &mut SceneResources,
    atlas: &[u8],
    atlas_size: u32,
    meta: &y901_render::GpuFrameMeta,
) -> Result<u64, String> {
    if atlas_size == 0 {
        scene.atlas_size = 0;
        return Ok(0);
    }
    let need = (atlas_size as usize)
        .checked_mul(atlas_size as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "图集尺寸溢出".to_string())?;
    if atlas.len() < need {
        return Err(format!("图集像素长度不足：{} < {}", atlas.len(), need));
    }

    gl.active_texture(TEXTURE0);
    gl.bind_texture(TEXTURE_2D, &scene.atlas);
    if meta.atlas_reset || scene.atlas_size != atlas_size {
        gl.pixel_storei(UNPACK_ROW_LENGTH, 0);
        gl.pixel_storei(UNPACK_SKIP_PIXELS, 0);
        gl.pixel_storei(UNPACK_SKIP_ROWS, 0);
        gl.tex_image_2d_rgba8(
            TEXTURE_2D,
            0,
            RGBA8 as i32,
            atlas_size as i32,
            atlas_size as i32,
            0,
            RGBA,
            UNSIGNED_BYTE,
            &atlas[..need],
        );
        scene.atlas_size = atlas_size;
        return Ok(need as u64);
    }
    let mut uploaded = 0u64;
    for update in &meta.atlas_updates {
        if !update.is_in_bounds(atlas_size) {
            continue;
        }
        uploaded = uploaded.saturating_add(
            (update.w as u64)
                .saturating_mul(update.h as u64)
                .saturating_mul(4),
        );
        gl.pixel_storei(UNPACK_ROW_LENGTH, atlas_size as i32);
        gl.pixel_storei(UNPACK_SKIP_PIXELS, update.x as i32);
        gl.pixel_storei(UNPACK_SKIP_ROWS, update.y as i32);
        gl.tex_sub_image_2d_rgba8(
            TEXTURE_2D,
            0,
            update.x as i32,
            update.y as i32,
            update.w as i32,
            update.h as i32,
            RGBA,
            UNSIGNED_BYTE,
            atlas,
        );
    }
    gl.pixel_storei(UNPACK_ROW_LENGTH, 0);
    gl.pixel_storei(UNPACK_SKIP_PIXELS, 0);
    gl.pixel_storei(UNPACK_SKIP_ROWS, 0);
    Ok(uploaded)
}

fn upload_images(
    gl: &WebGl2RenderingContext,
    scene: &mut SceneResources,
    meta: &y901_render::GpuFrameMeta,
) -> Result<(), String> {
    for upload in &meta.image_uploads {
        let need = (upload.width as usize)
            .checked_mul(upload.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "图片纹理尺寸溢出".to_string())?;
        if upload.width == 0 || upload.height == 0 || upload.rgba.len() < need {
            continue;
        }
        let mip_levels = y901_render::mip::full_rgba_mip_levels(
            upload.width,
            upload.height,
            &upload.rgba[..need],
        );
        let texture = match scene.images.get(&upload.id) {
            Some(texture) => texture,
            None => {
                let Some(texture) = gl.create_texture() else {
                    return Err("图片纹理 createTexture 返回 null".to_string());
                };
                gl.active_texture(TEXTURE1);
                gl.bind_texture(TEXTURE_2D, &texture);
                gl.tex_parameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, LINEAR_MIPMAP_LINEAR as i32);
                gl.tex_parameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, LINEAR as i32);
                gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_S, CLAMP_TO_EDGE as i32);
                gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE as i32);
                scene.images.insert(upload.id, texture);
                scene.images.get(&upload.id).expect("刚插入")
            }
        };
        gl.active_texture(TEXTURE1);
        gl.bind_texture(TEXTURE_2D, texture);
        gl.pixel_storei(UNPACK_ROW_LENGTH, 0);
        gl.pixel_storei(UNPACK_SKIP_PIXELS, 0);
        gl.pixel_storei(UNPACK_SKIP_ROWS, 0);
        gl.tex_image_2d_rgba8(
            TEXTURE_2D,
            0,
            RGBA8 as i32,
            upload.width as i32,
            upload.height as i32,
            0,
            RGBA,
            UNSIGNED_BYTE,
            &upload.rgba[..need],
        );
        for (index, level) in mip_levels.iter().enumerate() {
            gl.tex_image_2d_rgba8(
                TEXTURE_2D,
                (index + 1) as i32,
                RGBA8 as i32,
                level.width as i32,
                level.height as i32,
                0,
                RGBA,
                UNSIGNED_BYTE,
                &level.rgba,
            );
        }
    }
    Ok(())
}

fn release_images(
    gl: &WebGl2RenderingContext,
    scene: &mut SceneResources,
    meta: &y901_render::GpuFrameMeta,
) {
    for id in &meta.released_images {
        if let Some(texture) = scene.images.remove(id) {
            gl.delete_texture(&texture);
        }
    }
}

fn create_layer_target(
    gl: &WebGl2RenderingContext,
    width: u32,
    height: u32,
) -> Result<LayerTarget, String> {
    let Some(texture) = gl.create_texture() else {
        return Err("WebGL2 layer createTexture 返回 null".to_string());
    };
    gl.active_texture(TEXTURE1);
    gl.bind_texture(TEXTURE_2D, &texture);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, LINEAR as i32);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, LINEAR as i32);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_S, CLAMP_TO_EDGE as i32);
    gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE as i32);
    gl.tex_image_2d_rgba8_empty(
        TEXTURE_2D,
        0,
        RGBA8 as i32,
        width as i32,
        height as i32,
        0,
        RGBA,
        UNSIGNED_BYTE,
        JsValue::NULL,
    );
    let Some(framebuffer) = gl.create_framebuffer() else {
        gl.delete_texture(&texture);
        return Err("WebGL2 layer createFramebuffer 返回 null".to_string());
    };
    gl.bind_framebuffer(FRAMEBUFFER, Some(&framebuffer));
    gl.framebuffer_texture_2d(
        FRAMEBUFFER,
        COLOR_ATTACHMENT0,
        TEXTURE_2D,
        Some(&texture),
        0,
    );
    let status = gl.check_framebuffer_status(FRAMEBUFFER);
    gl.bind_framebuffer(FRAMEBUFFER, None);
    if status != FRAMEBUFFER_COMPLETE {
        gl.delete_framebuffer(&framebuffer);
        gl.delete_texture(&texture);
        return Err(format!("WebGL2 layer framebuffer 不完整：0x{status:04x}"));
    }
    Ok(LayerTarget {
        framebuffer,
        texture,
    })
}

fn clear_layer_targets(gl: &WebGl2RenderingContext, scene: &mut SceneResources) {
    for target in scene.layer_targets.drain(..) {
        gl.delete_framebuffer(&target.framebuffer);
        gl.delete_texture(&target.texture);
    }
    for target in [scene.backdrop_target.take(), scene.blur_target.take()]
        .into_iter()
        .flatten()
    {
        gl.delete_framebuffer(&target.framebuffer);
        gl.delete_texture(&target.texture);
    }
}

fn ensure_layer_targets(
    gl: &WebGl2RenderingContext,
    scene: &mut SceneResources,
    width: u32,
    height: u32,
    required: usize,
) -> Result<(), String> {
    let size = (width.max(1), height.max(1));
    if scene.layer_target_size != size {
        clear_layer_targets(gl, scene);
        scene.layer_target_size = size;
    }
    let required = required.min(MAX_LAYER_DEPTH);
    while scene.layer_targets.len() < required {
        scene
            .layer_targets
            .push(create_layer_target(gl, size.0, size.1)?);
    }
    Ok(())
}

fn ensure_effect_targets(
    gl: &WebGl2RenderingContext,
    scene: &mut SceneResources,
    width: u32,
    height: u32,
    needs_backdrop: bool,
    needs_blur: bool,
) -> Result<(), String> {
    let size = (width.max(1), height.max(1));
    if scene.layer_target_size != size {
        clear_layer_targets(gl, scene);
        scene.layer_target_size = size;
    }
    if needs_backdrop && scene.backdrop_target.is_none() {
        scene.backdrop_target = Some(create_layer_target(gl, size.0, size.1)?);
    }
    if needs_blur && scene.blur_target.is_none() {
        scene.blur_target = Some(create_layer_target(gl, size.0, size.1)?);
    }
    Ok(())
}

fn layer_composite_instance(
    layer: &y901_render::GpuLayer,
    viewport: y901_ui::Size,
) -> y901_render::GpuInstance {
    let viewport_w = viewport.w.max(1.0);
    let viewport_h = viewport.h.max(1.0);
    let bounds = layer.bounds;
    let opacity = if layer.opacity.is_finite() {
        layer.opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut instance = y901_render::GpuInstance::solid(
        [bounds.x, bounds.y],
        [bounds.w, bounds.h],
        [
            bounds.x / viewport_w,
            1.0 - bounds.y / viewport_h,
            bounds.right() / viewport_w,
            1.0 - bounds.bottom() / viewport_h,
        ],
        [1.0, 1.0, 1.0, 1.0],
    );
    instance.params[3] = opacity;
    instance
}

fn generic_layer_composite_instance(
    layer: &y901_render::GpuLayer,
    composite: &y901_render::GpuLayerComposite,
    viewport: y901_ui::Size,
) -> Option<y901_render::GpuInstance> {
    let viewport_w = viewport.w.max(1.0);
    let viewport_h = viewport.h.max(1.0);
    let bounds = composite.output_bounds;
    if !bounds.x.is_finite()
        || !bounds.y.is_finite()
        || !bounds.w.is_finite()
        || !bounds.h.is_finite()
        || !bounds.right().is_finite()
        || !bounds.bottom().is_finite()
        || bounds.is_empty()
    {
        return None;
    }
    let blend_code = y901_render::composite::blend_mode_code(composite.blend)?;
    let inverse = match composite.transform {
        Some(transform) => transform.inverse()?,
        None => y901_ui::Affine2D::IDENTITY,
    };
    let (mask_mode, invert, mask_rect) = match composite.mask {
        Some(mask) if mask.is_valid() => (
            y901_render::composite::mask_mode_code(mask.mode),
            if mask.invert { 1.0 } else { 0.0 },
            mask.rect,
        ),
        Some(_) => return None,
        None => (-1, 0.0, y901_ui::Rect::ZERO),
    };
    let opacity = if layer.opacity.is_finite() {
        layer.opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut instance = y901_render::GpuInstance::solid(
        [bounds.x, bounds.y],
        [bounds.w, bounds.h],
        [
            bounds.x / viewport_w,
            bounds.y / viewport_h,
            bounds.right() / viewport_w,
            bounds.bottom() / viewport_h,
        ],
        [inverse.a, inverse.b, inverse.c, inverse.d],
    );
    instance.color_end = [mask_rect.x, mask_rect.y, mask_rect.w, mask_rect.h];
    instance.gradient = [inverse.tx, inverse.ty, blend_code as f32, mask_mode as f32];
    instance.params = [0.0, invert, 0.0, opacity];
    Some(instance)
}

fn blur_pass_instance(
    direction: [f32; 2],
    sigma: f32,
    step: f32,
    viewport: y901_ui::Size,
) -> y901_render::GpuInstance {
    let width = viewport.w.max(1.0);
    let height = viewport.h.max(1.0);
    let mut instance = y901_render::GpuInstance::solid(
        [0.0, 0.0],
        [width, height],
        [0.0, 0.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
    );
    instance.gradient = [direction[0], direction[1], sigma, step];
    instance.params = [0.0, 0.0, 0.0, 1.0];
    instance
}

fn draw_layered_batch(
    gl: &WebGl2RenderingContext,
    scene_res: &SceneResources,
    scene: &y901_render::GpuScene,
    batch: y901_render::GpuBatch,
) -> Option<u32> {
    if batch.count == 0 {
        return None;
    }
    match batch.image {
        Some(id) => {
            let texture = scene_res.images.get(&id)?;
            gl.active_texture(TEXTURE1);
            gl.bind_texture(TEXTURE_2D, texture);
            gl.uniform1i(&scene_res.u_image_mode, 1);
        }
        None => {
            gl.active_texture(TEXTURE0);
            gl.bind_texture(TEXTURE_2D, &scene_res.atlas);
            gl.active_texture(TEXTURE1);
            gl.bind_texture(TEXTURE_2D, &scene_res.atlas);
            gl.uniform1i(&scene_res.u_image_mode, 0);
        }
    }
    let instances = scene.batch_instances(batch);
    let bytes = y901_render::instances_as_bytes(instances);
    if bytes.is_empty() {
        return None;
    }
    gl.buffer_data_bytes(ARRAY_BUFFER, bytes, DYNAMIC_DRAW);
    gl.draw_arrays_instanced(
        TRIANGLES,
        0,
        6,
        instances.len().min(i32::MAX as usize) as i32,
    );
    Some(instances.len().min(u32::MAX as usize) as u32)
}

fn render_layered_scene(
    gl: &WebGl2RenderingContext,
    scene_res: &mut SceneResources,
    scene: &y901_render::GpuScene,
    viewport: y901_ui::Size,
    atlas_bytes: u64,
    required: usize,
    ops: &[y901_render::GpuRenderOp],
) -> Result<SceneSubmitStats, String> {
    let width = viewport.w.max(1.0) as i32;
    let height = viewport.h.max(1.0) as i32;
    let result = (|| -> Result<SceneSubmitStats, String> {
        let needs_backdrop =
            scene
                .layers()
                .iter()
                .zip(scene.layer_composites())
                .any(|(layer, composite)| {
                    composite.mask.is_some()
                        || composite.transform.is_some()
                        || composite.blur != 0.0
                        || composite.output_bounds != layer.bounds
                        || !matches!(
                            composite.blend,
                            y901_ui::BlendMode::Normal | y901_ui::BlendMode::Add
                        )
                });
        let needs_blur = scene
            .layers()
            .iter()
            .zip(scene.layer_composites())
            .any(|(_, composite)| composite.blur > 0.0);
        ensure_layer_targets(gl, scene_res, width as u32, height as u32, required)?;
        ensure_effect_targets(
            gl,
            scene_res,
            width as u32,
            height as u32,
            needs_backdrop,
            needs_blur,
        )?;
        gl.viewport(0, 0, width, height);

        let mut active: Vec<y901_render::GpuLayer> = Vec::new();
        let mut drawn_instances = 0u32;
        let mut drawn_batches = 0u32;
        for op in ops {
            let (layer, blend, composite) = match *op {
                y901_render::GpuRenderOp::BeginLayer(layer) => {
                    let depth = layer.depth as usize;
                    if depth != active.len() || depth >= MAX_LAYER_DEPTH {
                        return Err("WebGL2 layer 深度与嵌套栈不一致".to_string());
                    }
                    let target = scene_res
                        .layer_targets
                        .get(depth)
                        .ok_or_else(|| "WebGL2 layer target 缺失".to_string())?;
                    gl.bind_framebuffer(FRAMEBUFFER, Some(&target.framebuffer));
                    gl.active_texture(TEXTURE1);
                    gl.bind_texture_optional(TEXTURE_2D, None);
                    gl.clear_color(0.0, 0.0, 0.0, 0.0);
                    gl.clear(COLOR_BUFFER_BIT);
                    active.push(layer);
                    continue;
                }
                y901_render::GpuRenderOp::Draw(batch) => {
                    if let Some(count) = draw_layered_batch(gl, scene_res, scene, batch) {
                        drawn_instances = drawn_instances.saturating_add(count);
                        drawn_batches = drawn_batches.saturating_add(1);
                    }
                    continue;
                }
                y901_render::GpuRenderOp::EndLayer(layer) => {
                    (layer, y901_ui::BlendMode::Normal, None)
                }
                y901_render::GpuRenderOp::EndLayerWithBlend(layer, blend) => (layer, blend, None),
                y901_render::GpuRenderOp::EndLayerWithComposite(layer, composite) => {
                    (layer, composite.blend, Some(composite))
                }
            };
            let Some(opened) = active.pop() else {
                return Err("WebGL2 layer 结束指令缺少开始指令".to_string());
            };
            if opened != layer {
                return Err("WebGL2 layer 结束指令与栈顶不匹配".to_string());
            }
            let depth = layer.depth as usize;
            let target = scene_res
                .layer_targets
                .get(depth)
                .ok_or_else(|| "WebGL2 layer target 缺失".to_string())?;
            let parent = active.last().and_then(|opened| {
                scene_res
                    .layer_targets
                    .get(opened.depth as usize)
                    .map(|parent| &parent.framebuffer)
            });
            if let Some(composite) = composite {
                let Some(instance) = generic_layer_composite_instance(&layer, &composite, viewport)
                else {
                    return Err("WebGL2 layer 合成实例无效".to_string());
                };
                let mask_texture = match composite.mask {
                    Some(mask) => {
                        let Some(texture) = scene_res.images.get(&mask.texture.0) else {
                            return Err("WebGL2 layer 遮罩纹理缺失".to_string());
                        };
                        Some(texture)
                    }
                    None => None,
                };
                let blur_kernel = if composite.blur == 0.0 {
                    None
                } else {
                    let Some(kernel) = y901_render::gaussian::gaussian_kernel(composite.blur)
                    else {
                        return Err("WebGL2 layer 模糊参数无效".to_string());
                    };
                    Some(kernel)
                };
                let Some(backdrop) = scene_res.backdrop_target.as_ref() else {
                    return Err("WebGL2 backdrop target 缺失".to_string());
                };
                let blur_target = if blur_kernel.is_some() {
                    match scene_res.blur_target.as_ref() {
                        Some(target) => Some(target),
                        None => return Err("WebGL2 blur target 缺失".to_string()),
                    }
                } else {
                    None
                };

                if let (Some(kernel), Some(blur_target)) = (blur_kernel, blur_target) {
                    gl.bind_framebuffer(FRAMEBUFFER, Some(&blur_target.framebuffer));
                    gl.viewport(0, 0, width, height);
                    gl.disable(BLEND);
                    gl.clear_color(0.0, 0.0, 0.0, 0.0);
                    gl.clear(COLOR_BUFFER_BIT);
                    gl.active_texture(TEXTURE1);
                    gl.bind_texture(TEXTURE_2D, &target.texture);
                    gl.uniform1i(&scene_res.u_image_mode, 4);
                    let horizontal =
                        blur_pass_instance([1.0, 0.0], composite.blur, kernel.step, viewport);
                    let bytes = y901_render::instances_as_bytes(core::slice::from_ref(&horizontal));
                    gl.buffer_data_bytes(ARRAY_BUFFER, bytes, DYNAMIC_DRAW);
                    gl.draw_arrays_instanced(TRIANGLES, 0, 6, 1);

                    gl.active_texture(TEXTURE1);
                    gl.bind_texture_optional(TEXTURE_2D, None);
                    gl.bind_framebuffer(FRAMEBUFFER, Some(&target.framebuffer));
                    gl.viewport(0, 0, width, height);
                    gl.clear_color(0.0, 0.0, 0.0, 0.0);
                    gl.clear(COLOR_BUFFER_BIT);
                    gl.active_texture(TEXTURE1);
                    gl.bind_texture(TEXTURE_2D, &blur_target.texture);
                    let vertical =
                        blur_pass_instance([0.0, 1.0], composite.blur, kernel.step, viewport);
                    let bytes = y901_render::instances_as_bytes(core::slice::from_ref(&vertical));
                    gl.buffer_data_bytes(ARRAY_BUFFER, bytes, DYNAMIC_DRAW);
                    gl.draw_arrays_instanced(TRIANGLES, 0, 6, 1);
                }

                gl.bind_framebuffer(FRAMEBUFFER, parent);
                gl.viewport(0, 0, width, height);
                gl.active_texture(TEXTURE2);
                gl.bind_texture(TEXTURE_2D, &backdrop.texture);
                gl.copy_tex_sub_image_2d(TEXTURE_2D, 0, 0, 0, 0, 0, width, height);
                gl.bind_framebuffer(FRAMEBUFFER, parent);
                gl.active_texture(TEXTURE1);
                gl.bind_texture(TEXTURE_2D, &target.texture);
                gl.active_texture(TEXTURE2);
                gl.bind_texture(TEXTURE_2D, &backdrop.texture);
                gl.active_texture(TEXTURE3);
                match mask_texture {
                    Some(texture) => gl.bind_texture(TEXTURE_2D, texture),
                    None => {
                        gl.bind_texture_optional(TEXTURE_2D, None);
                        gl.uniform1i(&scene_res.u_mask, 0);
                    }
                }
                gl.uniform1i(&scene_res.u_image_mode, 3);
                gl.uniform1i(&scene_res.u_backdrop, 2);
                gl.disable(BLEND);
                let bytes = y901_render::instances_as_bytes(core::slice::from_ref(&instance));
                gl.buffer_data_bytes(ARRAY_BUFFER, bytes, DYNAMIC_DRAW);
                gl.draw_arrays_instanced(TRIANGLES, 0, 6, 1);
                gl.active_texture(TEXTURE3);
                gl.bind_texture(TEXTURE_2D, &scene_res.atlas);
                gl.uniform1i(&scene_res.u_mask, 3);
                gl.enable(BLEND);
                gl.blend_func(ONE, ONE_MINUS_SRC_ALPHA);
                continue;
            }

            let (src_factor, dst_factor) = match blend {
                y901_ui::BlendMode::Normal => (ONE, ONE_MINUS_SRC_ALPHA),
                y901_ui::BlendMode::Add => (ONE, ONE),
                _ => return Err("WebGL2 layer 混合模式不受支持".to_string()),
            };
            gl.bind_framebuffer(FRAMEBUFFER, parent);
            gl.viewport(0, 0, width, height);

            let instance = layer_composite_instance(&layer, viewport);
            gl.active_texture(TEXTURE1);
            gl.bind_texture(TEXTURE_2D, &target.texture);
            gl.uniform1i(&scene_res.u_image_mode, 2);
            gl.blend_func(src_factor, dst_factor);
            let bytes = y901_render::instances_as_bytes(core::slice::from_ref(&instance));
            gl.buffer_data_bytes(ARRAY_BUFFER, bytes, DYNAMIC_DRAW);
            gl.draw_arrays_instanced(TRIANGLES, 0, 6, 1);
            gl.blend_func(ONE, ONE_MINUS_SRC_ALPHA);
        }
        if !active.is_empty() {
            return Err("WebGL2 layer 指令流在帧末仍未闭合".to_string());
        }
        Ok(SceneSubmitStats {
            atlas_bytes,
            instances: scene.instances().len().min(u32::MAX as usize) as u32,
            instances_drawn: drawn_instances,
            batches: drawn_batches,
        })
    })();

    gl.bind_framebuffer(FRAMEBUFFER, None);
    gl.viewport(0, 0, width, height);
    gl.active_texture(TEXTURE0);
    gl.bind_texture(TEXTURE_2D, &scene_res.atlas);
    gl.uniform1i(&scene_res.u_image_mode, 0);
    gl.blend_func(ONE, ONE_MINUS_SRC_ALPHA);
    gl.enable(BLEND);
    for unit in [TEXTURE1, TEXTURE2, TEXTURE3] {
        gl.active_texture(unit);
        gl.bind_texture(TEXTURE_2D, &scene_res.atlas);
    }
    gl.active_texture(TEXTURE0);
    result
}

fn compile_shader(
    gl: &WebGl2RenderingContext,
    kind: u32,
    source: &str,
) -> Result<WebGlShader, String> {
    let shader = gl
        .create_shader(kind)
        .ok_or_else(|| "createShader 返回 null".to_string())?;
    gl.shader_source(&shader, source);
    gl.compile_shader(&shader);
    if gl
        .get_shader_parameter(&shader, COMPILE_STATUS)
        .as_bool()
        .unwrap_or(false)
    {
        Ok(shader)
    } else {
        let log = gl
            .get_shader_info_log(&shader)
            .unwrap_or_else(|| "(no shader log)".to_string());
        gl.delete_shader(&shader);
        Err(format!("WebGL2 compileShader 失败：{log}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shaders_are_webgl2_and_opaque() {
        assert!(VERTEX_SHADER.starts_with("#version 300 es"));
        assert!(FRAGMENT_SHADER.starts_with("#version 300 es"));
        assert!(VERTEX_SHADER.contains("0.5 - a_pos.y * 0.5"));
        assert!(FRAGMENT_SHADER.contains("texture(u_tex, v_uv)"));
        assert!(FRAGMENT_SHADER.contains("out_color = vec4(c.b, c.g, c.r, c.a)"));
        assert!(!FRAGMENT_SHADER.contains("blend"));
        assert!(
            SCENE_FRAGMENT_SHADER.contains("if (u_image_mode == 2)"),
            "场景 shader 必须包含预乘图层合成分支"
        );
        assert!(
            SCENE_FRAGMENT_SHADER.contains("out_color = texture(u_image, v_uv) * v_params.w;"),
            "图层合成只能乘一次组透明度，不能再次预乘 RGB"
        );
        assert!(
            SCENE_FRAGMENT_SHADER.contains("textureLod(u_image, v_uv, v_gradient.x)"),
            "图片必须按实例 LOD 显式采样 mip"
        );
        assert!(SCENE_FRAGMENT_SHADER.contains("uniform sampler2D u_backdrop;"));
        assert!(SCENE_FRAGMENT_SHADER.contains("uniform sampler2D u_mask;"));
        assert!(SCENE_FRAGMENT_SHADER.contains("if (u_image_mode == 3)"));
        assert!(SCENE_FRAGMENT_SHADER.contains("if (u_image_mode == 4)"));
    }

    #[test]
    fn constants_match_webgl2_enums() {
        assert_eq!(TEXTURE_2D, 0x0DE1);
        assert_eq!(TEXTURE0, 0x84C0);
        assert_eq!(TEXTURE1, 0x84C1);
        assert_eq!(TEXTURE2, 0x84C2);
        assert_eq!(TEXTURE3, 0x84C3);
        assert_eq!(RGBA8, 0x8058);
        assert_eq!(UNPACK_ROW_LENGTH, 0x0CF2);
        assert_eq!(TRIANGLE_STRIP, 0x0005);
        assert_eq!(FRAMEBUFFER, 0x8D40);
        assert_eq!(COLOR_ATTACHMENT0, 0x8CE0);
        assert_eq!(FRAMEBUFFER_COMPLETE, 0x8CD5);
    }

    #[test]
    fn vertices_cover_the_full_ndc_square() {
        assert_eq!(VERTICES.len(), 8);
        assert!(VERTICES.contains(&-1.0));
        assert!(VERTICES.contains(&1.0));
    }

    #[test]
    fn layer_composite_quad_flips_v_and_applies_group_opacity_once() {
        let layer = y901_render::GpuLayer {
            start: 0,
            end: 1,
            bounds: y901_ui::Rect::new(10.0, 20.0, 100.0, 50.0),
            opacity: 0.25,
            depth: 0,
        };
        let instance = layer_composite_instance(&layer, y901_ui::Size::new(320.0, 200.0));
        assert_eq!(instance.pos, [10.0, 20.0]);
        assert_eq!(instance.size, [100.0, 50.0]);
        assert_eq!(
            instance.uv_rect,
            [
                10.0 / 320.0,
                1.0 - 20.0 / 200.0,
                110.0 / 320.0,
                1.0 - 70.0 / 200.0
            ]
        );
        assert_eq!(instance.color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(instance.params[3], 0.25);

        let normalized = layer_composite_instance(
            &y901_render::GpuLayer {
                opacity: f32::NAN,
                ..layer
            },
            y901_ui::Size::new(320.0, 200.0),
        );
        assert_eq!(normalized.params[3], 0.0);
    }

    #[test]
    fn generic_composite_instance_encodes_inverse_transform_and_mask() {
        let viewport = y901_ui::Size::new(200.0, 100.0);
        let layer = y901_render::GpuLayer {
            start: 0,
            end: 1,
            bounds: y901_ui::Rect::new(10.0, 20.0, 40.0, 30.0),
            opacity: 0.75,
            depth: 1,
        };
        let mask_rect = y901_ui::Rect::new(4.0, 6.0, 80.0, 90.0);
        let composite = y901_render::GpuLayerComposite {
            blend: y901_ui::BlendMode::Multiply,
            mask: Some(y901_ui::LayerMask::new(
                y901_ui::image::TextureId(7),
                y901_ui::MaskMode::Luminance,
                true,
                mask_rect,
            )),
            transform: Some(y901_ui::Affine2D::new(2.0, 0.0, 0.0, 4.0, 10.0, 20.0)),
            output_bounds: y901_ui::Rect::new(30.0, 40.0, 80.0, 50.0),
            blur: 3.0,
        };
        let instance =
            generic_layer_composite_instance(&layer, &composite, viewport).expect("有效合成");
        assert_eq!(instance.pos, [30.0, 40.0]);
        assert_eq!(instance.size, [80.0, 50.0]);
        assert_eq!(
            instance.uv_rect,
            [30.0 / 200.0, 40.0 / 100.0, 110.0 / 200.0, 90.0 / 100.0]
        );
        assert_eq!(instance.color, [0.5, 0.0, 0.0, 0.25]);
        assert_eq!(instance.color_end, [4.0, 6.0, 80.0, 90.0]);
        assert_eq!(instance.gradient, [-5.0, -5.0, 2.0, 1.0]);
        assert_eq!(instance.params, [0.0, 1.0, 0.0, 0.75]);

        let plain = y901_render::GpuLayerComposite {
            blend: y901_ui::BlendMode::Normal,
            mask: None,
            transform: None,
            output_bounds: y901_ui::Rect::new(10.0, 20.0, 40.0, 30.0),
            blur: 0.0,
        };
        let normalized = generic_layer_composite_instance(
            &y901_render::GpuLayer {
                opacity: f32::NAN,
                ..layer
            },
            &plain,
            viewport,
        )
        .expect("缺失遮罩仍需编码");
        assert_eq!(normalized.color, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(normalized.gradient, [0.0, 0.0, 0.0, -1.0]);
        assert_eq!(normalized.params[3], 0.0);

        let invalid_mask = y901_render::GpuLayerComposite {
            mask: Some(y901_ui::LayerMask::new(
                y901_ui::image::TextureId(7),
                y901_ui::MaskMode::Alpha,
                false,
                y901_ui::Rect::ZERO,
            )),
            ..plain
        };
        assert!(generic_layer_composite_instance(&layer, &invalid_mask, viewport).is_none());
        let singular = y901_render::GpuLayerComposite {
            transform: Some(y901_ui::Affine2D::new(0.0, 0.0, 0.0, 1.0, 0.0, 0.0)),
            ..plain
        };
        assert!(generic_layer_composite_instance(&layer, &singular, viewport).is_none());
    }

    #[test]
    fn blur_pass_instance_uses_shared_kernel_step_and_full_viewport() {
        let viewport = y901_ui::Size::new(320.0, 200.0);
        let kernel = y901_render::gaussian::gaussian_kernel(2.0).expect("有效 sigma");
        let instance = blur_pass_instance([1.0, 0.0], 2.0, kernel.step, viewport);
        assert_eq!(instance.pos, [0.0, 0.0]);
        assert_eq!(instance.size, [320.0, 200.0]);
        assert_eq!(instance.uv_rect, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(instance.gradient, [1.0, 0.0, 2.0, kernel.step]);
        assert_eq!(instance.params, [0.0, 0.0, 0.0, 1.0]);
        assert!((kernel.step - 6.0 / 32.0).abs() < 1e-6);
    }

    #[test]
    fn layered_render_uses_planar_ops_and_always_restores_default_target() {
        let src = include_str!("webgl.rs");
        let start = src
            .find("fn render_layered_scene")
            .expect("render_layered_scene 存在");
        let end = src[start..]
            .find("fn compile_shader")
            .map(|offset| start + offset)
            .expect("compile_shader 紧随图层渲染");
        let body = &src[start..end];
        for required in [
            "for op in ops",
            "GpuRenderOp::BeginLayer(layer)",
            "gl.clear_color(0.0, 0.0, 0.0, 0.0)",
            "gl.bind_texture_optional(TEXTURE_2D, None)",
            "GpuRenderOp::EndLayer(layer)",
            "GpuRenderOp::EndLayerWithBlend(layer, blend)",
            "BlendMode::Add => (ONE, ONE)",
            "gl.blend_func(src_factor, dst_factor)",
            "gl.uniform1i(&scene_res.u_image_mode, 2)",
            "gl.bind_framebuffer(FRAMEBUFFER, parent)",
            "gl.bind_framebuffer(FRAMEBUFFER, None)",
            "gl.viewport(0, 0, width, height)",
        ] {
            assert!(body.contains(required), "图层渲染缺少：{required}");
        }
        let result_start = body
            .find("let result = (||")
            .expect("图层执行必须收束为一个 Result");
        let mut cursor = body[result_start..]
            .find("})();")
            .map(|offset| result_start + offset + "})();".len())
            .expect("图层 Result 闭包必须结束");
        for required in [
            "gl.bind_framebuffer(FRAMEBUFFER, None)",
            "gl.viewport(0, 0, width, height)",
            "gl.active_texture(TEXTURE0)",
            "gl.bind_texture(TEXTURE_2D, &scene_res.atlas)",
            "gl.uniform1i(&scene_res.u_image_mode, 0)",
            "gl.blend_func(ONE, ONE_MINUS_SRC_ALPHA)",
            "gl.enable(BLEND)",
        ] {
            let at = body[cursor..]
                .find(required)
                .map(|offset| cursor + offset)
                .unwrap_or_else(|| panic!("Result 闭包结束后缺少状态恢复：{required}"));
            cursor = at + required.len();
        }
    }

    #[test]
    fn layered_render_validates_before_clearing_the_default_target() {
        let src = include_str!("webgl.rs");
        let start = src.find("pub fn render_scene").expect("render_scene 存在");
        let body = &src[start..];
        let validate = body
            .find("validate_gpu_layer_ops(")
            .expect("图层渲染必须先执行共享校验");
        let clear = body
            .find("self.gl.clear(COLOR_BUFFER_BIT)")
            .expect("根目标清屏存在");
        assert!(
            validate < clear,
            "图层指令校验必须发生在清空任何 framebuffer 之前"
        );
    }

    #[test]
    fn layered_render_supports_generic_composites_and_blur_passes() {
        let src = include_str!("webgl.rs");
        let start = src
            .find("fn render_layered_scene")
            .expect("render_layered_scene 存在");
        let end = src[start..]
            .find("fn compile_shader")
            .map(|offset| start + offset)
            .expect("compile_shader 紧随图层渲染");
        let body = &src[start..end];
        for required in [
            "GpuRenderOp::EndLayerWithComposite(layer, composite)",
            "ensure_effect_targets(",
            "generic_layer_composite_instance(",
            "scene_res.images.get(&mask.texture.0)",
            "y901_render::gaussian::gaussian_kernel(composite.blur)",
            "blur_pass_instance(",
            "gl.disable(BLEND)",
            "gl.enable(BLEND)",
            "gl.active_texture(TEXTURE2)",
            "gl.active_texture(TEXTURE3)",
            "gl.uniform1i(&scene_res.u_mask, 0)",
            "gl.uniform1i(&scene_res.u_mask, 3)",
            "gl.uniform1i(&scene_res.u_image_mode, 4)",
            "gl.uniform1i(&scene_res.u_image_mode, 3)",
            "gl.copy_tex_sub_image_2d(TEXTURE_2D, 0, 0, 0, 0, 0, width, height)",
        ] {
            assert!(body.contains(required), "通用图层合成缺少：{required}");
        }
        let blur_at = body
            .find("gl.uniform1i(&scene_res.u_image_mode, 4)")
            .expect("模糊 pass 必须切到 mode 4");
        let composite_at = body
            .find("gl.uniform1i(&scene_res.u_image_mode, 3)")
            .expect("通用合成必须切到 mode 3");
        let copy_at = body
            .find("gl.copy_tex_sub_image_2d(TEXTURE_2D, 0, 0, 0, 0, 0, width, height)")
            .expect("通用合成必须复制父目标背景");
        assert!(
            blur_at < composite_at && copy_at < composite_at,
            "必须先完成模糊/背景复制，再执行 mode 3 合成"
        );
    }

    #[test]
    fn effect_targets_use_linear_filter_and_shared_sampler_units() {
        let src = include_str!("webgl.rs");
        for required in [
            "js_name = \"copyTexSubImage2D\"",
            "fn copy_tex_sub_image_2d(",
            "backdrop_target: Option<LayerTarget>",
            "blur_target: Option<LayerTarget>",
            "gl.get_uniform_location(&program, \"u_backdrop\")?",
            "gl.get_uniform_location(&program, \"u_mask\")?",
            "gl.uniform1i(&u_backdrop, 2)",
            "gl.uniform1i(&u_mask, 3)",
            "fn ensure_effect_targets(",
        ] {
            assert!(src.contains(required), "特效目标基础设施缺少：{required}");
        }

        let create_start = src
            .find("fn create_layer_target")
            .expect("create_layer_target 存在");
        let create_end = src[create_start..]
            .find("fn clear_layer_targets")
            .map(|offset| create_start + offset)
            .expect("clear_layer_targets 紧随目标创建");
        let create = &src[create_start..create_end];
        assert!(create.contains("TEXTURE_MIN_FILTER, LINEAR as i32"));
        assert!(create.contains("TEXTURE_MAG_FILTER, LINEAR as i32"));
        assert!(
            !create.contains("NEAREST"),
            "图层与特效目标必须使用线性过滤以支持仿射和模糊采样"
        );

        let clear_start = src
            .find("fn clear_layer_targets")
            .expect("clear_layer_targets 存在");
        let clear_end = src[clear_start..]
            .find("fn ensure_layer_targets")
            .map(|offset| clear_start + offset)
            .expect("ensure_layer_targets 紧随目标清理");
        let clear = &src[clear_start..clear_end];
        assert!(clear.contains("scene.backdrop_target.take()"));
        assert!(clear.contains("scene.blur_target.take()"));

        let ensure_start = src
            .find("fn ensure_effect_targets")
            .expect("ensure_effect_targets 存在");
        let ensure_end = src[ensure_start..]
            .find("fn layer_composite_instance")
            .map(|offset| ensure_start + offset)
            .expect("图层实例编码紧随特效目标");
        let ensure = &src[ensure_start..ensure_end];
        assert!(ensure.contains("scene.backdrop_target = Some(create_layer_target"));
        assert!(ensure.contains("scene.blur_target = Some(create_layer_target"));

        let drop_start = src
            .find("fn delete_gl_resources")
            .expect("delete_gl_resources 存在");
        let drop_end = src[drop_start..]
            .find("impl Drop for WebGlRenderer")
            .map(|offset| drop_start + offset)
            .expect("Drop 紧随资源清理");
        let cleanup = &src[drop_start..drop_end];
        assert!(cleanup.contains("backdrop_target"));
        assert!(cleanup.contains("blur_target"));
    }

    #[test]
    fn layer_targets_are_complete_and_released_on_rebuild_and_drop() {
        let src = include_str!("webgl.rs");
        for required in [
            "create_framebuffer",
            "delete_framebuffer",
            "framebuffer_texture_2d",
            "check_framebuffer_status",
            "FRAMEBUFFER_COMPLETE",
            "clear_layer_targets(gl, scene)",
            "for target in scene.layer_targets",
        ] {
            assert!(src.contains(required), "图层目标生命周期缺少：{required}");
        }
        let start = src
            .find("fn delete_gl_resources")
            .expect("delete_gl_resources 存在");
        let end = src[start..]
            .find("impl Drop for WebGlRenderer")
            .map(|offset| start + offset)
            .expect("Drop 紧随资源清理");
        let cleanup = &src[start..end];
        assert!(cleanup.contains("delete_framebuffer"));
        assert!(cleanup.contains("delete_texture(&target.texture)"));
    }

    #[test]
    fn image_uploads_build_shared_full_mip_chain_with_explicit_lod_filter() {
        let src = include_str!("webgl.rs");
        assert!(
            src.contains("let mip_levels ="),
            "图片上传必须生成与 Soft/其他 GPU 后端一致的共享 mip 链"
        );
        assert!(src.contains("y901_render::mip::full_rgba_mip_levels("));
        assert!(
            src.contains("LINEAR_MIPMAP_LINEAR as i32"),
            "显式 textureLod 采样要求 min filter 使用 mipmap 过滤模式"
        );
        assert!(src.contains("(index + 1) as i32"));
        assert!(
            src.contains("&level.rgba"),
            "每一级降采样数据都必须上传到对应 mip level"
        );
    }

    /// WebGL2 没有 StartInstance；多批次必须逐批上传 `GpuScene::batch_instances`
    /// 的切片。退回“只上传一次全量实例、每批从 0 画”会让后续图片批次错位。
    #[test]
    fn instanced_scene_uploads_each_batch_slice() {
        let src = include_str!("webgl.rs");
        let start = src.find("pub fn render_scene").expect("render_scene 存在");
        let rest = &src[start..];
        let end = rest.find("\n#[cfg(test)]").unwrap_or(rest.len());
        let rest = &rest[..end];
        assert!(
            rest.contains("let instances = scene.batch_instances(batch);"),
            "场景绘制必须按批次取实例切片"
        );
        assert!(
            rest.contains("y901_render::instances_as_bytes(instances)"),
            "每个批次都必须把自己的实例切片直接传到 buffer 起点"
        );
        assert!(
            !rest.contains(concat!("let mut ", "floats")),
            "实例上传不得再逐字段展开到临时 f32 缓冲"
        );
        assert!(
            rest.contains("for batch in scene.batches_iter()"),
            "场景绘制不得每帧分配批次 Vec"
        );
        assert!(
            rest.contains("instances.len().min(i32::MAX as usize) as i32"),
            "绘制实例数必须来自本批次切片，不能复用全量实例数"
        );
    }

    #[test]
    fn link_program_cleans_vertex_shader_if_fragment_compilation_fails() {
        let src = include_str!("webgl.rs");
        let start = src.find("fn link_program").expect("link_program 存在");
        let end = src[start..]
            .find("fn cleanup_gl_objects")
            .map(|offset| start + offset)
            .expect("cleanup_gl_objects 紧随 link_program");
        let body = &src[start..end];
        assert!(
            body.contains("let fragment = match compile_shader("),
            "片元 shader 编译失败必须在返回前清理已创建的顶点 shader"
        );
        assert!(
            body.contains("gl.delete_shader(&vertex);"),
            "片元 shader 编译失败路径必须删除顶点 shader"
        );
    }

    #[test]
    fn renderer_drop_deletes_all_gl_resources() {
        let src = include_str!("webgl.rs");
        let cleanup_start = src
            .find("fn delete_gl_resources")
            .expect("delete_gl_resources 必须存在");
        let start = src
            .find("impl Drop for WebGlRenderer")
            .expect("WebGlRenderer 必须实现 Drop");
        let rest = &src[start..];
        let end = rest.find("fn link_program").unwrap_or(rest.len());
        let body = &rest[..end];
        assert!(body.contains("delete_gl_resources(&self.gl, resources)"));
        assert!(body.contains("!self.gl.is_context_lost()"));
        let cleanup = &src[cleanup_start..start];
        for call in [
            "delete_texture",
            "delete_buffer",
            "delete_vertex_array",
            "delete_program",
        ] {
            assert!(cleanup.contains(call), "Drop 路径必须释放 {call}");
        }
        assert!(cleanup.contains("scene.images.into_values()"));
    }

    #[test]
    fn resource_generation_only_advances_after_all_resources_are_published() {
        let src = include_str!("webgl.rs");
        let start = src
            .find("fn create_resources(&mut self)")
            .expect("create_resources 存在");
        let end = src[start..]
            .find("fn rebuild_after_loss")
            .map(|offset| start + offset)
            .expect("create_resources 方法体结束");
        let body = &src[start..end];
        let blit = body
            .find("let blit = create_blit_resources(gl)?;")
            .expect("必须重新创建 blit 资源");
        let scene = body
            .find("let (scene, scene_error) = match create_scene_resources(gl)")
            .expect("必须重新创建场景资源或明确回退");
        let publish = body
            .find("self.resources = Some(GlResources { blit, scene });")
            .expect("完整资源构造成功后才能发布");
        let generation = body
            .find("self.resources_generation = self.resources_generation.wrapping_add(1);")
            .expect("发布资源后必须推进代次");
        let cleared = body
            .find("self.saw_loss = false;")
            .expect("重建成功必须清除丢失状态");
        assert!(
            blit < scene && scene < publish && publish < generation && generation < cleared,
            "资源代次只能在 blit + scene 资源构造并发布之后推进"
        );
    }

    #[test]
    fn context_loss_drops_gl_resources_without_deleting_on_a_lost_context() {
        let src = include_str!("webgl.rs");
        let start = src.find("fn mark_lost(&mut self)").expect("mark_lost 存在");
        let end = src[start..]
            .find("fn upload(")
            .map(|offset| start + offset)
            .expect("mark_lost 方法体结束");
        let mark_lost = &src[start..end];
        assert!(mark_lost.contains("self.saw_loss = true;"));
        assert!(mark_lost.contains("self.resources = None;"));
        assert!(mark_lost.contains("self.size = (0, 0);"));
        assert!(
            !mark_lost.contains("delete_"),
            "上下文丢失路径不得对失效的 GL 对象发 delete 调用"
        );
        assert!(
            !mark_lost.contains("GpuScene"),
            "渲染器不拥有持久 GpuScene，丢失/重建不得清空实例与 CPU 图片阴影"
        );

        let rebuild_start = src
            .find("fn rebuild_after_loss(&mut self)")
            .expect("rebuild_after_loss 存在");
        let rebuild_end = src[rebuild_start..]
            .find("fn mark_lost")
            .map(|offset| rebuild_start + offset)
            .expect("rebuild_after_loss 方法体结束");
        let rebuild = &src[rebuild_start..rebuild_end];
        assert!(
            rebuild.contains("self.create_resources()?;"),
            "恢复时必须创建一整套新的 GL 对象，不能复用旧对象"
        );

        let drop_start = src.find("impl Drop for WebGlRenderer").expect("Drop 存在");
        let drop_end = src[drop_start..]
            .find("fn link_program")
            .map(|offset| drop_start + offset)
            .expect("Drop 方法体结束");
        let drop_body = &src[drop_start..drop_end];
        assert!(drop_body.contains("if !self.gl.is_context_lost()"));
        assert!(drop_body.contains("delete_gl_resources(&self.gl, resources)"));
    }
}
