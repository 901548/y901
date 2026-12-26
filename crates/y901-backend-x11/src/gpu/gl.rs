//! 最小 GLES3 表：实例化场景、图集和图片纹理。

use std::collections::HashMap;
use std::ffi::CString;
use std::os::raw::{c_char, c_void};

use y901_render::{GpuBatch, GpuFrameMeta, GpuScene};

use super::egl::EglContext;

const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_ARRAY_BUFFER: u32 = 0x8892;
const GL_DYNAMIC_DRAW: u32 = 0x88E8;
const GL_FLOAT: u32 = 0x1406;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_RGBA8: i32 = 0x8058;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_TEXTURE1: u32 = 0x84C1;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_LINEAR: i32 = 0x2601;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_NEAREST: i32 = 0x2600;
const GL_UNPACK_ALIGNMENT: u32 = 0x0CF5;
const GL_UNPACK_ROW_LENGTH: u32 = 0x0CF2;
const GL_UNPACK_SKIP_PIXELS: u32 = 0x0CF4;
const GL_UNPACK_SKIP_ROWS: u32 = 0x0CF3;
const GL_DEPTH_TEST: u32 = 0x0B71;
const GL_BLEND: u32 = 0x0BE2;
const GL_ONE: u32 = 1;
const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
const GL_TRIANGLES: u32 = 0x0004;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_VERSION: u32 = 0x1F02;
const GL_VENDOR: u32 = 0x1F00;
const GL_RENDERER: u32 = 0x1F01;
const GL_SHADING_LANGUAGE_VERSION: u32 = 0x8B8C;
const MAX_LAYER_DEPTH: usize = 8;

type GlGetStringFn = unsafe extern "C" fn(u32) -> *const u8;
type GlGetErrorFn = unsafe extern "C" fn() -> u32;
type GlViewportFn = unsafe extern "C" fn(i32, i32, i32, i32);
type GlClearColorFn = unsafe extern "C" fn(f32, f32, f32, f32);
type GlClearFn = unsafe extern "C" fn(u32);
type GlEnableFn = unsafe extern "C" fn(u32);
type GlDisableFn = unsafe extern "C" fn(u32);
type GlBlendFuncFn = unsafe extern "C" fn(u32, u32);
type GlCreateShaderFn = unsafe extern "C" fn(u32) -> u32;
type GlShaderSourceFn = unsafe extern "C" fn(u32, i32, *const *const c_char, *const i32);
type GlCompileShaderFn = unsafe extern "C" fn(u32);
type GlGetShaderivFn = unsafe extern "C" fn(u32, u32, *mut i32);
type GlGetShaderInfoLogFn = unsafe extern "C" fn(u32, i32, *mut i32, *mut c_char);
type GlDeleteShaderFn = unsafe extern "C" fn(u32);
type GlCreateProgramFn = unsafe extern "C" fn() -> u32;
type GlAttachShaderFn = unsafe extern "C" fn(u32, u32);
type GlLinkProgramFn = unsafe extern "C" fn(u32);
type GlGetProgramivFn = unsafe extern "C" fn(u32, u32, *mut i32);
type GlGetProgramInfoLogFn = unsafe extern "C" fn(u32, i32, *mut i32, *mut c_char);
type GlDeleteProgramFn = unsafe extern "C" fn(u32);
type GlUseProgramFn = unsafe extern "C" fn(u32);
type GlGetUniformLocationFn = unsafe extern "C" fn(u32, *const c_char) -> i32;
type GlUniform2fFn = unsafe extern "C" fn(i32, f32, f32);
type GlUniform1fFn = unsafe extern "C" fn(i32, f32);
type GlUniform1iFn = unsafe extern "C" fn(i32, i32);
type GlGenVertexArraysFn = unsafe extern "C" fn(i32, *mut u32);
type GlBindVertexArrayFn = unsafe extern "C" fn(u32);
type GlDeleteVertexArraysFn = unsafe extern "C" fn(i32, *const u32);
type GlGenBuffersFn = unsafe extern "C" fn(i32, *mut u32);
type GlBindBufferFn = unsafe extern "C" fn(u32, u32);
type GlDeleteBuffersFn = unsafe extern "C" fn(i32, *const u32);
type GlBufferDataFn = unsafe extern "C" fn(u32, isize, *const c_void, u32);
type GlEnableVertexAttribArrayFn = unsafe extern "C" fn(u32);
type GlVertexAttribPointerFn = unsafe extern "C" fn(u32, i32, u32, u8, i32, *const c_void);
type GlVertexAttribDivisorFn = unsafe extern "C" fn(u32, u32);
type GlGenTexturesFn = unsafe extern "C" fn(i32, *mut u32);
type GlBindTextureFn = unsafe extern "C" fn(u32, u32);
type GlDeleteTexturesFn = unsafe extern "C" fn(i32, *const u32);
type GlActiveTextureFn = unsafe extern "C" fn(u32);
type GlTexParameteriFn = unsafe extern "C" fn(u32, u32, i32);
type GlTexImage2DFn = unsafe extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
type GlTexSubImage2DFn =
    unsafe extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
type GlPixelStoreiFn = unsafe extern "C" fn(u32, i32);
type GlDrawArraysInstancedFn = unsafe extern "C" fn(u32, i32, i32, i32);
type GlGenFramebuffersFn = unsafe extern "C" fn(i32, *mut u32);
type GlBindFramebufferFn = unsafe extern "C" fn(u32, u32);
type GlDeleteFramebuffersFn = unsafe extern "C" fn(i32, *const u32);
type GlFramebufferTexture2DFn = unsafe extern "C" fn(u32, u32, u32, u32, i32);
type GlCheckFramebufferStatusFn = unsafe extern "C" fn(u32) -> u32;

