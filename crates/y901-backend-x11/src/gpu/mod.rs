//! X11 的可选 EGL/GLES3 渲染后端。
//!
//! 主路径把 `RenderCtx` 录制为与 WebGL2/D3D11 相同的 96 字节实例流，
//! 字形仍由共享 `SoftBackend` 的字体引擎光栅化进图集。初始化失败、驱动错误、
//! `Y901_FORCE_SOFT` 或缺少 EGL/GLES 系统库时，窗口层会回退到原有的
//! `SoftBackend + MIT-SHM/PutImage` 路径，并按窗口层的有界退避状态机重试瞬态
//! GPU 初始化/提交失败。

mod egl;
mod gl;

use std::time::Duration;

use y901_render::{GpuFrameMeta, GpuScene};
use y901_runtime::render_stats;

use egl::EglContext;
use gl::{Gl, SceneResources};

/// GPU 初始化失败的恢复语义。
///
/// 瞬态错误允许窗口层按退避重试；永久性策略/能力失败（例如 WSL Mesa D3D12
/// 安全守卫或非 OpenGL ES 3 上下文）不应反复创建 EGL 上下文。
#[derive(Debug)]
pub(crate) enum X11GpuInitError {
    /// 可能随驱动/显示服务恢复的失败。
    Transient(String),
    /// 当前进程内不应重试的确定性失败。
    Permanent(String),
}

impl From<String> for X11GpuInitError {
    fn from(message: String) -> Self {
        Self::Transient(message)
    }
}

/// 一帧 GPU 提交中三个可独立测量的阶段。
pub(crate) struct GpuSubmitTimes {
    pub(crate) upload: Option<Duration>,
    pub(crate) submit: Option<Duration>,
    pub(crate) present: Option<Duration>,
    pub(crate) atlas_bytes: u64,
    pub(crate) instances: u32,
    pub(crate) batches: u32,
}

/// EGL surface、GLES3 资源与场景状态的集合。
pub(crate) struct X11GpuBackend {
    egl: EglContext,
    gl: Gl,
    resources: SceneResources,
    force_atlas_reset: bool,
    egl_version: String,
    gl_version: String,
    glsl_version: String,
    gl_vendor: String,
    gl_renderer: String,
}

impl X11GpuBackend {
    pub(crate) fn new(
        display_name: &str,
        window: u32,
        visual_id: u32,
        width: u32,
        height: u32,
    ) -> Result<Self, X11GpuInitError> {
        let egl = EglContext::new(display_name, window, visual_id, width, height)?;
        let gl = Gl::load(&egl)?;
        let version = gl.version();
        if !version.starts_with("OpenGL ES 3") {
            return Err(X11GpuInitError::Permanent(format!(
                "EGL 返回的上下文不是 OpenGL ES 3（GL_VERSION={version}）"
            )));
        }
        let gl_renderer = gl.renderer();
        // WSLg 的 Mesa D3D12 驱动在“使用过 EGL 场景后进程退出”的清理阶段会
        // SIGSEGV（Xvfb 与 WSLg 均可复现）；llvmpipe / 原生 Linux 驱动不受影响。
        // 默认保守回退 CPU，开发者可用 Y901_ALLOW_WSL_D3D12=1 显式承担风险。
        let wsl = std::env::var_os("WSL_INTEROP").is_some()
            || std::env::var_os("WSL_DISTRO_NAME").is_some();
        if wsl
            && gl_renderer.contains("D3D12")
            && std::env::var_os("Y901_ALLOW_WSL_D3D12").is_none()
        {
            return Err(X11GpuInitError::Permanent(format!(
                "WSL Mesa D3D12 驱动会在 EGL 退出阶段崩溃（renderer={gl_renderer}）；\
                 请设置 LIBGL_ALWAYS_SOFTWARE=1 使用 llvmpipe，或 Y901_FORCE_SOFT 强制 CPU；\
                 确认可接受风险时设 Y901_ALLOW_WSL_D3D12=1"
            )));
        }
        let resources = SceneResources::new(&gl)?;
        let egl_version = egl.egl_version().to_string();
        let glsl_version = gl.shading_language_version();
        let gl_vendor = gl.vendor();
        Ok(Self {
            egl,
            gl,
            resources,
            force_atlas_reset: true,
            egl_version,
            gl_version: version,
            glsl_version,
            gl_vendor,
            gl_renderer,
        })
    }

