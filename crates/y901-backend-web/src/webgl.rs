//! 可选 WebGL2 上屏路径（feature `webgl`）。
//!
//! 软后端仍负责产出 BGRA 像素；这里只把 BGRA→RGBA 后的整帧/脏窗口上传为
//! WebGL 纹理，再用一个覆盖全屏的三角形带绘制。它不替代软光栅，只是把
//! `putImageData` 的全帧跨界拷贝换成 `texSubImage2D` + 一次 draw。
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

/// 片元着色器：直接采样 RGBA8 纹理，不做混合或颜色转换。
pub const FRAGMENT_SHADER: &str = r#"#version 300 es
precision mediump float;
uniform sampler2D u_tex;
in vec2 v_uv;
out vec4 out_color;
void main() {
    out_color = texture(u_tex, v_uv);
}
"#;

const VERTICES: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];

const TRIANGLE_STRIP: u32 = 0x0005;
const VERTEX_SHADER_KIND: u32 = 0x8B31;
const FRAGMENT_SHADER_KIND: u32 = 0x8B30;
const COMPILE_STATUS: u32 = 0x8B81;
const LINK_STATUS: u32 = 0x8B82;
const ARRAY_BUFFER: u32 = 0x8892;
const STATIC_DRAW: u32 = 0x88E4;
const FLOAT: u32 = 0x1406;
const TEXTURE_2D: u32 = 0x0DE1;
const RGBA: u32 = 0x1908;
const UNSIGNED_BYTE: u32 = 0x1401;
const RGBA8: u32 = 0x8058;
const TEXTURE0: u32 = 0x84C0;
const TEXTURE_MIN_FILTER: u32 = 0x2801;
const TEXTURE_MAG_FILTER: u32 = 0x2800;
const NEAREST: u32 = 0x2600;
const TEXTURE_WRAP_S: u32 = 0x2802;
const TEXTURE_WRAP_T: u32 = 0x2803;
const CLAMP_TO_EDGE: u32 = 0x812F;
const UNPACK_ALIGNMENT: u32 = 0x0CF5;
const UNPACK_ROW_LENGTH: u32 = 0x0CF2;
const UNPACK_SKIP_PIXELS: u32 = 0x0CF4;
const UNPACK_SKIP_ROWS: u32 = 0x0CF3;
const DEPTH_TEST: u32 = 0x0B71;
const BLEND: u32 = 0x0BE2;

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

    #[wasm_bindgen(method, structural, js_name = "createBuffer")]
    fn create_buffer(this: &WebGl2RenderingContext) -> Option<WebGlBuffer>;
    #[wasm_bindgen(method, structural, js_name = "bindBuffer")]
    fn bind_buffer(this: &WebGl2RenderingContext, target: u32, buffer: &WebGlBuffer);
    #[wasm_bindgen(method, structural, js_name = "bufferData")]
    fn buffer_data_f32(this: &WebGl2RenderingContext, target: u32, data: &[f32], usage: u32);
    #[wasm_bindgen(method, structural, js_name = "createVertexArray")]
    fn create_vertex_array(this: &WebGl2RenderingContext) -> Option<WebGlVertexArrayObject>;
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

    #[wasm_bindgen(method, structural, js_name = "createTexture")]
    fn create_texture(this: &WebGl2RenderingContext) -> Option<WebGlTexture>;
    #[wasm_bindgen(method, structural, js_name = "bindTexture")]
    fn bind_texture(this: &WebGl2RenderingContext, target: u32, texture: &WebGlTexture);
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

    #[wasm_bindgen(method, structural, js_name = "viewport")]
    fn viewport(this: &WebGl2RenderingContext, x: i32, y: i32, width: i32, height: i32);
    #[wasm_bindgen(method, structural, js_name = "disable")]
    fn disable(this: &WebGl2RenderingContext, capability: u32);
    #[wasm_bindgen(method, structural, js_name = "drawArrays")]
    fn draw_arrays(this: &WebGl2RenderingContext, mode: u32, first: i32, count: i32);
    #[wasm_bindgen(method, structural, js_name = "isContextLost")]
    fn is_context_lost(this: &WebGl2RenderingContext) -> bool;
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