/// GLES3 函数表。
pub(crate) struct Gl {
    get_string: GlGetStringFn,
    get_error: GlGetErrorFn,
    viewport: GlViewportFn,
    clear_color: GlClearColorFn,
    clear: GlClearFn,
    enable: GlEnableFn,
    disable: GlDisableFn,
    blend_func: GlBlendFuncFn,
    create_shader: GlCreateShaderFn,
    shader_source: GlShaderSourceFn,
    compile_shader: GlCompileShaderFn,
    get_shader_iv: GlGetShaderivFn,
    get_shader_info_log: GlGetShaderInfoLogFn,
    delete_shader: GlDeleteShaderFn,
    create_program: GlCreateProgramFn,
    attach_shader: GlAttachShaderFn,
    link_program: GlLinkProgramFn,
    get_program_iv: GlGetProgramivFn,
    get_program_info_log: GlGetProgramInfoLogFn,
    delete_program: GlDeleteProgramFn,
    use_program: GlUseProgramFn,
    get_uniform_location: GlGetUniformLocationFn,
    uniform2f: GlUniform2fFn,
    uniform1f: GlUniform1fFn,
    uniform1i: GlUniform1iFn,
    gen_vertex_arrays: GlGenVertexArraysFn,
    bind_vertex_array: GlBindVertexArrayFn,
    delete_vertex_arrays: GlDeleteVertexArraysFn,
    gen_buffers: GlGenBuffersFn,
    bind_buffer: GlBindBufferFn,
    delete_buffers: GlDeleteBuffersFn,
    buffer_data: GlBufferDataFn,
    enable_vertex_attrib_array: GlEnableVertexAttribArrayFn,
    vertex_attrib_pointer: GlVertexAttribPointerFn,
    vertex_attrib_divisor: GlVertexAttribDivisorFn,
    gen_textures: GlGenTexturesFn,
    bind_texture: GlBindTextureFn,
    delete_textures: GlDeleteTexturesFn,
    active_texture: GlActiveTextureFn,
    tex_parameteri: GlTexParameteriFn,
    tex_image_2d: GlTexImage2DFn,
    tex_sub_image_2d: GlTexSubImage2DFn,
    pixel_storei: GlPixelStoreiFn,
    draw_arrays_instanced: GlDrawArraysInstancedFn,
    gen_framebuffers: GlGenFramebuffersFn,
    bind_framebuffer: GlBindFramebufferFn,
    delete_framebuffers: GlDeleteFramebuffersFn,
    framebuffer_texture_2d: GlFramebufferTexture2DFn,
    check_framebuffer_status: GlCheckFramebufferStatusFn,
}

impl Gl {
    pub(crate) fn load(egl: &EglContext) -> Result<Self, String> {
        Ok(Self {
            get_string: egl.gl_symbol("glGetString")?,
            get_error: egl.gl_symbol("glGetError")?,
            viewport: egl.gl_symbol("glViewport")?,
            clear_color: egl.gl_symbol("glClearColor")?,
            clear: egl.gl_symbol("glClear")?,
            enable: egl.gl_symbol("glEnable")?,
            disable: egl.gl_symbol("glDisable")?,
            blend_func: egl.gl_symbol("glBlendFunc")?,
            create_shader: egl.gl_symbol("glCreateShader")?,
            shader_source: egl.gl_symbol("glShaderSource")?,
            compile_shader: egl.gl_symbol("glCompileShader")?,
            get_shader_iv: egl.gl_symbol("glGetShaderiv")?,
            get_shader_info_log: egl.gl_symbol("glGetShaderInfoLog")?,
            delete_shader: egl.gl_symbol("glDeleteShader")?,
            create_program: egl.gl_symbol("glCreateProgram")?,
            attach_shader: egl.gl_symbol("glAttachShader")?,
            link_program: egl.gl_symbol("glLinkProgram")?,
            get_program_iv: egl.gl_symbol("glGetProgramiv")?,
            get_program_info_log: egl.gl_symbol("glGetProgramInfoLog")?,
            delete_program: egl.gl_symbol("glDeleteProgram")?,
            use_program: egl.gl_symbol("glUseProgram")?,
            get_uniform_location: egl.gl_symbol("glGetUniformLocation")?,
            uniform2f: egl.gl_symbol("glUniform2f")?,
            uniform1f: egl.gl_symbol("glUniform1f")?,
            uniform1i: egl.gl_symbol("glUniform1i")?,
            gen_vertex_arrays: egl.gl_symbol("glGenVertexArrays")?,
            bind_vertex_array: egl.gl_symbol("glBindVertexArray")?,
            delete_vertex_arrays: egl.gl_symbol("glDeleteVertexArrays")?,
            gen_buffers: egl.gl_symbol("glGenBuffers")?,
            bind_buffer: egl.gl_symbol("glBindBuffer")?,
            delete_buffers: egl.gl_symbol("glDeleteBuffers")?,
            buffer_data: egl.gl_symbol("glBufferData")?,
            enable_vertex_attrib_array: egl.gl_symbol("glEnableVertexAttribArray")?,
            vertex_attrib_pointer: egl.gl_symbol("glVertexAttribPointer")?,
            vertex_attrib_divisor: egl.gl_symbol("glVertexAttribDivisor")?,
            gen_textures: egl.gl_symbol("glGenTextures")?,
            bind_texture: egl.gl_symbol("glBindTexture")?,
            delete_textures: egl.gl_symbol("glDeleteTextures")?,
            active_texture: egl.gl_symbol("glActiveTexture")?,
            tex_parameteri: egl.gl_symbol("glTexParameteri")?,
            tex_image_2d: egl.gl_symbol("glTexImage2D")?,
            tex_sub_image_2d: egl.gl_symbol("glTexSubImage2D")?,
            pixel_storei: egl.gl_symbol("glPixelStorei")?,
            draw_arrays_instanced: egl.gl_symbol("glDrawArraysInstanced")?,
            gen_framebuffers: egl.gl_symbol("glGenFramebuffers")?,
            bind_framebuffer: egl.gl_symbol("glBindFramebuffer")?,
            delete_framebuffers: egl.gl_symbol("glDeleteFramebuffers")?,
            framebuffer_texture_2d: egl.gl_symbol("glFramebufferTexture2D")?,
            check_framebuffer_status: egl.gl_symbol("glCheckFramebufferStatus")?,
        })
    }