    pub(crate) fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.egl.resize_surface(width, height)?;
        Ok(())
    }

    pub(crate) fn mark_font_rebuilt(&mut self) {
        // 新字体引擎的图集内容与旧纹理无关；下一帧整张重传。
        self.force_atlas_reset = true;
    }

    /// 上传图集/图片，绘制实例，再 `eglSwapBuffers`。
    pub(crate) fn submit(
        &mut self,
        scene: &GpuScene,
        atlas: &[u8],
        atlas_size: u32,
        meta: &GpuFrameMeta,
        clear: y901_ui::Color,
    ) -> Result<GpuSubmitTimes, String> {
        // 同线程可能有多个窗口；EGL current 是线程级状态，每帧提交前必须
        // 重新绑定本窗口的 surface/context，不能依赖创建时的绑定。
        self.egl.make_current()?;
        let on = render_stats::enabled();
        let full_atlas =
            self.force_atlas_reset || meta.atlas_reset || self.resources.atlas_size() != atlas_size;
        let atlas_bytes = if full_atlas {
            (atlas_size as u64)
                .saturating_mul(atlas_size as u64)
                .saturating_mul(4)
        } else {
            meta.atlas_updates
                .iter()
                .filter(|update| update.is_in_bounds(atlas_size))
                .map(|update| {
                    (update.w as u64)
                        .saturating_mul(update.h as u64)
                        .saturating_mul(4)
                })
                .sum()
        };
        let t_upload = render_stats::mark(on);
        gl::upload(
            &self.gl,
            &mut self.resources,
            atlas,
            atlas_size,
            meta,
            self.force_atlas_reset,
        )?;
        self.force_atlas_reset = false;
        let upload = render_stats::since(t_upload);

        let t_submit = render_stats::mark(on);
        let (instances, batches) = gl::draw(&self.gl, &mut self.resources, scene, clear)?;
        let submit = render_stats::since(t_submit);

        let t_present = render_stats::mark(on);
        self.egl.swap_buffers()?;
        let present = render_stats::since(t_present);

        Ok(GpuSubmitTimes {
            upload,
            submit,
            present,
            atlas_bytes,
            instances,
            batches,
        })
    }

    pub(crate) fn egl_version(&self) -> &str {
        &self.egl_version
    }

    pub(crate) fn gl_version(&self) -> &str {
        &self.gl_version
    }

    pub(crate) fn glsl_version(&self) -> &str {
        &self.glsl_version
    }

    pub(crate) fn gl_vendor(&self) -> &str {
        &self.gl_vendor
    }

    pub(crate) fn gl_renderer(&self) -> &str {
        &self.gl_renderer
    }
}

impl Drop for X11GpuBackend {
    fn drop(&mut self) {
        // GL 对象删除必须发生在创建它们的 context 中；另一个窗口可能已成为
        // 当前线程的 current，所以先切回本对象再 destroy，最后再由 EglContext
        // 的 Drop 销毁 surface/context。
        let _ = self.egl.make_current();
        self.resources.destroy(&self.gl);
        // `EglContext` 的 Drop 随后解绑并销毁 surface/context；
        // 字段顺序保证 GL 资源先于 EGL/Xlib 句柄释放。
    }
}

#[cfg(test)]
mod tests {
    fn function_body<'a>(source: &'a str, marker: &str, next_marker: &str) -> &'a str {
        let start = source.find(marker).expect("函数起点必须存在");
        let rest = &source[start..];
        let end = rest
            .find(next_marker)
            .map(|offset| start + offset)
            .unwrap_or(source.len());
        &source[start..end]
    }

    #[test]
    fn gpu_backend_does_not_own_the_persistent_scene() {
        let backend = include_str!("mod.rs");
        let struct_start = backend
            .find("pub(crate) struct X11GpuBackend")
            .expect("X11GpuBackend 结构存在");
        let struct_body = &backend[struct_start..backend.find("impl X11GpuBackend").expect("impl")];
        assert!(
            !struct_body.contains("scene: GpuScene"),
            "GpuScene 必须由窗口持久持有，不能随 GPU 后端重建而丢弃"
        );

        let window = include_str!("../window.rs");
        let window_start = window
            .find("pub struct X11Window")
            .expect("X11Window 结构存在");
        let window_body =
            &window[window_start..window.find("impl Drop for X11Window").expect("Drop")];
        assert!(
            window_body.contains("gpu_scene: Option<GpuScene>"),
            "X11Window 必须持有跨后端重建的 GpuScene"
        );
    }

    #[test]
    fn gpu_recreation_keeps_scene_and_requests_image_reupload() {
        let window = include_str!("../window.rs");
        let ensure = function_body(
            window,
            "fn ensure_gpu(&mut self) -> bool",
            "fn record_gpu_failure",
        );
        assert!(ensure.contains("self.gpu_scene.get_or_insert_with"));
        assert!(ensure.contains("scene.request_image_reupload_all();"));

        let failure = function_body(window, "fn record_gpu_failure(", "pub fn gpu_active");
        assert!(failure.contains("self.gpu = None;"));
        assert!(
            !failure.contains("self.gpu_scene = None")
                && !failure.contains("self.gpu_scene.take()"),
            "GPU 提交失败只能丢弃设备资源，不得清空跨重建场景"
        );

        let render = function_body(window, "fn render_gpu_frame(", "fn resize_gpu_surface");
        assert!(
            render.contains(".gpu_scene"),
            "render_gpu_frame 必须使用窗口持久 GpuScene"
        );
        assert!(render.contains("gpu.submit(scene,"));
        assert!(
            !render.contains("gpu.scene_mut()"),
            "GPU 帧录制必须使用窗口持久场景，而不是后端私有场景"
        );
    }
}