struct GlResources {
    program: WebGlProgram,
    vertex_array: WebGlVertexArrayObject,
    // VAO 只保存 attribute 绑定；显式持有 buffer，避免 JS 侧对象被回收后
    // 恢复路径之外的驱动实现出现悬空绑定。
    _buffer: WebGlBuffer,
    texture: WebGlTexture,
}

/// WebGL2 呈现器。字段只在真实浏览器里可用；native 构建仅做编译与纯函数测试。
pub struct WebGlRenderer {
    gl: WebGl2RenderingContext,
    signals: WebGlContextSignals,
    resources: Option<GlResources>,
    size: (u32, u32),
    last_restore: u32,
    rebuilds: u32,
    saw_loss: bool,
    error: Option<String>,
}

impl WebGlRenderer {
    /// 创建上下文、编译 shader、建立全屏三角形带与纹理。
    ///
    /// 返回 `Err` 时调用方应回退到 2D；错误字符串只用于诊断，不向业务层传播。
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
            saw_loss: false,
            error: None,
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

    /// 最近一次重建失败原因。
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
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

        let vertex = compile_shader(gl, VERTEX_SHADER_KIND, VERTEX_SHADER)?;
        let fragment = compile_shader(gl, FRAGMENT_SHADER_KIND, FRAGMENT_SHADER)?;
        let program = gl
            .create_program()
            .ok_or_else(|| "createProgram 返回 null".to_string())?;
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
            return Err(format!("WebGL2 linkProgram 失败：{log}"));
        }

        let a_pos = gl.get_attrib_location(&program, "a_pos");
        if a_pos < 0 {
            return Err("WebGL2 找不到 a_pos attribute".to_string());
        }
        let vertex_array = gl
            .create_vertex_array()
            .ok_or_else(|| "createVertexArray 返回 null".to_string())?;
        gl.bind_vertex_array(&vertex_array);
        let buffer = gl
            .create_buffer()
            .ok_or_else(|| "createBuffer 返回 null".to_string())?;
        gl.bind_buffer(ARRAY_BUFFER, &buffer);
        gl.buffer_data_f32(ARRAY_BUFFER, &VERTICES, STATIC_DRAW);
        gl.enable_vertex_attrib_array(a_pos as u32);
        gl.vertex_attrib_pointer_f32(a_pos as u32, 2, FLOAT, false, 0, 0);

        let texture = gl
            .create_texture()
            .ok_or_else(|| "createTexture 返回 null".to_string())?;
        gl.active_texture(TEXTURE0);
        gl.bind_texture(TEXTURE_2D, &texture);
        gl.tex_parameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, NEAREST as i32);
        gl.tex_parameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, NEAREST as i32);
        gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_S, CLAMP_TO_EDGE as i32);
        gl.tex_parameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE as i32);

        let uniform = gl
            .get_uniform_location(&program, "u_tex")
            .ok_or_else(|| "WebGL2 找不到 u_tex uniform".to_string())?;
        gl.use_program(&program);
        gl.uniform1i(&uniform, 0);
        gl.disable(BLEND);
        gl.disable(DEPTH_TEST);
        gl.pixel_storei(UNPACK_ALIGNMENT, 1);

        self.resources = Some(GlResources {
            program,
            vertex_array,
            _buffer: buffer,
            texture,
        });
        self.size = (0, 0);
        self.saw_loss = false;
        self.last_restore = self.signals.restored_events();
        self.error = None;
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
        self.gl.bind_texture(TEXTURE_2D, &resources.texture);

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
        self.gl.use_program(&resources.program);
        self.gl.bind_vertex_array(&resources.vertex_array);
        self.gl.active_texture(TEXTURE0);
        self.gl.bind_texture(TEXTURE_2D, &resources.texture);
        self.gl.draw_arrays(TRIANGLE_STRIP, 0, 4);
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
        assert!(!FRAGMENT_SHADER.contains("blend"));
    }

    #[test]
    fn constants_match_webgl2_enums() {
        assert_eq!(TEXTURE_2D, 0x0DE1);
        assert_eq!(RGBA8, 0x8058);
        assert_eq!(UNPACK_ROW_LENGTH, 0x0CF2);
        assert_eq!(TRIANGLE_STRIP, 0x0005);
    }

    #[test]
    fn vertices_cover_the_full_ndc_square() {
        assert_eq!(VERTICES.len(), 8);
        assert!(VERTICES.contains(&-1.0));
        assert!(VERTICES.contains(&1.0));
    }
}