    fn string(&self, name: u32) -> String {
        // SAFETY: GL 返回 NUL 结尾静态字符串，当前上下文有效。
        unsafe {
            let ptr = (self.get_string)(name);
            if ptr.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(ptr as *const c_char)
                    .to_string_lossy()
                    .into_owned()
            }
        }
    }

    pub(crate) fn version(&self) -> String {
        self.string(GL_VERSION)
    }

    pub(crate) fn vendor(&self) -> String {
        self.string(GL_VENDOR)
    }

    pub(crate) fn renderer(&self) -> String {
        self.string(GL_RENDERER)
    }

    pub(crate) fn shading_language_version(&self) -> String {
        self.string(GL_SHADING_LANGUAGE_VERSION)
    }

    fn check_error(&self, context: &str) -> Result<(), String> {
        // SAFETY: getError 只读当前上下文的错误状态。
        let code = unsafe { (self.get_error)() };
        if code == 0 {
            Ok(())
        } else {
            Err(format!(
                "{context}: GL 错误 {code:#x}（{}）",
                gl_error_name(code)
            ))
        }
    }
}

struct LayerTarget {
    framebuffer: u32,
    texture: u32,
}

/// 场景着色器、实例缓冲与纹理的 GL 句柄。
pub(crate) struct SceneResources {
    program: u32,
    vertex_array: u32,
    buffer: u32,
    atlas: u32,
    atlas_size: u32,
    images: HashMap<u64, u32>,
    layer_targets: Vec<LayerTarget>,
    layer_target_size: (u32, u32),
    u_viewport: i32,
    u_gamma: i32,
    u_image_mode: i32,
}

impl SceneResources {
    pub(crate) fn new(gl: &Gl) -> Result<Self, String> {
        let vertex = compile_shader(gl, GL_VERTEX_SHADER, y901_render::GLSL_SCENE_VERTEX)?;
        let fragment =
            match compile_shader(gl, GL_FRAGMENT_SHADER, y901_render::GLSL_SCENE_FRAGMENT) {
                Ok(shader) => shader,
                Err(error) => {
                    // SAFETY: vertex 由本函数创建且尚未删除。
                    unsafe {
                        (gl.delete_shader)(vertex);
                    }
                    return Err(error);
                }
            };

        // SAFETY: 标准 GL 对象创建/链接调用；失败路径显式删除。
        let program = unsafe { (gl.create_program)() };
        if program == 0 {
            unsafe {
                (gl.delete_shader)(vertex);
                (gl.delete_shader)(fragment);
            }
            return Err("glCreateProgram 返回 0".to_string());
        }
        unsafe {
            (gl.attach_shader)(program, vertex);
            (gl.attach_shader)(program, fragment);
            (gl.link_program)(program);
            (gl.delete_shader)(vertex);
            (gl.delete_shader)(fragment);
        }
        let mut linked = 0;
        unsafe {
            (gl.get_program_iv)(program, GL_LINK_STATUS, &mut linked);
        }
        if linked == 0 {
            let log = program_log(gl, program);
            unsafe {
                (gl.delete_program)(program);
            }
            return Err(format!("GLES3 场景程序链接失败：{log}"));
        }

        let uniforms = (|| {
            Ok::<_, String>((
                uniform(gl, program, "u_viewport")?,
                uniform(gl, program, "u_gamma")?,
                uniform(gl, program, "u_image_mode")?,
                uniform(gl, program, "u_atlas")?,
                uniform(gl, program, "u_image")?,
            ))
        })();
        let (u_viewport, u_gamma, u_image_mode, u_atlas, u_image) = match uniforms {
            Ok(uniforms) => uniforms,
            Err(error) => {
                unsafe {
                    (gl.delete_program)(program);
                }
                return Err(error);
            }
        };

        let mut vertex_array = 0;
        let mut buffer = 0;
        unsafe {
            (gl.gen_vertex_arrays)(1, &mut vertex_array);
            (gl.bind_vertex_array)(vertex_array);
            (gl.gen_buffers)(1, &mut buffer);
            (gl.bind_buffer)(GL_ARRAY_BUFFER, buffer);
            (gl.buffer_data)(GL_ARRAY_BUFFER, 96, std::ptr::null(), GL_DYNAMIC_DRAW);
        }
        for i in 0..6u32 {
            unsafe {
                (gl.enable_vertex_attrib_array)(i);
                (gl.vertex_attrib_pointer)(i, 4, GL_FLOAT, 0, 96, (i * 16) as *const c_void);
                (gl.vertex_attrib_divisor)(i, 1);
            }
        }

        let mut atlas = 0;
        unsafe {
            (gl.gen_textures)(1, &mut atlas);
            (gl.active_texture)(GL_TEXTURE0);
            (gl.bind_texture)(GL_TEXTURE_2D, atlas);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8,
                1,
                1,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                [0u8; 4].as_ptr() as *const c_void,
            );
            (gl.use_program)(program);
            (gl.uniform1i)(u_atlas, 0);
            (gl.uniform1i)(u_image, 1);
            (gl.enable)(GL_BLEND);
            (gl.blend_func)(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
            (gl.disable)(GL_DEPTH_TEST);
            (gl.pixel_storei)(GL_UNPACK_ALIGNMENT, 1);
        }
        if vertex_array == 0 || buffer == 0 || atlas == 0 {
            unsafe {
                if atlas != 0 {
                    (gl.delete_textures)(1, &atlas);
                }
                if buffer != 0 {
                    (gl.delete_buffers)(1, &buffer);
                }
                if vertex_array != 0 {
                    (gl.delete_vertex_arrays)(1, &vertex_array);
                }
                (gl.delete_program)(program);
            }
            return Err("GLES3 场景资源创建返回了 0 句柄".to_string());
        }
        if let Err(error) = gl.check_error("场景资源初始化") {
            // SAFETY: 上述对象都由本函数创建，尚未交付给调用方。
            unsafe {
                (gl.delete_textures)(1, &atlas);
                (gl.delete_buffers)(1, &buffer);
                (gl.delete_vertex_arrays)(1, &vertex_array);
                (gl.delete_program)(program);
            }
            return Err(error);
        }
        Ok(Self {
            program,
            vertex_array,
            buffer,
            atlas,
            atlas_size: 0,
            images: HashMap::new(),
            layer_targets: Vec::new(),
            layer_target_size: (0, 0),
            u_viewport,
            u_gamma,
            u_image_mode,
        })
    }

    pub(crate) fn destroy(&mut self, gl: &Gl) {
        let images: Vec<u32> = self.images.drain().map(|(_, texture)| texture).collect();
        let (layer_framebuffers, layer_textures): (Vec<u32>, Vec<u32>) = self
            .layer_targets
            .drain(..)
            .map(|target| (target.framebuffer, target.texture))
            .unzip();
        // SAFETY: 所有句柄都由本对象创建且只销毁一次。
        unsafe {
            if !images.is_empty() {
                (gl.delete_textures)(images.len() as i32, images.as_ptr());
            }
            if !layer_framebuffers.is_empty() {
                (gl.delete_framebuffers)(
                    layer_framebuffers.len() as i32,
                    layer_framebuffers.as_ptr(),
                );
            }
            if !layer_textures.is_empty() {
                (gl.delete_textures)(layer_textures.len() as i32, layer_textures.as_ptr());
            }
            if self.atlas != 0 {
                (gl.delete_textures)(1, &self.atlas);
            }
            if self.buffer != 0 {
                (gl.delete_buffers)(1, &self.buffer);
            }
            if self.vertex_array != 0 {
                (gl.delete_vertex_arrays)(1, &self.vertex_array);
            }
            if self.program != 0 {
                (gl.delete_program)(self.program);
            }
        }
        self.atlas = 0;
        self.atlas_size = 0;
        self.layer_target_size = (0, 0);
        self.buffer = 0;
        self.vertex_array = 0;
        self.program = 0;
    }

    pub(crate) fn atlas_size(&self) -> u32 {
        self.atlas_size
    }
}

/// 上传本帧需要的字形图集与图片纹理。
pub(crate) fn upload(
    gl: &Gl,
    resources: &mut SceneResources,
    atlas: &[u8],
    atlas_size: u32,
    meta: &GpuFrameMeta,
    force_atlas_reset: bool,
) -> Result<(), String> {
    release_images(gl, resources, meta);
    upload_atlas(gl, resources, atlas, atlas_size, meta, force_atlas_reset)?;
    upload_images(gl, resources, meta)
}

fn create_layer_target(gl: &Gl, width: u32, height: u32) -> Result<LayerTarget, String> {
    let mut texture = 0;
    let mut framebuffer = 0;
    unsafe {
        (gl.gen_textures)(1, &mut texture);
        if texture == 0 {
            return Err("图层 glGenTextures 返回 0".to_string());
        }
        (gl.active_texture)(GL_TEXTURE1);
        (gl.bind_texture)(GL_TEXTURE_2D, texture);
        (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        (gl.tex_image_2d)(
            GL_TEXTURE_2D,
            0,
            GL_RGBA8,
            width as i32,
            height as i32,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            std::ptr::null(),
        );
        (gl.gen_framebuffers)(1, &mut framebuffer);
        if framebuffer == 0 {
            (gl.delete_textures)(1, &texture);
            return Err("图层 glGenFramebuffers 返回 0".to_string());
        }
        (gl.bind_framebuffer)(GL_FRAMEBUFFER, framebuffer);
        (gl.framebuffer_texture_2d)(
            GL_FRAMEBUFFER,
            GL_COLOR_ATTACHMENT0,
            GL_TEXTURE_2D,
            texture,
            0,
        );
    }
    let status = unsafe { (gl.check_framebuffer_status)(GL_FRAMEBUFFER) };
    unsafe {
        (gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
    }
    if status != GL_FRAMEBUFFER_COMPLETE {
        unsafe {
            (gl.delete_framebuffers)(1, &framebuffer);
            (gl.delete_textures)(1, &texture);
        }
        return Err(format!("图层 FBO 不完整：{status:#x}"));
    }
    if let Err(error) = gl.check_error("图层目标初始化") {
        unsafe {
            (gl.delete_framebuffers)(1, &framebuffer);
            (gl.delete_textures)(1, &texture);
        }
        return Err(error);
    }
    Ok(LayerTarget {
        framebuffer,
        texture,
    })
}

fn clear_layer_targets(gl: &Gl, resources: &mut SceneResources) {
    let (framebuffers, textures): (Vec<u32>, Vec<u32>) = resources
        .layer_targets
        .drain(..)
        .map(|target| (target.framebuffer, target.texture))
        .unzip();
    unsafe {
        if !framebuffers.is_empty() {
            (gl.delete_framebuffers)(framebuffers.len() as i32, framebuffers.as_ptr());
        }
        if !textures.is_empty() {
            (gl.delete_textures)(textures.len() as i32, textures.as_ptr());
        }
    }
}

fn ensure_layer_targets(
    gl: &Gl,
    resources: &mut SceneResources,
    width: u32,
    height: u32,
    required: usize,
) -> Result<(), String> {
    let size = (width.max(1), height.max(1));
    if resources.layer_target_size != size {
        clear_layer_targets(gl, resources);
        resources.layer_target_size = size;
    }
    let required = required.min(MAX_LAYER_DEPTH);
    while resources.layer_targets.len() < required {
        resources
            .layer_targets
            .push(create_layer_target(gl, size.0, size.1)?);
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

fn draw_layered(
    gl: &Gl,
    resources: &mut SceneResources,
    scene: &GpuScene,
    viewport: y901_ui::Size,
    vw: f32,
    vh: f32,
) -> Result<(u32, u32), String> {
    let width = vw as i32;
    let height = vh as i32;
    let result = (|| -> Result<(u32, u32), String> {
        let required = scene
            .layers()
            .iter()
            .map(|layer| usize::from(layer.depth).saturating_add(1))
            .max()
            .unwrap_or(0)
            .min(MAX_LAYER_DEPTH);
        ensure_layer_targets(gl, resources, width as u32, height as u32, required)?;
        let resources_ref: &SceneResources = resources;
        let mut active: Vec<y901_render::GpuLayer> = Vec::new();
        let mut drawn_batches = 0u32;

        for op in scene.render_ops() {
            match op {
                y901_render::GpuRenderOp::BeginLayer(layer) => {
                    let depth = layer.depth as usize;
                    if depth != active.len() || depth >= MAX_LAYER_DEPTH {
                        return Err("GLES3 layer 深度与嵌套栈不一致".to_string());
                    }
                    let target = resources_ref
                        .layer_targets
                        .get(depth)
                        .ok_or_else(|| "GLES3 layer target 缺失".to_string())?;
                    unsafe {
                        (gl.bind_framebuffer)(GL_FRAMEBUFFER, target.framebuffer);
                        (gl.active_texture)(GL_TEXTURE1);
                        (gl.bind_texture)(GL_TEXTURE_2D, 0);
                        (gl.viewport)(0, 0, width, height);
                        (gl.clear_color)(0.0, 0.0, 0.0, 0.0);
                        (gl.clear)(GL_COLOR_BUFFER_BIT);
                    }
                    active.push(layer);
                }
                y901_render::GpuRenderOp::Draw(batch) => {
                    if batch.count == 0 {
                        continue;
                    }
                    drawn_batches = drawn_batches.saturating_add(1);
                    if !bind_batch_texture(gl, resources_ref, &batch)? {
                        continue;
                    }
                    let instances = scene.batch_instances(batch);
                    let bytes = y901_render::instances_as_bytes(instances);
                    if bytes.is_empty() {
                        continue;
                    }
                    unsafe {
                        (gl.buffer_data)(
                            GL_ARRAY_BUFFER,
                            bytes.len() as isize,
                            bytes.as_ptr() as *const c_void,
                            GL_DYNAMIC_DRAW,
                        );
                        (gl.draw_arrays_instanced)(
                            GL_TRIANGLES,
                            0,
                            6,
                            instances.len().min(i32::MAX as usize) as i32,
                        );
                    }
                }
                y901_render::GpuRenderOp::EndLayer(layer) => {
                    let Some(opened) = active.pop() else {
                        return Err("GLES3 layer 结束指令缺少开始指令".to_string());
                    };
                    if opened != layer {
                        return Err("GLES3 layer 结束指令与栈顶不匹配".to_string());
                    }
                    let depth = layer.depth as usize;
                    let target = resources_ref
                        .layer_targets
                        .get(depth)
                        .ok_or_else(|| "GLES3 layer target 缺失".to_string())?;
                    let parent = active
                        .last()
                        .and_then(|opened| {
                            resources_ref
                                .layer_targets
                                .get(opened.depth as usize)
                                .map(|target| target.framebuffer)
                        })
                        .unwrap_or(0);
                    let instance = layer_composite_instance(&layer, viewport);
                    let bytes = y901_render::instances_as_bytes(core::slice::from_ref(&instance));
                    unsafe {
                        (gl.bind_framebuffer)(GL_FRAMEBUFFER, parent);
                        (gl.viewport)(0, 0, width, height);
                        (gl.active_texture)(GL_TEXTURE1);
                        (gl.bind_texture)(GL_TEXTURE_2D, target.texture);
                        (gl.uniform1i)(resources_ref.u_image_mode, 2);
                        (gl.buffer_data)(
                            GL_ARRAY_BUFFER,
                            bytes.len() as isize,
                            bytes.as_ptr() as *const c_void,
                            GL_DYNAMIC_DRAW,
                        );
                        (gl.draw_arrays_instanced)(GL_TRIANGLES, 0, 6, 1);
                    }
                }
            }
        }
        if !active.is_empty() {
            return Err("GLES3 layer 指令流在帧末仍未闭合".to_string());
        }
        gl.check_error("图层场景绘制")?;
        Ok((
            scene.instances().len().min(u32::MAX as usize) as u32,
            drawn_batches,
        ))
    })();

    unsafe {
        (gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
        (gl.viewport)(0, 0, width, height);
        (gl.active_texture)(GL_TEXTURE0);
        (gl.bind_texture)(GL_TEXTURE_2D, resources.atlas);
        (gl.uniform1i)(resources.u_image_mode, 0);
    }
    result
}

/// 绑定实例缓冲并绘制当前 GpuScene。
pub(crate) fn draw(
    gl: &Gl,
    resources: &mut SceneResources,
    scene: &GpuScene,
    clear: y901_ui::Color,
) -> Result<(u32, u32), String> {
    let viewport = scene.viewport();
    let (vw, vh) = (viewport.w.max(1.0), viewport.h.max(1.0));

    unsafe {
        (gl.bind_vertex_array)(resources.vertex_array);
        (gl.bind_buffer)(GL_ARRAY_BUFFER, resources.buffer);
        (gl.use_program)(resources.program);
        (gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
        (gl.uniform2f)(resources.u_viewport, vw, vh);
        (gl.uniform1f)(resources.u_gamma, 1.0 / 2.2);
        (gl.viewport)(0, 0, vw as i32, vh as i32);
        (gl.enable)(GL_BLEND);
        (gl.blend_func)(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
        (gl.disable)(GL_DEPTH_TEST);
        (gl.clear_color)(
            clear.r.clamp(0.0, 1.0),
            clear.g.clamp(0.0, 1.0),
            clear.b.clamp(0.0, 1.0),
            clear.a.clamp(0.0, 1.0),
        );
        (gl.clear)(GL_COLOR_BUFFER_BIT);
    }

    if scene.has_layers() {
        return draw_layered(gl, resources, scene, viewport, vw, vh);
    }

    let mut drawn_batches = 0u32;
    for batch in scene.batches_iter() {
        if batch.count == 0 {
            continue;
        }
        // 统计口径与旧的"批次 Vec 长度"一致：每个发出的批次计一次，
        // 即使纹理缺失被跳过也计入。这里不收集 Vec，避免每帧额外分配。
        drawn_batches = drawn_batches.saturating_add(1);
        if !bind_batch_texture(gl, resources, &batch)? {
            continue;
        }
        let instances = scene.batch_instances(batch);
        let bytes = y901_render::instances_as_bytes(instances);
        if bytes.is_empty() {
            continue;
        }
        unsafe {
            // GLES3 没有 D3D11 的 StartInstance：每个批次必须把自己的实例
            // 放到 buffer 起点，否则后续批次会重画实例 0..count。实例本身就是
            // 96 字节的连续 `f32` 布局，直接上传，不再展开到临时 `Vec<f32>`。
            (gl.buffer_data)(
                GL_ARRAY_BUFFER,
                bytes.len() as isize,
                bytes.as_ptr() as *const c_void,
                GL_DYNAMIC_DRAW,
            );
            (gl.draw_arrays_instanced)(
                GL_TRIANGLES,
                0,
                6,
                instances.len().min(i32::MAX as usize) as i32,
            );
        }
    }
    gl.check_error("场景绘制")?;
    Ok((
        scene.instances().len().min(u32::MAX as usize) as u32,
        drawn_batches,
    ))
}

fn bind_batch_texture(
    gl: &Gl,
    resources: &SceneResources,
    batch: &GpuBatch,
) -> Result<bool, String> {
    match batch.image {
        Some(id) => {
            let Some(texture) = resources.images.get(&id) else {
                // 新图片本帧应已在 upload_images 中创建；缺失时跳过该批次，
                // 下一帧会由 GpuScene 的 pending_upload 重试。
                return Ok(false);
            };
            unsafe {
                (gl.active_texture)(GL_TEXTURE1);
                (gl.bind_texture)(GL_TEXTURE_2D, *texture);
                (gl.uniform1i)(resources.u_image_mode, 1);
            }
        }
        None => unsafe {
            (gl.active_texture)(GL_TEXTURE0);
            (gl.bind_texture)(GL_TEXTURE_2D, resources.atlas);
            (gl.uniform1i)(resources.u_image_mode, 0);
        },
    }
    Ok(true)
}

fn upload_atlas(
    gl: &Gl,
    resources: &mut SceneResources,
    atlas: &[u8],
    atlas_size: u32,
    meta: &GpuFrameMeta,
    force_reset: bool,
) -> Result<(), String> {
    if atlas_size == 0 {
        resources.atlas_size = 0;
        return Ok(());
    }
    let need = (atlas_size as usize)
        .checked_mul(atlas_size as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "字形图集尺寸溢出".to_string())?;
    if atlas.len() < need {
        return Err(format!("字形图集像素不足：{} < {need}", atlas.len()));
    }
    unsafe {
        (gl.active_texture)(GL_TEXTURE0);
        (gl.bind_texture)(GL_TEXTURE_2D, resources.atlas);
    }
    if force_reset || meta.atlas_reset || resources.atlas_size != atlas_size {
        unsafe {
            (gl.pixel_storei)(GL_UNPACK_ROW_LENGTH, 0);
            (gl.pixel_storei)(GL_UNPACK_SKIP_PIXELS, 0);
            (gl.pixel_storei)(GL_UNPACK_SKIP_ROWS, 0);
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8,
                atlas_size as i32,
                atlas_size as i32,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                atlas.as_ptr() as *const c_void,
            );
        }
        resources.atlas_size = atlas_size;
        return gl.check_error("字形图集整张上传");
    }
    for update in &meta.atlas_updates {
        if !update.is_in_bounds(atlas_size) {
            continue;
        }
        unsafe {
            (gl.pixel_storei)(GL_UNPACK_ROW_LENGTH, atlas_size as i32);
            (gl.pixel_storei)(GL_UNPACK_SKIP_PIXELS, update.x as i32);
            (gl.pixel_storei)(GL_UNPACK_SKIP_ROWS, update.y as i32);
            (gl.tex_sub_image_2d)(
                GL_TEXTURE_2D,
                0,
                update.x as i32,
                update.y as i32,
                update.w as i32,
                update.h as i32,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                atlas.as_ptr() as *const c_void,
            );
        }
    }
    unsafe {
        (gl.pixel_storei)(GL_UNPACK_ROW_LENGTH, 0);
        (gl.pixel_storei)(GL_UNPACK_SKIP_PIXELS, 0);
        (gl.pixel_storei)(GL_UNPACK_SKIP_ROWS, 0);
    }
    gl.check_error("字形图集增量上传")
}

fn upload_images(
    gl: &Gl,
    resources: &mut SceneResources,
    meta: &GpuFrameMeta,
) -> Result<(), String> {
    for upload in &meta.image_uploads {
        let need = (upload.width as usize)
            .checked_mul(upload.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "图片纹理尺寸溢出".to_string())?;
        if upload.width == 0 || upload.height == 0 || upload.rgba.len() < need {
            continue;
        }
        let texture = match resources.images.get(&upload.id).copied() {
            Some(texture) => texture,
            None => {
                let mut texture = 0;
                unsafe {
                    (gl.gen_textures)(1, &mut texture);
                }
                if texture == 0 {
                    return Err("glGenTextures 返回 0".to_string());
                }
                unsafe {
                    (gl.active_texture)(GL_TEXTURE1);
                    (gl.bind_texture)(GL_TEXTURE_2D, texture);
                    (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                    (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                    (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                    (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
                }
                resources.images.insert(upload.id, texture);
                texture
            }
        };
        unsafe {
            (gl.active_texture)(GL_TEXTURE1);
            (gl.bind_texture)(GL_TEXTURE_2D, texture);
            (gl.pixel_storei)(GL_UNPACK_ROW_LENGTH, 0);
            (gl.pixel_storei)(GL_UNPACK_SKIP_PIXELS, 0);
            (gl.pixel_storei)(GL_UNPACK_SKIP_ROWS, 0);
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8,
                upload.width as i32,
                upload.height as i32,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                upload.rgba.as_ptr() as *const c_void,
            );
        }
    }
    gl.check_error("图片纹理上传")
}

fn release_images(gl: &Gl, resources: &mut SceneResources, meta: &GpuFrameMeta) {
    for id in &meta.released_images {
        if let Some(texture) = resources.images.remove(id) {
            unsafe {
                (gl.delete_textures)(1, &texture);
            }
        }
    }
}

fn compile_shader(gl: &Gl, kind: u32, source: &str) -> Result<u32, String> {
    // SAFETY: 标准 GL shader 编译；shader 非 0 时才继续操作。
    let shader = unsafe { (gl.create_shader)(kind) };
    if shader == 0 {
        return Err("glCreateShader 返回 0".to_string());
    }
    let ptr = source.as_ptr() as *const c_char;
    let len = source.len() as i32;
    unsafe {
        (gl.shader_source)(shader, 1, &ptr, &len);
        (gl.compile_shader)(shader);
    }
    let mut compiled = 0;
    unsafe {
        (gl.get_shader_iv)(shader, GL_COMPILE_STATUS, &mut compiled);
    }
    if compiled != 0 {
        return Ok(shader);
    }
    let mut length = 0;
    let mut buf = vec![0u8; 4096];
    unsafe {
        (gl.get_shader_info_log)(
            shader,
            buf.len() as i32,
            &mut length,
            buf.as_mut_ptr() as *mut c_char,
        );
        (gl.delete_shader)(shader);
    }
    let len = (length.max(0) as usize).min(buf.len());
    let log = String::from_utf8_lossy(&buf[..len]).into_owned();
    Err(format!("GLES3 shader 编译失败：{log}"))
}

fn program_log(gl: &Gl, program: u32) -> String {
    let mut length = 0;
    let mut buf = vec![0u8; 4096];
    unsafe {
        (gl.get_program_info_log)(
            program,
            buf.len() as i32,
            &mut length,
            buf.as_mut_ptr() as *mut c_char,
        );
    }
    let len = (length.max(0) as usize).min(buf.len());
    String::from_utf8_lossy(&buf[..len]).into_owned()
}

fn uniform(gl: &Gl, program: u32, name: &str) -> Result<i32, String> {
    let c_name = CString::new(name).map_err(|_| format!("uniform 名含 NUL：{name}"))?;
    // SAFETY: program 已链接；c_name 以 NUL 结尾。
    let location = unsafe { (gl.get_uniform_location)(program, c_name.as_ptr()) };
    if location < 0 {
        Err(format!("找不到 uniform {name}"))
    } else {
        Ok(location)
    }
}

fn gl_error_name(code: u32) -> &'static str {
    match code {
        0x0500 => "GL_INVALID_ENUM",
        0x0501 => "GL_INVALID_VALUE",
        0x0502 => "GL_INVALID_OPERATION",
        0x0503 => "GL_STACK_OVERFLOW",
        0x0504 => "GL_STACK_UNDERFLOW",
        0x0505 => "GL_OUT_OF_MEMORY",
        0x0506 => "GL_INVALID_FRAMEBUFFER_OPERATION",
        _ => "GL_UNKNOWN",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 场景绘制不得为了批次统计每帧收集 `Vec`；绘图与统计共用
    /// `batches_iter()` 的同一次遍历，且批次计数保持"每个发出的批次一次"。
    #[test]
    fn scene_draw_counts_batches_without_collecting_a_vec() {
        let src = include_str!("gl.rs");
        let start = src.find("pub(crate) fn draw(").expect("draw 存在");
        let end = src[start..]
            .find("fn bind_batch_texture")
            .map(|offset| start + offset)
            .expect("bind_batch_texture 紧随 draw");
        let body = &src[start..end];
        assert!(
            body.contains("for batch in scene.batches_iter()"),
            "场景绘制必须使用无分配批次迭代器"
        );
        assert!(
            !body.contains("scene.batches()"),
            "场景绘制不得每帧收集批次 Vec（统计也应复用同一次遍历）"
        );
        assert!(
            body.contains("drawn_batches = drawn_batches.saturating_add(1)"),
            "批次计数必须在迭代中累加"
        );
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
        assert_eq!(instance.params[3], 0.25);
    }

    #[test]
    fn layered_draw_uses_planar_ops_and_always_restores_default_target() {
        let src = include_str!("gl.rs");
        let start = src.find("fn draw_layered(").expect("draw_layered 存在");
        let end = src[start..]
            .find("/// 绑定实例缓冲")
            .map(|offset| start + offset)
            .expect("draw 紧随图层绘制");
        let body = &src[start..end];
        for required in [
            "for op in scene.render_ops()",
            "y901_render::GpuRenderOp::BeginLayer(layer)",
            "(gl.bind_texture)(GL_TEXTURE_2D, 0)",
            "(gl.clear_color)(0.0, 0.0, 0.0, 0.0)",
            "y901_render::GpuRenderOp::EndLayer(layer)",
            "(gl.uniform1i)(resources_ref.u_image_mode, 2)",
            "(gl.bind_framebuffer)(GL_FRAMEBUFFER, 0)",
        ] {
            assert!(body.contains(required), "图层绘制缺少：{required}");
        }
        let result_start = body
            .find("let result = (||")
            .expect("图层执行必须收束为一个 Result");
        let mut cursor = body[result_start..]
            .find("})();")
            .map(|offset| result_start + offset + "})();".len())
            .expect("图层 Result 闭包必须结束");
        for required in [
            "(gl.bind_framebuffer)(GL_FRAMEBUFFER, 0)",
            "(gl.viewport)(0, 0, width, height)",
            "(gl.active_texture)(GL_TEXTURE0)",
            "(gl.bind_texture)(GL_TEXTURE_2D, resources.atlas)",
            "(gl.uniform1i)(resources.u_image_mode, 0)",
        ] {
            let at = body[cursor..]
                .find(required)
                .map(|offset| cursor + offset)
                .unwrap_or_else(|| panic!("Result 闭包结束后缺少状态恢复：{required}"));
            cursor = at + required.len();
        }
    }

    #[test]
    fn layer_targets_are_created_and_destroyed_with_scene_resources() {
        let src = include_str!("gl.rs");
        for required in [
            "gl_symbol(\"glGenFramebuffers\")",
            "gl_symbol(\"glDeleteFramebuffers\")",
            "gl_symbol(\"glFramebufferTexture2D\")",
            "gl_symbol(\"glCheckFramebufferStatus\")",
            "GL_FRAMEBUFFER_COMPLETE",
        ] {
            assert!(src.contains(required), "图层目标生命周期缺少：{required}");
        }
        let start = src.find("pub(crate) fn destroy").expect("destroy 存在");
        let end = src[start..]
            .find("pub(crate) fn atlas_size")
            .map(|offset| start + offset)
            .expect("atlas_size 紧随 destroy");
        let body = &src[start..end];
        assert!(
            body.contains(".layer_targets"),
            "destroy 必须排空 SceneResources.layer_targets"
        );
        assert!(body.contains("(gl.delete_framebuffers)"));
        assert!(body.contains("layer_textures"));
    }
}
