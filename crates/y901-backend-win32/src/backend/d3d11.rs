//! ## ID3D11Device
//! |-----|------|
//! | 3 | CreateBuffer |
//! | 9 | CreateRenderTargetView |
//! | 11 | CreateInputLayout |
//! | 12 | CreateVertexShader |
//! | 15 | CreatePixelShader |
//! | 20 | CreateBlendState |
//! | 24 | CreateQuery |
//!
//! ## ID3D11DeviceContext
//! |-----|------|
//! | 7 | VSSetConstantBuffers |
//! | 9 | PSSetShader |
//! | 11 | VSSetShader |
//! | 14 | Map |
//! | 15 | Unmap |
//! | 17 | IASetInputLayout |
//! | 18 | IASetVertexBuffers |
//! | 21 | DrawInstanced |
//! | 24 | IASetPrimitiveTopology |
//! | 27 | Begin |
//! | 28 | End |
//! | 29 | GetData |
//! | 33 | OMSetRenderTargets |
//! | 35 | OMSetBlendState |
//! | 44 | RSSetViewports |
//! | 48 | UpdateSubresource |
//! | 50 | ClearRenderTargetView |
//!
//! ## IDXGISwapChain
//! |-----|------|
//! | 8 | Present |
//! | 9 | GetBuffer |
//! | 13 | ResizeBuffers |
//!
//! ## ID3DBlob
//! |-----|------|
//! | 3 | GetBufferPointer |
//! | 4 | GetBufferSize |
//!
//! ## Vtable 契约（本文件所有 `unsafe extern "system"` 声明与 `*Vtbl` 结构共用）
//!
//! 这里的 `*Vtbl` 必须与 Windows SDK 的 COM 接口定义**逐字段一致**：
//!
//! - `#[repr(C)]` 保证字段顺序与 C ABI 布局（去掉它，字段会被重排，槽位全错）；
//! - 槽位顺序必须与 SDK 头文件中的方法声明顺序**完全相同**（含继承自 IUnknown 的
//!   `QueryInterface` / `AddRef` / `Release` 三个前置槽）；
//! - 每个函数签名的参数与返回类型必须与 SDK 完全一致（`extern "system"` = `__stdcall`，
//!   换成 `extern "C"` 在 x64 上恰好相同、在 x86 上会让栈失衡）。
//!
//! **违反后果**：调用会从错误的槽位取函数指针并跳转 —— 表现为随机崩溃、错误的 HRESULT
//! 或静默的错误行为，且堆栈回溯通常指向无辜的调用点。
//!
//! 为什么这里不给每个声明单独写 SAFETY：这些行是**类型声明**，不是调用点；
//! 逐条复制同一段话会让真正的调用契约淹没在模板里。调用点的契约写在各 `unsafe { }` 上方。
//!
//! ## Context 契约（本文件所有 immediate context 调用共用三段式）
//!
//! 1. **单线程**：`ID3D11DeviceContext` 不是线程安全的，同一个 context 只能在本线程调用；
//!    跨线程调用会让命令流交错，驱动层表现为随机崩溃或静默丢帧。
//! 2. **同设备**：所有传给 context 的资源（buffer/texture/view/state）必须由**创建本 context 的
//!    那个 device** 创建；跨设备资源会被 D3D 调试层报错，运行期则可能直接花屏。
//! 3. **Map 配对**：`Map` 返回的指针只在配对 `Unmap` 之前有效；重复 Unmap 或使用已 Unmap 的指针
//!    属未定义行为，驱动内部状态错乱后往往在很远的位置崩溃。
//!
//! 各调用点只写「它自己额外要求什么、违反会怎样」；上面三条不再逐条复述。

use std::ffi::{c_void, CString};
use std::ptr::{null, null_mut, slice_from_raw_parts};

// # 安全契约（本文件所有 `unsafe` 代码共同依赖）
//
// 这个文件手写 D3D11/DXGI 的 COM vtable（不引入 `windows` crate），
// 所以每一次调用都是腔本的 FFI。全文件的 `unsafe` 都建立在四条不变量上：
//
// 1. **对象指针非空且未释放**：所有 COM 对象都被 `com_type!` 包成拥有型别名，
//    释放只发生在 `Drop`（调 `Release`）；因此在 `self` 存活期间 vtable 指针恒为有效。
// 2. **vtable 布局与头文件一致**：`vtbl::<T>()` 把对象开头的 vtable 指针当作 `&T`。
//    每个 `*Vtbl` 结构都按 Windows SDK 的**声明顺序**逐个对齐，错一个方法就会调到错的函数。
// 3. **鼓面数据只在有效期内使用**：`Map` 返回的指针只能用到对应 `Unmap` 为止；
//    回读 staging 纹理时按 `row_pitch` 逐行取，不假设它等于 `width * 4`。
// 4. **调用线程**：immediate context 不线程安全，所有 `unsafe fn` 必须在**拥有该 HWND 的线程**上调用。
//
// 每个 `unsafe fn` 的 `# Safety` 只写"该函数**额外**要求什么"，上面四条不重复。

use windows_sys::Win32::Foundation::HWND;

use y901_render::{GpuLayer, GpuLayerComposite, GpuRenderOp};
use y901_ui::{Affine2D, BlendMode, Rect};

/// HRESULT；负值表示失败。
pub type Hresult = i32;

/// 单实例字节数，**必须与 `create_pipeline` 里的 InputLayout 完全一致**：改一个字段而忘了改布局，整帧会变成乱码。
pub const INSTANCE_SIZE: usize = 96;
/// 单帧实例上限。超出时按此截断而不是扩缓冲——每帧重分配缓冲比少画几个元素更糟。
pub const INSTANCE_CAPACITY: usize = 10_000;

const MAX_LAYER_DEPTH: usize = super::MAX_LAYER_DEPTH;

/// 需要 `needed` 个实例时缓冲应该有多大。
///
/// 规则：**不小于** [`INSTANCE_CAPACITY`]，且向上取到 2 的幂 —— 扩容代价是一次
/// `CreateBuffer`，取 2 的幂可以保证"每翻一倍才重建一次"，不会每帧重建。
pub fn capacity_for(needed: usize) -> usize {
    let mut cap = INSTANCE_CAPACITY;
    while cap < needed {
        cap = cap.saturating_mul(2);
    }
    cap
}

/// 实例超限告警的"只打一次"开关（跨进程级；避免每帧刷屏）。
static INSTANCE_OVERFLOW_WARNED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
// ---------------------------------------------------------------------------
// 诊断开关：进程级缓存（Z1）
// ---------------------------------------------------------------------------
//
// 为什么缓存：这两个开关原来直接读环境变量，而读取点都在**热路径**里 ——
// `Y901_GAMMA` 每帧一次（`Gfx::render_batched` 开头），`Y901_DEBUG_BATCHES`
// **每次 UI draw pass 一次**（生产路径每帧一次；诊断自检会额外调用）。
// `env::var` / `var_os` 每次都要拿环境块锁，`env::var` 还要分配一个 `String`。
//
// 语义为什么不变：这两个都是**诊断开关**，语义是"进程启动时决定"。
// 运行中改它们本来也不会让已经建好的管线状态（gamma 常量缓冲、批次的
// `Debug` 打印格式）回溯生效；而仓库里没有任何代码在运行中改这两个键
// （测试里唯一 `set_var` 的键是 `Y901_FONT`，且它走的是冷路径、本轮不动）。
// 用 `OnceLock` 把"启动时决定"这件事显式化，顺带把读取降到一次。
//
// 与 `Y901_SIMULATE_PRESENT_FAIL`（`backend/mod.rs`）同一写法，风格一致。

/// `Y901_DEBUG_BATCHES` 是否设置（进程级缓存）。
fn debug_batches_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("Y901_DEBUG_BATCHES").is_some())
}

/// `Y901_GAMMA` 的解析值（进程级缓存）；未设置或解析失败时回退 `1/2.2`。
///
/// 表达式与缓存前**逐字相同**（`var().ok().and_then(parse).unwrap_or(1.0/2.2)`），
/// 只是把结果存起来；`NaN`/`inf` 之类的可解析值行为也保持一致。
fn gamma_from_env() -> f32 {
    static GAMMA: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *GAMMA.get_or_init(|| {
        std::env::var("Y901_GAMMA")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(1.0 / 2.2)
    })
}

/// 渲染自检开关（进程级缓存）：`Y901_GAMMA_AB`。
///
/// 这三个开关在 `render_batched_timed` 里**每帧**判断；它们和
/// `Y901_DEBUG_BATCHES` 一样是"启动时决定"的诊断开关，缓存后不再每帧拿环境块锁。
fn gamma_ab_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("Y901_GAMMA_AB").is_some())
}

/// 渲染自检开关（进程级缓存）：`Y901_SCISSOR_TEST`。
fn scissor_test_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("Y901_SCISSOR_TEST").is_some())
}

/// 校验真实 `Map` 返回值，并把空映射指针也收敛成明确失败。
///
/// 独立成小函数是为了让“失败必须中止本帧”和“设备丢失 HRESULT 不得被折叠”
/// 有可执行的纯逻辑回归，不依赖真实 D3D 设备。
fn checked_map_result(
    hr: Hresult,
    mapped: MappedSubresource,
) -> Result<MappedSubresource, Hresult> {
    if hr < 0 {
        Err(hr)
    } else if mapped.data.is_null() {
        Err(HRESULT_E_FAIL)
    } else {
        Ok(mapped)
    }
}

/// 保留 `ResizeBuffers` 的原始 HRESULT，供上层识别设备丢失。
fn checked_resize_result(hr: Hresult) -> Result<(), Hresult> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

fn fail_frame(force_full: &mut bool, stage: &str, hr: Hresult) -> Hresult {
    eprintln!("[y901] {stage} 失败（hr=0x{:08X}），本帧不提交", hr as u32);
    *force_full = true;
    hr
}

/// 渲染自检开关（进程级缓存）：`Y901_SNAPSHOT`。
fn snapshot_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("Y901_SNAPSHOT").is_some())
}

/// 一个绘制实例（轴对齐四边形）。
///
/// 布局（与 GPU InputLayout 逐字节对应，改字段必须同步改 `create_pipeline`）：
/// | 偏移 | 字段 | 语义 |
/// |------|------|------|
/// | 0  | pos        | 左上角像素坐标 |
/// | 8  | size       | 像素尺寸 |
/// | 16 | uv_rect    | 图集 UV；圆角图元用私有形状元数据 |
/// | 32 | color      | 纯色 / 渐变起点色 |
/// | 48 | color_end  | 渐变终点色（纯色时等于 `color`） |
/// | 64 | gradient   | mode=1 线性，mode=2 外阴影，mode=3 径向，mode=4 锥形，mode=5 内阴影 |
/// | 80 | params     | `(radius, softness, stroke_width, opacity)` |
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Instance {
    /// 左上角像素坐标。
    pub pos: [f32; 2],
    /// 像素尺寸。
    pub size: [f32; 2],
    /// 图集 UV。`xy == zw` 表示纯色/渐变（不采样），这是纯色矩形走同一管线的关键：
    /// 少一个分支就少一次状态切换。圆角与阴影图元以
    /// `[quad_left - shape_left, quad_top - shape_top, shape_width, shape_height]`
    /// 保存原始 SDF 形状，避免裁剪后沿裁剪边重新生成圆角。
    pub uv_rect: [f32; 4],
    /// 主色（渐变起点、字形颜色）。
    pub color: [f32; 4],
    /// 渐变终点色；纯色实例与 `color` 相同。
    pub color_end: [f32; 4],
    /// `(a, b, mode, c)`：mode=0 纯色/字形；1 线性渐变 `(gx, gy, 1, bias)`；
    /// 2 线性衰减外阴影；3 径向渐变 `(center_x_local, center_y_local, 3, radius)`；
    /// 4 锥形渐变 `(center_x_local, center_y_local, 4, start_angle)`；
    /// 5 线性衰减内阴影 `(offset_x, offset_y, 5, 0)`，偏移以原形状局部设备像素
    /// 为单位。局部坐标以可见裁剪四边形左上角为原点，因此裁剪不改变原有渐变
    /// 相位或 SDF 基准。
    /// 图片批次把离散 mip LOD 编码在 `gradient.x`，其余分量保持 0。
    pub gradient: [f32; 4],
    /// `(radius, softness, stroke_width, opacity)`；圆角/描边/阴影使用 SDF
    /// 覆盖率，外/内阴影的 `softness=max(2*blur, 1)`。
    pub params: [f32; 4],
}

/// 一个绘制批次：实例区间 + 用哪张纹理。
///
/// 为什么用"区间"而不是重新排序：图集实例的 Z 序就是数组顺序，
/// 排序会破坏重叠元素的叠放关系。切段只能"就近合并"。
#[derive(Clone, Copy, Debug)]
pub struct Batch {
    /// 起始实例下标
    pub start: u32,
    /// 实例数量
    pub count: u32,
    /// `None` = 图集；`Some(id)` = 图片纹理
    pub image: Option<u64>,
}

impl Instance {
    /// 纯色/字形实例：`color_end` 与 `color` 相同，渐变模式 0。
    ///
    /// 输入：位置、尺寸、UV（`xy == zw` → 纯色）、颜色。
    /// 返回：可直接推入实例流的实例。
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

    /// 圆角矩形实例：像素着色器用 SDF 算覆盖率（GPU 解析式抗锯齿）。
    ///
    /// 输入：位置、尺寸、颜色、半径（像素，自动夹到半宽/半高）。
    pub fn round_rect(pos: [f32; 2], size: [f32; 2], color: [f32; 4], radius: f32) -> Self {
        Self::round_rect_with_bounds(pos, size, pos, size, color, radius)
    }

    /// 构造可见裁剪四边形与原始 SDF 形状分离的圆角填充实例。
    pub(crate) fn round_rect_with_bounds(
        pos: [f32; 2],
        size: [f32; 2],
        shape_pos: [f32; 2],
        shape_size: [f32; 2],
        color: [f32; 4],
        radius: f32,
    ) -> Self {
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        let uv = shape_metadata(pos, shape_pos, shape_size, r > 0.0);
        let mut inst = Self::solid(pos, size, uv, color);
        inst.params = [r, 1.0, 0.0, 1.0];
        inst
    }

    /// 圆角 + 线性渐变实例：先算 SDF 覆盖率，再乘渐变颜色。
    ///
    /// 输入：位置、尺寸、起点色、终点色、方向、圆角半径。
    pub fn gradient_round_rect(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
        radius: f32,
    ) -> Self {
        Self::gradient_round_rect_with_basis(
            [pos[0], pos[1], size[0], size[1]],
            [pos[0], pos[1], size[0], size[1]],
            from,
            to,
            dir,
            radius,
        )
    }

    /// 圆角渐变：可见四边形与原始形状/渐变基准分离。
    pub(crate) fn gradient_round_rect_with_basis(
        quad: [f32; 4],
        shape: [f32; 4],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
        radius: f32,
    ) -> Self {
        let pos = [quad[0], quad[1]];
        let size = [quad[2], quad[3]];
        let shape_pos = [shape[0], shape[1]];
        let shape_size = [shape[2], shape[3]];
        let mut inst =
            Self::gradient_rect_with_basis(pos, size, shape_pos, shape_size, from, to, dir);
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        inst.uv_rect = shape_metadata(pos, shape_pos, shape_size, r > 0.0);
        inst.params = [r, 1.0, 0.0, 1.0];
        inst
    }

    /// 圆角描边实例：只画"轮廓带"（`|d| <= width/2`），内部与外部都 discard。
    ///
    /// 输入：位置、尺寸、颜色、描边宽度（像素）、圆角半径。
    pub fn round_stroke(
        pos: [f32; 2],
        size: [f32; 2],
        color: [f32; 4],
        width: f32,
        radius: f32,
    ) -> Self {
        Self::round_stroke_with_bounds(pos, size, pos, size, color, width, radius)
    }

    /// 构造可见裁剪四边形与原始 SDF 形状分离的圆角描边实例。
    pub(crate) fn round_stroke_with_bounds(
        pos: [f32; 2],
        size: [f32; 2],
        shape_pos: [f32; 2],
        shape_size: [f32; 2],
        color: [f32; 4],
        width: f32,
        radius: f32,
    ) -> Self {
        let width = width.max(0.0);
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        let uv = shape_metadata(pos, shape_pos, shape_size, r > 0.0 || width > 0.0);
        let mut inst = Self::solid(pos, size, uv, color);
        inst.params = [r, 1.0, width, 1.0];
        inst
    }

    /// 构造可见裁剪四边形与原始阴影形状分离的外阴影实例。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn shadow_with_bounds(
        pos: [f32; 2],
        size: [f32; 2],
        shape_pos: [f32; 2],
        shape_size: [f32; 2],
        color: [f32; 4],
        radius: f32,
        softness: f32,
        spread: f32,
    ) -> Self {
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        let uv = shape_metadata(pos, shape_pos, shape_size, true);
        Self {
            pos,
            size,
            uv_rect: uv,
            color,
            color_end: color,
            gradient: [0.0, 0.0, 2.0, spread],
            params: [r, softness.max(0.001), 0.0, 1.0],
        }
    }

    /// 构造可见裁剪四边形与原始内阴影形状分离的内阴影实例。
    ///
    /// `offset` 是投射形状相对原形状的局部设备像素平移，编码在
    /// `gradient.xy`；原形状仍由 `uv_rect` 保留用于内部裁剪与 1px 抗锯边。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn inner_shadow_with_bounds(
        pos: [f32; 2],
        size: [f32; 2],
        shape_pos: [f32; 2],
        shape_size: [f32; 2],
        color: [f32; 4],
        radius: f32,
        offset: [f32; 2],
        softness: f32,
        spread: f32,
    ) -> Self {
        let r = radius.clamp(0.0, shape_size[0].min(shape_size[1]) * 0.5);
        let uv = shape_metadata(pos, shape_pos, shape_size, true);
        Self {
            pos,
            size,
            uv_rect: uv,
            color,
            color_end: color,
            gradient: [offset[0], offset[1], 5.0, spread],
            params: [r, softness.max(0.001), 0.0, 1.0],
        }
    }

    /// 线性渐变实例。
    ///
    /// 输入：矩形（像素）、起点色、终点色、`dir`（像素空间方向向量，无需归一化）。
    /// 说明：CPU 侧把 `dir` 归一化成"每像素 t 增量"并算出 `offset`，
    /// 着色器里 `t = saturate(dot(local_px, dir) + offset)`。
    pub fn gradient_rect(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        dir: [f32; 2],
    ) -> Self {
        Self::gradient_rect_with_basis(pos, size, pos, size, from, to, dir)
    }

    /// 以 `basis` 为渐变归一化矩形、以 `pos/size` 为可见裁剪矩形构造渐变实例。
    pub(crate) fn gradient_rect_with_basis(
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
            return Self::solid(pos, size, [0.0, 0.0, 0.0, 0.0], from);
        }
        // 四角投影求 t 的区间，保证 t 恰好铺满 [0,1]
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
            return Self::solid(pos, size, [0.0, 0.0, 0.0, 0.0], from);
        }
        let gx = dir[0] / (len2 * span);
        let gy = dir[1] / (len2 * span);
        let offset_x = pos[0] - basis_pos[0];
        let offset_y = pos[1] - basis_pos[1];
        Self {
            pos,
            size,
            // xy == zw → 纯色分支（不采样图集）
            uv_rect: [0.0, 0.0, 0.0, 0.0],
            color: from,
            color_end: to,
            gradient: [gx, gy, 1.0, offset_x * gx + offset_y * gy - t_min / span],
            params: [0.0, 1.0, 0.0, 0.0],
        }
    }

    /// 径向渐变实例：可见四边形 `pos/size` 与设备空间原始圆心分离，编码时把
    /// 圆心转换成相对可见四边形左上角的局部坐标。
    pub(crate) fn radial_gradient(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        center: [f32; 2],
        radius: f32,
    ) -> Self {
        let local = [center[0] - pos[0], center[1] - pos[1]];
        if size[0] <= 0.0
            || size[1] <= 0.0
            || !pos.iter().all(|value| value.is_finite())
            || !size.iter().all(|value| value.is_finite())
            || !center.iter().all(|value| value.is_finite())
            || !local.iter().all(|value| value.is_finite())
            || !radius.is_finite()
            || radius <= 0.0
        {
            return Self::solid(pos, size, [0.0; 4], from);
        }
        Self {
            pos,
            size,
            uv_rect: [0.0; 4],
            color: from,
            color_end: to,
            gradient: [local[0], local[1], 3.0, radius],
            params: [0.0, 1.0, 0.0, 0.0],
        }
    }

    /// 锥形渐变实例：圆心相对可见裁剪四边形编码，起始角规范化为 `[0, 2π)`。
    pub(crate) fn conical_gradient(
        pos: [f32; 2],
        size: [f32; 2],
        from: [f32; 4],
        to: [f32; 4],
        center: [f32; 2],
        start_angle: f32,
    ) -> Self {
        let local = [center[0] - pos[0], center[1] - pos[1]];
        if size[0] <= 0.0
            || size[1] <= 0.0
            || !pos.iter().all(|value| value.is_finite())
            || !size.iter().all(|value| value.is_finite())
            || !center.iter().all(|value| value.is_finite())
            || !local.iter().all(|value| value.is_finite())
            || !start_angle.is_finite()
        {
            return Self::solid(pos, size, [0.0; 4], from);
        }
        Self {
            pos,
            size,
            uv_rect: [0.0; 4],
            color: from,
            color_end: to,
            gradient: [
                local[0],
                local[1],
                4.0,
                start_angle.rem_euclid(std::f32::consts::TAU),
            ],
            params: [0.0, 1.0, 0.0, 0.0],
        }
    }
}

fn shape_metadata(
    quad_pos: [f32; 2],
    shape_pos: [f32; 2],
    shape_size: [f32; 2],
    enabled: bool,
) -> [f32; 4] {
    if enabled {
        [
            quad_pos[0] - shape_pos[0],
            quad_pos[1] - shape_pos[1],
            shape_size[0],
            shape_size[1],
        ]
    } else {
        [0.0; 4]
    }
}

const _: () = assert!(std::mem::size_of::<Instance>() == INSTANCE_SIZE);

/// 逐字节核对 CPU 结构体与 GPU InputLayout 的 stride / offset。
///
/// 任何一项不匹配，整个画面都会变成乱码，所以启动时直接断言。
pub fn verify_instance_layout() -> Result<(), String> {
    let size = std::mem::size_of::<Instance>();
    if size != INSTANCE_SIZE {
        return Err(format!(
            "size_of::<Instance>() = {size}, INSTANCE_SIZE = {INSTANCE_SIZE}"
        ));
    }

    let offsets = [
        ("pos", std::mem::offset_of!(Instance, pos), 0usize),
        ("size", std::mem::offset_of!(Instance, size), 8),
        ("uv_rect", std::mem::offset_of!(Instance, uv_rect), 16),
        ("color", std::mem::offset_of!(Instance, color), 32),
        ("color_end", std::mem::offset_of!(Instance, color_end), 48),
        ("gradient", std::mem::offset_of!(Instance, gradient), 64),
        ("params", std::mem::offset_of!(Instance, params), 80),
    ];
    for (name, actual, expected) in offsets {
        if actual != expected {
            return Err(format!(
                "{name} offset = {actual}, InputLayout expects {expected}"
            ));
        }
    }

    println!(
        "[y901] Instance layout ok: size={size} stride={INSTANCE_SIZE} offsets=pos:{} size:{} uv:{} color:{} end:{} grad:{} params:{}",
        std::mem::offset_of!(Instance, pos),
        std::mem::offset_of!(Instance, size),
        std::mem::offset_of!(Instance, uv_rect),
        std::mem::offset_of!(Instance, color),
        std::mem::offset_of!(Instance, color_end),
        std::mem::offset_of!(Instance, gradient),
        std::mem::offset_of!(Instance, params),
    );
    Ok(())
}

#[cfg(test)]
mod instance_geometry_tests {
    use super::{compile_shader, Instance, SHADER_SOURCE};

    #[test]
    fn scene_shaders_compile_with_shape_interpolants() {
        // Safety: 源码与入口点都是本模块的编译期常量。
        unsafe {
            compile_shader("vs_main", "vs_5_0").expect("场景顶点着色器必须可编译");
            compile_shader("ps_main", "ps_5_0").expect("场景像素着色器必须可编译");
            compile_shader("ps_image", "ps_5_0").expect("图片像素着色器必须可编译");
            compile_shader("ps_layer", "ps_5_0").expect("图层合成像素着色器必须可编译");
            compile_shader("ps_blit", "ps_5_0").expect("blit 像素着色器必须可编译");
            compile_shader("ps_layer_composite", "ps_5_0")
                .expect("通用图层合成像素着色器必须可编译");
            compile_shader("ps_blur", "ps_5_0").expect("高斯模糊像素着色器必须可编译");
        }
    }

    #[test]
    fn general_layer_shaders_keep_mask_blend_and_blur_contract() {
        for required in [
            "Texture2D backdrop_texture : register(t2);",
            "Texture2D mask_texture : register(t3);",
            "float4 ps_layer_composite(VSOutput input) : SV_Target",
            "float4 ps_blur(VSOutput input) : SV_Target",
            "for (int tap = 0; tap < 65; ++tap)",
            "backdrop_texture.Sample(atlas_sampler, input.uv)",
            "0.2126, 0.7152, 0.0722",
            "max(input.gradient.z, 1e-6)",
        ] {
            assert!(
                SHADER_SOURCE.contains(required),
                "通用图层着色器契约缺少：{required}"
            );
        }
    }

    #[test]
    fn clipped_round_instances_keep_full_sdf_shape_metadata() {
        let fill = Instance::round_rect_with_bounds(
            [30.0, 10.0],
            [40.0, 60.0],
            [10.0, 10.0],
            [100.0, 60.0],
            [1.0; 4],
            20.0,
        );
        assert_eq!(fill.pos, [30.0, 10.0]);
        assert_eq!(fill.size, [40.0, 60.0]);
        assert_eq!(fill.uv_rect, [20.0, 0.0, 100.0, 60.0]);
        assert_eq!(fill.params[0], 20.0);

        let gradient = Instance::gradient_round_rect_with_basis(
            [50.0, 20.0, 50.0, 40.0],
            [0.0, 0.0, 100.0, 80.0],
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 1.0, 1.0],
            [1.0, 0.0],
            16.0,
        );
        assert_eq!(gradient.pos, [50.0, 20.0]);
        assert_eq!(gradient.size, [50.0, 40.0]);
        assert_eq!(gradient.uv_rect, [50.0, 20.0, 100.0, 80.0]);
        assert_eq!(gradient.params[0], 16.0);

        let stroke = Instance::round_stroke_with_bounds(
            [50.0, 20.0],
            [50.0, 40.0],
            [0.0, 0.0],
            [100.0, 80.0],
            [1.0; 4],
            4.0,
            16.0,
        );
        assert_eq!(stroke.pos, [50.0, 20.0]);
        assert_eq!(stroke.size, [50.0, 40.0]);
        assert_eq!(stroke.uv_rect, [50.0, 20.0, 100.0, 80.0]);
        assert_eq!(stroke.params[0], 16.0);
        assert_eq!(stroke.params[2], 4.0);
    }

    #[test]
    fn inactive_sdf_keeps_solid_uv_sentinel() {
        let fill = Instance::round_rect([0.0, 0.0], [10.0, 10.0], [1.0; 4], 0.0);
        assert_eq!(fill.uv_rect, [0.0; 4]);
        let stroke = Instance::round_stroke([0.0, 0.0], [10.0, 10.0], [1.0; 4], 0.0, 0.0);
        assert_eq!(stroke.uv_rect, [0.0; 4]);
    }

    #[test]
    fn shadow_instance_keeps_full_sdf_shape_and_mode() {
        let shadow = Instance::shadow_with_bounds(
            [30.0, 10.0],
            [40.0, 60.0],
            [14.0, 16.0],
            [100.0, 60.0],
            [0.0, 0.0, 0.0, 0.5],
            20.0,
            16.0,
            0.0,
        );
        assert_eq!(shadow.pos, [30.0, 10.0]);
        assert_eq!(shadow.size, [40.0, 60.0]);
        assert_eq!(shadow.uv_rect, [16.0, -6.0, 100.0, 60.0]);
        assert_eq!(shadow.color, [0.0, 0.0, 0.0, 0.5]);
        assert_eq!(shadow.color_end, [0.0, 0.0, 0.0, 0.5]);
        assert_eq!(shadow.gradient, [0.0, 0.0, 2.0, 0.0]);
        assert_eq!(shadow.params, [20.0, 16.0, 0.0, 1.0]);

        let square = Instance::shadow_with_bounds(
            [0.0, 0.0],
            [100.0, 100.0],
            [0.0, 0.0],
            [100.0, 100.0],
            [1.0; 4],
            -3.0,
            0.5,
            0.0,
        );
        assert_eq!(square.gradient[2], 2.0);
        // 半径=0 的阴影仍必须保留 shape metadata，不能退化成 uv 哨兵。
        assert_eq!(square.uv_rect, [0.0, 0.0, 100.0, 100.0]);
        assert_eq!(square.params[0], 0.0);
        assert_eq!(square.params[1], 0.5);
    }

    #[test]
    fn inner_shadow_instance_keeps_full_sdf_shape_shift_and_mode() {
        let inner = Instance::inner_shadow_with_bounds(
            [30.0, 10.0],
            [40.0, 60.0],
            [10.0, 10.0],
            [100.0, 60.0],
            [0.0, 0.0, 0.0, 0.5],
            20.0,
            [8.0, -4.0],
            16.0,
            0.0,
        );
        assert_eq!(inner.pos, [30.0, 10.0]);
        assert_eq!(inner.size, [40.0, 60.0]);
        assert_eq!(inner.uv_rect, [20.0, 0.0, 100.0, 60.0]);
        assert_eq!(inner.color, [0.0, 0.0, 0.0, 0.5]);
        assert_eq!(inner.color_end, [0.0, 0.0, 0.0, 0.5]);
        assert_eq!(inner.gradient, [8.0, -4.0, 5.0, 0.0]);
        assert_eq!(inner.params, [20.0, 16.0, 0.0, 1.0]);

        let square = Instance::inner_shadow_with_bounds(
            [0.0, 0.0],
            [100.0, 100.0],
            [0.0, 0.0],
            [100.0, 100.0],
            [1.0; 4],
            -3.0,
            [0.0, 0.0],
            0.5,
            0.0,
        );
        assert_eq!(square.gradient[2], 5.0);
        // 半径=0 的内阴影仍必须保留 shape metadata，不能退化成 uv 哨兵。
        assert_eq!(square.uv_rect, [0.0, 0.0, 100.0, 100.0]);
        assert_eq!(square.params[0], 0.0);
        assert_eq!(square.params[1], 0.5);
    }

    #[test]
    fn shadow_instances_encode_device_pixel_spread_in_gradient_w() {
        let outer = Instance::shadow_with_bounds(
            [0.0, 0.0],
            [40.0, 30.0],
            [10.0, 10.0],
            [40.0, 30.0],
            [0.0, 0.0, 0.0, 0.5],
            8.0,
            12.0,
            -3.5,
        );
        assert_eq!(outer.gradient, [0.0, 0.0, 2.0, -3.5]);

        let inner = Instance::inner_shadow_with_bounds(
            [0.0, 0.0],
            [40.0, 30.0],
            [10.0, 10.0],
            [40.0, 30.0],
            [0.0, 0.0, 0.0, 0.5],
            8.0,
            [4.0, -2.0],
            12.0,
            3.5,
        );
        assert_eq!(inner.gradient, [4.0, -2.0, 5.0, 3.5]);

        // 同步守卫 HLSL 分支，防止只更新 CPU 编码而遗漏 D3D 运行时公式。
        assert!(SHADER_SOURCE.contains("float spread = input.gradient.w;"));
        assert!(SHADER_SOURCE.contains("float2 hole_half = half_size - float2(spread, spread);"));
        assert!(SHADER_SOURCE.contains("float shadow_r = clamp(r + spread"));
    }

    #[test]
    fn radial_and_conical_instances_encode_clipped_centers_and_modes() {
        let radial = Instance::radial_gradient(
            [8.0, 4.0],
            [8.0, 16.0],
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [12.5, 12.5],
            8.0,
        );
        assert_eq!(radial.pos, [8.0, 4.0]);
        assert_eq!(radial.size, [8.0, 16.0]);
        assert_eq!(radial.uv_rect, [0.0; 4]);
        assert_eq!(radial.gradient, [4.5, 8.5, 3.0, 8.0]);
        assert_eq!(radial.params, [0.0, 1.0, 0.0, 0.0]);

        let conical = Instance::conical_gradient(
            [12.0, 4.0],
            [8.0, 16.0],
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [12.5, 12.5],
            -std::f32::consts::FRAC_PI_2,
        );
        assert_eq!(conical.pos, [12.0, 4.0]);
        assert_eq!(conical.size, [8.0, 16.0]);
        assert_eq!(conical.uv_rect, [0.0; 4]);
        assert_eq!(conical.gradient[0], 0.5);
        assert_eq!(conical.gradient[1], 8.5);
        assert_eq!(conical.gradient[2], 4.0);
        assert!((conical.gradient[3] - 3.0 * std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_ID3D11TEXTURE2D: Guid = Guid {
    data1: 0x6f15_aaf2,
    data2: 0xd208,
    data3: 0x4e89,
    data4: [0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c],
};

const D3D11_SDK_VERSION: u32 = 7;
const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
const D3D_DRIVER_TYPE_WARP: u32 = 5;
const D3D_FEATURE_LEVEL_11_0: u32 = 0xb000;
const D3D_FEATURE_LEVEL_10_1: u32 = 0xa100;
const D3D_FEATURE_LEVEL_10_0: u32 = 0xa000;

const DXGI_FORMAT_R32G32_FLOAT: u32 = 16;
const DXGI_FORMAT_R32G32B32A32_FLOAT: u32 = 2;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;

const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;
const DXGI_SWAP_EFFECT_FLIP_DISCARD: u32 = 4;

const D3D11_USAGE_DYNAMIC: u32 = 2;
const D3D11_USAGE_DEFAULT: u32 = 0;
const D3D11_BIND_VERTEX_BUFFER: u32 = 0x8;
const D3D11_BIND_RENDER_TARGET: u32 = 0x20;
const D3D11_BIND_CONSTANT_BUFFER: u32 = 0x4;
const D3D11_BIND_SHADER_RESOURCE: u32 = 0x8;
const D3D11_CPU_ACCESS_WRITE: u32 = 0x10000;
const D3D11_MAP_WRITE_DISCARD: u32 = 4;
/// `D3D11_MAP_READ`
const D3D11_MAP_READ: u32 = 1;
/// `D3D11_USAGE_STAGING`
const D3D11_USAGE_STAGING: u32 = 3;
/// `D3D11_CPU_ACCESS_READ`
const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
const D3D11_QUERY_TIMESTAMP: u32 = 2;
const D3D11_QUERY_TIMESTAMP_DISJOINT: u32 = 3;
/// `S_FALSE`：查询结果尚未就绪（不是失败，需要继续轮询）。
const HRESULT_S_FALSE: Hresult = 1;
/// `E_FAIL`：内部渲染状态不完整或资源不可用。
///
/// 不能用 0（`S_OK`）表示失败：上层只把负 HRESULT 当成错误，否则会把
/// “没有真正 Present”的帧误判为成功并丢掉脏区。
const HRESULT_E_FAIL: Hresult = 0x8000_4005u32 as i32;
/// 诊断模式下等待 GPU 查询结果的上限，避免设备挂起时卡死 UI 线程。
const GPU_QUERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

const D3D11_FILTER_MIN_MAG_MIP_LINEAR: u32 = 0x15;
const D3D11_TEXTURE_ADDRESS_CLAMP: u32 = 3;
const D3D11_COMPARISON_NEVER: u32 = 1;

const D3D11_INPUT_PER_INSTANCE_DATA: u32 = 1;
const D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST: u32 = 4;

const D3D11_BLEND_ONE: u32 = 2;
const D3D11_BLEND_INV_SRC_ALPHA: u32 = 6;
const D3D11_BLEND_OP_ADD: u32 = 1;
const D3D11_COLOR_WRITE_ENABLE_ALL: u8 = 0xF;

const DXGI_STATUS_OCCLUDED: u32 = 0x087A_0001;
const DXGI_ERROR_DEVICE_REMOVED: u32 = 0x887A_0005;
const DXGI_ERROR_DEVICE_RESET: u32 = 0x887A_0007;

/// crate 内部的 GPU 错误。
///
/// `Hresult` 变体保留驱动返回码，D3dBackend 才能在 `Map` / `ResizeBuffers`
/// 失败时识别 `DEVICE_REMOVED` / `DEVICE_RESET` 并走整套重建；公开 API 仍然
/// 以字符串错误返回，避免破坏既有签名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GfxError {
    Hresult { hr: Hresult, message: String },
    RebuildRequired(String),
    Message(String),
}

impl GfxError {
    fn hresult(context: &str, hr: Hresult) -> Self {
        Self::Hresult {
            hr,
            message: format!("{context}: 0x{:08X}", hr as u32),
        }
    }

    fn message(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    fn rebuild_required(message: impl Into<String>) -> Self {
        Self::RebuildRequired(message.into())
    }

    pub(crate) fn is_device_lost(&self) -> bool {
        matches!(
            self,
            Self::Hresult { hr, .. }
                if matches!(*hr as u32, DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET)
        )
    }

    pub(crate) fn needs_rebuild(&self) -> bool {
        matches!(self, Self::RebuildRequired(_))
    }

    fn hresult_or(&self, fallback: Hresult) -> Hresult {
        match self {
            Self::Hresult { hr, .. } => *hr,
            Self::RebuildRequired(_) | Self::Message(_) => fallback,
        }
    }
}

impl std::fmt::Display for GfxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hresult { message, .. }
            | Self::RebuildRequired(message)
            | Self::Message(message) => f.write_str(message),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rational {
    numerator: u32,
    denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ModeDesc {
    width: u32,
    height: u32,
    refresh_rate: Rational,
    format: u32,
    scanline_ordering: u32,
    scaling: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SampleDesc {
    count: u32,
    quality: u32,
}

#[repr(C)]
struct SwapChainDesc {
    buffer_desc: ModeDesc,
    sample_desc: SampleDesc,
    buffer_usage: u32,
    buffer_count: u32,
    output_window: HWND,
    windowed: i32,
    swap_effect: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BufferDesc {
    byte_width: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
    structure_byte_stride: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InputElementDesc {
    semantic_name: *const u8,
    semantic_index: u32,
    format: u32,
    input_slot: u32,
    aligned_byte_offset: u32,
    input_slot_class: u32,
    instance_data_step_rate: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RenderTargetBlendDesc {
    blend_enable: i32,
    src_blend: u32,
    dest_blend: u32,
    blend_op: u32,
    src_blend_alpha: u32,
    dest_blend_alpha: u32,
    blend_op_alpha: u32,
    render_target_write_mask: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BlendDesc {
    alpha_to_coverage_enable: i32,
    independent_blend_enable: i32,
    render_target: [RenderTargetBlendDesc; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RasterizerDesc {
    fill_mode: u32,
    cull_mode: u32,
    front_counter_clockwise: i32,
    depth_bias: i32,
    depth_bias_clamp: f32,
    slope_scaled_depth_bias: f32,
    depth_clip_enable: i32,
    scissor_enable: i32,
    multisample_enable: i32,
    antialiased_line_enable: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MappedSubresource {
    data: *mut c_void,
    row_pitch: u32,
    depth_pitch: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Viewport {
    top_left_x: f32,
    top_left_y: f32,
    width: f32,
    height: f32,
    min_depth: f32,
    max_depth: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Texture2DDesc {
    width: u32,
    height: u32,
    mip_levels: u32,
    array_size: u32,
    format: u32,
    sample_desc: SampleDesc,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SubresourceData {
    data: *const c_void,
    row_pitch: u32,
    slice_pitch: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct QueryDesc {
    query: u32,
    misc_flags: u32,
}

/// `D3D11_QUERY_DATA_TIMESTAMP_DISJOINT` 的 ABI 布局。
///
/// `BOOL` 是 32 位，但结构体按 8 字节对齐，尾部有 4 字节填充；显式写出
/// `padding` 后可以用 `size_of` 在启动期锁定，避免把错误大小传给 GetData。
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TimestampDisjoint {
    frequency: u64,
    disjoint: i32,
    padding: i32,
}

const _: () = assert!(std::mem::size_of::<TimestampDisjoint>() == 16);

/// Describe a tightly packed RGBA8 square texture for D3D11.
///
/// D3D11 pitches are measured in **bytes**, not pixels; this helper is shared
/// by atlas creation and full-atlas resets so both pass the same layout.
fn rgba_atlas_subresource(data: &[u8], size: u32) -> SubresourceData {
    SubresourceData {
        data: data.as_ptr() as *const c_void,
        row_pitch: size * 4,
        slice_pitch: size * size * 4,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Box3d {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SamplerDesc {
    filter: u32,
    address_u: u32,
    address_v: u32,
    address_w: u32,
    mip_lod_bias: f32,
    max_anisotropy: u32,
    comparison_func: u32,
    border_color: [f32; 4],
    min_lod: f32,
    max_lod: f32,
}

#[link(name = "d3d11")]
unsafe extern "system" {
    fn D3D11CreateDeviceAndSwapChain(
        adapter: *mut c_void,
        driver_type: u32,
        software: *mut c_void,
        flags: u32,
        feature_levels: *const u32,
        feature_level_count: u32,
        sdk_version: u32,
        swap_chain_desc: *const SwapChainDesc,
        swap_chain: *mut *mut c_void,
        device: *mut *mut c_void,
        feature_level: *mut u32,
        context: *mut *mut c_void,
    ) -> Hresult;
}

#[link(name = "d3dcompiler")]
unsafe extern "system" {
    fn D3DCompile(
        src_data: *const c_void,
        src_data_size: usize,
        source_name: *const u8,
        defines: *const c_void,
        include: *mut c_void,
        entrypoint: *const u8,
        target: *const u8,
        flags1: u32,
        flags2: u32,
        code: *mut *mut c_void,
        error_msgs: *mut *mut c_void,
    ) -> Hresult;
}

type QueryInterfaceFn =
    unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult;
type AddRefFn = unsafe extern "system" fn(*mut c_void) -> u32;
type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

/// # Safety
///
/// `object` 必须是**未释放的 COM 接口指针**，且它的 vtable 布局与 `T` 逐字段一致。
/// 传错类型不会崩（仍是合法指针），但会调到错的方法——那是本文件最危险的一类 bug。
unsafe fn vtbl<T>(object: *mut c_void) -> &'static T {
    &*(*(object as *mut *const T))
}

/// # Safety
///
/// `object` 必须是一个**本模块拥有所有权**的合法 COM 接口指针（来自 `Create*`/`Query*`），或为空。
/// 违反的后果是不可诊断的堆损坏：本函数从虚表第 3 个槽取 `Release` 并调用，
/// 指针失效或虚表错位都会跳到随机地址；重复释放会把引用计数减到 0 以下。
/// 调用后不得再触碰 `object`：所有权已交回 COM。
unsafe fn release(object: *mut c_void) {
    if object.is_null() {
        return;
    }
    #[repr(C)]
    struct Unknown {
        lp_vtbl: *const UnknownVtbl,
    }
    #[repr(C)]
    struct UnknownVtbl {
        query_interface: QueryInterfaceFn,
        add_ref: AddRefFn,
        release: ReleaseFn,
    }
    let unknown = object as *mut Unknown;
    ((*(*unknown).lp_vtbl).release)(object);
}

#[cfg(debug_assertions)]
static LIVE_OBJECTS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

macro_rules! com_type {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        pub struct $name(*mut c_void);

        impl $name {
            /// # Safety
            ///
            /// `raw` 必须是某次 `Create*`/`Query*` 返回、且**所有权尚未转交他人**的接口指针；
            /// 本函数接管所有权（`Drop` 时释放）。传 null 返回 `None`，不会 panic。
            ///
            /// 违反的后果：若 `raw` 已被别处释放（例如从借用指针构造），本类会在 drop 时
            /// **二次释放**；若 `raw` 不是该接口类型，`Release` 会从错位的虚表槽跳转。
            unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
                if ptr.is_null() {
                    return None;
                }
                #[cfg(debug_assertions)]
                LIVE_OBJECTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Some(Self(ptr))
            }

            fn as_ptr(&self) -> *mut c_void {
                self.0
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                // SAFETY：`self.0` 只能由 `from_raw` 写入（字段私有，外部无法构造非法值），
                // 所以本类持有它的所有权；本类不实现 `Clone`、也不向外传播 `self.0`，
                // 因此这一次是对该接口的**唯一一次** `Release`。多一次会让引用计数下降到负、堆损坏。
                unsafe { release(self.0) }
                #[cfg(debug_assertions)]
                LIVE_OBJECTS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    };
}

com_type!(Device, "ID3D11Device");
com_type!(Context, "ID3D11DeviceContext");
com_type!(SwapChain, "IDXGISwapChain");
com_type!(Texture, "ID3D11Texture2D");
com_type!(RenderTarget, "ID3D11RenderTargetView");
com_type!(Buffer, "ID3D11Buffer");
com_type!(VertexShader, "ID3D11VertexShader");
com_type!(PixelShader, "ID3D11PixelShader");
com_type!(InputLayout, "ID3D11InputLayout");
com_type!(BlendState, "ID3D11BlendState");
com_type!(RasterizerState, "ID3D11RasterizerState");
com_type!(ShaderResourceView, "ID3D11ShaderResourceView");
com_type!(SamplerState, "ID3D11SamplerState");
com_type!(Query, "ID3D11Query");
com_type!(Blob, "ID3DBlob");

// ============================ vtable ============================

#[repr(C)]
struct DeviceVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    create_buffer: unsafe extern "system" fn(
        *mut c_void,
        *const BufferDesc,
        *const c_void,
        *mut *mut c_void,
    ) -> Hresult,
    // 4
    reserved_0: *const c_void,
    create_texture_2d: unsafe extern "system" fn(
        *mut c_void,
        *const Texture2DDesc,
        *const SubresourceData,
        *mut *mut c_void,
    ) -> Hresult,
    // 6
    reserved_1: *const c_void,
    create_shader_resource_view: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const c_void,
        *mut *mut c_void,
    ) -> Hresult,
    // 8
    reserved_1b: *const c_void,
    create_render_target_view: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const c_void,
        *mut *mut c_void,
    ) -> Hresult,
    // 10
    reserved_2: *const c_void,
    create_input_layout: unsafe extern "system" fn(
        *mut c_void,
        *const InputElementDesc,
        u32,
        *const c_void,
        usize,
        *mut *mut c_void,
    ) -> Hresult,
    create_vertex_shader: unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        usize,
        *mut c_void,
        *mut *mut c_void,
    ) -> Hresult,
    // 13..=14
    reserved_3: [*const c_void; 2],
    create_pixel_shader: unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        usize,
        *mut c_void,
        *mut *mut c_void,
    ) -> Hresult,
    // 16..=19
    reserved_4: [*const c_void; 4],
    create_blend_state:
        unsafe extern "system" fn(*mut c_void, *const BlendDesc, *mut *mut c_void) -> Hresult,
    /// 12：PSSetConstantBuffers（PS 也要读 cbuffer：padding.x 是 ClearType gamma）
    psset_constant_buffers: unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void),
    create_rasterizer_state:
        unsafe extern "system" fn(*mut c_void, *const RasterizerDesc, *mut *mut c_void) -> Hresult,
    create_sampler_state:
        unsafe extern "system" fn(*mut c_void, *const SamplerDesc, *mut *mut c_void) -> Hresult,
    create_query:
        unsafe extern "system" fn(*mut c_void, *const QueryDesc, *mut *mut c_void) -> Hresult,
}

#[repr(C)]
struct ContextVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    reserved_1: [*const c_void; 4],
    vsset_constant_buffers: unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void),
    psset_shader_resources: unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void),
    psset_shader: unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, u32),
    psset_samplers: unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void),
    vsset_shader: unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, u32),
    reserved_4: [*const c_void; 2],
    map: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        u32,
        u32,
        u32,
        *mut MappedSubresource,
    ) -> Hresult,
    unmap: unsafe extern "system" fn(*mut c_void, *mut c_void, u32),
    /// 12：PSSetConstantBuffers（PS 也要读 cbuffer：padding.x 是 ClearType gamma）
    psset_constant_buffers: unsafe extern "system" fn(*mut c_void, u32, u32, *const *mut c_void),
    iaset_input_layout: unsafe extern "system" fn(*mut c_void, *mut c_void),
    iaset_vertex_buffers: unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        *const *mut c_void,
        *const u32,
        *const u32,
    ),
    reserved_6: *const c_void,
    reserved_7: *const c_void,
    draw_instanced: unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32),
    reserved_8: [*const c_void; 2],
    iaset_primitive_topology: unsafe extern "system" fn(*mut c_void, u32),
    // 25..=32
    // 25..=26
    reserved_9a: [*const c_void; 2],
    begin: unsafe extern "system" fn(*mut c_void, *mut c_void),
    end: unsafe extern "system" fn(*mut c_void, *mut c_void),
    get_data: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, u32, u32) -> Hresult,
    // 30..=32
    reserved_9b: [*const c_void; 3],
    omset_render_targets:
        unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void, *mut c_void),
    reserved_10: *const c_void,
    omset_blend_state: unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32, u32),
    // 36..=42
    reserved_11: [*const c_void; 7],
    rsset_state: unsafe extern "system" fn(*mut c_void, *mut c_void),
    rsset_viewports: unsafe extern "system" fn(*mut c_void, u32, *const Viewport),
    /// 41：RSSetScissorRects（vtable 顺序见 winapi 0.3.9 的 ID3D11DeviceContextVtbl）
    rsset_scissor_rects: unsafe extern "system" fn(*mut c_void, u32, *const RectI32),
    /// 42：CopySubresourceRegion（暂未使用，占位保持后续偏移不变）
    reserved_12: *const c_void,
    /// 43：CopyResource（快照回读：把后备缓冲拷进 staging 纹理）
    copy_resource: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void),
    update_subresource: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        u32,
        *const c_void,
        *const c_void,
        u32,
        u32,
    ),
    reserved_13: *const c_void,
    clear_render_target_view: unsafe extern "system" fn(*mut c_void, *mut c_void, *const f32),
}

/// 裁剪矩形（`RSSetScissorRects` 用；D3D11_RECT = 4 个 LONG）。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RectI32 {
    /// 矩形左边界（含）。
    pub left: i32,
    /// 矩形上边界（含）。
    pub top: i32,
    /// 矩形右边界（不含）——半开区间避免相邻脏区重复绘制同一列像素。
    pub right: i32,
    /// 矩形下边界（不含）。
    pub bottom: i32,
}

#[repr(C)]
struct SwapChainVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    // 3..=7
    reserved_1: [*const c_void; 5],
    present: unsafe extern "system" fn(*mut c_void, u32, u32) -> Hresult,
    get_buffer:
        unsafe extern "system" fn(*mut c_void, u32, *const Guid, *mut *mut c_void) -> Hresult,
    // 10..=12
    reserved_2: [*const c_void; 3],
    resize_buffers: unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32, u32) -> Hresult,
}

#[repr(C)]
struct BlobVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    get_buffer_pointer: unsafe extern "system" fn(*mut c_void) -> *mut c_void,
    get_buffer_size: unsafe extern "system" fn(*mut c_void) -> usize,
}

impl Blob {
    /// # Safety
    ///
    /// `self` 必须是 `D3DCompile` 成功返回的 blob；blob 存活期间其缓冲只读有效，
    /// 返回的切片不得越过 blob 的生命周期使用。
    unsafe fn bytes(&self) -> &[u8] {
        let table = vtbl::<BlobVtbl>(self.as_ptr());
        let ptr = (table.get_buffer_pointer)(self.as_ptr()) as *const u8;
        let len = (table.get_buffer_size)(self.as_ptr());
        if ptr.is_null() || len == 0 {
            &[]
        } else {
            &*slice_from_raw_parts(ptr, len)
        }
    }
}

impl Device {
    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// `desc.ByteWidth` 必须与对应 InputLayout 的 **stride 整除**（`ByteWidth % stride == 0`）；
    /// `D3D11_USAGE_DYNAMIC` 时 `CPUAccessFlags` 必须包含 `CPU_ACCESS_WRITE`，否则 Map 失败。
    /// 违反后果：调用本身可能成功（D3D11 不校验这一点），但**绘制时读到错位的顶点**——画面错乱，严重时越界读取。
    unsafe fn create_buffer(&self, desc: &BufferDesc) -> Result<Buffer, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_buffer)(self.as_ptr(), desc, null(), &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("CreateBuffer failed", hr));
        }
        Buffer::from_raw(raw).ok_or_else(|| GfxError::message("CreateBuffer returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// `texture` 必须由**同一个 device** 创建，且 `BindFlags` 含 `RENDER_TARGET`。
    /// 违反后果：跨设备创建视图 → `E_INVALIDARG`；缺标志时视图可能创建成功但渲染结果未定义。
    unsafe fn create_render_target(&self, texture: &Texture) -> Result<RenderTarget, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr =
            (table.create_render_target_view)(self.as_ptr(), texture.as_ptr(), null(), &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("CreateRenderTargetView failed", hr));
        }
        RenderTarget::from_raw(raw)
            .ok_or_else(|| GfxError::message("CreateRenderTargetView returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// `elements` 的字段序、偏移与类型必须与 vertex shader 的输入签名**逐项一致**；结尾需有 `SemanticName = null` 的终止项。
    /// 违反后果：调用可能成功，但 IA 会按**错误的布局解析顶点数据**——坐标错乱或越界。
    unsafe fn create_input_layout(
        &self,
        elements: &[InputElementDesc],
        signature: &[u8],
    ) -> Result<InputLayout, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_input_layout)(
            self.as_ptr(),
            elements.as_ptr(),
            elements.len() as u32,
            signature.as_ptr() as *const c_void,
            signature.len(),
            &mut raw,
        );
        if hr < 0 {
            return Err(GfxError::hresult("CreateInputLayout failed", hr));
        }
        InputLayout::from_raw(raw)
            .ok_or_else(|| GfxError::message("CreateInputLayout returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// `code` 必须是面向 `vs_4_0`/`vs_5_0` 编译出的 DXBC 字节；传入错误 profile 会在创建时报 `E_INVALIDARG`。
    /// 违反后果：编译产物与 profile 不匹配时此处拒绝；若签名与 InputLayout 不匹配，错误会**延后到绘制时**才暴露。
    unsafe fn create_vertex_shader(&self, code: &[u8]) -> Result<VertexShader, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_vertex_shader)(
            self.as_ptr(),
            code.as_ptr() as *const c_void,
            code.len(),
            null_mut(),
            &mut raw,
        );
        if hr < 0 {
            return Err(GfxError::hresult("CreateVertexShader failed", hr));
        }
        VertexShader::from_raw(raw)
            .ok_or_else(|| GfxError::message("CreateVertexShader returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// `code` 必须是面向 `ps_4_0`/`ps_5_0` 编译出的 DXBC，且与所用 RTV 的格式兼容。
    /// 违反后果：格式不兼容时绘制会被调试层报错，否则输出颜色错位。
    unsafe fn create_pixel_shader(&self, code: &[u8]) -> Result<PixelShader, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_pixel_shader)(
            self.as_ptr(),
            code.as_ptr() as *const c_void,
            code.len(),
            null_mut(),
            &mut raw,
        );
        if hr < 0 {
            return Err(GfxError::hresult("CreatePixelShader failed", hr));
        }
        PixelShader::from_raw(raw)
            .ok_or_else(|| GfxError::message("CreatePixelShader returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// `desc` 的枚举字段（混合因子/运算）必须在 SDK 定义范围内，否则返回 `E_INVALIDARG`。
    /// 违反后果：超出范围时创建失败（本函数转为 `Err`）；合法但语义错误的值会“正常”渲染出错色。
    unsafe fn create_blend_state(&self, desc: &BlendDesc) -> Result<BlendState, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_blend_state)(self.as_ptr(), desc, &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("CreateBlendState failed", hr));
        }
        BlendState::from_raw(raw).ok_or_else(|| GfxError::message("CreateBlendState returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// `desc` 中的 `FillMode`/`CullMode`/`DepthBias` 必须在 SDK 定义范围内；`DepthBias` 过大会让图元整体偏离。
    /// 违反后果：超范围时 `E_INVALIDARG`；合法但极端的值会让图元被锯掉或消失。
    unsafe fn create_rasterizer_state(
        &self,
        desc: &RasterizerDesc,
    ) -> Result<RasterizerState, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_rasterizer_state)(self.as_ptr(), desc, &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("CreateRasterizerState failed", hr));
        }
        RasterizerState::from_raw(raw)
            .ok_or_else(|| GfxError::message("CreateRasterizerState returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// 尺寸不得超过 `D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION`（16384）；需要 SRV 时 `BindFlags` 必须含 `SHADER_RESOURCE`。
    /// `pInitialData` 非空时，行距必须 ≥ `width × 每像素字节数`，否则创建返回 `E_INVALIDARG`。
    /// 违反后果：超尺寸/缺 BindFlags 会在**后续创建资源视图时**失败（错误点距离真正原因很远，难排查）。
    unsafe fn create_texture_2d(
        &self,
        desc: &Texture2DDesc,
        data: &SubresourceData,
    ) -> Result<Texture, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_texture_2d)(self.as_ptr(), desc, data, &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("CreateTexture2D failed", hr));
        }
        Texture::from_raw(raw).ok_or_else(|| GfxError::message("CreateTexture2D returned null"))
    }

    /// 创建一张**没有初始数据**的纹理（渲染目标用）。
    ///
    /// 与 [`Device::create_texture_2d`] 的唯一区别：`pInitialData = null`。
    /// 自持 RT 每帧会被清屏覆盖，因此不需要初始内容。
    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// 同 `create_texture_2d`，但**不提供初始数据**（`pInitialData = null`）；因此内容在首次写入前是未定义的。
    /// 违反后果：若以为它已清零，首帧会出现**未初始化素材**（花屏）。
    unsafe fn create_texture_2d_empty(&self, desc: &Texture2DDesc) -> Result<Texture, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_texture_2d)(self.as_ptr(), desc, null(), &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("CreateTexture2D failed", hr));
        }
        Texture::from_raw(raw).ok_or_else(|| GfxError::message("CreateTexture2D returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// `texture` 必须由**同一个 device** 创建，且创建时 `BindFlags` 必须含 `SHADER_RESOURCE`。
    /// 违反后果：跨设备 → `E_INVALIDARG`；缺标志 → 创建失败，且错误信息指向 SRV 而不是真正的原因（贴图步骤）。
    unsafe fn create_shader_resource_view(
        &self,
        texture: &Texture,
    ) -> Result<ShaderResourceView, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr =
            (table.create_shader_resource_view)(self.as_ptr(), texture.as_ptr(), null(), &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("CreateShaderResourceView failed", hr));
        }
        ShaderResourceView::from_raw(raw)
            .ok_or_else(|| GfxError::message("CreateShaderResourceView returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；出参指针指向的结构在调用期间保持有效。
    /// 成功时返回的 COM 接口**所有权转交调用方**（本类 `Drop` 负责 Release 一次）。
    /// 本函数不接受描述结构，内部固定为双线性 + Clamp；若需其他采样方式必须改本函数而非传参。
    /// 违反后果：无（内部枚举已固定）；但同一 device 上多个 sampler 共存时，PS 引用的槽位必须与绑定一致。
    unsafe fn create_sampler_state(&self) -> Result<SamplerState, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let desc = SamplerDesc {
            filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            address_u: D3D11_TEXTURE_ADDRESS_CLAMP,
            address_v: D3D11_TEXTURE_ADDRESS_CLAMP,
            address_w: D3D11_TEXTURE_ADDRESS_CLAMP,
            mip_lod_bias: 0.0,
            max_anisotropy: 1,
            comparison_func: D3D11_COMPARISON_NEVER,
            border_color: [0.0; 4],
            min_lod: 0.0,
            max_lod: f32::MAX,
        };
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_sampler_state)(self.as_ptr(), &desc, &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("CreateSamplerState failed", hr));
        }
        SamplerState::from_raw(raw)
            .ok_or_else(|| GfxError::message("CreateSamplerState returned null"))
    }

    /// 创建 GPU 计时查询。
    ///
    /// # Safety
    ///
    /// `self` 必须是**本线程且未释放**的 ID3D11Device；`query` 必须是 SDK 定义的
    /// `D3D11_QUERY_*` 枚举值。成功时返回值接管 COM 所有权。
    unsafe fn create_query(&self, query: u32) -> Result<Query, GfxError> {
        let table = vtbl::<DeviceVtbl>(self.as_ptr());
        let desc = QueryDesc {
            query,
            misc_flags: 0,
        };
        let mut raw: *mut c_void = null_mut();
        let hr = (table.create_query)(self.as_ptr(), &desc, &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("CreateQuery failed", hr));
        }
        Query::from_raw(raw).ok_or_else(|| GfxError::message("CreateQuery returned null"))
    }
}

impl Context {
    /// 开始一个异步查询（`ID3D11DeviceContext::Begin`）。
    ///
    /// # Safety
    ///
    /// `query` 必须由**创建本 context 的 device** 创建；D3D11 要求 Begin/End 成对。
    unsafe fn begin(&self, query: &Query) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.begin)(self.as_ptr(), query.as_ptr());
    }

    /// 结束一个异步查询（`ID3D11DeviceContext::End`）。
    ///
    /// # Safety
    ///
    /// 必须与同一对象的 `Begin` 配对，且查询类型允许 End。
    unsafe fn end(&self, query: &Query) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.end)(self.as_ptr(), query.as_ptr());
    }

    /// 读取一次查询结果（`GetData` flags = 0；会 flush 命令缓冲）。
    ///
    /// # Safety
    ///
    /// `data` 必须指向至少 `size` 字节的可写内存，且 `size` 必须与查询类型匹配。
    /// 返回 0 才表示结果完整可用；`S_FALSE` 表示尚未就绪，负值表示失败。
    unsafe fn get_data(&self, query: &Query, data: *mut c_void, size: u32) -> Hresult {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.get_data)(self.as_ptr(), query.as_ptr(), data, size, 0)
    }

    /// 轮询到查询结果就绪、失败或到达共享 deadline。
    ///
    /// D3D11 的 `GetData(flags=0)` **不是阻塞等待**：结果未就绪时返回
    /// `S_FALSE`，调用方必须自己重试。这里只在显式开启统计时使用，所以
    /// 轮询开销不会进入默认渲染路径。deadline 由 `GpuTimer::read` 为三次查询
    /// **统一创建**，保证设备挂起时的总等待上限仍是一次 `GPU_QUERY_TIMEOUT`。
    ///
    /// # Safety
    ///
    /// 同 [`Context::get_data`]。
    unsafe fn get_data_blocking(
        &self,
        query: &Query,
        data: *mut c_void,
        size: u32,
        deadline: std::time::Instant,
    ) -> Hresult {
        poll_query_until(deadline, || unsafe { self.get_data(query, data, size) })
    }

    /// # Safety
    ///
    /// `target` 的视图必须由**创建本 context 的 device** 产生；传 `None` 是合法的（解绑）。
    /// 违反后果：跨设备 RTV 在 `Present` 时表现为花屏或整帧被丢弃（不报错）。
    unsafe fn set_render_target(&self, target: Option<&RenderTarget>) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        match target {
            Some(target) => {
                let views = [target.as_ptr()];
                (table.omset_render_targets)(self.as_ptr(), 1, views.as_ptr(), null_mut());
            }
            None => (table.omset_render_targets)(self.as_ptr(), 0, null(), null_mut()),
        }
    }

    /// # Safety
    ///
    /// `target` 的 RTV 必须由同一 device 创建且当前已绑定为渲染目标。
    /// 违反后果：清一个未绑定的目标会**清掉别的目标**或什么都不做（取决于驱动），画面残留上一帧。
    unsafe fn clear(&self, target: &RenderTarget, color: [f32; 4]) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.clear_render_target_view)(self.as_ptr(), target.as_ptr(), color.as_ptr());
    }

    /// # Safety
    ///
    /// `width`/`height` 必须 > 0 且 ≤ `D3D11_VIEWPORT_BOUNDS_MAX`；它们决定 NDC 到像素的映射。
    /// 违反后果：为 0 时**整个 draw 被静默丢弃**（没有错误码，画面只是空着）；
    /// 超出上限时视口被驱动 clamp，几何会画到错误的像素区域。
    unsafe fn set_viewport(&self, width: f32, height: f32) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        let viewport = Viewport {
            top_left_x: 0.0,
            top_left_y: 0.0,
            width,
            height,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        (table.rsset_viewports)(self.as_ptr(), 1, &viewport);
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程独占**的 immediate context（D3D11 context 非线程安全，不得跨线程调用）；
    /// 传入的资源必须由同一设备创建且尚未释放；`Map` 得到的指针只在配对的 `Unmap` 之前有效。
    unsafe fn update_constant_buffer(&self, buffer: &Buffer, data: *const c_void) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.update_subresource)(self.as_ptr(), buffer.as_ptr(), 0, null(), data, 0, 0);
    }

    /// 整张纹理更新（mip 0）。
    /// # Safety
    ///
    /// 目标纹理不能是 `D3D11_USAGE_DYNAMIC`；`data` 的行距必须 ≥ `width × 每像素字节数`。
    /// 违反后果：两者都返回 `void`（**没有 HRESULT 可查**）；行距不足时会读到 `data` 之外的越界内存。
    unsafe fn update_subresource(&self, texture: &Texture, data: &SubresourceData) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.update_subresource)(
            self.as_ptr(),
            texture.as_ptr(),
            0,
            null(),
            data.data,
            data.row_pitch,
            data.slice_pitch,
        );
    }

    /// 更新**指定 mip 级**（`DstSubresource = level`）。
    ///
    /// 与 [`Context::update_subresource`] 的唯一区别是把 `DstSubresource` 从硬编码的 `0`
    /// 换成调用方给的层级 —— 上传图片 mip 链需要它。
    ///
    /// # Safety
    ///
    /// `level` 必须小于纹理的 `mip_levels`；`data` 的行距/深度必须与**该级**的尺寸匹配。
    /// 违反后果：`UpdateSubresource` 会越界读 `data`（D3D11 对该错误不报错，直接崩或读脏）。
    unsafe fn update_subresource_level(
        &self,
        texture: &Texture,
        level: u32,
        data: &SubresourceData,
    ) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.update_subresource)(
            self.as_ptr(),
            texture.as_ptr(),
            level,
            null(),
            data.data,
            data.row_pitch,
            data.slice_pitch,
        );
    }

    /// 局部区域更新：用 D3D11_BOX 限定写入范围。
    #[allow(clippy::too_many_arguments)]
    /// # Safety
    ///
    /// `self` 必须是**本线程独占**的 immediate context（D3D11 context 非线程安全，不得跨线程调用）；
    /// 传入的资源必须由同一设备创建且尚未释放；`Map` 得到的指针只在配对的 `Unmap` 之前有效。
    unsafe fn update_subresource_region(
        &self,
        texture: &Texture,
        data: &SubresourceData,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        let bbox = Box3d {
            left: x,
            top: y,
            front: 0,
            right: x + width,
            bottom: y + height,
            back: 1,
        };
        (table.update_subresource)(
            self.as_ptr(),
            texture.as_ptr(),
            0,
            &bbox as *const Box3d as *const c_void,
            data.data,
            data.row_pitch,
            data.slice_pitch,
        );
    }

    /// # Safety
    ///
    /// `buffer` 必须是 `D3D11_USAGE_DYNAMIC` 且带 `CPU_ACCESS_WRITE`；
    /// **`D3D11_MAP_WRITE_DISCARD` 之后旧内容视为未定义**，读到的将是垃圾。
    /// 违反后果：对非 DYNAMIC buffer 调用会失败并返回原始 HRESULT（本函数已处理）；
    /// 若把成功结果里的指针当成「只写了前半段、后半段仍是旧数据」来用，会读到任意内容。
    unsafe fn map_discard(&self, buffer: &Buffer) -> Result<MappedSubresource, Hresult> {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        let mut mapped: MappedSubresource = std::mem::zeroed();
        let hr = (table.map)(
            self.as_ptr(),
            buffer.as_ptr(),
            0,
            D3D11_MAP_WRITE_DISCARD,
            0,
            &mut mapped,
        );
        checked_map_result(hr, mapped)
    }

    /// # Safety
    ///
    /// 必须与同一次 `map_discard` 严格配对，且**只能调用一次**。
    /// 违反后果：重复 Unmap 是未定义行为 —— 驱动内部状态错乱，可能立即崩溃或静默损坏后续帧。
    unsafe fn unmap(&self, buffer: &Buffer) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.unmap)(self.as_ptr(), buffer.as_ptr(), 0);
    }

    /// 解除对一个**纹理**资源的 Map（`Unmap` 接受任意 `ID3D11Resource`）。
    /// # Safety
    ///
    /// 必须与同一次 `map_read` 严格配对；`texture` 必须与 Map 时是同一个对象。
    /// 违反后果：对未 Map 的纹理 Unmap → 驱动未定义行为；对另一个纹理 Unmap 会解错绑定。
    unsafe fn unmap_texture(&self, texture: &Texture) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.unmap)(self.as_ptr(), texture.as_ptr(), 0);
    }

    /// # Safety
    ///
    /// `pipeline` 内的各个 state/shader/InputLayout 必须与该 pipeline 的 VS 签名**互相匹配**。
    /// 违反后果：不匹配的组合在绑定时不报错，绘制时表现为顶点错位或三角形消失。
    unsafe fn set_pipeline(&self, pipeline: &Pipeline) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());

        (table.iaset_input_layout)(self.as_ptr(), pipeline.input_layout.as_ptr());

        (table.vsset_shader)(self.as_ptr(), pipeline.vertex_shader.as_ptr(), null(), 0);
        (table.psset_shader)(self.as_ptr(), pipeline.pixel_shader.as_ptr(), null(), 0);

        let constants = [pipeline.constant_buffer.as_ptr()];
        (table.vsset_constant_buffers)(self.as_ptr(), 0, 1, constants.as_ptr());
        // PS 也要绑：`padding.x`（gamma）是在像素着色器里读的
        (table.psset_constant_buffers)(self.as_ptr(), 0, 1, constants.as_ptr());

        let buffers = [pipeline.instance_buffer.as_ptr()];
        let strides = [INSTANCE_SIZE as u32];
        let offsets = [0u32];
        (table.iaset_vertex_buffers)(
            self.as_ptr(),
            0,
            1,
            buffers.as_ptr(),
            strides.as_ptr(),
            offsets.as_ptr(),
        );

        (table.iaset_primitive_topology)(self.as_ptr(), D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

        (table.omset_blend_state)(self.as_ptr(), pipeline.blend.as_ptr(), null(), u32::MAX);
        (table.rsset_state)(self.as_ptr(), pipeline.rasterizer.as_ptr());
    }

    /// 切换输出合并阶段的混合状态。
    ///
    /// # Safety
    ///
    /// `state` 必须由创建当前设备的 `ID3D11Device` 创建，且在此次绘制期间保持存活。
    unsafe fn set_blend_state(&self, state: &BlendState) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.omset_blend_state)(self.as_ptr(), state.as_ptr(), null(), u32::MAX);
    }

    /// # Safety
    ///
    /// `count` 个实例必须已被实例化 buffer 覆盖；InputLayout 与 VS 必须已绑定。
    /// 违反后果：实例数超出 buffer 容量 → GPU 侧**越界读取**（通常不崩溃，但画面错乱且难定位）。
    /// 画 `count` 个实例，从实例编号 `start_instance` 开始。
    ///
    /// **第 4 个参数是 `StartVertexLocation`，不是实例偏移**：本管线的顶点缓冲
    /// 只有一个**按实例步进**的槽位，顶点由 `SV_VertexID`（0..5）生成。
    /// 把批次起点传进 `StartVertexLocation` 时，它不会跳过实例 —— 每个批次都会
    /// 从实例 0 开始画，图片批次的着色器就套在了背景实例上，整帧被涂成错误颜色
    /// （Grid+Image 整帧空白的根因）。
    /// 违反后果：批次边界失效，画面错乱且无任何错误码。
    unsafe fn draw_instances(&self, count: u32, start_instance: u32) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.draw_instanced)(self.as_ptr(), 6, count, 0, start_instance);
    }

    /// 把图片 SRV 绑到 t1（图集在 t0，互不影响）。
    /// # Safety
    ///
    /// `self` 必须是**本线程独占**的 immediate context（D3D11 context 非线程安全，不得跨线程调用）；
    /// 传入的资源必须由同一设备创建且尚未释放；`Map` 得到的指针只在配对的 `Unmap` 之前有效。
    unsafe fn set_ps_image_texture(&self, srv: &ShaderResourceView) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        let views = [srv.as_ptr()];
        (table.psset_shader_resources)(self.as_ptr(), 1, 1, views.as_ptr());
    }

    /// 解绑 t1，避免把即将绑成 RTV 的图层纹理同时保留为 SRV。
    unsafe fn clear_ps_image_texture(&self) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        let views = [null_mut()];
        (table.psset_shader_resources)(self.as_ptr(), 1, 1, views.as_ptr());
    }

    /// 绑定通用图层合成所需的 t1/t2/t3：图层、backdrop 与可选遮罩。
    ///
    /// # Safety
    ///
    /// 三个 SRV 必须由本 context 所属 device 创建；缺失的遮罩传 `None` 时写入
    /// 空描述符。违反后果：跨设备 SRV 或槽位错位会产生未定义采样。
    unsafe fn set_ps_layer_textures(
        &self,
        layer: &ShaderResourceView,
        backdrop: &ShaderResourceView,
        mask: Option<&ShaderResourceView>,
    ) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        let views: [*mut c_void; 3] = [
            layer.as_ptr(),
            backdrop.as_ptr(),
            mask.map_or(null_mut(), |view| view.as_ptr()),
        ];
        (table.psset_shader_resources)(self.as_ptr(), 1, 3, views.as_ptr());
    }

    /// 解绑 t1/t2/t3，避免纹理同时作为 SRV 与 RTV 形成反馈环路。
    ///
    /// # Safety
    ///
    /// 仅操作当前 immediate context 的描述符表；不存在资源生命周期风险。
    unsafe fn clear_ps_layer_textures(&self) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        let views: [*mut c_void; 3] = [null_mut(), null_mut(), null_mut()];
        (table.psset_shader_resources)(self.as_ptr(), 1, 3, views.as_ptr());
    }

    /// # Safety
    ///
    /// `srv` 与 `sampler` 必须同属本 device，且 SRV 对应的纹理创建时带 `SHADER_RESOURCE`。
    /// 违反后果：绑定不匹配时 PS 采样到未定义内容 —— 贴图变黑/错位，且不会产生任何错误码。
    unsafe fn set_ps_texture(&self, srv: &ShaderResourceView, sampler: &SamplerState) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        let views = [srv.as_ptr()];
        (table.psset_shader_resources)(self.as_ptr(), 0, 1, views.as_ptr());
        let samplers = [sampler.as_ptr()];
        (table.psset_samplers)(self.as_ptr(), 0, 1, samplers.as_ptr());
    }

    /// 设置裁剪矩形（`RSSetScissorRects`，需要光栅化状态里 `scissor_enable = 1`）。
    ///
    /// 输入：`rect`（像素，右/下为**开区间**）。
    /// 副作用：之后所有 draw 只影响该矩形内的像素。
    // 诊断 API：com_type! 生成的接口别名只在内部与测试里具名使用；删除会削弱类型检查
    // 归类：诊断 API —— `set_scissor` 只在 `Y901_SCISSOR_TEST` 打开时调用
    #[allow(dead_code)]
    /// # Safety
    ///
    /// 矩形必须非负且不超出当前 RTV 尺寸；调用前 `scissor_enable` 必须为 1，否则此设置不生效。
    /// 违反后果：超出 RTV 的部分被驱动 clamp —— 不报错，但裁剪结果与预期不同（隐蔽的裁切错误）。
    unsafe fn set_scissor(&self, rect: RectI32) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.rsset_scissor_rects)(self.as_ptr(), 1, &rect);
    }

    /// 整资源拷贝（`CopyResource`）：要求同格式、同尺寸、同 mip 数。
    /// # Safety
    ///
    /// `src`/`dst` 必须是同一 device 创建、**同尺寸同格式**；参数是裸指针，类型信息已丢失。
    /// 违反后果：`CopyResource` 返回 `void`，尺寸/格式不匹配时**错误被吞掉**，画面出现错位或花屏。
    unsafe fn copy_resource(&self, dst: *mut c_void, src: *mut c_void) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.copy_resource)(self.as_ptr(), dst, src);
    }

    /// 以只读方式 Map 一个 staging 纹理。
    ///
    /// 返回：映射指针与行跨度（`row_pitch`）；失败返回 `None`。
    /// # Safety
    ///
    /// `texture` 必须是 `D3D11_USAGE_STAGING` 且带 `CPU_ACCESS_READ`，否则 `Map` 失败。
    /// 违反后果：返回 `None`（本函数已处理）；若忽略 `None` 并解引用空指针 → 段错误。
    unsafe fn map_read(&self, texture: &Texture) -> Option<MappedSubresource> {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        let mut mapped: MappedSubresource = std::mem::zeroed();
        let hr = (table.map)(
            self.as_ptr(),
            texture.as_ptr(),
            0,
            D3D11_MAP_READ,
            0,
            &mut mapped,
        );
        if hr < 0 {
            None
        } else {
            Some(mapped)
        }
    }

    /// 只换像素着色器（保留 VS / InputLayout / 混合 / 光栅化状态）。
    ///
    /// 用途：blit 阶段复用同一套顶点管线，只把 `ps_main` 换成 `ps_blit`。
    /// # Safety
    ///
    /// `ps` 必须由本 device 创建，且其资源绑定布局与当前绑定的 SRV/sampler 槽位一致。
    /// 违反后果：槽位不一致时 shader 读到别的资源 —— 采样结果错乱，但调用本身成功。
    unsafe fn set_ps_shader(&self, ps: &PixelShader) {
        let table = vtbl::<ContextVtbl>(self.as_ptr());
        (table.psset_shader)(self.as_ptr(), ps.as_ptr(), null(), 0);
    }
}

impl SwapChain {
    /// # Safety
    ///
    /// `self` 必须是**本线程独占**的 immediate context（D3D11 context 非线程安全，不得跨线程调用）；
    /// 传入的资源必须由同一设备创建且尚未释放；`Map` 得到的指针只在配对的 `Unmap` 之前有效。
    unsafe fn back_buffer(&self, index: u32) -> Result<Texture, GfxError> {
        let table = vtbl::<SwapChainVtbl>(self.as_ptr());
        let mut raw: *mut c_void = null_mut();
        let hr = (table.get_buffer)(self.as_ptr(), index, &IID_ID3D11TEXTURE2D, &mut raw);
        if hr < 0 {
            return Err(GfxError::hresult("GetBuffer failed", hr));
        }
        Texture::from_raw(raw).ok_or_else(|| GfxError::message("GetBuffer returned null"))
    }

    /// # Safety
    ///
    /// `self` 必须是**本线程独占**的 immediate context（D3D11 context 非线程安全，不得跨线程调用）；
    /// 传入的资源必须由同一设备创建且尚未释放；`Map` 得到的指针只在配对的 `Unmap` 之前有效。
    unsafe fn resize_buffers(&self, width: u32, height: u32) -> Result<(), GfxError> {
        let table = vtbl::<SwapChainVtbl>(self.as_ptr());
        let hr = (table.resize_buffers)(self.as_ptr(), 0, width, height, 0, 0);
        checked_resize_result(hr).map_err(|hr| GfxError::hresult("ResizeBuffers failed", hr))
    }

    /// # Safety
    ///
    /// 必须在**拥有该交换链窗口的线程**上调用；`sync_interval` 为 0 时不等待帧同步。
    unsafe fn present(&self, sync_interval: u32) -> Hresult {
        let table = vtbl::<SwapChainVtbl>(self.as_ptr());
        (table.present)(self.as_ptr(), sync_interval, 0)
    }
}

const SHADER_SOURCE: &str = r#"
cbuffer Globals : register(b0)
{
    float2 screen_size;
    float2 padding;
};

Texture2D atlas_texture : register(t0);
// 图片纹理（第 2 个描述符槽）。与图集分开绑定，
// 因为两者的用法不同：图集的 RGB 是子像素覆盖度，图片的 RGB 是真实颜色。
Texture2D image_texture : register(t1);
// 通用图层合成：当前父目标的快照与可选遮罩。
Texture2D backdrop_texture : register(t2);
Texture2D mask_texture : register(t3);
SamplerState atlas_sampler : register(s0);

struct VSInput
{
    float2 pos      : TEXCOORD0;
    float2 size     : TEXCOORD1;
    float4 uv       : TEXCOORD2;
    float4 color    : TEXCOORD3;
    float4 color_end: TEXCOORD4;
    float4 gradient : TEXCOORD5;
    float4 params   : TEXCOORD6;
};

struct VSOutput
{
    float4 position : SV_Position;
    float2 uv       : TEXCOORD0;
    float4 color    : TEXCOORD1;
    float  solid    : TEXCOORD2;
    float2 local    : TEXCOORD3;
    float4 color_end: TEXCOORD4;
    float4 gradient : TEXCOORD5;
    float2 size     : TEXCOORD6;
    float4 params   : TEXCOORD7;
    float2 shape_local : TEXCOORD8;
    float2 shape_size  : TEXCOORD9;
};

VSOutput vs_main(uint vertex_id : SV_VertexID, VSInput input)
{
    // 两个三角形：(0,0)(1,0)(0,1) 与 (1,0)(1,1)(0,1)。
    // 必须查表，不能再用 (vid>>1)&1 —— 那样 6 个顶点只有 4 个不同角，
    // 第二个三角形退化，字形被削掉一半。
    static const float2 kCorners[6] = {
        float2(0.0, 0.0),
        float2(1.0, 0.0),
        float2(0.0, 1.0),
        float2(1.0, 0.0),
        float2(1.0, 1.0),
        float2(0.0, 1.0),
    };
    float2 corner = kCorners[vertex_id % 6];
    float2 pixel = input.pos + corner * input.size;
    float2 ndc = float2(
        pixel.x / screen_size.x * 2.0 - 1.0,
        1.0 - pixel.y / screen_size.y * 2.0
    );

    VSOutput output;
    output.position = float4(ndc, 0.0, 1.0);
    output.uv = input.uv.xy + corner * (input.uv.zw - input.uv.xy);
    output.color = input.color;
    output.color_end = input.color_end;
    output.gradient = input.gradient;
    output.params = input.params;
    output.size = input.size;
    output.local = corner;
    // 圆角图元把原始形状相对裁剪四边形的偏移与完整尺寸放在 uv。
    // 绘制范围仍由 pos/size 决定，但 SDF 必须使用未裁剪的原形状坐标，
    // 否则裁剪边会被误当成新的圆角边。
    bool shadow = input.gradient.z > 1.5 && input.gradient.z < 2.5;
    bool inner_shadow = input.gradient.z > 4.5 && input.gradient.z < 5.5;
    bool rounded = input.params.x > 0.0 || input.params.z > 0.0 || shadow || inner_shadow;
    output.shape_local = rounded
        ? corner * input.size + input.uv.xy
        : corner * input.size;
    output.shape_size = rounded ? input.uv.zw : input.size;
    // uv.zw == uv.xy 表示"纯色矩形"（背景、光标），不需要采样图集；
    // 圆角图元即使携带形状元数据也仍然是纯色/渐变。
    output.solid = (rounded || (input.uv.x == input.uv.z && input.uv.y == input.uv.w))
        ? 1.0
        : 0.0;
    return output;
}

float4 ps_main(VSOutput input) : SV_Target
{
    // 混合状态是 SrcBlend=ONE（预乘 Alpha），所以输出必须已经乘过 alpha。
    //
    // 图元类型：
    //   1. 线性渐变（0.5 < mode < 1.5）：不采样图集，按局部坐标投影插值
    //   2. 纯色（uv.xy == uv.zw）：直接输出顶点色
    //   3. 字形：采样图集覆盖率
    //   4. 径向渐变（2.5 < mode < 3.5）与锥形渐变（3.5 < mode < 4.5）
    // 外阴影（mode=2）与内阴影（mode=5）走 SDF 覆盖率分支，不采样图集也不插值颜色。
    // 圆角：SDF（有向距离场）覆盖率。d<0 在内，d>0 在外。
    // 覆盖率 = saturate(0.5 - d / softness)，softness=1 时就是 1px 过渡带（完美 AA）。
    // 与 y901-render/src/sdf.rs 的 rounded_rect_distance / stroke_coverage 逐字对应。
    // 改这里必须同步改那里（反之亦然），否则 D3D 与 Soft 的描边会出现肉眼可见的宽度偏差。
    float sdf_cov = 1.0;
    // params = (radius, softness, stroke_width, 0)
    //   radius > 0 或 stroke_width > 0 时走 SDF；
    //   stroke_width > 0 时只保留"轮廓带" |d| <= width/2（圆角描边）。
    if (input.params.x > 0.0 || input.params.z > 0.0 ||
        (input.gradient.z > 1.5 && input.gradient.z < 2.5) ||
        (input.gradient.z > 4.5 && input.gradient.z < 5.5))
    {
        float2 half_size = input.shape_size * 0.5;
        float2 p = input.shape_local - half_size;
        float r = clamp(input.params.x, 0.0, min(half_size.x, half_size.y));
        float soft = max(input.params.y, 0.001);
        if (input.params.z > 0.0)
        {
            float2 q = abs(p) - half_size + r;
            float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
            // 描边：距离"轮廓中线" |d| 与半宽比较
            float w = input.params.z;
            sdf_cov = saturate(0.5 - (abs(d) - w * 0.5) / soft);
        }
        else if (input.gradient.z > 4.5 && input.gradient.z < 5.5)
        {
            // 内阴影：原始形状内部覆盖率 × 平移形状外部的线性衰减。
            // inside 使用 1px 抗锯边，把阴影裁剪在原形状内部。
            float2 q = abs(p) - half_size + r;
            float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
            float inside_cov = saturate(0.5 - d);
            float spread = input.gradient.w;
            float2 hole_half = half_size - float2(spread, spread);
            if (hole_half.x > 0.0 && hole_half.y > 0.0)
            {
                float hole_r = clamp(r - spread, 0.0, min(hole_half.x, hole_half.y));
                float2 ps = input.shape_local - input.gradient.xy - half_size;
                float2 qs = abs(ps) - hole_half + hole_r;
                float sd = min(max(qs.x, qs.y), 0.0) + length(max(qs, 0.0)) - hole_r;
                sdf_cov = inside_cov * saturate(0.5 + sd / soft);
            }
            else
            {
                // 正 spread 把未阴影孔洞收紧为空：原形状内部全部进入投影。
                sdf_cov = inside_cov;
            }
        }
        else if (input.gradient.z > 1.5 && input.gradient.z < 2.5)
        {
            float spread = input.gradient.w;
            float2 shadow_half = half_size + float2(spread, spread);
            if (shadow_half.x <= 0.0 || shadow_half.y <= 0.0)
            {
                discard;
            }
            float shadow_r = clamp(r + spread, 0.0, min(shadow_half.x, shadow_half.y));
            float2 qs = abs(p) - shadow_half + shadow_r;
            float sd = min(max(qs.x, qs.y), 0.0) + length(max(qs, 0.0)) - shadow_r;
            sdf_cov = saturate(0.5 - sd / soft);
        }
        else
        {
            float2 q = abs(p) - half_size + r;
            float d = min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
            sdf_cov = saturate(0.5 - d / soft);
        }
        if (sdf_cov <= 0.0)
        {
            discard;
        }
    }

    if (input.gradient.z > 0.5 && input.gradient.z < 1.5)
    {
        float2 px = input.local * input.size;
        float t = saturate(dot(px, input.gradient.xy) + input.gradient.w);
        float4 c = lerp(input.color, input.color_end, t);
        // 预乘：blend state 是 SrcBlend=ONE，RGB 必须已乘 alpha。
        // 不透明度在**最终输出**上乘一次（params.w）：lerp 之后才乘，所以 color/color_end 都不用提前处理。
        return float4(c.rgb * c.a, c.a) * sdf_cov * input.params.w;
    }
    if (input.gradient.z > 2.5 && input.gradient.z < 3.5)
    {
        float2 px = input.local * input.size;
        float radius = max(input.gradient.w, 0.000001);
        float t = saturate(length(px - input.gradient.xy) / radius);
        float4 c = lerp(input.color, input.color_end, t);
        return float4(c.rgb * c.a, c.a) * sdf_cov * input.params.w;
    }
    if (input.gradient.z > 3.5 && input.gradient.z < 4.5)
    {
        float2 px = input.local * input.size;
        float2 d = px - input.gradient.xy;
        float t = 0.0;
        if (dot(d, d) > 1e-12)
        {
            t = frac((atan2(d.y, d.x) - input.gradient.w) / 6.283185307179586);
        }
        float4 c = lerp(input.color, input.color_end, t);
        return float4(c.rgb * c.a, c.a) * sdf_cov * input.params.w;
    }
    if (input.solid > 0.5)
    {
        // 预乘：同上。旧版只乘了覆盖率、没乘 alpha，半透明纯色会偏亮。
        return float4(input.color.rgb * input.color.a, input.color.a) * sdf_cov * input.params.w;
    }
    // 子像素（ClearType）：R/G/B 三个通道是各自的覆盖率，分别调制颜色通道。
    float3 cov = saturate(atlas_texture.Sample(atlas_sampler, input.uv).rgb);
    // DWrite 的 ClearType 覆盖率在 gamma 空间，直接乘颜色会偏暗（发灰）。
    // 用 padding.x 传 gamma 指数（默认 1/2.2），把它拉回感知线性。
    float g = padding.x > 0.001 ? padding.x : 1.0;
    cov = pow(cov, g);
    // 预乘 Alpha：RGB 和 **alpha 都**要乘覆盖率。
    // 漏乘 alpha 会让覆盖率=0 的像素变成"不透明黑块"（字形命中框内的
    // 空白区会被涂黑）——这是真实遇到过的 bug。
    float a = input.color.a * dot(cov, float3(1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0));
    // 预乘：逐通道覆盖率 cov 保留（ClearType 子像素靠它），
    // 但 RGB 必须再乘 `input.color.a`，否则半透明文字会偏亮。
    return float4(input.color.rgb * input.color.a * cov, a) * sdf_cov * input.params.w;
}

// 图片纹理采样 + 着色（tint）。
//
// 注意预乘 alpha：混合状态是 SrcBlend=ONE，输出必须已乘过 alpha。
// 漏乘会让图片在透明处发白。
float4 ps_image(VSOutput input) : SV_Target
{
    float4 tex = image_texture.SampleLevel(atlas_sampler, input.uv, input.gradient.x);
    float a = input.color.a * tex.a;
    return float4(input.color.rgb * tex.rgb * a, a) * input.params.w;
}

// 预乘离屏图层合成：源纹理已带预乘 RGB，组透明度只乘一次。
float4 ps_layer(VSOutput input) : SV_Target
{
    return image_texture.Sample(atlas_sampler, input.uv) * input.params.w;
}

// 全屏 blit：把自持 RT 原样搬到交换链后备缓冲（1:1，线性采样精确）。
// 与 ps_main 分开，是因为后者把采样值当"覆盖率"乘到顶点色上。
float4 ps_blit(VSOutput input) : SV_Target
{
    return atlas_texture.Sample(atlas_sampler, input.uv);
}

float blend_luminosity(float3 color)
{
    return 0.3 * color.r + 0.59 * color.g + 0.11 * color.b;
}

float blend_saturation(float3 color)
{
    return max(color.r, max(color.g, color.b)) -
        min(color.r, min(color.g, color.b));
}

float3 blend_clip_color(float3 color)
{
    float l = blend_luminosity(color);
    float n = min(color.r, min(color.g, color.b));
    float x = max(color.r, max(color.g, color.b));
    if (n < 0.0)
    {
        float denom = l - n;
        if (abs(denom) > 1e-7)
        {
            color = float3(l, l, l) + (color - float3(l, l, l)) * l / denom;
        }
    }
    if (x > 1.0)
    {
        float denom = x - l;
        if (abs(denom) > 1e-7)
        {
            color = float3(l, l, l) + (color - float3(l, l, l)) * (1.0 - l) / denom;
        }
    }
    return clamp(color, 0.0, 1.0);
}

float3 blend_set_luminosity(float3 color, float lum)
{
    return blend_clip_color(color + float3(lum - blend_luminosity(color),
                                          lum - blend_luminosity(color),
                                          lum - blend_luminosity(color)));
}

float3 blend_set_saturation(float3 color, float sat)
{
    float mn = min(color.r, min(color.g, color.b));
    float mx = max(color.r, max(color.g, color.b));
    if (mx <= mn)
    {
        return float3(0.0, 0.0, 0.0);
    }
    float md = max(min(color.r, color.g), min(max(color.r, color.g), color.b));
    float mid = (md - mn) * sat / (mx - mn);
    float3 out_color = float3(0.0, 0.0, 0.0);
    out_color.r = color.r == mx ? sat : (color.r == mn ? 0.0 : mid);
    out_color.g = color.g == mx ? sat : (color.g == mn ? 0.0 : mid);
    out_color.b = color.b == mx ? sat : (color.b == mn ? 0.0 : mid);
    return out_color;
}

float blend_channel(int mode, float cb, float cs)
{
    float value = cs;
    if (mode == 2)
    {
        value = cb * cs;
    }
    else if (mode == 3)
    {
        value = cb + cs - cb * cs;
    }
    else if (mode == 4)
    {
        value = cb <= 0.5
            ? 2.0 * cb * cs
            : 1.0 - 2.0 * (1.0 - cb) * (1.0 - cs);
    }
    else if (mode == 5)
    {
        value = min(cb, cs);
    }
    else if (mode == 6)
    {
        value = max(cb, cs);
    }
    else if (mode == 7)
    {
        if (cb <= 0.0)
        {
            value = 0.0;
        }
        else if (cs >= 1.0)
        {
            value = 1.0;
        }
        else
        {
            value = min(cb / (1.0 - cs), 1.0);
        }
    }
    else if (mode == 8)
    {
        if (cb >= 1.0)
        {
            value = 1.0;
        }
        else if (cs <= 0.0)
        {
            value = 0.0;
        }
        else
        {
            value = 1.0 - min((1.0 - cb) / cs, 1.0);
        }
    }
    else if (mode == 9)
    {
        value = cs <= 0.5
            ? 2.0 * cb * cs
            : 1.0 - 2.0 * (1.0 - cb) * (1.0 - cs);
    }
    else if (mode == 10)
    {
        if (cs <= 0.5)
        {
            value = cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
        }
        else
        {
            float d = cb <= 0.25
                ? ((16.0 * cb - 12.0) * cb + 4.0) * cb
                : sqrt(cb);
            value = cb + (2.0 * cs - 1.0) * (d - cb);
        }
    }
    else if (mode == 11)
    {
        value = abs(cb - cs);
    }
    else if (mode == 12)
    {
        value = cb + cs - 2.0 * cb * cs;
    }
    return clamp(value, 0.0, 1.0);
}

float3 blend_unpremultiplied(int mode, float3 cb, float3 cs)
{
    if (mode == 1)
    {
        return clamp(cb + cs, 0.0, 1.0);
    }
    if (mode == 13)
    {
        return blend_set_luminosity(
            blend_set_saturation(cs, blend_saturation(cb)),
            blend_luminosity(cb)
        );
    }
    if (mode == 14)
    {
        return blend_set_luminosity(
            blend_set_saturation(cb, blend_saturation(cs)),
            blend_luminosity(cb)
        );
    }
    if (mode == 15)
    {
        return blend_set_luminosity(cs, blend_luminosity(cb));
    }
    if (mode == 16)
    {
        return blend_set_luminosity(cb, blend_luminosity(cs));
    }
    return float3(
        blend_channel(mode, cb.r, cs.r),
        blend_channel(mode, cb.g, cs.g),
        blend_channel(mode, cb.b, cs.b)
    );
}

float4 composite_premultiplied(int mode, float4 dst, float4 src)
{
    dst = clamp(dst, 0.0, 1.0);
    src = clamp(src, 0.0, 1.0);
    float sa = src.a;
    if (sa <= 0.0)
    {
        return dst;
    }
    float da = dst.a;
    if (mode == 0)
    {
        float inv_sa = 1.0 - sa;
        return clamp(src + dst * inv_sa, 0.0, 1.0);
    }
    if (mode == 1)
    {
        return clamp(dst + src, 0.0, 1.0);
    }
    float3 cs = src.rgb / sa;
    float3 cb = da > 0.0 ? dst.rgb / da : float3(0.0, 0.0, 0.0);
    float3 blended = blend_unpremultiplied(mode, cb, cs);
    float3 out_rgb = sa * (1.0 - da) * cs
        + sa * da * blended
        + (1.0 - sa) * da * cb;
    return float4(
        clamp(out_rgb, 0.0, 1.0),
        clamp(sa + da * (1.0 - sa), 0.0, 1.0)
    );
}

// mode = 3 通用图层合成：遮罩、仿射变换与完整 W3C 混合。
// color = inverse linear matrix (a,b,c,d)，
// gradient = (tx, ty, blend_code, mask_mode)，
// color_end = mask rect，params = (unused, invert, unused, opacity)。
float4 ps_layer_composite(VSOutput input) : SV_Target
{
    float2 pixel = input.uv * screen_size;
    float4 inv = input.color;
    float2 local = float2(
        inv.x * pixel.x + inv.z * pixel.y + input.gradient.x,
        inv.y * pixel.x + inv.w * pixel.y + input.gradient.y
    );
    float2 layer_uv = local / screen_size;
    float4 source = float4(0.0, 0.0, 0.0, 0.0);
    if (layer_uv.x >= 0.0 && layer_uv.x <= 1.0 &&
        layer_uv.y >= 0.0 && layer_uv.y <= 1.0)
    {
        source = image_texture.Sample(atlas_sampler, layer_uv);
    }
    source *= saturate(input.params.w);

    float mask_code = floor(input.gradient.w + 0.5);
    if (mask_code >= 0.0)
    {
        float2 mask_uv = float2(1e9, 1e9);
        if (input.color_end.z > 1e-6 && input.color_end.w > 1e-6)
        {
            mask_uv = (pixel - input.color_end.xy) / input.color_end.zw;
        }
        float4 mask_sample = float4(0.0, 0.0, 0.0, 0.0);
        if (mask_uv.x >= 0.0 && mask_uv.x <= 1.0 &&
            mask_uv.y >= 0.0 && mask_uv.y <= 1.0)
        {
            mask_sample = saturate(mask_texture.Sample(atlas_sampler, mask_uv));
        }
        float mask_value = mask_sample.a;
        if (mask_code >= 0.5)
        {
            mask_value = dot(
                mask_sample.rgb,
                float3(0.2126, 0.7152, 0.0722)
            ) * mask_sample.a;
        }
        mask_value = saturate(mask_value);
        if (input.params.y > 0.5)
        {
            mask_value = 1.0 - mask_value;
        }
        source *= mask_value;
    }

    float4 backdrop = backdrop_texture.Sample(atlas_sampler, input.uv);
    int blend_code = (int)floor(input.gradient.z + 0.5);
    return composite_premultiplied(blend_code, backdrop, source);
}

// mode = 4 可分离 65-tap 高斯模糊单轴 pass。
// gradient = (dir_x, dir_y, sigma, step)，uv 为顶层向下的目标范围。
float4 ps_blur(VSOutput input) : SV_Target
{
    float2 pixel = input.uv * screen_size;
    float2 direction = input.gradient.xy;
    float sigma = max(input.gradient.z, 1e-6);
    float step_px = input.gradient.w;
    float4 accum = float4(0.0, 0.0, 0.0, 0.0);
    float weight_sum = 0.0;
    for (int tap = 0; tap < 65; ++tap)
    {
        float offset = (float(tap) - 32.0) * step_px;
        float2 sample_pixel = pixel + direction * offset;
        float2 sample_uv = sample_pixel / screen_size;
        float4 sample_color = float4(0.0, 0.0, 0.0, 0.0);
        if (sample_uv.x >= 0.0 && sample_uv.x <= 1.0 &&
            sample_uv.y >= 0.0 && sample_uv.y <= 1.0)
        {
            sample_color = image_texture.SampleLevel(atlas_sampler, sample_uv, 0);
        }
        float weight = exp(-0.5 * offset * offset / (sigma * sigma));
        accum += sample_color * weight;
        weight_sum += weight;
    }
    return accum / max(weight_sum, 1e-12);
}
"#;

/// # Safety
///
/// 内部编排：`entry` 必须是 `source` 里真实存在的入口点，`target` 必须是合法的 profile 串，
/// 且 HLSL 源码由本模块内置（合法 UTF-8）；这些前置条件外部无法伪造。
/// 违反后果：编译失败会返回 `Err`（已处理）；但入口点拼错时错误来自 D3DCompile 的消息而不是
/// 我们的类型 —— 排查时容易误以为是着色器逻辑问题。
unsafe fn compile_shader(entry: &str, target: &str) -> Result<Blob, String> {
    let entry = CString::new(entry).map_err(|_| "invalid entry point".to_string())?;
    let target = CString::new(target).map_err(|_| "invalid target".to_string())?;

    let mut code: *mut c_void = null_mut();
    let mut errors: *mut c_void = null_mut();

    let hr = D3DCompile(
        SHADER_SOURCE.as_ptr() as *const c_void,
        SHADER_SOURCE.len(),
        null(),
        null(),
        null_mut(),
        entry.as_ptr() as *const u8,
        target.as_ptr() as *const u8,
        0,
        0,
        &mut code,
        &mut errors,
    );

    if hr < 0 {
        let message = Blob::from_raw(errors)
            .map(|blob| String::from_utf8_lossy(blob.bytes()).into_owned())
            .unwrap_or_else(|| format!("D3DCompile failed: 0x{:08X}", hr as u32));
        return Err(message);
    }
    if !errors.is_null() {
        drop(Blob::from_raw(errors));
    }
    Blob::from_raw(code).ok_or_else(|| "D3DCompile returned empty bytecode".to_string())
}

struct Pipeline {
    vertex_shader: VertexShader,
    pixel_shader: PixelShader,
    /// 全屏 blit 用的像素着色器（把自持 RT 搬到后备缓冲）。
    blit_ps: PixelShader,
    /// 图片纹理着色器（`ps_image`）
    image_ps: PixelShader,
    /// 图层合成着色器（`ps_layer`）
    layer_ps: PixelShader,
    /// 通用图层合成着色器（遮罩/仿射/W3C 混合）
    layer_composite_ps: PixelShader,
    /// 可分离高斯模糊单轴 pass
    blur_ps: PixelShader,
    input_layout: InputLayout,
    blend: BlendState,
    /// 预乘 alpha 逐通道相加（`ONE / ONE`）的图层合成状态。
    blend_add: BlendState,
    /// 直接覆盖目标（禁用混合；通用合成已含 backdrop）。
    blend_replace: BlendState,
    rasterizer: RasterizerState,
    constant_buffer: Buffer,
    instance_buffer: Buffer,
    /// `instance_buffer` 实际能放多少个实例。
    ///
    /// **为什么要放在 `Pipeline` 里、而不是 `Gfx` 里**：容量必须与缓冲同生共死。
    /// 旧实现把容量存在 `Gfx` 上，`rebuild()` 重建了 `Pipeline`（缓冲回到
    /// `INSTANCE_CAPACITY`）却忘了把容量改回去 —— 于是下一帧
    /// `ensure_instance_capacity()` 认为"还够大"直接返回，`count` 取到旧的大值，
    /// `Map` 后的 `copy_nonoverlapping` 就**写过了映射区尾部**。
    /// 在 WARP 上这稳定表现为 `STATUS_HEAP_CORRUPTION`（进程级崩溃）；
    /// 在真实 GPU 上则是驱动内存被悄悄踩坏。现在两个值只能在同一个地方一起改。
    instance_capacity: usize,
    /// blit 专用的小缓冲（1 个实例）。
    ///
    /// **不能复用 `instance_buffer`**：那会 `Map(DISCARD)` 掉 UI 实例，
    /// 而 GPU 可能还没执行完上一次 draw —— 实测表现为"画面只剩背景色"。
    blit_buffer: Buffer,
}

/// 自持渲染目标：UI 先画到它上面，再整张 blit 到交换链后备缓冲。
///
/// 为什么需要：交换链是 `FLIP_DISCARD`，后备缓冲内容在 Present 后失效。
/// 有了自持 RT，才有可能做"只更新脏区"（后续用 scissor + 局部 clear）。
struct CachedTarget {
    /// 保留纹理本体，确保 RTV/SRV 背后的资源不被释放。
    _texture: Texture,
    rtv: RenderTarget,
    srv: ShaderResourceView,
}

struct Atlas {
    texture: Texture,
    srv: ShaderResourceView,
    sampler: SamplerState,
}

// Win32 的 InputElementDesc.semantic_name 需要 nul 结尾的字节串。
// 这里保留手写 b"…\0" 而不是 c"…"：
//   1. 项目 MSRV 未强制到引入 c-string 字面量的版本（1.77）；
//   2. 语义名将来要按顶点属性表运行时拼接时，b"" 形式更容易与 fmt 组合。
#[allow(clippy::manual_c_str_literals)]
/// # Safety
///
/// 内部编排：所有组件（VS/PS/InputLayout/BlendState/RasterizerState）都由**同一个 `device`** 创建，
/// 且 InputLayout 的字段序与 VS 输入签名逐项匹配 —— 这两条由下面的构建代码保证，不在类型里。
/// 违反后果：签名不匹配时 D3D11 **不校验**，Draw 时静默丢帧（画面空着但没有错误码）。
unsafe fn create_pipeline(device: &Device) -> Result<Pipeline, GfxError> {
    let vs_blob = compile_shader("vs_main", "vs_5_0").map_err(GfxError::message)?;
    let ps_blob = compile_shader("ps_main", "ps_5_0").map_err(GfxError::message)?;
    let blit_blob = compile_shader("ps_blit", "ps_5_0").map_err(GfxError::message)?;
    let image_blob = compile_shader("ps_image", "ps_5_0").map_err(GfxError::message)?;
    let layer_blob = compile_shader("ps_layer", "ps_5_0").map_err(GfxError::message)?;
    let layer_composite_blob =
        compile_shader("ps_layer_composite", "ps_5_0").map_err(GfxError::message)?;
    let blur_blob = compile_shader("ps_blur", "ps_5_0").map_err(GfxError::message)?;

    let vertex_shader = device.create_vertex_shader(vs_blob.bytes())?;
    let pixel_shader = device.create_pixel_shader(ps_blob.bytes())?;
    let blit_ps = device.create_pixel_shader(blit_blob.bytes())?;
    let image_ps = device.create_pixel_shader(image_blob.bytes())?;
    let layer_ps = device.create_pixel_shader(layer_blob.bytes())?;
    let layer_composite_ps = device.create_pixel_shader(layer_composite_blob.bytes())?;
    let blur_ps = device.create_pixel_shader(blur_blob.bytes())?;

    let elements = [
        InputElementDesc {
            semantic_name: b"TEXCOORD\0".as_ptr(),
            semantic_index: 0,
            format: DXGI_FORMAT_R32G32_FLOAT,
            input_slot: 0,
            aligned_byte_offset: 0,
            input_slot_class: D3D11_INPUT_PER_INSTANCE_DATA,
            instance_data_step_rate: 1,
        },
        InputElementDesc {
            semantic_name: b"TEXCOORD\0".as_ptr(),
            semantic_index: 1,
            format: DXGI_FORMAT_R32G32_FLOAT,
            input_slot: 0,
            aligned_byte_offset: 8,
            input_slot_class: D3D11_INPUT_PER_INSTANCE_DATA,
            instance_data_step_rate: 1,
        },
        InputElementDesc {
            semantic_name: b"TEXCOORD\0".as_ptr(),
            semantic_index: 2,
            format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            input_slot: 0,
            aligned_byte_offset: 16,
            input_slot_class: D3D11_INPUT_PER_INSTANCE_DATA,
            instance_data_step_rate: 1,
        },
        InputElementDesc {
            semantic_name: b"TEXCOORD\0".as_ptr(),
            semantic_index: 3,
            format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            input_slot: 0,
            aligned_byte_offset: 32,
            input_slot_class: D3D11_INPUT_PER_INSTANCE_DATA,
            instance_data_step_rate: 1,
        },
        // 渐变终点色
        InputElementDesc {
            semantic_name: b"TEXCOORD\0".as_ptr(),
            semantic_index: 4,
            format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            input_slot: 0,
            aligned_byte_offset: 48,
            input_slot_class: D3D11_INPUT_PER_INSTANCE_DATA,
            instance_data_step_rate: 1,
        },
        // (dir.x, dir.y, mode, offset)
        InputElementDesc {
            semantic_name: b"TEXCOORD\0".as_ptr(),
            semantic_index: 5,
            format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            input_slot: 0,
            aligned_byte_offset: 64,
            input_slot_class: D3D11_INPUT_PER_INSTANCE_DATA,
            instance_data_step_rate: 1,
        },
        // (radius, softness, 0, 0)
        InputElementDesc {
            semantic_name: b"TEXCOORD\0".as_ptr(),
            semantic_index: 6,
            format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            input_slot: 0,
            aligned_byte_offset: 80,
            input_slot_class: D3D11_INPUT_PER_INSTANCE_DATA,
            instance_data_step_rate: 1,
        },
    ];
    let input_layout = device.create_input_layout(&elements, vs_blob.bytes())?;

    let constant_buffer = device.create_buffer(&BufferDesc {
        byte_width: 16,
        usage: 0,
        bind_flags: D3D11_BIND_CONSTANT_BUFFER,
        cpu_access_flags: 0,
        misc_flags: 0,
        structure_byte_stride: 0,
    })?;

    let instance_buffer = device.create_buffer(&BufferDesc {
        byte_width: (INSTANCE_CAPACITY * INSTANCE_SIZE) as u32,
        usage: D3D11_USAGE_DYNAMIC,
        bind_flags: D3D11_BIND_VERTEX_BUFFER,
        cpu_access_flags: D3D11_CPU_ACCESS_WRITE,
        misc_flags: 0,
        structure_byte_stride: 0,
    })?;

    let blit_buffer = device.create_buffer(&BufferDesc {
        byte_width: INSTANCE_SIZE as u32,
        usage: D3D11_USAGE_DYNAMIC,
        bind_flags: D3D11_BIND_VERTEX_BUFFER,
        cpu_access_flags: D3D11_CPU_ACCESS_WRITE,
        misc_flags: 0,
        structure_byte_stride: 0,
    })?;

    let mut blend_desc = BlendDesc::default();
    let target = &mut blend_desc.render_target[0];
    target.blend_enable = 1;
    target.src_blend = D3D11_BLEND_ONE;
    target.dest_blend = D3D11_BLEND_INV_SRC_ALPHA;
    target.blend_op = D3D11_BLEND_OP_ADD;
    target.src_blend_alpha = D3D11_BLEND_ONE;
    target.dest_blend_alpha = D3D11_BLEND_INV_SRC_ALPHA;
    target.blend_op_alpha = D3D11_BLEND_OP_ADD;
    target.render_target_write_mask = D3D11_COLOR_WRITE_ENABLE_ALL;
    let blend = device.create_blend_state(&blend_desc)?;

    let mut blend_add_desc = BlendDesc::default();
    let add_target = &mut blend_add_desc.render_target[0];
    add_target.blend_enable = 1;
    add_target.src_blend = D3D11_BLEND_ONE;
    add_target.dest_blend = D3D11_BLEND_ONE;
    add_target.blend_op = D3D11_BLEND_OP_ADD;
    add_target.src_blend_alpha = D3D11_BLEND_ONE;
    add_target.dest_blend_alpha = D3D11_BLEND_ONE;
    add_target.blend_op_alpha = D3D11_BLEND_OP_ADD;
    add_target.render_target_write_mask = D3D11_COLOR_WRITE_ENABLE_ALL;
    let blend_add = device.create_blend_state(&blend_add_desc)?;

    let mut blend_replace_desc = BlendDesc::default();
    blend_replace_desc.render_target[0].render_target_write_mask = D3D11_COLOR_WRITE_ENABLE_ALL;
    let blend_replace = device.create_blend_state(&blend_replace_desc)?;

    let rasterizer = device.create_rasterizer_state(&RasterizerDesc {
        fill_mode: 3,
        cull_mode: 1,
        front_counter_clockwise: 0,
        depth_bias: 0,
        depth_bias_clamp: 0.0,
        slope_scaled_depth_bias: 0.0,
        depth_clip_enable: 1,
        // 开启 scissor：局部重绘靠它把 draw 限制在脏区内
        scissor_enable: 1,
        multisample_enable: 0,
        antialiased_line_enable: 0,
    })?;

    Ok(Pipeline {
        instance_capacity: INSTANCE_CAPACITY,
        vertex_shader,
        pixel_shader,
        blit_ps,
        image_ps,
        layer_ps,
        layer_composite_ps,
        blur_ps,
        input_layout,
        blend,
        blend_add,
        blend_replace,
        rasterizer,
        constant_buffer,
        instance_buffer,
        blit_buffer,
    })
}

// ============================ Gfx ============================

/// 一次 UI draw pass 的实际提交量（仅测试统计；正式构建为零尺寸）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DrawPassStats {
    /// `DrawInstanced` 调用次数（每个非空批次一次；无批次时一次）。
    #[cfg(test)]
    calls: u32,
    /// 这些调用处理的实例总数（不是唯一实例数）。
    #[cfg(test)]
    instances: u64,
    /// 其中绑定图片纹理的 `DrawInstanced` 次数。
    #[cfg(test)]
    image_calls: u32,
    /// 图片批次提交的实例数。
    #[cfg(test)]
    image_instances: u64,
}

impl DrawPassStats {
    /// 记录一次非空 `DrawInstanced`。
    #[cfg(test)]
    fn record(&mut self, n: u32) {
        self.calls = self.calls.saturating_add(1);
        self.instances = self.instances.saturating_add(u64::from(n));
    }

    /// 记录一次非空图片批次。
    #[cfg(test)]
    fn record_image(&mut self, n: u32) {
        self.record(n);
        self.image_calls = self.image_calls.saturating_add(1);
        self.image_instances = self.image_instances.saturating_add(u64::from(n));
    }

    /// 正式构建：统计不参与热路径，编译为零。
    #[cfg(not(test))]
    #[inline(always)]
    fn record(&mut self, _n: u32) {}

    /// 正式构建：图片批次统计同样编译为零。
    #[cfg(not(test))]
    #[inline(always)]
    fn record_image(&mut self, _n: u32) {}

    /// 合并另一段提交统计（安全 fallback 会逐脏区多次提交）。
    #[cfg(test)]
    fn merge(&mut self, other: Self) {
        self.calls = self.calls.saturating_add(other.calls);
        self.instances = self.instances.saturating_add(other.instances);
        self.image_calls = self.image_calls.saturating_add(other.image_calls);
        self.image_instances = self.image_instances.saturating_add(other.image_instances);
    }

    /// 正式构建：零尺寸统计合并是 no-op。
    #[cfg(not(test))]
    #[inline(always)]
    fn merge(&mut self, _other: Self) {}
}

/// 局部帧的提交策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirtySubmitMode {
    /// 整窗：清全屏后提交一次。
    Full,
    /// 实例已按脏区预裁剪：清各脏区后提交一次。
    PreClippedStream,
    /// 实例未承诺预裁剪：每块脏区清屏 + 全流 scissor 提交，保持旧语义。
    PerRectScissor,
}

fn dirty_submit_mode(dirty: Option<&[RectI32]>, preclipped: bool) -> DirtySubmitMode {
    match (dirty, preclipped) {
        (None, _) => DirtySubmitMode::Full,
        (Some(_), true) => DirtySubmitMode::PreClippedStream,
        (Some(_), false) => DirtySubmitMode::PerRectScissor,
    }
}

/// 测试可观测的提交摘要。
///
/// 只在 `cfg(test)` 下存在，避免正式路径为了统计额外写字段。
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SubmitProbe {
    pub(crate) dirty_rects: u32,
    pub(crate) local_clear_draws: u32,
    pub(crate) ui_draw_calls: u32,
    pub(crate) ui_instances_submitted: u64,
    pub(crate) image_draw_calls: u32,
    pub(crate) image_instances_submitted: u64,
    pub(crate) instance_buffer_updates: u32,
    pub(crate) instance_upload_bytes: u64,
}

/// 绑定自持 RT、视口与 UI 管线。
///
/// # Safety
///
/// 同 [`draw_scene`]：GPU 资源和当前线程必须满足渲染前置条件。
unsafe fn bind_scene_target(
    context: &Context,
    pipeline: &Pipeline,
    cached: &CachedTarget,
    w: f32,
    h: f32,
) {
    context.set_render_target(Some(&cached.rtv));
    context.set_viewport(w, h);
    context.set_pipeline(pipeline);
}

/// 只清理一块自持 RT 区域，不提交 UI 实例。
///
/// 整窗时用 `ClearRenderTargetView`；局部时画一个同色背景 quad。
/// 多脏区共享实例流的提交路径会先对每块脏区调用本函数，最后只做一次
/// UI draw pass，避免每个脏区重复处理完整实例流。
///
/// # Safety
///
/// 同 [`draw_scene`]：GPU 资源和当前线程必须满足渲染前置条件。
#[allow(clippy::too_many_arguments)] // 纯内部函数，参数就是清屏所需的最小集合
unsafe fn clear_scene_region(
    context: &Context,
    pipeline: &Pipeline,
    cached: &CachedTarget,
    rect: RectI32,
    is_full: bool,
    w: f32,
    h: f32,
) -> Result<(), Hresult> {
    bind_scene_target(context, pipeline, cached, w, h);
    // scissor 必须在 draw 之前设置；`scissor_enable = 1` 时未设置 = 0 面积 = 什么都不画
    context.set_scissor(rect);

    if is_full {
        context.clear(&cached.rtv, [0.02, 0.02, 0.03, 1.0]);
        return Ok(());
    }

    // 局部清屏：画一个和清屏色相同的实心 quad，正好覆盖 scissor 区域。
    // （ClearRenderTargetView 只能整张清，无法只清一块。）
    let bg = Instance::solid(
        [rect.left as f32, rect.top as f32],
        [
            (rect.right - rect.left) as f32,
            (rect.bottom - rect.top) as f32,
        ],
        // uv 全等 ⇒ shader 里的 solid 分支：直接输出顶点色
        [0.0, 0.0, 0.0, 0.0],
        [0.02, 0.02, 0.03, 1.0],
    );
    let mapped = context.map_discard(&pipeline.blit_buffer)?;
    std::ptr::copy_nonoverlapping(
        &bg as *const Instance as *const u8,
        mapped.data as *mut u8,
        INSTANCE_SIZE,
    );
    context.unmap(&pipeline.blit_buffer);
    let buffers = [pipeline.blit_buffer.as_ptr()];
    let strides = [INSTANCE_SIZE as u32];
    let offsets = [0u32];
    let table = vtbl::<ContextVtbl>(context.as_ptr());
    (table.iaset_vertex_buffers)(
        context.as_ptr(),
        0,
        1,
        buffers.as_ptr(),
        strides.as_ptr(),
        offsets.as_ptr(),
    );
    context.draw_instances(1, 0);
    // 切回 UI 实例缓冲
    let buffers = [pipeline.instance_buffer.as_ptr()];
    (table.iaset_vertex_buffers)(
        context.as_ptr(),
        0,
        1,
        buffers.as_ptr(),
        strides.as_ptr(),
        offsets.as_ptr(),
    );
    Ok(())
}

/// 把一帧 UI 实例流画进自持 RT 的 `rect` 区域。
///
/// 本函数**不负责清屏**：调用方必须先对需要重绘的区域调用
/// [`clear_scene_region`]。生产路径在多个脏区时只调用本函数一次，
/// 所有实例都已由 CPU 侧按所属脏区裁剪。
///
/// 输入：上下文/管线/图集/目标、实例数、批次、脏矩形。
/// 副作用：设置 scissor 后按批次顺序提交 `DrawInstanced`。
/// 失败：不直接失败；批次为空或实例数为 0 时不会提交非法 draw。
#[allow(clippy::too_many_arguments)] // 纯内部函数，参数就是绘制所需的最小集合
/// # Safety
///
/// 这是内部编排，不是 COM 调用：只能在 **`Gfx` 已完成初始化、且当前线程持有 HWND** 时调用。
/// 违反后果：在设备丢失或初始化未完成时进入，会在内部取空指针或提交半成品管线 —— 崩溃点
/// 落在很深的绘制循环里，而不是调用者。
unsafe fn draw_scene(
    context: &Context,
    pipeline: &Pipeline,
    atlas: &Atlas,
    cached: &CachedTarget,
    layer_targets: &[CachedTarget],
    backdrop: Option<&CachedTarget>,
    blur_target: Option<&CachedTarget>,
    count: usize,
    batches: &[Batch],
    ops: &[GpuRenderOp],
    images: &std::collections::HashMap<u64, ImageTexture>,
    rect: RectI32,
    w: f32,
    h: f32,
) -> Result<DrawPassStats, Hresult> {
    if !ops.is_empty() {
        return draw_layered_scene(
            context,
            pipeline,
            atlas,
            cached,
            layer_targets,
            backdrop,
            blur_target,
            count,
            ops,
            images,
            rect,
            w,
            h,
        );
    }
    bind_scene_target(context, pipeline, cached, w, h);
    context.set_ps_texture(&atlas.srv, &atlas.sampler);
    // scissor 必须在 draw 之前设置；`scissor_enable = 1` 时未设置 = 0 面积 = 什么都不画
    context.set_scissor(rect);
    if count == 0 {
        return Ok(DrawPassStats::default());
    }

    // 批次循环：没有批次信息时行为与改动前**完全一致**（单次 draw）。
    // 诊断开关（`Y901_DEBUG_BATCHES=1`）：打印每帧的批次切分与 draw 实参。
    // 有意留在生产代码里 —— Grid+Image 空白这个 bug 就是靠它定位的，见 FRAMEWORK §16。
    let debug_batches = debug_batches_on();
    if batches.is_empty() {
        if debug_batches {
            eprintln!("[batches] empty: single draw_instances(count={count})");
        }
        context.draw_instances(count as u32, 0);
        let mut stats = DrawPassStats::default();
        stats.record(count as u32);
        Ok(stats)
    } else {
        if debug_batches {
            eprintln!(
                "[batches] count={count}, {} batches: {:?}",
                batches.len(),
                batches
                    .iter()
                    .map(|b| (b.start, b.count, b.image))
                    .collect::<Vec<_>>()
            );
        }
        let mut stats = DrawPassStats::default();
        for b in batches {
            let n = b.count.min((count as u32).saturating_sub(b.start));
            if n == 0 {
                continue;
            }
            if debug_batches {
                eprintln!(
                    "[batches]   draw start={} n={} image={:?} resolved={}",
                    b.start,
                    n,
                    b.image,
                    b.image
                        .and_then(|id| images.get(&id))
                        .is_some_and(|img| img.srv.is_some())
                );
            }
            match b.image {
                Some(id) => {
                    let Some(srv) = images.get(&id).and_then(|img| img.srv.as_ref()) else {
                        // 纹理已释放或上传失败：跳过该批次，不能退回图集
                        // shader 把图片实例当覆盖率来画。
                        continue;
                    };
                    context.set_ps_shader(&pipeline.image_ps);
                    context.set_ps_image_texture(srv);
                    context.draw_instances(n, b.start);
                    stats.record_image(n);
                    // 恢复图集着色器：后续批次可能还是图集
                    context.set_ps_shader(&pipeline.pixel_shader);
                }
                None => {
                    context.draw_instances(n, b.start);
                    stats.record(n);
                }
            }
        }
        Ok(stats)
    }
}

/// 清整窗并按完整实例流画一遍（生产整窗路径与像素自检共用）。
///
/// # Safety
///
/// 同 [`draw_scene`]。
#[allow(clippy::too_many_arguments)]
unsafe fn draw_full_scene(
    context: &Context,
    pipeline: &Pipeline,
    atlas: &Atlas,
    cached: &CachedTarget,
    layer_targets: &[CachedTarget],
    backdrop: Option<&CachedTarget>,
    blur_target: Option<&CachedTarget>,
    count: usize,
    batches: &[Batch],
    ops: &[GpuRenderOp],
    images: &std::collections::HashMap<u64, ImageTexture>,
    w: f32,
    h: f32,
) -> Result<DrawPassStats, Hresult> {
    let full = RectI32 {
        left: 0,
        top: 0,
        right: w as i32,
        bottom: h as i32,
    };
    clear_scene_region(context, pipeline, cached, full, true, w, h)?;
    draw_scene(
        context,
        pipeline,
        atlas,
        cached,
        layer_targets,
        backdrop,
        blur_target,
        count,
        batches,
        ops,
        images,
        full,
        w,
        h,
    )
}

#[derive(Clone, Copy)]
struct ActiveGpuLayer {
    layer: GpuLayer,
    scissor: RectI32,
}

fn intersect_scissor(a: RectI32, b: RectI32) -> RectI32 {
    let left = a.left.max(b.left);
    let top = a.top.max(b.top);
    let right = a.right.min(b.right);
    let bottom = a.bottom.min(b.bottom);
    if left >= right || top >= bottom {
        RectI32 {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        }
    } else {
        RectI32 {
            left,
            top,
            right,
            bottom,
        }
    }
}

fn layer_scissor(layer: &GpuLayer, parent: RectI32, width: f32, height: f32) -> RectI32 {
    rect_scissor(layer.bounds, parent, width, height)
}

fn rect_scissor(bounds: Rect, parent: RectI32, width: f32, height: f32) -> RectI32 {
    let left = bounds.x.max(0.0).min(width).floor() as i32;
    let top = bounds.y.max(0.0).min(height).floor() as i32;
    let right = (bounds.x + bounds.w).max(0.0).min(width).ceil() as i32;
    let bottom = (bounds.y + bounds.h).max(0.0).min(height).ceil() as i32;
    intersect_scissor(
        parent,
        RectI32 {
            left,
            top,
            right,
            bottom,
        },
    )
}

fn layer_blend_supported(mode: BlendMode) -> bool {
    matches!(mode, BlendMode::Normal | BlendMode::Add)
}

fn rect_bounds_valid(bounds: Rect, width: f32, height: f32) -> bool {
    let right = bounds.x + bounds.w;
    let bottom = bounds.y + bounds.h;
    bounds.x.is_finite()
        && bounds.y.is_finite()
        && bounds.w.is_finite()
        && bounds.h.is_finite()
        && bounds.w > 0.0
        && bounds.h > 0.0
        && right.is_finite()
        && bottom.is_finite()
        && bounds.x >= -0.001
        && bounds.y >= -0.001
        && right <= width + 0.001
        && bottom <= height + 0.001
}

fn layer_composite_supported(composite: &GpuLayerComposite, width: f32, height: f32) -> bool {
    y901_render::composite::blend_mode_code(composite.blend).is_some()
        && rect_bounds_valid(composite.output_bounds, width, height)
        && composite.blur.is_finite()
        && composite.blur >= 0.0
        && (composite.blur == 0.0
            || y901_render::gaussian::gaussian_kernel(composite.blur).is_some())
        && composite
            .transform
            .is_none_or(|transform| transform.is_finite() && transform.inverse().is_some())
        && composite.mask.is_none_or(|mask| mask.is_valid())
}

/// 在修改任何渲染目标之前验证通用合成引用的遮罩纹理确有 GPU SRV。
///
/// `GpuScene` 的公共录制路径会在执行前准备图片纹理，但后端仍可能收到
/// 纹理已释放或上传失败的指令流；把资源检查前置后，失败不会在模糊 pass
/// 已经改写图层目标之后才暴露。
fn validate_layer_composite_resources(
    ops: &[GpuRenderOp],
    images: &std::collections::HashMap<u64, ImageTexture>,
) -> Result<(), &'static str> {
    for op in ops {
        let GpuRenderOp::EndLayerWithComposite(_, composite) = *op else {
            continue;
        };
        let Some(mask) = composite.mask else {
            continue;
        };
        let ready = images
            .get(&mask.texture.0)
            .and_then(|image| image.srv.as_ref())
            .is_some();
        if !ready {
            return Err("图层遮罩纹理缺失");
        }
    }
    Ok(())
}

fn validate_layer_ops(
    instance_count: usize,
    ops: &[GpuRenderOp],
    width: f32,
    height: f32,
) -> Result<usize, &'static str> {
    y901_render::gpu::validate_gpu_layer_ops(instance_count, ops, width, height, |_| true)
}

fn layer_composite_instance(layer: &GpuLayer, width: f32, height: f32) -> Instance {
    let viewport_w = width.max(1.0);
    let viewport_h = height.max(1.0);
    let bounds = layer.bounds;
    let opacity = if layer.opacity.is_finite() {
        layer.opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let left = (bounds.x / viewport_w).clamp(0.0, 1.0);
    let top = (bounds.y / viewport_h).clamp(0.0, 1.0);
    let right = ((bounds.x + bounds.w) / viewport_w).clamp(0.0, 1.0);
    let bottom = ((bounds.y + bounds.h) / viewport_h).clamp(0.0, 1.0);
    let mut instance = Instance::solid(
        [bounds.x, bounds.y],
        [bounds.w, bounds.h],
        [left, top, right, bottom],
        [1.0, 1.0, 1.0, 1.0],
    );
    instance.params[3] = opacity;
    instance
}

fn layer_composite_instance_full(
    layer: &GpuLayer,
    composite: &GpuLayerComposite,
    width: f32,
    height: f32,
) -> Option<Instance> {
    let blend_code = y901_render::composite::blend_mode_code(composite.blend)?;
    let inverse = composite
        .transform
        .unwrap_or(Affine2D::IDENTITY)
        .inverse()?;
    let viewport_w = width.max(1.0);
    let viewport_h = height.max(1.0);
    let bounds = composite.output_bounds;
    let uv = [
        (bounds.x / viewport_w).clamp(0.0, 1.0),
        (bounds.y / viewport_h).clamp(0.0, 1.0),
        ((bounds.x + bounds.w) / viewport_w).clamp(0.0, 1.0),
        ((bounds.y + bounds.h) / viewport_h).clamp(0.0, 1.0),
    ];
    let opacity = if layer.opacity.is_finite() {
        layer.opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mask_mode = composite.mask.map_or(-1.0, |mask| {
        y901_render::composite::mask_mode_code(mask.mode) as f32
    });
    let invert = if composite.mask.is_some_and(|mask| mask.invert) {
        1.0
    } else {
        0.0
    };
    let mut instance = Instance::solid(
        [bounds.x, bounds.y],
        [bounds.w, bounds.h],
        uv,
        [inverse.a, inverse.b, inverse.c, inverse.d],
    );
    instance.color_end = composite.mask.map_or([0.0; 4], |mask| {
        [mask.rect.x, mask.rect.y, mask.rect.w, mask.rect.h]
    });
    instance.gradient = [inverse.tx, inverse.ty, blend_code as f32, mask_mode];
    instance.params = [0.0, invert, 0.0, opacity];
    Some(instance)
}

fn layer_blur_instance(
    direction: [f32; 2],
    sigma: f32,
    step: f32,
    width: f32,
    height: f32,
) -> Instance {
    let mut instance = Instance::solid(
        [0.0, 0.0],
        [width, height],
        [0.0, 0.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
    );
    instance.gradient = [direction[0], direction[1], sigma, step];
    instance.params = [0.0, 0.0, 0.0, 0.0];
    instance
}

/// 绑定固定 stride 的实例顶点缓冲。
///
/// # Safety
///
/// `buffer` 必须由创建本 context 的 device 创建、容量至少覆盖调用方随后
/// `DrawInstanced` 的实例范围，并按 [`INSTANCE_SIZE`] 紧密排列。
unsafe fn bind_scene_instance_buffer(context: &Context, buffer: &Buffer) {
    let buffers = [buffer.as_ptr()];
    let strides = [INSTANCE_SIZE as u32];
    let offsets = [0u32];
    let table = vtbl::<ContextVtbl>(context.as_ptr());
    (table.iaset_vertex_buffers)(
        context.as_ptr(),
        0,
        1,
        buffers.as_ptr(),
        strides.as_ptr(),
        offsets.as_ptr(),
    );
}

/// 上传单个实例到动态缓冲。
///
/// # Safety
///
/// 同 [`Context::map_discard`] 与 [`Context::unmap`]；`buffer` 必须由当前
/// device 创建且带有动态写标志。
unsafe fn upload_single_instance(
    context: &Context,
    buffer: &Buffer,
    instance: &Instance,
) -> Result<(), Hresult> {
    let mapped = context.map_discard(buffer)?;
    std::ptr::copy_nonoverlapping(
        instance as *const Instance as *const u8,
        mapped.data as *mut u8,
        INSTANCE_SIZE,
    );
    context.unmap(buffer);
    Ok(())
}

/// 按顺序图层指令绘制整段实例流，并在所有路径上恢复根目标与完整管线状态。
///
/// # Safety
///
/// 同 [`draw_scene`]：GPU 资源、线程与实例缓冲前置条件必须成立；
/// `layer_targets` 必须来自当前 device，且数量覆盖指令流的最大嵌套深度。
#[allow(clippy::too_many_arguments)]
unsafe fn draw_layered_scene(
    context: &Context,
    pipeline: &Pipeline,
    atlas: &Atlas,
    cached: &CachedTarget,
    layer_targets: &[CachedTarget],
    backdrop: Option<&CachedTarget>,
    blur_target: Option<&CachedTarget>,
    count: usize,
    ops: &[GpuRenderOp],
    images: &std::collections::HashMap<u64, ImageTexture>,
    rect: RectI32,
    w: f32,
    h: f32,
) -> Result<DrawPassStats, Hresult> {
    let required = validate_layer_ops(count, ops, w, h).map_err(|reason| {
        eprintln!("[y901] 图层指令无效：{reason}");
        HRESULT_E_FAIL
    })?;
    validate_layer_composite_resources(ops, images).map_err(|reason| {
        eprintln!("[y901] 图层资源无效：{reason}");
        HRESULT_E_FAIL
    })?;
    if layer_targets.len() < required {
        eprintln!(
            "[y901] 图层目标不足：需要 {required} 个，实际 {} 个",
            layer_targets.len()
        );
        return Err(HRESULT_E_FAIL);
    }

    let result = (|| -> Result<DrawPassStats, Hresult> {
        context.set_render_target(Some(&cached.rtv));
        context.set_viewport(w, h);
        context.set_pipeline(pipeline);
        context.set_ps_texture(&atlas.srv, &atlas.sampler);
        context.set_ps_shader(&pipeline.pixel_shader);
        context.set_scissor(rect);

        enum LayerEnd {
            Fast(BlendMode),
            Composite(GpuLayerComposite),
        }

        let mut active: Vec<ActiveGpuLayer> = Vec::with_capacity(MAX_LAYER_DEPTH);
        let mut stats = DrawPassStats::default();
        let full_scissor = RectI32 {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        let composite_layers: Vec<GpuLayer> = ops
            .iter()
            .filter_map(|op| match *op {
                GpuRenderOp::EndLayerWithComposite(layer, _) => Some(layer),
                _ => None,
            })
            .collect();
        for op in ops {
            let (layer, end) = match *op {
                GpuRenderOp::BeginLayer(layer) => {
                    let depth = usize::from(layer.depth);
                    let target = layer_targets.get(depth).ok_or(HRESULT_E_FAIL)?;
                    let uses_composite = composite_layers.contains(&layer);
                    let parent_scissor = if uses_composite {
                        full_scissor
                    } else {
                        active.last().map_or(rect, |entry| entry.scissor)
                    };
                    let scissor = layer_scissor(&layer, parent_scissor, w, h);
                    // 先把 t1 从任何可能即将成为 RTV 的图层纹理上解绑，避免反馈环路。
                    context.clear_ps_image_texture();
                    context.set_render_target(Some(&target.rtv));
                    context.set_viewport(w, h);
                    context.clear(&target.rtv, [0.0, 0.0, 0.0, 0.0]);
                    context.set_scissor(scissor);
                    context.set_ps_shader(&pipeline.pixel_shader);
                    active.push(ActiveGpuLayer { layer, scissor });
                    continue;
                }
                GpuRenderOp::Draw(batch) => {
                    if batch.count == 0 {
                        continue;
                    }
                    let scissor = active.last().map_or(rect, |entry| entry.scissor);
                    context.set_scissor(scissor);
                    match batch.image {
                        Some(id) => {
                            let Some(srv) = images.get(&id).and_then(|image| image.srv.as_ref())
                            else {
                                continue;
                            };
                            context.set_ps_shader(&pipeline.image_ps);
                            context.set_ps_image_texture(srv);
                            context.draw_instances(batch.count, batch.start);
                            stats.record_image(batch.count);
                            context.set_ps_shader(&pipeline.pixel_shader);
                        }
                        None => {
                            context.set_ps_shader(&pipeline.pixel_shader);
                            context.draw_instances(batch.count, batch.start);
                            stats.record(batch.count);
                        }
                    }
                    continue;
                }
                GpuRenderOp::EndLayer(layer) => (layer, LayerEnd::Fast(BlendMode::Normal)),
                GpuRenderOp::EndLayerWithBlend(layer, blend) => {
                    if !layer_blend_supported(blend) {
                        return Err(HRESULT_E_FAIL);
                    }
                    (layer, LayerEnd::Fast(blend))
                }
                GpuRenderOp::EndLayerWithComposite(layer, composite) => {
                    if !layer_composite_supported(&composite, w, h) {
                        return Err(HRESULT_E_FAIL);
                    }
                    (layer, LayerEnd::Composite(composite))
                }
            };

            let Some(opened) = active.pop() else {
                return Err(HRESULT_E_FAIL);
            };
            if opened.layer != layer {
                return Err(HRESULT_E_FAIL);
            }
            let depth = usize::from(layer.depth);
            let target = layer_targets.get(depth).ok_or(HRESULT_E_FAIL)?;
            let (parent_rtv, parent_texture) = match active.last() {
                Some(parent) => {
                    let parent_depth = usize::from(parent.layer.depth);
                    let parent_target = layer_targets.get(parent_depth).ok_or(HRESULT_E_FAIL)?;
                    (&parent_target.rtv, &parent_target._texture)
                }
                None => (&cached.rtv, &cached._texture),
            };
            let parent_scissor = active.last().map_or(rect, |entry| entry.scissor);

            match end {
                LayerEnd::Fast(blend) => {
                    let composite = layer_composite_instance(&layer, w, h);
                    let blend_state = match blend {
                        BlendMode::Normal => &pipeline.blend,
                        BlendMode::Add => &pipeline.blend_add,
                        _ => return Err(HRESULT_E_FAIL),
                    };

                    context.set_render_target(Some(parent_rtv));
                    context.set_viewport(w, h);
                    upload_single_instance(context, &pipeline.blit_buffer, &composite)?;
                    bind_scene_instance_buffer(context, &pipeline.blit_buffer);
                    context.set_scissor(opened.scissor);
                    context.set_ps_image_texture(&target.srv);
                    context.set_ps_shader(&pipeline.layer_ps);
                    context.set_blend_state(blend_state);
                    context.draw_instances(1, 0);
                    context.set_blend_state(&pipeline.blend);
                    stats.record(1);
                    context.set_ps_shader(&pipeline.pixel_shader);
                    bind_scene_instance_buffer(context, &pipeline.instance_buffer);
                    context.set_scissor(parent_scissor);
                }
                LayerEnd::Composite(composite) => {
                    let backdrop_target = backdrop.ok_or(HRESULT_E_FAIL)?;
                    let mask_srv = match composite.mask {
                        Some(mask) => Some(
                            images
                                .get(&mask.texture.0)
                                .and_then(|image| image.srv.as_ref())
                                .ok_or(HRESULT_E_FAIL)?,
                        ),
                        None => None,
                    };
                    if composite.blur > 0.0 {
                        let blur = blur_target.ok_or(HRESULT_E_FAIL)?;
                        let kernel = y901_render::gaussian::gaussian_kernel(composite.blur)
                            .ok_or(HRESULT_E_FAIL)?;

                        context.clear_ps_layer_textures();
                        context.set_render_target(Some(&blur.rtv));
                        context.set_viewport(w, h);
                        context.clear(&blur.rtv, [0.0, 0.0, 0.0, 0.0]);
                        context.set_scissor(full_scissor);
                        let horizontal =
                            layer_blur_instance([1.0, 0.0], composite.blur, kernel.step, w, h);
                        upload_single_instance(context, &pipeline.blit_buffer, &horizontal)?;
                        bind_scene_instance_buffer(context, &pipeline.blit_buffer);
                        context.set_ps_image_texture(&target.srv);
                        context.set_ps_shader(&pipeline.blur_ps);
                        context.set_blend_state(&pipeline.blend_replace);
                        context.draw_instances(1, 0);

                        // 垂直 pass 前先解除 t1 对目标纹理的绑定，防止 SRV/RTV 反馈。
                        context.clear_ps_layer_textures();
                        context.set_render_target(Some(&target.rtv));
                        context.set_viewport(w, h);
                        context.clear(&target.rtv, [0.0, 0.0, 0.0, 0.0]);
                        context.set_scissor(full_scissor);
                        let vertical =
                            layer_blur_instance([0.0, 1.0], composite.blur, kernel.step, w, h);
                        upload_single_instance(context, &pipeline.blit_buffer, &vertical)?;
                        bind_scene_instance_buffer(context, &pipeline.blit_buffer);
                        context.set_ps_image_texture(&blur.srv);
                        context.set_ps_shader(&pipeline.blur_ps);
                        context.set_blend_state(&pipeline.blend_replace);
                        context.draw_instances(1, 0);
                    }

                    let instance = layer_composite_instance_full(&layer, &composite, w, h)
                        .ok_or(HRESULT_E_FAIL)?;

                    // CopyResource 前解绑父目标 RTV，并把 backdrop 作为快照。
                    context.set_render_target(None);
                    context.clear_ps_layer_textures();
                    context
                        .copy_resource(backdrop_target._texture.as_ptr(), parent_texture.as_ptr());
                    context.set_render_target(Some(parent_rtv));
                    context.set_viewport(w, h);
                    upload_single_instance(context, &pipeline.blit_buffer, &instance)?;
                    bind_scene_instance_buffer(context, &pipeline.blit_buffer);
                    context.set_scissor(rect_scissor(
                        composite.output_bounds,
                        parent_scissor,
                        w,
                        h,
                    ));
                    context.set_ps_layer_textures(&target.srv, &backdrop_target.srv, mask_srv);
                    context.set_ps_shader(&pipeline.layer_composite_ps);
                    context.set_blend_state(&pipeline.blend_replace);
                    context.draw_instances(1, 0);
                    context.set_blend_state(&pipeline.blend);
                    stats.record(1);
                    context.set_ps_shader(&pipeline.pixel_shader);
                    context.clear_ps_layer_textures();
                    bind_scene_instance_buffer(context, &pipeline.instance_buffer);
                    context.set_scissor(parent_scissor);
                }
            }
        }
        if !active.is_empty() {
            return Err(HRESULT_E_FAIL);
        }
        Ok(stats)
    })();

    // 无论绘制成功还是中途出错，都把状态恢复成根目标上的正常场景管线，
    // 让后续 blit、脏区提交和诊断重绘不依赖任何图层残留绑定。
    context.set_render_target(Some(&cached.rtv));
    context.set_viewport(w, h);
    context.set_pipeline(pipeline);
    context.set_ps_texture(&atlas.srv, &atlas.sampler);
    context.set_ps_shader(&pipeline.pixel_shader);
    context.clear_ps_image_texture();
    context.clear_ps_layer_textures();
    context.set_scissor(rect);
    result
}

/// 把自持 RT 整张 blit 到交换链后备缓冲。
///
/// 输入：上下文/管线/源/目标与尺寸。副作用：切换 PS 与顶点缓冲到 blit 专用资源。
/// 说明：用**独立的** `blit_buffer`——复用 `instance_buffer` 会 `Map(DISCARD)`
/// 掉 UI 实例，而 GPU 可能还没执行完 UI 那次 draw（实测表现为只剩背景色）。
#[allow(clippy::too_many_arguments)]
/// # Safety
///
/// 内部编排：`cached.rtv` 与 swapchain 后备缓冲的**尺寸必须一致**，且调用时 `cached` 已完整绘制过一帧。
/// 违反后果：尺寸不一致时只有重叠区域被绘制，其余区域保持上一帧内容 —— 表现为“画面撕裂/残留”，
/// 且 Map 失败会由返回值明确报告。
unsafe fn blit_cached(
    context: &Context,
    pipeline: &Pipeline,
    cached: &CachedTarget,
    atlas: &Atlas,
    rtv: &RenderTarget,
    w: f32,
    h: f32,
) -> Result<(), Hresult> {
    context.set_render_target(Some(rtv));
    context.set_viewport(w, h);
    // **必须把 scissor 复位成整窗**：局部重绘时上一阶段把 scissor 限制在脏区内，
    // 若不复位，blit 也只会覆盖脏区，后备缓冲其余部分保持未定义（FLIP_DISCARD 每帧失效）
    // → 屏幕上出现大片黑/雪花。这个 bug 是 `invalidate_rect` 的逐像素对拍测试抓到的。
    context.set_scissor(RectI32 {
        left: 0,
        top: 0,
        right: w as i32,
        bottom: h as i32,
    });
    let mapped = context.map_discard(&pipeline.blit_buffer)?;
    let blit = Instance::solid(
        [0.0, 0.0],
        [w, h],
        [0.0, 0.0, 1.0, 1.0],
        [1.0, 1.0, 1.0, 1.0],
    );
    std::ptr::copy_nonoverlapping(
        &blit as *const Instance as *const u8,
        mapped.data as *mut u8,
        INSTANCE_SIZE,
    );
    context.unmap(&pipeline.blit_buffer);
    let buffers = [pipeline.blit_buffer.as_ptr()];
    let strides = [INSTANCE_SIZE as u32];
    let offsets = [0u32];
    let table = vtbl::<ContextVtbl>(context.as_ptr());
    (table.iaset_vertex_buffers)(
        context.as_ptr(),
        0,
        1,
        buffers.as_ptr(),
        strides.as_ptr(),
        offsets.as_ptr(),
    );
    context.set_ps_texture(&cached.srv, &atlas.sampler);
    context.set_ps_shader(&pipeline.blit_ps);
    context.draw_instances(1, 0);
    Ok(())
}

/// 一张图片纹理及其 CPU 阴影。
///
/// `texture`/`srv` 是设备对象，只能在当前 D3D11 设备上使用；`rgba` 是上传时的
/// **完整 RGBA8 快照**。设备丢失时 `rebuild` 会先丢掉 GPU 句柄，再用这份快照
/// 以**同一个 `TextureId`** 重建纹理 —— 否则控件缓存的旧 id 会指向空表，
/// 图片在设备恢复后永久消失。
struct ImageTexture {
    texture: Option<Texture>,
    srv: Option<ShaderResourceView>,
    width: u32,
    height: u32,
    /// 引用计数：上传者 1 次；每个 `Image::from_texture` 首次渲染再 retain 一次。
    refs: u32,
    rgba: Vec<u8>,
}

impl ImageTexture {
    fn new(
        texture: Texture,
        srv: ShaderResourceView,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Self {
        Self {
            texture: Some(texture),
            srv: Some(srv),
            width,
            height,
            refs: 1,
            rgba,
        }
    }

    /// 丢弃旧设备的 GPU 句柄，但保留 CPU 阴影与引用计数。
    fn drop_gpu(&mut self) {
        self.texture = None;
        self.srv = None;
    }
}

/// D3D11 GPU 执行时间查询。
///
/// 三个查询对象在设备生命周期内复用：一个 disjoint 包围整个区间，两个
/// timestamp 分别落在绘制开始/结束。统计开启时才会 `Begin`/`End` 并同步
/// 轮询取回结果；这会让 CPU 等待 GPU 完成，仅用于显式诊断模式。查询对象本身
/// 随设备创建（三次 COM 分配），但默认渲染路径**不提交查询、不读取结果、
/// 不等待 GPU**。
struct GpuTimer {
    disjoint: Query,
    start: Query,
    end: Query,
}

impl GpuTimer {
    /// # Safety
    ///
    /// `device` 必须是本线程、未释放且支持 D3D11 timestamp query 的设备。
    unsafe fn new(device: &Device) -> Result<Self, GfxError> {
        Ok(Self {
            disjoint: device.create_query(D3D11_QUERY_TIMESTAMP_DISJOINT)?,
            start: device.create_query(D3D11_QUERY_TIMESTAMP)?,
            end: device.create_query(D3D11_QUERY_TIMESTAMP)?,
        })
    }

    /// 在第一条 GPU 绘制命令之前调用。
    ///
    /// # Safety
    ///
    /// 查询对象必须由当前 context 的 device 创建，且上一次结果已经取回。
    unsafe fn begin(&self, context: &Context) {
        context.begin(&self.disjoint);
        context.end(&self.start);
    }

    /// 在所有本帧 GPU 命令之后结束区间。
    ///
    /// 这里只排队两条 `End` 命令，**不阻塞**；真正等待 GPU 完成的 `GetData`
    /// 放在 [`GpuTimer::read`]，由调用方在结束 CPU 提交计时之后再调用。
    ///
    /// # Safety
    ///
    /// 必须与 [`GpuTimer::begin`] 成对调用；查询对象必须仍属于当前设备。
    unsafe fn end(&self, context: &Context) {
        context.end(&self.end);
        context.end(&self.disjoint);
    }

    /// 等待查询完成并取回 GPU 执行时长。
    ///
    /// 返回 `Err` 表示本帧没有可信的 GPU 时间；调用方应保留“不可测”而不写 0。
    ///
    /// # Safety
    ///
    /// 必须与 [`GpuTimer::begin`] / [`GpuTimer::end`] 成对调用；查询对象必须
    /// 仍属于当前设备。本方法会轮询 `GetData` 直到结果就绪（有超时），
    /// 因此会等待 GPU 完成。
    unsafe fn read(&self, context: &Context) -> Result<std::time::Duration, &'static str> {
        let deadline = std::time::Instant::now() + GPU_QUERY_TIMEOUT;
        let mut disjoint = TimestampDisjoint::default();
        let hr = context.get_data_blocking(
            &self.disjoint,
            &mut disjoint as *mut TimestampDisjoint as *mut c_void,
            std::mem::size_of::<TimestampDisjoint>() as u32,
            deadline,
        );
        if hr != 0 {
            eprintln!(
                "[y901] timestamp disjoint GetData 失败 hr=0x{:08X} size={}",
                hr as u32,
                std::mem::size_of::<TimestampDisjoint>()
            );
            return Err("D3D11 timestamp disjoint GetData 失败");
        }

        let mut start = 0u64;
        if context.get_data_blocking(
            &self.start,
            &mut start as *mut u64 as *mut c_void,
            std::mem::size_of::<u64>() as u32,
            deadline,
        ) != 0
        {
            return Err("D3D11 timestamp start GetData 失败");
        }
        let mut end = 0u64;
        if context.get_data_blocking(
            &self.end,
            &mut end as *mut u64 as *mut c_void,
            std::mem::size_of::<u64>() as u32,
            deadline,
        ) != 0
        {
            return Err("D3D11 timestamp end GetData 失败");
        }

        gpu_duration_from_ticks(disjoint.frequency, start, end, disjoint.disjoint != 0)
            .ok_or("D3D11 GPU timestamp 不连续或频率无效")
    }
}

/// 轮询查询结果，直到就绪、失败或到达共享 deadline。
///
/// 同一个 `GpuTimer::read` 的三次 `GetData` **必须共用同一个 deadline**：
/// 若每个查询各自创建 2 秒上限，设备挂起时总等待会变成约 4 秒。这里用 1ms
/// 短睡眠替代 `yield_now()`，避免诊断模式在 GUI 线程上空转占满一个核。
fn poll_query_until(deadline: std::time::Instant, mut query: impl FnMut() -> Hresult) -> Hresult {
    loop {
        let hr = query();
        if hr != HRESULT_S_FALSE {
            return hr;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return hr;
        }
        std::thread::sleep(
            deadline
                .saturating_duration_since(now)
                .min(std::time::Duration::from_millis(1)),
        );
    }
}

/// 把 D3D11 的 tick 差值换算成 `Duration`。
///
/// `disjoint != 0` 表示期间发生了 GPU 时钟域切换，数值不可比；`end < start`
/// 或频率为 0 同样必须拒绝。所有边界都用 `u128` 计算，避免纳秒换算溢出。
fn gpu_duration_from_ticks(
    frequency: u64,
    start: u64,
    end: u64,
    disjoint: bool,
) -> Option<std::time::Duration> {
    if disjoint || frequency == 0 || end < start {
        return None;
    }
    let nanos = u128::from(end - start).saturating_mul(1_000_000_000) / u128::from(frequency);
    Some(std::time::Duration::new(
        (nanos / 1_000_000_000) as u64,
        (nanos % 1_000_000_000) as u32,
    ))
}

#[cfg(test)]
mod gpu_timer_tests {
    use super::*;

    #[test]
    fn query_polling_respects_a_shared_deadline() {
        let past = std::time::Instant::now() - std::time::Duration::from_millis(1);
        let mut calls = 0;
        let hr = poll_query_until(past, || {
            calls += 1;
            HRESULT_S_FALSE
        });
        assert_eq!(hr, HRESULT_S_FALSE);
        assert_eq!(calls, 1, "deadline 已过时不得继续读取后续查询");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let mut calls = 0;
        let hr = poll_query_until(deadline, || {
            calls += 1;
            if calls < 3 {
                HRESULT_S_FALSE
            } else {
                0
            }
        });
        assert_eq!(hr, 0);
        assert_eq!(calls, 3, "结果就绪后应立即返回");
    }

    #[test]
    fn gpu_timer_read_uses_one_deadline_and_does_not_busy_wait() {
        let src = include_str!("d3d11.rs");
        let start = src
            .find("unsafe fn read(&self, context: &Context)")
            .expect("GpuTimer::read 存在");
        let end = src[start..]
            .find("/// 把 D3D11 的 tick 差值")
            .map(|i| start + i)
            .expect("read 结束后应紧跟 tick 换算文档");
        let read_body = &src[start..end];
        assert_eq!(
            read_body.matches("let deadline =").count(),
            1,
            "三次查询必须共用一个 deadline"
        );
        assert_eq!(
            read_body.matches("get_data_blocking(").count(),
            3,
            "disjoint/start/end 三次查询都应经过统一的轮询入口"
        );
        assert!(
            read_body.find("let deadline =").unwrap()
                < read_body.find("get_data_blocking(").unwrap(),
            "deadline 必须在第一次查询前创建"
        );

        let helper = src
            .find("fn poll_query_until(")
            .expect("poll_query_until 存在");
        let helper_end = src[helper..]
            .find("\n}")
            .map(|i| helper + i)
            .expect("poll_query_until 结束");
        let helper_body = &src[helper..helper_end];
        assert!(
            helper_body.contains("std::thread::sleep"),
            "超时轮询必须让出 CPU，不能用忙等"
        );
        assert!(
            !helper_body.contains("yield_now"),
            "yield_now 在 2 秒超时窗口内会持续占用 GUI 线程"
        );
    }

    #[test]
    fn gpu_ticks_convert_to_duration() {
        // 1 GHz：1 tick = 1 ns。
        assert_eq!(
            gpu_duration_from_ticks(1_000_000_000, 100, 250, false),
            Some(std::time::Duration::from_nanos(150))
        );
        // 10 MHz：1 tick = 100 ns，150 ticks = 15 µs。
        assert_eq!(
            gpu_duration_from_ticks(10_000_000, 40, 190, false),
            Some(std::time::Duration::from_micros(15))
        );
        // 纳秒除法向下取整（1 tick @ 3 Hz = 333 333 333 ns）。
        assert_eq!(
            gpu_duration_from_ticks(3, 0, 1, false),
            Some(std::time::Duration::from_nanos(333_333_333))
        );
    }

    #[test]
    fn gpu_ticks_reject_disjoint_zero_frequency_and_backwards_ranges() {
        assert_eq!(
            gpu_duration_from_ticks(1_000_000_000, 1, 2, true),
            None,
            "disjoint 期间 GPU 时钟域可能切换，差值不可比"
        );
        assert_eq!(
            gpu_duration_from_ticks(0, 1, 2, false),
            None,
            "频率为 0 无法换算"
        );
        assert_eq!(
            gpu_duration_from_ticks(1_000_000_000, 9, 8, false),
            None,
            "结束时间早于开始时间必须拒绝"
        );
    }

    #[test]
    fn gpu_tick_math_does_not_overflow_u64() {
        // u64::MAX ticks × 1e9 ns 会溢出 u64；u128 路径必须仍给出饱和的大值。
        let d = gpu_duration_from_ticks(1, 0, u64::MAX, false).expect("合法区间");
        assert!(d > std::time::Duration::from_secs(1_000_000_000));
    }

    #[test]
    fn query_vtable_slots_match_d3d11_abi() {
        // 这些偏移写错会直接调用到相邻接口。用 ABI 槽位固定住：
        // Device::CreateQuery = 24；Context::Begin/End/GetData = 27/28/29。
        let ptr = std::mem::size_of::<*const c_void>();
        assert_eq!(std::mem::offset_of!(DeviceVtbl, create_query) / ptr, 24);
        assert_eq!(std::mem::offset_of!(ContextVtbl, begin) / ptr, 27);
        assert_eq!(std::mem::offset_of!(ContextVtbl, end) / ptr, 28);
        assert_eq!(std::mem::offset_of!(ContextVtbl, get_data) / ptr, 29);
        // 相邻的既有接口也必须仍在原槽位（防止 reserved 数组长度漂移）。
        assert_eq!(
            std::mem::offset_of!(ContextVtbl, omset_render_targets) / ptr,
            33
        );
        assert_eq!(
            std::mem::offset_of!(ContextVtbl, omset_blend_state) / ptr,
            35
        );
    }
}

/// D3D11 管线集合：设备、上下文、交换链、自持渲染目标与字形图集。
pub struct Gfx {
    atlas: Option<Atlas>,
    atlas_data: Vec<u8>,
    atlas_size: u32,
    pipeline: Option<Pipeline>,
    rtv: Option<RenderTarget>,
    swap_chain: Option<SwapChain>,
    context: Option<Context>,
    device: Option<Device>,
    width: u32,
    height: u32,
    /// 自持渲染目标（尺寸随窗口，重建/改变尺寸时丢弃重建）。
    cached: Option<CachedTarget>,
    /// 图层隔离目标池（按嵌套深度索引，与视口等大，重建/改变尺寸时丢弃）。
    layer_targets: Vec<CachedTarget>,
    /// 通用图层合成的父目标快照（全视口，重建/改变尺寸时丢弃）。
    backdrop: Option<CachedTarget>,
    /// 可分离高斯模糊的中间目标（全视口，重建/改变尺寸时丢弃）。
    blur_target: Option<CachedTarget>,
    /// 本帧需要更新的矩形列表（`None`/空 = 整窗）。
    ///
    /// 为什么是列表而不是包围盒：两块不相邻的脏区若按包围盒清屏，
    /// 中间空隙会被清掉，而 CPU 侧剪枝已跳过了那些节点→空隙变黑。
    dirty: Option<Vec<RectI32>>,
    /// 实例流是否已由调用方按脏区预裁剪。
    ///
    /// 安全默认是 `false`：每块脏区单独 scissor 提交，允许调用方复用旧的
    /// "整段实例流 + scissor" 语义。只有 `Window` 路径（`UiTree::render`
    /// 确实为每块脏区 push_clip）才显式启用 `true` 的合并提交。
    dirty_preclipped: bool,
    /// 已渲染帧数（快照自检只在第二帧之后跑，避免拿未初始化内容比较）。
    frames: u64,
    /// 下一帧必须整帧清屏（自持 RT 刚被重建，内容不可信）。
    force_full: bool,
    /// 下一帧是否需要回读像素（必须在 present 之前拿）。
    snapshot_requested: bool,
    /// 最近一次快照的像素（BGRA）与尺寸。
    snapshot: Option<(Vec<u8>, u32, u32)>,
    /// 图片纹理表（按 `TextureId` 索引）。
    ///
    /// 条目在设备重建后**不删除**：GPU 句柄会更新，id/引用计数/CPU 阴影保持不变。
    /// 因此控件缓存的 `TextureId` 在设备丢失前后都有效。
    images: std::collections::HashMap<u64, ImageTexture>,
    /// 下一个图片索引（从 1 开始，0 = 无效）。
    next_image: u64,
    /// 是否有图片纹理等待用 CPU 阴影重建 GPU 资源。
    images_pending_restore: bool,
    /// GPU timestamp 查询；设备重建时随设备一起替换。
    gpu_timer: Option<GpuTimer>,
    /// 仅测试：最近一次 render attempt 的提交摘要。
    #[cfg(test)]
    last_submit_probe: SubmitProbe,
}

#[cfg(test)]
impl Gfx {
    /// 仅用于不触碰设备的几何/录制测试。
    pub(crate) fn uninitialized_for_test(width: u32, height: u32) -> Self {
        Self {
            atlas: None,
            atlas_data: Vec::new(),
            atlas_size: 0,
            pipeline: None,
            rtv: None,
            swap_chain: None,
            context: None,
            device: None,
            width,
            height,
            cached: None,
            layer_targets: Vec::new(),
            backdrop: None,
            blur_target: None,
            dirty: None,
            dirty_preclipped: false,
            frames: 0,
            force_full: false,
            snapshot_requested: false,
            snapshot: None,
            images: std::collections::HashMap::new(),
            next_image: 0,
            images_pending_restore: false,
            gpu_timer: None,
            #[cfg(test)]
            last_submit_probe: SubmitProbe::default(),
        }
    }
}

impl Gfx {
    /// 创建 D3D11 设备、交换链与管线，并绑定到给定窗口。
    ///
    /// # Safety
    ///
    /// 内部编排：`hwnd` 必须属于本 GUI 线程，且 `width`/`height` 是当前客户区尺寸。
    /// 违反后果：跨线程创建交换链会在 `Present` 时失败或黑屏；尺寸与客户区不符会让渲染区域错位。
    /// 设备创建失败时本函数返回 `Err`（不 panic，调用方可重试或降级到 WARP）。
    pub unsafe fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self, String> {
        let mut gfx = Self {
            atlas: None,
            atlas_data: Vec::new(),
            atlas_size: 0,
            pipeline: None,
            rtv: None,
            swap_chain: None,
            context: None,
            device: None,
            width,
            height,
            cached: None,
            layer_targets: Vec::new(),
            backdrop: None,
            blur_target: None,
            dirty: None,
            dirty_preclipped: false,
            frames: 0,
            force_full: true,
            snapshot_requested: false,
            snapshot: None,
            images: std::collections::HashMap::new(),
            next_image: 0,
            images_pending_restore: false,
            gpu_timer: None,
            #[cfg(test)]
            last_submit_probe: SubmitProbe::default(),
        };
        gfx.rebuild(hwnd, width, height)?;
        Ok(gfx)
    }

    /// 丢弃现有 COM 对象并整套重建（设备丢失或窗口重建后调用）。
    ///
    /// # Safety
    ///
    /// 调用者必须保证：
    /// - `hwnd` 与 [`Gfx::new`] 的要求相同（有效、同线程、未销毁）；
    /// - 重建期间没有外部代码持有本 `Gfx` 内部 COM 对象的裸指针副本
    ///   （本方法会无条件释放 device / context / swap_chain / atlas）。
    ///
    /// 违反会导致：旧指针悬垂，后续提交命令时访问已释放的 COM 对象（未定义行为）。
    pub unsafe fn rebuild(&mut self, hwnd: HWND, width: u32, height: u32) -> Result<(), String> {
        self.rebuild_typed(hwnd, width, height)
            .map_err(|error| error.to_string())
    }

    /// `rebuild` 的类型化实现；只有全部核心资源构造成功后才发布。
    ///
    /// # Safety
    ///
    /// 同 [`Gfx::rebuild`]。
    pub(crate) unsafe fn rebuild_typed(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<(), GfxError> {
        if width == 0 || height == 0 {
            return Err(GfxError::message(format!(
                "重建尺寸必须大于 0，收到 {width}x{height}"
            )));
        }
        // **所有"由设备创建的对象"都必须在这里一起丢掉**，否则重建之后仍会拿
        // 旧设备的 COM 指针去绑定新上下文：D3D11 在 release 下不报错、只是画不出来，
        // 在 debug layer 下会直接报 DEVICE_MISMATCH，还可能把新设备再踢一次。
        //
        // 历史教训（本文件已有两处同类）：
        // - 容量挂在 `Gfx` 上、缓冲在 `Pipeline` 里 → 重建后容量说"还够"、实际缓冲更小
        //   → `copy_nonoverlapping` 写过界 → WARP 上 STATUS_HEAP_CORRUPTION；
        // - 图集是 CPU 侧 `atlas_data` 派生出来的（`create_atlas` 会重建），当时就对了；
        // - 图片纹理表 `images` 是设备对象，**以前漏在这里**。
        // 图片纹理的 GPU 句柄属于旧设备。先释放句柄，**保留条目、引用计数与
        // CPU 阴影**；等新设备建好后再按原 id 重建（控件缓存的 TextureId 不变）。
        let images = self.images.len();
        for image in self.images.values_mut() {
            image.drop_gpu();
        }
        self.images_pending_restore = images > 0;

        self.atlas = None;
        self.pipeline = None;
        self.cached = None;
        self.layer_targets.clear();
        self.backdrop = None;
        self.blur_target = None;
        self.rtv = None;
        self.swap_chain = None;
        self.context = None;
        // 查询对象属于旧设备，必须在 Release 设备之前先放掉。
        self.gpu_timer = None;
        self.device = None;
        // `next_image` **不回绕**：id 单调递增，避免新旧表混用时别名冲突。
        // 新设备/新自持 RT 的内容全部未初始化；下一帧不得只刷新旧脏区。
        self.force_full = true;

        let (device, context, swap_chain) = create_device_and_swap_chain(hwnd, width, height)?;
        let pipeline = create_pipeline(&device)?;
        // 查询创建失败**不阻断重建**：默认渲染不受影响，只是统计里
        // `gpu_execute` 会以“查询不可用”交付，绝不写 0。
        let gpu_timer = match GpuTimer::new(&device) {
            Ok(timer) => Some(timer),
            Err(err) => {
                eprintln!("[y901] GPU timestamp query 创建失败：{err}（gpu_execute 将不可测）");
                None
            }
        };
        let texture = swap_chain.back_buffer(0)?;
        let rtv = device.create_render_target(&texture)?;
        // 图集也属于新设备。必须在发布任何字段之前构造成功，否则
        // `device: Some / atlas: None` 会被 `is_ready()` 之外的历史代码误判为已初始化。
        let atlas = Self::build_atlas_for(&device, &self.atlas_data, self.atlas_size)?;

        // 图片恢复也在发布点之前完成：可构造的句柄先暂存，设备丢失直接返回，
        // 不发布任何新核心资源；普通单张失败只保留 pending 供后续帧重试。
        let mut restored_images = Vec::with_capacity(images);
        let images_pending_restore = if images > 0 {
            match Self::stage_pending_image_restores(
                &device,
                &context,
                &self.images,
                &mut restored_images,
            ) {
                Ok(pending) => pending,
                Err(err) => {
                    self.images_pending_restore = true;
                    return Err(err);
                }
            }
        } else {
            false
        };

        // 所有核心资源都已构造成功，以下才是唯一的发布点。
        self.pipeline = Some(pipeline);
        self.rtv = Some(rtv);
        self.swap_chain = Some(swap_chain);
        self.context = Some(context);
        self.device = Some(device);
        self.gpu_timer = gpu_timer;
        self.width = width;
        self.height = height;
        self.atlas = atlas;
        self.cached = None;
        self.layer_targets.clear();
        self.backdrop = None;
        self.blur_target = None;
        self.force_full = true;

        for (id, texture, srv) in restored_images {
            let image = self.images.get_mut(&id).expect("id 来自同一张表");
            image.texture = Some(texture);
            image.srv = Some(srv);
        }
        self.images_pending_restore = images_pending_restore;

        if images > 0 {
            let restored = self
                .images
                .values()
                .filter(|image| image.srv.is_some())
                .count();
            if restored == images {
                eprintln!("[y901] 设备重建：已恢复 {restored} 张图片纹理（TextureId 保持不变）");
            } else {
                eprintln!("[y901] 设备重建：图片纹理恢复 {restored}/{images}，剩余将在后续帧重试");
            }
        }
        Ok(())
    }

    /// 从 CPU 侧图集数据构造 GPU 资源。
    ///
    /// # Safety
    ///
    /// `device` 必须是本线程、未释放且由当前交换链使用的设备；`data` 必须至少包含
    /// `size × size × 4` 字节。
    unsafe fn build_atlas_for(
        device: &Device,
        data: &[u8],
        size: u32,
    ) -> Result<Option<Atlas>, GfxError> {
        if size == 0 {
            return Ok(None);
        }
        let need = (size as usize)
            .checked_mul(size as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| GfxError::message("字形图集尺寸溢出"))?;
        if data.len() < need {
            return Err(GfxError::message(format!(
                "字形图集像素不足：{} < {need}",
                data.len()
            )));
        }

        let desc = Texture2DDesc {
            width: size,
            height: size,
            mip_levels: 1,
            array_size: 1,
            // RGBA：ClearType 3 通道覆盖率 + 1 字节对齐
            format: DXGI_FORMAT_R8G8B8A8_UNORM,
            sample_desc: SampleDesc {
                count: 1,
                quality: 0,
            },
            // DEFAULT + UpdateSubresource：图集运行期会变。
            usage: D3D11_USAGE_DEFAULT,
            bind_flags: D3D11_BIND_SHADER_RESOURCE,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let subresource = rgba_atlas_subresource(data, size);

        let texture = device.create_texture_2d(&desc, &subresource)?;
        let srv = device.create_shader_resource_view(&texture)?;
        let sampler = device.create_sampler_state()?;
        Ok(Some(Atlas {
            texture,
            srv,
            sampler,
        }))
    }

    /// # Safety
    ///
    /// 只在**拥有该 HWND 的线程**上、且 `Gfx` 已完成初始化后调用：
    /// 内部直接解引用 vtable 与裸指针（交换链/设备/上下文），外部无法伪造这些前置条件。
    unsafe fn create_atlas(&mut self) -> Result<(), GfxError> {
        self.atlas = None;
        if self.atlas_size == 0 {
            return Ok(());
        }
        let atlas = {
            let device = self
                .device
                .as_ref()
                .ok_or_else(|| GfxError::rebuild_required("gfx is not initialized"))?;
            Self::build_atlas_for(device, &self.atlas_data, self.atlas_size)?
        };
        self.atlas = atlas;
        Ok(())
    }

    /// 把 CPU 端的脏矩形拷进纹理。`reset = true` 时整张重传。
    ///
    /// # Safety
    ///
    /// 内部编排：图集尺寸必须与创建时一致（本函数不重建纹理），行距必须 ≥ `width × bpp`。
    /// 违反后果：尺寸不符会让 `UpdateSubresource` 写入越界或只更新一部分（贴图残影）；
    /// 行距不足会读到 `data` 之外的内存 —— 图集出现随机杂点。
    pub unsafe fn update_atlas(
        &mut self,
        data: &[u8],
        size: u32,
        reset: bool,
        dirty: &[(u32, u32, u32, u32)],
    ) -> Result<(), String> {
        if size == 0 {
            self.atlas_data.clear();
            self.atlas_size = 0;
            self.atlas = None;
            return Ok(());
        }
        let need = (size as usize)
            .checked_mul(size as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| "字形图集尺寸溢出".to_string())?;
        if data.len() < need {
            return Err(format!("字形图集像素不足：{} < {need}", data.len()));
        }

        let size_changed = self.atlas_size != size;
        self.atlas_data.clear();
        self.atlas_data.extend_from_slice(&data[..need]);
        self.atlas_size = size;

        // 首次调用、设备重建后、或图集尺寸变化时，纹理必须重建。
        // 少了这一步，PS 会采样未绑定的 SRV，得到随机值 —— 满屏白噪点。
        if self.atlas.is_none() || size_changed {
            self.atlas = None;
            return self.create_atlas().map_err(|error| error.to_string());
        }

        let (Some(atlas), Some(context)) = (self.atlas.as_ref(), self.context.as_ref()) else {
            return Ok(());
        };

        if reset {
            let subresource = rgba_atlas_subresource(&self.atlas_data, size);
            context.update_subresource(&atlas.texture, &subresource);
            return Ok(());
        }

        for &(x, y, width, height) in dirty {
            let update = y901_render::AtlasUpdate {
                x,
                y,
                w: width,
                h: height,
            };
            if !update.is_in_bounds(size) {
                continue;
            }
            // 图集是 RGBA：每像素 4 字节，行距与切片跨度都要 ×4
            let row_pitch = width as usize * 4;
            let mut patch = vec![0u8; row_pitch * height as usize];
            for row in 0..height as usize {
                let src = (((y as usize + row) * size as usize + x as usize) * 4)..;
                patch[row * row_pitch..(row + 1) * row_pitch]
                    .copy_from_slice(&self.atlas_data[src.start..src.start + row_pitch]);
            }
            let subresource = SubresourceData {
                data: patch.as_ptr() as *const c_void,
                row_pitch: row_pitch as u32,
                slice_pitch: (row_pitch * height as usize) as u32,
            };
            context.update_subresource_region(&atlas.texture, &subresource, x, y, width, height);
        }
        Ok(())
    }

    /// 调整交换链缓冲尺寸，并重新绑定渲染目标。
    ///
    /// # Safety
    ///
    /// 内部编排：新尺寸不得超过设备最大纹理尺寸（`D3D11_REQ_TEXTURE2D_U_OR_V_DIMENSION`），
    /// 且重建前所有依赖旧后备缓冲的资源（RTV/staging）必须**先 Release**。
    /// 违反后果：超尺寸重建失败（返回 `Err`）；旧资源未释放就重建会让它们指向已失效的缓冲，
    /// 表现为设备丢失恢复后花屏或 `Present` 持续失败。
    pub unsafe fn resize(&mut self, width: u32, height: u32) -> Result<bool, String> {
        self.resize_typed(width, height)
            .map_err(|error| error.to_string())
    }

    /// `resize` 的类型化实现。设备丢失 / 核心资源不完整时保留原始错误原因，
    /// 让 D3dBackend 决定是否重建。
    ///
    /// # Safety
    ///
    /// 同 [`Gfx::resize`]。
    pub(crate) unsafe fn resize_typed(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<bool, GfxError> {
        if width == 0 || height == 0 {
            return Err(GfxError::message(format!(
                "resize 尺寸必须大于 0，收到 {width}x{height}"
            )));
        }
        if width == self.width && height == self.height {
            if self.is_ready() {
                return Ok(false);
            }
            self.force_full = true;
            return Err(GfxError::rebuild_required(
                "同尺寸 resize 时 GPU 核心资源不完整，必须整套重建",
            ));
        }
        if !self.is_ready() {
            self.force_full = true;
            return Err(GfxError::rebuild_required(
                "GPU 核心资源不完整，resize 前必须整套重建",
            ));
        }
        let (Some(swap_chain), Some(context), Some(device)) = (
            self.swap_chain.as_ref(),
            self.context.as_ref(),
            self.device.as_ref(),
        ) else {
            self.force_full = true;
            return Err(GfxError::rebuild_required("gfx is not initialized"));
        };

        context.set_render_target(None);
        self.rtv = None;
        self.cached = None;
        self.layer_targets.clear();
        self.backdrop = None;
        self.blur_target = None;
        self.force_full = true;

        // 只有交换链与 RTV 都重建成功后才提交 width/height。失败时保留旧尺寸，
        // 下一次 resize 会用同一目标重试；否则逻辑尺寸会领先于 GPU 资源。
        let rebuilt_rtv = (|| -> Result<RenderTarget, GfxError> {
            swap_chain.resize_buffers(width, height)?;
            let texture = swap_chain.back_buffer(0)?;
            device.create_render_target(&texture)
        })();
        let rtv = match rebuilt_rtv {
            Ok(rtv) => rtv,
            Err(err) => {
                eprintln!(
                    "[y901] swapchain resize 失败（保留 {}x{} 旧尺寸，下一帧重试）：{err}",
                    self.width, self.height
                );
                return Err(err);
            }
        };
        self.rtv = Some(rtv);

        self.width = width;
        self.height = height;
        // 尺寸变了：自持 RT 必须重建（旧尺寸 blit 会错位/越界）。
        self.cached = None;
        self.layer_targets.clear();
        self.backdrop = None;
        self.blur_target = None;
        // 新 RT 是**未初始化**的。下一帧必须整帧清屏，
        // 否则没被脏区覆盖的区域保持 alpha=0 → blit 出纯黑。
        self.force_full = true;
        Ok(true)
    }

    /// 上传一张图片纹理，返回句柄（`0` = 失败）。
    ///
    /// 同时保留一份完整 RGBA CPU 阴影，设备重建时按原 id 恢复纹理。
    ///
    /// # Safety
    ///
    /// 同 [`Gfx::create_image_texture`]。
    pub unsafe fn upload_image(&mut self, width: u32, height: u32, rgba: &[u8]) -> u64 {
        // 先留下 CPU 阴影，设备丢失后才能在**不通知控件**的情况下恢复同一 id。
        // 只拷贝需要的字节：调用方可能持有远大于图片本身的缓冲。
        let shadow = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|need| width > 0 && height > 0 && rgba.len() >= *need)
            .map(|need| rgba[..need].to_vec());
        let Some(shadow) = shadow else {
            eprintln!("[y901] 图片纹理上传失败: invalid texture size or data");
            return 0;
        };
        match self.create_image_texture(width, height, rgba) {
            Ok((texture, srv)) => {
                self.next_image += 1;
                let id = self.next_image;
                // 上传即拥有一次引用
                self.images
                    .insert(id, ImageTexture::new(texture, srv, width, height, shadow));
                id
            }
            Err(err) => {
                eprintln!("[y901] 图片纹理上传失败: {err}");
                0
            }
        }
    }

    /// 释放一张图片纹理（未知 id 忽略）。
    ///
    /// 由 `RenderCtx::release_texture` 在控件卸载后的下一帧调用。
    /// 引用计数归零时同时释放 GPU 资源与 CPU 阴影。
    pub fn release_image(&mut self, id: u64) {
        // 引用计数归零才释放：同一张纹理可能被多个控件共享。
        let free = match self.images.get_mut(&id) {
            Some(entry) => {
                entry.refs = entry.refs.saturating_sub(1);
                entry.refs == 0
            }
            None => false,
        };
        if free {
            self.images.remove(&id);
        }
    }

    /// 增加一次引用计数（共享纹理用）。
    pub fn retain_image(&mut self, id: u64) {
        if let Some(entry) = self.images.get_mut(&id) {
            entry.refs = entry.refs.saturating_add(1);
        }
    }

    /// 当前纹理表大小（测试/诊断用）。
    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    /// 某张纹理的引用计数（测试用）。
    pub fn image_refcount(&self, id: u64) -> Option<u32> {
        self.images.get(&id).map(|e| e.refs)
    }

    /// 某张纹理保留的 CPU 阴影字节数（测试/诊断用）。
    pub fn image_cpu_bytes(&self, id: u64) -> Option<usize> {
        self.images.get(&id).map(|e| e.rgba.len())
    }

    /// 取图片纹理的 SRV 与尺寸（供批次切换时绑定）。
    pub fn image(&self, id: u64) -> Option<(&ShaderResourceView, u32, u32)> {
        self.images.get(&id).and_then(|image| {
            image
                .srv
                .as_ref()
                .map(|srv| (srv, image.width, image.height))
        })
    }

    /// 用当前设备的 CPU 阴影恢复所有缺少 GPU 句柄的图片纹理。
    ///
    /// 设备重建的成功路径不走本函数：重建会在发布核心资源前调用
    /// [`Self::stage_pending_image_restores`] 暂存新句柄。本函数用于后续渲染帧重试；
    /// 普通单张失败继续保留 `images_pending_restore`，设备丢失则直接返回错误。
    ///
    /// # Safety
    ///
    /// 必须在新设备已完整创建、且调用线程拥有该 immediate context 时调用。
    unsafe fn restore_pending_images(&mut self) -> Result<(), GfxError> {
        if self.device.is_none() || self.context.is_none() {
            self.images_pending_restore = self.images.values().any(|image| image.srv.is_none());
            return Ok(());
        }

        let mut restored = Vec::new();
        let outcome = {
            let device = self
                .device
                .as_ref()
                .ok_or_else(|| GfxError::rebuild_required("gfx is not initialized"))?;
            let context = self
                .context
                .as_ref()
                .ok_or_else(|| GfxError::rebuild_required("immediate context is missing"))?;
            Self::stage_pending_image_restores(device, context, &self.images, &mut restored)
        };
        match outcome {
            Ok(pending) => {
                for (id, texture, srv) in restored {
                    let image = self.images.get_mut(&id).expect("id 来自同一张表");
                    image.texture = Some(texture);
                    image.srv = Some(srv);
                }
                self.images_pending_restore = pending;
                Ok(())
            }
            Err(err) => {
                self.images_pending_restore = true;
                Err(err)
            }
        }
    }

    /// 在新设备/上下文中构造缺失的图片纹理，但先暂存句柄，不修改 GPU 句柄表。
    ///
    /// 返回值：`true` 表示至少一张图片遇到非设备丢失的可重试失败，调用方应保留
    /// `images_pending_restore` 让后续帧重试；设备丢失直接返回 `Err`。
    ///
    /// # Safety
    ///
    /// 必须使用调用线程拥有的新设备与 immediate context；`images` 中缺少句柄的
    /// 条目必须仍保留与尺寸一致的完整 CPU RGBA 阴影。
    unsafe fn stage_pending_image_restores(
        device: &Device,
        context: &Context,
        images: &std::collections::HashMap<u64, ImageTexture>,
        restored: &mut Vec<(u64, Texture, ShaderResourceView)>,
    ) -> Result<bool, GfxError> {
        let mut pending = false;
        let ids: Vec<u64> = images.keys().copied().collect();
        for id in ids {
            let Some(image) = images.get(&id) else {
                continue;
            };
            if image.srv.is_some() {
                continue;
            }
            match Self::create_image_texture_on(
                device,
                context,
                image.width,
                image.height,
                &image.rgba,
            ) {
                Ok((texture, srv)) => restored.push((id, texture, srv)),
                Err(err) if err.is_device_lost() => return Err(err),
                Err(err) => {
                    pending = true;
                    eprintln!("[y901] 图片纹理 {id} 恢复失败（后续帧重试）: {err}");
                }
            }
        }
        Ok(pending)
    }

    /// 创建一张图片纹理（`R8G8B8A8_UNORM`）并返回它与 SRV。
    ///
    /// 输入：尺寸与 RGBA 字节（长度必须 ≥ `w*h*4`）。
    /// 输出：`(Texture, ShaderResourceView)`；Texture 必须保留，否则 SRV 背后的资源会被释放。
    ///
    /// 为什么 `row_pitch = width * 4` 就够：`R8G8B8A8` 每像素 4 字节，
    /// D3D11 对 SubresourceData 的 row pitch 没有 "256 字节对齐"要求（那是 UpdateSubresource 的目标纹理层面的传说），
    /// 实测上直接用 `w*4` 上传即可。
    ///
    /// # Safety
    ///
    /// 需要有效且未销毁的 D3D11 设备（即 `Gfx` 已初始化），且在创建窗口的线程上调用。
    pub unsafe fn create_image_texture(
        &self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(Texture, ShaderResourceView), String> {
        let Some(device) = self.device.as_ref() else {
            return Err("gfx is not initialized".to_string());
        };
        let Some(context) = self.context.as_ref() else {
            return Err("immediate context is not initialized".to_string());
        };
        Self::create_image_texture_on(device, context, width, height, rgba)
            .map_err(|error| error.to_string())
    }

    unsafe fn create_image_texture_on(
        device: &Device,
        context: &Context,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(Texture, ShaderResourceView), GfxError> {
        let need = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| GfxError::message("invalid texture size"))?;
        if width == 0 || height == 0 || rgba.len() < need {
            return Err(GfxError::message("invalid texture size or data"));
        }

        // **生成完整 mip 链**（2×2 盒式缩小，直到 1×1）。
        //
        // 为什么必须要有：采样器是 `MIN_MAG_MIP_LINEAR`，但纹理只有 1 级时
        // 缩小采样退化成 bilinear —— 大图缩到缩略图尺寸会出现锯齿/闪烁。
        // 与 Soft/GLES3/WebGL2 共用同一份 CPU 降采样实现，避免奇数尺寸和
        // 8 位舍入在不同后端漂移。再用 `update_subresource_level` 把各级写入
        // 对应子资源（**不改 vtable**：`UpdateSubresource` 本来就有 DstSubresource）。
        let mip_levels = y901_render::mip::full_rgba_mip_levels(width, height, &rgba[..need]);

        let desc = Texture2DDesc {
            width,
            height,
            mip_levels: 1 + mip_levels.len() as u32,
            array_size: 1,
            format: 28, // DXGI_FORMAT_R8G8B8A8_UNORM
            sample_desc: SampleDesc {
                count: 1,
                quality: 0,
            },
            usage: 0, // D3D11_USAGE_DEFAULT
            bind_flags: D3D11_BIND_SHADER_RESOURCE,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let texture = device.create_texture_2d_empty(&desc)?;
        let base = SubresourceData {
            data: rgba.as_ptr() as *const c_void,
            row_pitch: width * 4,
            slice_pitch: width * height * 4,
        };
        context.update_subresource_level(&texture, 0, &base);
        for (index, level) in mip_levels.iter().enumerate() {
            let sub = SubresourceData {
                data: level.rgba.as_ptr() as *const c_void,
                row_pitch: level.width * 4,
                slice_pitch: level.width * level.height * 4,
            };
            context.update_subresource_level(&texture, (index + 1) as u32, &sub);
        }
        // SRV 用 `null` 描述 → 覆盖全部 mip 级（这正是我们要的）。
        let srv = device.create_shader_resource_view(&texture)?;
        Ok((texture, srv))
    }

    /// 确保离屏图层目标池至少有 `required` 个与视口等大的纹理。
    ///
    /// 目标池按嵌套深度索引；设备重建或交换链改尺寸时会被整体清空，
    /// 因此这里只追加缺失项，且任一新目标构造失败时不发布半成品。
    ///
    /// # Safety
    ///
    /// 必须在拥有当前 D3D11 设备的线程上调用，且 `required` 不超过
    /// [`MAX_LAYER_DEPTH`]。
    unsafe fn ensure_layer_targets(&mut self, required: usize) -> Result<(), GfxError> {
        let required = required.min(MAX_LAYER_DEPTH);
        if required == 0 || self.layer_targets.len() >= required {
            return Ok(());
        }
        let device = self
            .device
            .as_ref()
            .ok_or_else(|| GfxError::rebuild_required("gfx is not initialized"))?;
        let width = self.width.max(1);
        let height = self.height.max(1);
        let desc = Texture2DDesc {
            width,
            height,
            mip_levels: 1,
            array_size: 1,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            sample_desc: SampleDesc {
                count: 1,
                quality: 0,
            },
            usage: D3D11_USAGE_DEFAULT,
            bind_flags: D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let missing = required - self.layer_targets.len();
        let mut created = Vec::with_capacity(missing);
        for _ in 0..missing {
            let texture = device.create_texture_2d_empty(&desc)?;
            let rtv = device.create_render_target(&texture)?;
            let srv = device.create_shader_resource_view(&texture)?;
            created.push(CachedTarget {
                _texture: texture,
                rtv,
                srv,
            });
        }
        self.layer_targets.append(&mut created);
        Ok(())
    }

    /// 构造一个与视口等大的离屏目标。
    ///
    /// # Safety
    ///
    /// `device` 必须与当前 context 同属本线程；尺寸必须大于 0。
    unsafe fn build_full_viewport_target(
        device: &Device,
        width: u32,
        height: u32,
    ) -> Result<CachedTarget, GfxError> {
        let desc = Texture2DDesc {
            width: width.max(1),
            height: height.max(1),
            mip_levels: 1,
            array_size: 1,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            sample_desc: SampleDesc {
                count: 1,
                quality: 0,
            },
            usage: D3D11_USAGE_DEFAULT,
            bind_flags: D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let texture = device.create_texture_2d_empty(&desc)?;
        let rtv = device.create_render_target(&texture)?;
        let srv = device.create_shader_resource_view(&texture)?;
        Ok(CachedTarget {
            _texture: texture,
            rtv,
            srv,
        })
    }

    /// 确保通用图层合成所需的 backdrop 与模糊中间目标已创建。
    ///
    /// # Safety
    ///
    /// 同 [`Gfx::ensure_layer_targets`]：必须在拥有当前 D3D11 设备的线程上调用。
    unsafe fn ensure_effect_targets(&mut self, required: bool) -> Result<(), GfxError> {
        if !required || (self.backdrop.is_some() && self.blur_target.is_some()) {
            return Ok(());
        }
        let width = self.width.max(1);
        let height = self.height.max(1);
        let (backdrop, blur_target) = {
            let device = self
                .device
                .as_ref()
                .ok_or_else(|| GfxError::rebuild_required("gfx is not initialized"))?;
            let backdrop = if self.backdrop.is_none() {
                Some(Self::build_full_viewport_target(device, width, height)?)
            } else {
                None
            };
            let blur_target = if self.blur_target.is_none() {
                Some(Self::build_full_viewport_target(device, width, height)?)
            } else {
                None
            };
            (backdrop, blur_target)
        };
        if let Some(target) = backdrop {
            self.backdrop = Some(target);
        }
        if let Some(target) = blur_target {
            self.blur_target = Some(target);
        }
        Ok(())
    }

    /// 实例数超过当前容量时**扩容实例缓冲**（RENDER-BUG-01 / issue #7）。
    ///
    /// 为什么扩容而不是分批提交：`Batch::start` 是**全局实例下标**，
    /// `draw_instances(n, b.start)` 直接把它当 first-vertex 用；分批就得重映射
    /// 所有 batch 区间，改动面大且容易引入"画错区间"这类难查的 bug。
    /// 扩容只重建一个顶点缓冲，控制流不变。
    ///
    /// 失败时保持原缓冲（调用方仍会 `min()` 截断，但会打印告警）—— 宁可少画，
    /// 不能在渲染路径上 panic。
    ///
    /// # Safety
    ///
    /// 同 [`Gfx::render_batched`]：必须在拥有本 D3D 设备的线程上调用。
    unsafe fn ensure_instance_capacity(&mut self, needed: usize) -> Result<(), GfxError> {
        // 容量与缓冲**同一个所有者**（`Pipeline`），所以这里读到的就是真实容量。
        let old_cap = self
            .pipeline
            .as_ref()
            .map(|p| p.instance_capacity)
            .unwrap_or(0);
        if needed <= old_cap {
            return Ok(());
        }
        let new_cap = capacity_for(needed);
        let Some(device) = self.device.as_ref() else {
            return Err(GfxError::rebuild_required("gfx is not initialized"));
        };
        let buffer = device.create_buffer(&BufferDesc {
            byte_width: (new_cap * INSTANCE_SIZE) as u32,
            usage: D3D11_USAGE_DYNAMIC,
            bind_flags: D3D11_BIND_VERTEX_BUFFER,
            cpu_access_flags: D3D11_CPU_ACCESS_WRITE,
            misc_flags: 0,
            structure_byte_stride: 0,
        })?;
        match self.pipeline.as_mut() {
            Some(p) => {
                p.instance_buffer = buffer;
                p.instance_capacity = new_cap;
                eprintln!(
                    "[y901] 实例缓冲扩容：{old_cap} → {new_cap} 个实例（本次需要 {needed} 个）"
                );
                Ok(())
            }
            None => Err(GfxError::rebuild_required(
                "pipeline is not initialized for instance capacity growth",
            )),
        }
    }

    /// 提交一帧：上传一次实例流、按批次提交 `DrawInstanced`、`Present`。
    ///
    /// # Safety
    ///
    /// 内部编排：所有 pipeline / buffer / 图集都必须**已就绪**，且当前不在设备丢失状态。
    /// 违反后果：设备丢失期间提交命令会被静默丢弃；pipeline 未就绪时会绑定空指针 ——
    /// 崩溃点在绘制调用内部，而不是调用者。
    pub unsafe fn render(&mut self, instances: &[Instance], sync_interval: u32) -> Hresult {
        // 没有图片时走这条：等价于改动前的单次 draw。
        self.render_batched_timed(instances, &[], sync_interval, None)
    }

    /// 带批次的提交：同一帧内按 `batches` 逐段绑纹理并绘制。
    ///
    /// # Safety
    ///
    /// 内部编排：`batches` 里每个 `start + count` 都必须落在 `instances.len()` 之内；
    /// 各批次共用同一 pipeline 与实例 buffer。
    /// 违反后果：越界会让 GPU 读到 buffer 之外 —— 可能挂起设备（TDR）或画出随机三角形。
    pub unsafe fn render_batched(
        &mut self,
        instances: &[Instance],
        batches: &[Batch],
        sync_interval: u32,
    ) -> Hresult {
        // **公开签名保持不变**（已发布 crate 的兼容性）：计时走 crate 内的
        // `render_batched_timed`，避免把后端私有类型 `BackendAcc` 泄到公开面。
        self.render_batched_timed(instances, batches, sync_interval, None)
    }

    /// 兼容旧调用点的非图层提交：等价于传入空图层指令流。
    pub(crate) unsafe fn render_batched_timed(
        &mut self,
        instances: &[Instance],
        batches: &[Batch],
        sync_interval: u32,
        acc: Option<&mut crate::backend::BackendAcc>,
    ) -> Hresult {
        self.render_batched_layered_timed(instances, batches, &[], sync_interval, acc)
    }

    /// 带图层指令流与分阶段计时的提交实现（`acc == None` 时零计时开销）。
    ///
    /// # Safety
    ///
    /// 同 [`Gfx::render_batched`]；`ops` 必须来自合法录制的严格嵌套指令流，
    /// 且其 `Draw` 批次覆盖 `instances` 的全部下标一次。
    pub(crate) unsafe fn render_batched_layered_timed(
        &mut self,
        instances: &[Instance],
        batches: &[Batch],
        ops: &[GpuRenderOp],
        sync_interval: u32,
        mut acc: Option<&mut crate::backend::BackendAcc>,
    ) -> Hresult {
        // 设备重建时图片恢复可能因瞬态 OOM 失败；在提交前重试，避免一张图
        // 永久缺失。设备丢失必须像其他 Map/Create 失败一样向上传播，不能只打日志。
        if self.images_pending_restore && !self.is_empty() {
            if let Err(err) = self.restore_pending_images() {
                eprintln!("[y901] 图片纹理恢复失败：{err}");
                self.force_full = true;
                return err.hresult_or(HRESULT_E_FAIL);
            }
        }
        // 统计关闭时 `acc == None`：下面所有 `Option` 操作都不成立，
        // **一次 `Instant::now()` 都不会调用**。
        let submit_start = acc.as_ref().map(|_| std::time::Instant::now());
        // 把 # Safety 里"图集已同步"的承诺在 debug 构建下变成可执行断言。
        debug_assert!(
            render_preconditions_ok(
                self.atlas.is_some() || self.atlas_size == 0,
                self.width,
                self.height,
            ),
            "render 前置条件不满足：图集未同步（有数据但无纹理）或尺寸为 0"
        );
        let missing_state = if self.pipeline.is_none() {
            Some("pipeline")
        } else if self.rtv.is_none() {
            Some("back-buffer RTV")
        } else if self.context.is_none() {
            Some("context")
        } else if self.swap_chain.is_none() {
            Some("swapchain")
        } else if self.atlas.is_none() {
            Some("atlas")
        } else {
            None
        };
        if let Some(missing) = missing_state {
            eprintln!("[y901] render 失败：缺少 {missing}，本帧不提交");
            self.force_full = true;
            return HRESULT_E_FAIL;
        }
        // 自持 RT：UI 先画到它上面。没有它就无法做"只更新脏区"
        // （`FLIP_DISCARD` 的后备缓冲内容在 Present 后失效）。
        if let Err(err) = self.ensure_cached() {
            eprintln!("[y901] cached RT 创建失败: {err}");
            self.force_full = true;
            return err.hresult_or(HRESULT_E_FAIL);
        }
        let required_layers = ops
            .iter()
            .filter_map(|op| match op {
                GpuRenderOp::BeginLayer(layer) => Some(usize::from(layer.depth).saturating_add(1)),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        if required_layers > MAX_LAYER_DEPTH {
            eprintln!("[y901] 图层指令无效：深度超过上限 {MAX_LAYER_DEPTH}");
            self.force_full = true;
            return HRESULT_E_FAIL;
        }
        if let Err(err) = self.ensure_layer_targets(required_layers) {
            eprintln!("[y901] 图层目标创建失败: {err}");
            self.force_full = true;
            return err.hresult_or(HRESULT_E_FAIL);
        }
        let needs_effects = ops
            .iter()
            .any(|op| matches!(op, GpuRenderOp::EndLayerWithComposite(_, _)));
        if let Err(err) = self.ensure_effect_targets(needs_effects) {
            eprintln!("[y901] 图层特效目标创建失败: {err}");
            self.force_full = true;
            return err.hresult_or(HRESULT_E_FAIL);
        }
        // **先保证容量够**：不够就扩容（issue #7）；扩容失败时本帧拒绝提交，
        // 保留脏区等待下一帧重试，绝不静默截断实例。
        if let Err(err) = self.ensure_instance_capacity(instances.len()) {
            eprintln!("[y901] 实例缓冲扩容失败（{err}），本帧拒绝提交（将保留脏区重试）");
            self.force_full = true;
            return err.hresult_or(HRESULT_E_FAIL);
        }
        // 这里的容量始终是**真实缓冲容量**，`count` 由它夹紧，绝不会超出映射区。
        let capacity = self
            .pipeline
            .as_ref()
            .map(|p| p.instance_capacity)
            .unwrap_or(0);
        let (Some(pipeline), Some(rtv), Some(context), Some(swap_chain), Some(cached)) = (
            self.pipeline.as_ref(),
            self.rtv.as_ref(),
            self.context.as_ref(),
            self.swap_chain.as_ref(),
            self.cached.as_ref(),
        ) else {
            eprintln!("[y901] render 失败：GPU 状态在提交准备期间失效");
            self.force_full = true;
            return HRESULT_E_FAIL;
        };
        let Some(atlas) = self.atlas.as_ref() else {
            eprintln!("[y901] render 失败：atlas 在提交准备期间失效");
            self.force_full = true;
            return HRESULT_E_FAIL;
        };
        let layer_targets = self.layer_targets.as_slice();
        let backdrop = self.backdrop.as_ref();
        let blur_target = self.blur_target.as_ref();

        let (w, h) = (self.width as f32, self.height as f32);
        // padding.x 用作 ClearType gamma 指数（可用 Y901_GAMMA 覆盖，便于 A/B）
        let gamma = gamma_from_env();
        let globals = [w, h, gamma, 0.0];
        context
            .update_constant_buffer(&pipeline.constant_buffer, globals.as_ptr() as *const c_void);

        let count = instances.len().min(capacity);
        if let Some(a) = acc.as_deref_mut() {
            a.drawn = Some(count as u32);
        }
        // **绝不静默丢实例**：以前超出容量的部分直接被 `min()` 截掉，
        // 画面上表现为"后半帧的控件整体消失"，且没有任何日志可查（排查代价极高）。
        // 现在先尝试**扩容**（issue #7）；扩容失败则本帧显式失败并保留脏区。
        if instances.len() > count {
            eprintln!(
                "[y901] 实例数 {} 超过缓冲容量 {}，本帧拒绝提交（将保留脏区重试）。",
                instances.len(),
                capacity
            );
            self.force_full = true;
            return HRESULT_E_FAIL;
        }
        if count > 0 {
            let mapped = match context.map_discard(&pipeline.instance_buffer) {
                Ok(mapped) => mapped,
                Err(hr) => {
                    eprintln!(
                        "[y901] map_discard 失败：实例缓冲不可写（hr=0x{:08X}），本帧不提交",
                        hr as u32
                    );
                    self.force_full = true;
                    return hr;
                }
            };
            std::ptr::copy_nonoverlapping(
                instances.as_ptr() as *const u8,
                mapped.data as *mut u8,
                count * INSTANCE_SIZE,
            );
            context.unmap(&pipeline.instance_buffer);
        }

        // ---- 阶段 A：把 UI 画进自持 RT ----
        let full = RectI32 {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        // 多脏区只清各自区域，实例流只提交一次。
        //
        // CPU 侧已经在每个脏区的裁剪栈内生成对应实例，因此同一实例流直接
        // 画到整张 RT 不会越过所属脏区；旧实现却把整段实例流对每个脏区
        // 重复提交一遍，GPU 顶点处理量随脏区数量线性放大，scissor 只能
        // 减少片元工作。
        let force = std::mem::take(&mut self.force_full);
        // 直接借用脏区列表，不再每帧 `clone` 成临时 `Vec`；`force` / 空列表
        // 都走"整窗"单次绘制。列表只读，绘制期间不会被修改。
        let dirty = if force {
            None
        } else {
            self.dirty.as_deref().filter(|list| !list.is_empty())
        };
        let full_frame = dirty.is_none();
        // **只有统计开启时才提交/读取查询**：默认渲染路径不碰 timestamp query。
        // Begin 放在第一条清屏/绘制命令之前，区间覆盖 draw + blit，不含 Present。
        let gpu_timer = self.gpu_timer.as_ref();
        let gpu_started = if let Some(a) = acc.as_deref_mut() {
            // 设备丢失重试时两次调用共用累计器；每次尝试重新判定本段是否可信。
            a.gpu_failed = false;
            match gpu_timer {
                Some(timer) => {
                    timer.begin(context);
                    true
                }
                None => {
                    a.gpu_failed = true;
                    false
                }
            }
        } else {
            false
        };
        #[cfg(test)]
        let mut local_clear_draws = 0u32;
        let draw_stats = match dirty_submit_mode(dirty, self.dirty_preclipped) {
            DirtySubmitMode::Full => match draw_full_scene(
                context,
                pipeline,
                atlas,
                cached,
                layer_targets,
                backdrop,
                blur_target,
                count,
                batches,
                ops,
                &self.images,
                w,
                h,
            ) {
                Ok(stats) => stats,
                Err(hr) => return fail_frame(&mut self.force_full, "draw_scene", hr),
            },
            DirtySubmitMode::PreClippedStream => {
                let rects = dirty.unwrap_or(&[]);
                for &rect in rects {
                    let is_full = rect.left == 0
                        && rect.top == 0
                        && rect.right >= w as i32
                        && rect.bottom >= h as i32;
                    if let Err(hr) =
                        clear_scene_region(context, pipeline, cached, rect, is_full, w, h)
                    {
                        return fail_frame(&mut self.force_full, "clear_scene_region", hr);
                    }
                    #[cfg(test)]
                    if !is_full {
                        local_clear_draws = local_clear_draws.saturating_add(1);
                    }
                }
                // 所有脏区清完后只做一次完整实例流提交。每个实例的几何已按它
                // 所属脏区裁剪，批次顺序也保持不变，透明混合顺序不受影响。
                match draw_scene(
                    context,
                    pipeline,
                    atlas,
                    cached,
                    layer_targets,
                    backdrop,
                    blur_target,
                    count,
                    batches,
                    ops,
                    &self.images,
                    full,
                    w,
                    h,
                ) {
                    Ok(stats) => stats,
                    Err(hr) => return fail_frame(&mut self.force_full, "draw_scene", hr),
                }
            }
            DirtySubmitMode::PerRectScissor => {
                // 调用方没有承诺实例已预裁剪：保持旧语义，每块脏区各自
                // scissor 提交整段实例流，绝不让实例画到脏区外。
                let rects = dirty.unwrap_or(&[]);
                let mut total = DrawPassStats::default();
                for &rect in rects {
                    let is_full = rect.left == 0
                        && rect.top == 0
                        && rect.right >= w as i32
                        && rect.bottom >= h as i32;
                    if let Err(hr) =
                        clear_scene_region(context, pipeline, cached, rect, is_full, w, h)
                    {
                        return fail_frame(&mut self.force_full, "clear_scene_region", hr);
                    }
                    #[cfg(test)]
                    if !is_full {
                        local_clear_draws = local_clear_draws.saturating_add(1);
                    }
                    match draw_scene(
                        context,
                        pipeline,
                        atlas,
                        cached,
                        layer_targets,
                        backdrop,
                        blur_target,
                        count,
                        batches,
                        ops,
                        &self.images,
                        rect,
                        w,
                        h,
                    ) {
                        Ok(stats) => total.merge(stats),
                        Err(hr) => return fail_frame(&mut self.force_full, "draw_scene", hr),
                    }
                }
                total
            }
        };
        #[cfg(test)]
        {
            self.last_submit_probe = SubmitProbe {
                dirty_rects: dirty.map_or(1, |rects| rects.len() as u32),
                local_clear_draws,
                ui_draw_calls: draw_stats.calls,
                ui_instances_submitted: draw_stats.instances,
                image_draw_calls: draw_stats.image_calls,
                image_instances_submitted: draw_stats.image_instances,
                instance_buffer_updates: u32::from(count > 0),
                instance_upload_bytes: count.saturating_mul(INSTANCE_SIZE) as u64,
            };
        }
        #[cfg(not(test))]
        let _ = draw_stats;

        // ---- 阶段 B：自持 RT → 后备缓冲 ----
        if let Err(hr) = blit_cached(context, pipeline, cached, atlas, rtv, w, h) {
            return fail_frame(&mut self.force_full, "blit_cached", hr);
        }
        // 只排队 End，不在这里阻塞；读取放到 submit 计时收口之后。
        if gpu_started {
            if let Some(timer) = gpu_timer {
                timer.end(context);
            }
        }

        self.frames = self.frames.saturating_add(1);

        // ---- gamma A/B 自检（`Y901_GAMMA_AB=1`） ----
        //
        // 同一批实例、同一帧，分别用 gamma=1.0（不校正）与 gamma=1/2.2 画一次，
        // 打印平均亮度与亮像素占比 —— 用数据判断"发灰"是否修好，不依赖肉眼。
        if gamma_ab_enabled() && self.frames >= 2 {
            for g in [1.0f32, 1.0 / 2.2] {
                let globals = [w, h, g, 0.0];
                context.update_constant_buffer(
                    &pipeline.constant_buffer,
                    globals.as_ptr() as *const c_void,
                );
                if let Err(hr) = draw_full_scene(
                    context,
                    pipeline,
                    atlas,
                    cached,
                    layer_targets,
                    backdrop,
                    blur_target,
                    count,
                    batches,
                    ops,
                    &self.images,
                    w,
                    h,
                ) {
                    return fail_frame(&mut self.force_full, "gamma draw_scene", hr);
                }
                if let Err(hr) = blit_cached(context, pipeline, cached, atlas, rtv, w, h) {
                    return fail_frame(&mut self.force_full, "gamma blit_cached", hr);
                }
                if let Some((mean, bright)) = self.read_back_stats() {
                    eprintln!("[gamma] gamma={g:.4} mean_luma={mean:.4} bright={bright:.2}%");
                }
            }
            // 恢复本帧使用的 gamma
            let globals = [w, h, gamma, 0.0];
            context.update_constant_buffer(
                &pipeline.constant_buffer,
                globals.as_ptr() as *const c_void,
            );
            if let Err(hr) = draw_full_scene(
                context,
                pipeline,
                atlas,
                cached,
                layer_targets,
                backdrop,
                blur_target,
                count,
                batches,
                ops,
                &self.images,
                w,
                h,
            ) {
                return fail_frame(&mut self.force_full, "gamma restore draw_scene", hr);
            }
            if let Err(hr) = blit_cached(context, pipeline, cached, atlas, rtv, w, h) {
                return fail_frame(&mut self.force_full, "gamma restore blit_cached", hr);
            }
        }

        // ---- scissor 等价性自检（`Y901_SCISSOR_TEST=1`） ----
        //
        // 前提：上一帧已经是完整画面。此后用**同一批实例**只重画一个小矩形，
        // 结果应当与整窗重绘逐像素一致 —— 这验证"局部清屏 + scissor"没有破坏画面。
        if scissor_test_enabled() && self.frames >= 2 && full_frame {
            let before = self.read_back_hash();
            let small = RectI32 {
                left: 0,
                top: 0,
                right: (w as i32 / 4).max(1),
                bottom: (h as i32 / 4).max(1),
            };
            if let Err(hr) = clear_scene_region(context, pipeline, cached, small, false, w, h) {
                return fail_frame(&mut self.force_full, "scissor clear_scene_region", hr);
            }
            if let Err(hr) = draw_scene(
                context,
                pipeline,
                atlas,
                cached,
                layer_targets,
                backdrop,
                blur_target,
                count,
                batches,
                ops,
                &self.images,
                small,
                w,
                h,
            ) {
                return fail_frame(&mut self.force_full, "scissor draw_scene", hr);
            }
            if let Err(hr) = blit_cached(context, pipeline, cached, atlas, rtv, w, h) {
                return fail_frame(&mut self.force_full, "scissor blit_cached", hr);
            }
            let after = self.read_back_hash();
            match (before, after) {
                (Some(a), Some(b)) => eprintln!(
                    "[scissor] instances={count} full=0x{a:016x} partial=0x{b:016x} equal={}",
                    a == b
                ),
                _ => eprintln!("[scissor] 回读失败"),
            }
            // 自检会破坏画面：立刻用整帧重画一次恢复
            if let Err(hr) = draw_full_scene(
                context,
                pipeline,
                atlas,
                cached,
                layer_targets,
                backdrop,
                blur_target,
                count,
                batches,
                ops,
                &self.images,
                w,
                h,
            ) {
                return fail_frame(&mut self.force_full, "scissor restore draw_scene", hr);
            }
            if let Err(hr) = blit_cached(context, pipeline, cached, atlas, rtv, w, h) {
                return fail_frame(&mut self.force_full, "scissor restore blit_cached", hr);
            }
        }

        // ---- 快照验证（`Y901_SNAPSHOT=1` 时启用） ----
        //
        // 用**同一批实例**再画一遍，比较两次回读的像素哈希：
        // 相等 ⇒ 渲染路径确定（没有未初始化内存、没有时间依赖）。
        // 这是后续 scissor / ClearType 改动的回归探针。
        if snapshot_enabled() {
            let h1 = self.read_back_hash();
            // 重画一遍（同一份实例数据）。**必须走同一个 draw_scene**：
            // 旧实现直接 `draw_instances(count, 0)`，不经过批次循环，
            // 含图片的帧会被"图集着色器画图片实例"污染，hash 必然不等 —— 假红。
            if let Err(hr) = draw_full_scene(
                context,
                pipeline,
                atlas,
                cached,
                layer_targets,
                backdrop,
                blur_target,
                count,
                batches,
                ops,
                &self.images,
                w,
                h,
            ) {
                return fail_frame(&mut self.force_full, "snapshot draw_scene", hr);
            }
            if let Err(hr) = blit_cached(context, pipeline, cached, atlas, rtv, w, h) {
                return fail_frame(&mut self.force_full, "snapshot blit_cached", hr);
            }
            let h2 = self.read_back_hash();
            match (h1, h2) {
                (Some(a), Some(b)) => eprintln!(
                    "[snapshot] instances={count} hash1=0x{a:016x} hash2=0x{b:016x} equal={}",
                    a == b
                ),
                _ => eprintln!("[snapshot] 回读失败（staging/Map 返回 None）"),
            }
        }

        // 快照：必须在 present 之前回读（FLIP_DISCARD 之后后备缓冲内容未定义）。
        if self.snapshot_requested {
            self.snapshot = self.read_back_frame();
            self.snapshot_requested = false;
        }

        // ---- 提交段收口（到 present 调用**之前**为止）----
        // 这样 `backend_submit` 与 `present_blocking` 互斥：二者相加不会超过
        // `window.render` 的实际墙钟，第 2 阶段的 `backend_stage_sum` 断言继续成立。
        // **先停止 CPU 计时，再阻塞取 GPU 结果**：等待 GPU 完成的诊断开销不能
        // 记进 backend_submit，否则开启统计本身就会把提交阶段“测慢”。
        if let (Some(a), Some(t)) = (acc.as_deref_mut(), submit_start) {
            a.submit.add(t.elapsed());
        }
        if gpu_started {
            if let (Some(a), Some(timer)) = (acc.as_deref_mut(), gpu_timer) {
                match timer.read(context) {
                    Ok(elapsed) => a.gpu_execute.add(elapsed),
                    Err(err) => {
                        a.gpu_failed = true;
                        eprintln!("[y901] gpu_execute 读取失败：{err}");
                    }
                }
            }
        }

        // **无头模式**：渲染与回读照常做，但**不 Present**。
        //
        // 为什么需要它：CI 的 Windows runner 没有 GPU，只能走 WARP 软件设备；
        // 而 WARP 在这里的 `Present` 会返回 `DXGI_ERROR_DEVICE_REMOVED`（实测
        // 0x887A0005），把整条渲染路径判成失败 —— 尽管**像素已经在 present 之前
        // 回读好了**（上一段的 `read_back_frame`）。于是所有 GPU 用例只能 SKIP。
        //
        // 这个开关只给测试/CI 用：生产路径永远走真正的 Present，因为应用需要上屏。
        // 命名与 `Y901_SIMULATE_PRESENT_FAIL` 同一套约定（显式环境变量、OnceLock 缓存）。
        if headless_present_skipped() {
            return 0; // S_OK：本帧"已呈现"给回读，不呈现给屏幕
        }

        // ---- `present_blocking`：只覆盖这一个调用 ----
        let present_start = acc.as_ref().map(|_| std::time::Instant::now());
        let hr = swap_chain.present(sync_interval);
        if let (Some(a), Some(t)) = (acc.as_mut(), present_start) {
            a.present.add(t.elapsed());
        }
        hr
    }

    /// 请求在**下一帧 present 之前**回读像素。
    pub fn request_snapshot(&mut self) {
        self.snapshot_requested = true;
    }

    /// 取走上次快照的像素（BGRA）。
    pub fn take_snapshot(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        self.snapshot.take()
    }

    /// 仅测试：读取最近一次 render attempt 的提交摘要。
    #[cfg(test)]
    pub(crate) fn last_submit_probe(&self) -> SubmitProbe {
        self.last_submit_probe
    }

    /// 把后备缓冲回读成紧凑的 BGRA 像素（快照/亮度统计用）。
    ///
    /// 返回：`(pixels, width, height)`；staging 或 Map 失败时 `None`。
    /// 把后备缓冲回读成紧凑的 BGRA 像素（快照/像素数学验证用）。
    ///
    /// 返回：`(pixels, width, height)`；staging 或 Map 失败时 `None`。
    ///
    /// # Safety
    ///
    /// 必须在拥有窗口的线程上调用，且 `Gfx` 已初始化。
    pub unsafe fn read_back_pixels(&self) -> Option<(Vec<u8>, u32, u32)> {
        self.read_back_frame()
    }

    /// # Safety
    ///
    /// 内部编排：必须在 `Present` **之前**调用（后备缓冲仍有效），且内部使用的 staging texture 必须是
    /// `D3D11_USAGE_STAGING` + `CPU_ACCESS_READ`。
    /// 违反后果：`Present` 之后回读拿到空帧或上一帧；staging 配置错误时 `Map` 返回 null（本函数返回 `None`）。
    unsafe fn read_back_frame(&self) -> Option<(Vec<u8>, u32, u32)> {
        let debug = std::env::var_os("Y901_SNAPSHOT_DEBUG").is_some();
        let (Some(device), Some(context), Some(swap_chain)) = (
            self.device.as_ref(),
            self.context.as_ref(),
            self.swap_chain.as_ref(),
        ) else {
            if debug {
                eprintln!("[snapshot-debug] device/context/swap_chain 缺失");
            }
            return None;
        };
        let (w, h) = (self.width.max(1), self.height.max(1));
        let backbuffer = match swap_chain.back_buffer(0) {
            Ok(b) => b,
            Err(e) => {
                if debug {
                    eprintln!("[snapshot-debug] back_buffer(0) 失败: {e}");
                }
                return None;
            }
        };
        let desc = Texture2DDesc {
            width: w,
            height: h,
            mip_levels: 1,
            array_size: 1,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            sample_desc: SampleDesc {
                count: 1,
                quality: 0,
            },
            usage: D3D11_USAGE_STAGING,
            bind_flags: 0,
            cpu_access_flags: D3D11_CPU_ACCESS_READ,
            misc_flags: 0,
        };
        let staging = match device.create_texture_2d_empty(&desc) {
            Ok(t) => t,
            Err(e) => {
                if debug {
                    eprintln!("[snapshot-debug] staging 纹理创建失败: {e}");
                }
                return None;
            }
        };
        context.copy_resource(staging.as_ptr(), backbuffer.as_ptr());
        let mapped = match context.map_read(&staging) {
            Some(m) => m,
            None => {
                if debug {
                    eprintln!("[snapshot-debug] Map 失败（staging -> CPU）");
                }
                return None;
            }
        };
        let pitch = mapped.row_pitch as usize;
        let row_bytes = (w as usize) * 4;
        let base = mapped.data as *const u8;
        if base.is_null() {
            return None;
        }
        let mut out = Vec::with_capacity(row_bytes * h as usize);
        for y in 0..h as usize {
            let row = std::slice::from_raw_parts(base.add(y * pitch), row_bytes);
            out.extend_from_slice(row);
        }
        context.unmap_texture(&staging);
        Some((out, w, h))
    }

    /// 画面统计：`(平均亮度 0..1, 亮像素占比 %)`。
    ///
    /// 用途：客观比较 gamma 校正前后的字形浓淡（不需要肉眼）。
    ///
    /// # Safety
    ///
    /// 必须在拥有窗口的线程上调用，且 `Gfx` 已初始化；
    /// 内部会创建 staging 纹理并 `Map` 后备缓冲。
    pub unsafe fn read_back_stats(&self) -> Option<(f64, f64)> {
        let (px, w, h) = self.read_back_frame()?;
        if px.is_empty() {
            return None;
        }
        let mut sum = 0u64;
        let mut bright = 0u64;
        let mut n = 0u64;
        for chunk in px.chunks_exact(4) {
            let (b, g, r) = (chunk[0] as u64, chunk[1] as u64, chunk[2] as u64);
            let luma = (r * 299 + g * 587 + b * 114) / 1000;
            sum += luma;
            if r + g + b > 300 {
                bright += 1;
            }
            n += 1;
        }
        let _ = (w, h);
        Some((
            sum as f64 / n as f64 / 255.0,
            bright as f64 / n as f64 * 100.0,
        ))
    }

    /// 把交换链后备缓冲回读到 CPU，算 FNV-1a 哈希（快照验证与回归对比用）。
    ///
    /// 返回：`Some(hash)`；设备/staging 创建或 Map 失败时 `None`。
    /// 副作用：创建一个 staging 纹理并立即释放；只在开启快照时调用。
    ///
    /// # Safety
    ///
    /// 必须在拥有该窗口的线程上调用，且 `Gfx` 已初始化。
    unsafe fn read_back_hash(&self) -> Option<u64> {
        let (Some(device), Some(context), Some(swap_chain)) = (
            self.device.as_ref(),
            self.context.as_ref(),
            self.swap_chain.as_ref(),
        ) else {
            return None;
        };
        let (w, h) = (self.width.max(1), self.height.max(1));
        let backbuffer = swap_chain.back_buffer(0).ok()?;
        let desc = Texture2DDesc {
            width: w,
            height: h,
            mip_levels: 1,
            array_size: 1,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            sample_desc: SampleDesc {
                count: 1,
                quality: 0,
            },
            usage: D3D11_USAGE_STAGING,
            bind_flags: 0,
            cpu_access_flags: D3D11_CPU_ACCESS_READ,
            misc_flags: 0,
        };
        let staging = device.create_texture_2d_empty(&desc).ok()?;
        context.copy_resource(staging.as_ptr(), backbuffer.as_ptr());

        let mapped = context.map_read(&staging)?;
        let pitch = mapped.row_pitch as usize;
        let row_bytes = (w as usize) * 4;
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let base = mapped.data as *const u8;
        if base.is_null() {
            return None;
        }
        for y in 0..h as usize {
            let row = std::slice::from_raw_parts(base.add(y * pitch), row_bytes);
            for b in row {
                hash ^= *b as u64;
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        context.unmap_texture(&staging);
        Some(hash)
    }

    /// 设置本帧需要更新的矩形（`None` = 整窗）。
    ///
    /// 输入：`rect = (left, top, right, bottom)`，像素坐标，右/下开区间。
    /// 副作用：下一帧 `render` 会用它做 scissor + 局部清屏；`None` 时退化为整窗。
    /// 设置本帧脏区列表（`None` = 整窗）。
    ///
    /// 安全默认：局部帧按每块脏区分别清屏 + scissor 提交，调用方**不需要**
    /// 保证实例已按脏区预裁剪。这是低层 API 的兼容语义。
    ///
    /// 如果实例流确实已按脏区裁剪，可改用
    /// [`Self::set_dirty_bounds_preclipped`] 启用合并提交优化。
    pub fn set_dirty_bounds(&mut self, rects: Option<Vec<(i32, i32, i32, i32)>>) {
        self.dirty_preclipped = false;
        self.store_dirty_bounds(rects);
    }

    /// 设置本帧脏区，并声明实例流已由调用方按脏区预裁剪。
    ///
    /// 契约：每个实例的几何都必须落在所属脏区内（`UiTree::render` 通过
    /// `RenderCtx::push_clip` 保证）。满足时后端只对每块脏区清屏，然后以
    /// 整窗 scissor **提交一次**实例流；不满足时实例会画到脏区外。
    pub fn set_dirty_bounds_preclipped(&mut self, rects: Option<Vec<(i32, i32, i32, i32)>>) {
        self.dirty_preclipped = true;
        self.store_dirty_bounds(rects);
    }

    fn store_dirty_bounds(&mut self, rects: Option<Vec<(i32, i32, i32, i32)>>) {
        // 过滤空矩形；列表为空时归为"整窗"（呼叫方已通过 dirty.bounds 判断）
        self.dirty = rects.map(|v| {
            v.into_iter()
                .filter(|(l, t, r, b)| r > l && b > t)
                .map(|(l, t, r, b)| RectI32 {
                    left: l,
                    top: t,
                    right: r,
                    bottom: b,
                })
                .collect::<Vec<_>>()
        });
    }

    /// 确保自持 RT 存在且尺寸与窗口一致。
    ///
    /// 返回：`Ok(())` = 可用；`Err` = 设备未就绪或创建失败（调用方应放弃本帧）。
    /// 副作用：首次调用创建纹理 + RTV + SRV；`rebuild`/`resize` 会把它置空，下次自动重建。
    /// # Safety
    ///
    /// 只在**拥有该 HWND 的线程**上、且 `Gfx` 已完成初始化后调用：
    /// 内部直接解引用 vtable 与裸指针（交换链/设备/上下文），外部无法伪造这些前置条件。
    unsafe fn ensure_cached(&mut self) -> Result<(), GfxError> {
        if self.cached.is_some() {
            return Ok(());
        }
        let (Some(device), Some(swap_chain)) = (self.device.as_ref(), self.swap_chain.as_ref())
        else {
            return Err(GfxError::rebuild_required("gfx is not initialized"));
        };
        let (w, h) = (self.width.max(1), self.height.max(1));
        // 格式必须与交换链一致（B8G8R8A8），否则 blit 会出现通道错位。
        let desc = Texture2DDesc {
            width: w,
            height: h,
            mip_levels: 1,
            array_size: 1,
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            sample_desc: SampleDesc {
                count: 1,
                quality: 0,
            },
            usage: D3D11_USAGE_DEFAULT,
            bind_flags: D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let _ = swap_chain;
        let texture = device.create_texture_2d_empty(&desc)?;
        let rtv = device.create_render_target(&texture)?;
        let srv = device.create_shader_resource_view(&texture)?;
        self.cached = Some(CachedTarget {
            _texture: texture,
            rtv,
            srv,
        });
        // 新建的自持 RT 未初始化；即使本帧只收到局部脏区也必须先整帧清屏。
        self.force_full = true;
        Ok(())
    }

    /// 核心 GPU 资源是否完整可用。
    ///
    /// `cached` 是懒创建的，不算核心资源；`atlas` 只在有图集数据时才是必需项。
    pub fn is_ready(&self) -> bool {
        let core = self.device.is_some()
            && self.context.is_some()
            && self.swap_chain.is_some()
            && self.pipeline.is_some()
            && self.rtv.is_some()
            && self.width > 0
            && self.height > 0;
        core && (self.atlas_size == 0 || self.atlas.is_some())
    }

    /// 是否需要整套重建（创建失败、部分重建失败或设备丢失后为 true）。
    pub fn needs_rebuild(&self) -> bool {
        !self.is_ready()
    }

    /// 兼容旧调用点；语义已收紧为“核心资源不完整即 true”。
    pub fn is_empty(&self) -> bool {
        self.needs_rebuild()
    }

    /// GPU 侧图集纹理是否已创建。
    ///
    /// `rebuild()` 会释放纹理，必须重新 `update_atlas(.., reset=true, ..)` 才能恢复；
    /// `present` 前用 `debug_assert!` 校验这一点（否则采样到空纹理 = 整屏缺字）。
    pub fn has_atlas(&self) -> bool {
        self.atlas.is_some()
    }

    /// 失败的 HRESULT 是否表示设备被移除/重置。这类失败是**可恢复**的：重建后继续画；其它失败则应当上报。
    pub fn device_lost(hr: Hresult) -> bool {
        matches!(
            hr as u32,
            DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET
        )
    }

    /// `Present` 的返回是否表示窗口被遮挡。被遮挡时不必重画——这正是空闲时省 CPU 的一半来源。
    pub fn is_occluded(hr: Hresult) -> bool {
        hr as u32 == DXGI_STATUS_OCCLUDED
    }

    /// **实例缓冲的真实容量**（元素数，诊断用）。
    ///
    /// 为什么要有这个查询：容量现在挂在 `Pipeline` 上（与缓冲同生共死），
    /// 测试与诊断需要一条只读通道确认"扩容/重建之后容量与缓冲仍然一致"。
    pub fn instance_capacity(&self) -> usize {
        self.pipeline
            .as_ref()
            .map(|p| p.instance_capacity)
            .unwrap_or(INSTANCE_CAPACITY)
    }

    /// 调试诊断：当前存活的 COM 对象数（Release 构建恒为 0）。
    // 诊断 API：COM 泄漏计数，仅 `live_objects()` 测试与人工排查调用
    // 归类：诊断 API —— `live_objects` 供泄漏排查（debug 构建计数）
    #[allow(dead_code)] // 留给调试/诊断使用，主循环不调用
    pub fn live_objects() -> isize {
        #[cfg(debug_assertions)]
        {
            LIVE_OBJECTS.load(std::sync::atomic::Ordering::Relaxed)
        }
        #[cfg(not(debug_assertions))]
        {
            0
        }
    }
}

/// 是否**跳过 Present**（无头模式）。
///
/// 只给测试/CI 用：`Y901_HEADLESS=1` 时渲染与像素回读照常执行、只是不上屏。
/// 配合 [`force_warp`] 使用，就能在**没有 GPU 的 CI runner** 上真跑 GPU 用例
/// （WARP 的 `Present` 会返回 `DXGI_ERROR_DEVICE_REMOVED`，但快照在它之前就回读完了）。
///
/// 生产环境**永远**不要设这个变量：跳过 Present 意味着窗口不会更新。
fn headless_present_skipped() -> bool {
    static HEADLESS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HEADLESS.get_or_init(|| {
        matches!(
            std::env::var("Y901_HEADLESS").as_deref(),
            Ok("1") | Ok("true") | Ok("yes")
        )
    })
}

/// 是否**强制**走 WARP（软件光栅器）设备。
///
/// 为什么要有这个开关：GitHub 的 `windows-latest` runner 没有真实 GPU，于是
/// 所有 D3D 探针只能 `SKIP`，`gate.ps1` 还得用 `-SkipGpu` 才能绿 ——
/// 结果是**渲染路径在 CI 里从来没有被执行过**。
///
/// WARP 是微软的 D3D11 参考软件光栅器；只要它能建出交换链并回读像素，
/// 那些"必须真机"的用例就能在 CI 里真跑。设 `Y901_D3D_WARP=1` 即强制它，
/// 本机也能用同一条路径复现 CI 结果（否则本机会先命中真实硬件）。
fn force_warp() -> bool {
    matches!(
        std::env::var("Y901_D3D_WARP").as_deref(),
        Ok("1") | Ok("true") | Ok("yes")
    )
}

/// # Safety
///
/// 只在**拥有该 HWND 的线程**上、且 `Gfx` 已完成初始化后调用：
/// 内部直接解引用 vtable 与裸指针（交换链/设备/上下文），外部无法伪造这些前置条件。
unsafe fn create_device_and_swap_chain(
    hwnd: HWND,
    width: u32,
    height: u32,
) -> Result<(Device, Context, SwapChain), GfxError> {
    let desc = SwapChainDesc {
        buffer_desc: ModeDesc {
            width,
            height,
            refresh_rate: Rational {
                numerator: 0,
                denominator: 0,
            },
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            scanline_ordering: 0,
            scaling: 0,
        },
        sample_desc: SampleDesc {
            count: 1,
            quality: 0,
        },
        buffer_usage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        buffer_count: 2,
        output_window: hwnd,
        windowed: 1,
        swap_effect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        flags: 0,
    };

    let levels = [
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];

    let driver_types: &[u32] = if force_warp() {
        // 强制软件设备：CI 的 windows runner 没有真实 GPU，而 WARP 是 D3D11 的
        // 参考光栅器。能跑通就意味着 **GPU 用例不必再被 `-SkipGpu` 整体跳过**。
        &[D3D_DRIVER_TYPE_WARP]
    } else {
        &[D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP]
    };

    for &driver_type in driver_types {
        let mut device: *mut c_void = null_mut();
        let mut context: *mut c_void = null_mut();
        let mut swap_chain: *mut c_void = null_mut();
        let mut level = 0u32;

        let hr = D3D11CreateDeviceAndSwapChain(
            null_mut(),
            driver_type,
            null_mut(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            levels.as_ptr(),
            levels.len() as u32,
            D3D11_SDK_VERSION,
            &desc,
            &mut swap_chain,
            &mut device,
            &mut level,
            &mut context,
        );

        if hr >= 0 {
            if let (Some(device), Some(context), Some(swap_chain)) = (
                Device::from_raw(device),
                Context::from_raw(context),
                SwapChain::from_raw(swap_chain),
            ) {
                return Ok((device, context, swap_chain));
            }
            return Err(GfxError::message(
                "D3D11CreateDeviceAndSwapChain returned null objects",
            ));
        }

        if driver_type == D3D_DRIVER_TYPE_WARP {
            return Err(GfxError::hresult(
                "D3D11CreateDeviceAndSwapChain failed",
                hr,
            ));
        }
    }

    // 代码上永远到不了这里：循环体内每条路径要么 `return`、要么以
    // `driver_type == WARP` 为前提写入威胁；两轮循环后 `driver_type` 必为 WARP。
    // 保留一个**可报错的**出口，而不是 `unreachable!()`：一旦上面的循环被改动，
    // 这里会返回一个可诊断的 Err，而不是直接 panic 掉整个进程。
    debug_assert!(false, "device creation loop should have returned");
    Err(GfxError::message(
        "D3D11 device creation loop exited without a result",
    ))
}

// ---------------------------------------------------------------------------
// render 前置条件（纯函数，便于单测）
// ---------------------------------------------------------------------------

/// `render` 依赖的两条不变量：图集可用、尺寸非零。
///
/// * `atlas_ready`：纹理已创建，**或** 根本没有待上传的数据。
/// * `width` / `height`：交换链尺寸，必须 > 0。
///
/// 返回 `false` 表示 [`Gfx::render`] 的 `# Safety` 承诺被违反。
fn render_preconditions_ok(atlas_ready: bool, width: u32, height: u32) -> bool {
    atlas_ready && width > 0 && height > 0
}

#[cfg(test)]
mod env_cache_tests {
    use super::{
        debug_batches_on, gamma_ab_enabled, gamma_from_env, scissor_test_enabled, snapshot_enabled,
    };

    /// 缓存值必须与"直接读环境变量"逐位一致（语义不变的最直接证据）。
    ///
    /// 前提：本进程内没有任何代码修改这两个键 —— 仓库里唯一 `set_var` 的是
    /// `Y901_FONT`（见 `tests/font_3c_pixels.rs` 的 `EnvGuard`），与此无关。
    #[test]
    fn cached_debug_flag_matches_a_fresh_read() {
        let fresh = std::env::var_os("Y901_DEBUG_BATCHES").is_some();
        assert_eq!(
            debug_batches_on(),
            fresh,
            "缓存值必须与直接读取一致（Y901_DEBUG_BATCHES）"
        );
        // 再读一次：缓存必须稳定，不能每次重新读环境
        assert_eq!(debug_batches_on(), fresh);
    }

    /// `Y901_GAMMA`：缓存值的比特必须与**原表达式**的结果完全相同。
    ///
    /// 用 `to_bits()` 比较而不是 `==`：`NaN`/`-0.0` 在 `==` 下会给出误导结果，
    /// 而这两个值恰好是 `parse::<f32>()` 能接受、shader 也能收到的输入。
    #[test]
    fn cached_gamma_matches_a_fresh_parse() {
        let fresh = std::env::var("Y901_GAMMA")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(1.0 / 2.2);
        assert_eq!(
            gamma_from_env().to_bits(),
            fresh.to_bits(),
            "缓存值必须与原表达式逐位一致（Y901_GAMMA）"
        );
    }

    /// 三个渲染自检开关同样缓存；首次读取必须与直接读环境变量一致。
    #[test]
    fn cached_render_selftest_flags_match_fresh_reads() {
        assert_eq!(
            gamma_ab_enabled(),
            std::env::var_os("Y901_GAMMA_AB").is_some()
        );
        assert_eq!(
            scissor_test_enabled(),
            std::env::var_os("Y901_SCISSOR_TEST").is_some()
        );
        assert_eq!(
            snapshot_enabled(),
            std::env::var_os("Y901_SNAPSHOT").is_some()
        );
    }

    /// 微基准：`env` 直读 vs 缓存读取，以及"直读 + 解析"vs 缓存（gamma 的真实开销）。
    ///
    /// 跑法：
    /// ```text
    /// cargo test -p y901-backend-win32 --lib env_cache -- --ignored --nocapture
    /// ```
    /// 输出为 `ns/op`（每轮 100 万次，取 5 轮中位数），只在本机比较，不跨机器引用。
    #[test]
    #[ignore = "微基准：cargo test -p y901-backend-win32 --lib env_cache -- --ignored --nocapture"]
    fn bench_env_lookup_vs_cached() {
        use std::hint::black_box;
        use std::time::Instant;

        const N: usize = 1_000_000;
        let mut var_os_ns = Vec::with_capacity(5);
        let mut cached_flag_ns = Vec::with_capacity(5);
        let mut var_parse_ns = Vec::with_capacity(5);
        let mut cached_gamma_ns = Vec::with_capacity(5);

        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..N {
                black_box(std::env::var_os("Y901_DEBUG_BATCHES"));
            }
            var_os_ns.push(t.elapsed().as_nanos() as f64 / N as f64);

            let t = Instant::now();
            for _ in 0..N {
                black_box(debug_batches_on());
            }
            cached_flag_ns.push(t.elapsed().as_nanos() as f64 / N as f64);

            let t = Instant::now();
            for _ in 0..N {
                black_box(
                    std::env::var("Y901_GAMMA")
                        .ok()
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(1.0 / 2.2),
                );
            }
            var_parse_ns.push(t.elapsed().as_nanos() as f64 / N as f64);

            let t = Instant::now();
            for _ in 0..N {
                black_box(gamma_from_env());
            }
            cached_gamma_ns.push(t.elapsed().as_nanos() as f64 / N as f64);
        }

        // 补充一个"键确实存在"的对照：上面两次 `var_os/var("Y901_*")` 在未设置时
        // 走的是"找不到"快路径（不分配）；`PATH` 一定存在，能代表"设置了开关"的真实开销。
        let mut var_existing_ns = Vec::with_capacity(5);
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..N {
                black_box(std::env::var("PATH").is_ok());
            }
            var_existing_ns.push(t.elapsed().as_nanos() as f64 / N as f64);
        }

        fn median(v: &mut [f64]) -> f64 {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2]
        }
        let (a, b, c, d) = (
            median(&mut var_os_ns),
            median(&mut cached_flag_ns),
            median(&mut var_parse_ns),
            median(&mut cached_gamma_ns),
        );
        eprintln!(
            "[env-cache] Y901_DEBUG_BATCHES: var_os={a:.1}ns cached={b:.2}ns ({:.0}x)",
            a / b.max(f64::MIN_POSITIVE)
        );
        eprintln!(
            "[env-cache] Y901_GAMMA:        var+parse={c:.1}ns cached={d:.2}ns ({:.0}x)",
            c / d.max(f64::MIN_POSITIVE)
        );
        let e = median(&mut var_existing_ns);
        eprintln!("[env-cache] 对照（长值键 PATH，上界）: var={e:.1}ns");
        // 短值键：`OS` 在 Windows 上恒为 `Windows_NT`，与 `Y901_GAMMA=1` 同量级，
        // 是"开关确实被设置"时更贴近真实开销的对照。
        let mut var_short_ns = Vec::with_capacity(5);
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..N {
                black_box(std::env::var("OS").is_ok());
            }
            var_short_ns.push(t.elapsed().as_nanos() as f64 / N as f64);
        }
        let f = median(&mut var_short_ns);
        eprintln!(
            "[env-cache] 对照（短值键 OS，贴近 Y901_GAMMA=1）: var={f:.1}ns → 设为开时每帧/每脏区曾付这个量级"
        );
    }
}
#[cfg(test)]
mod render_guard_tests {
    use super::{render_preconditions_ok, rgba_atlas_subresource};

    #[test]
    fn rgba_atlas_subresource_uses_byte_pitches() {
        let pixels = vec![0u8; 7 * 7 * 4];
        let subresource = rgba_atlas_subresource(&pixels, 7);

        assert_eq!(subresource.data, pixels.as_ptr().cast());
        assert_eq!(subresource.row_pitch, 7 * 4);
        assert_eq!(subresource.slice_pitch, 7 * 7 * 4);
    }

    #[test]
    fn accepts_ready_atlas_with_nonzero_size() {
        assert!(render_preconditions_ok(true, 800, 600));
    }

    #[test]
    fn rejects_unsynced_atlas() {
        assert!(!render_preconditions_ok(false, 800, 600));
    }

    #[test]
    fn rejects_zero_size() {
        assert!(!render_preconditions_ok(true, 0, 600));
        assert!(!render_preconditions_ok(true, 800, 0));
    }

    #[test]
    fn rejects_everything_at_once() {
        assert!(!render_preconditions_ok(false, 0, 0));
    }
}

#[cfg(test)]
mod dirty_submit_mode_tests {
    use super::{dirty_submit_mode, DirtySubmitMode, RectI32};

    fn rect() -> RectI32 {
        RectI32 {
            left: 1,
            top: 2,
            right: 3,
            bottom: 4,
        }
    }

    #[test]
    fn full_frame_always_uses_one_full_pass() {
        assert_eq!(dirty_submit_mode(None, false), DirtySubmitMode::Full);
        assert_eq!(dirty_submit_mode(None, true), DirtySubmitMode::Full);
    }

    #[test]
    fn preclipped_partial_streams_are_consolidated() {
        let rects = [rect()];
        assert_eq!(
            dirty_submit_mode(Some(&rects), true),
            DirtySubmitMode::PreClippedStream
        );
    }

    #[test]
    fn unverified_partial_streams_fall_back_to_per_rect_scissor() {
        let rects = [rect()];
        assert_eq!(
            dirty_submit_mode(Some(&rects), false),
            DirtySubmitMode::PerRectScissor,
            "未声明预裁剪时必须保留逐脏区 scissor，不能静默画到脏区外"
        );
    }
}

#[cfg(test)]
mod render_failure_tests {
    use super::{
        checked_map_result, checked_resize_result, fail_frame, Buffer, BufferDesc, Context,
        ContextVtbl, Device, DeviceVtbl, Gfx, GfxError, Hresult, ImageTexture, MappedSubresource,
        SubmitProbe, SubresourceData, SwapChain, SwapChainVtbl, Texture2DDesc,
        DXGI_ERROR_DEVICE_REMOVED, HRESULT_E_FAIL,
    };
    use std::ffi::c_void;
    use std::ptr;

    fn uninitialized_gfx() -> Gfx {
        Gfx {
            atlas: None,
            atlas_data: Vec::new(),
            atlas_size: 0,
            pipeline: None,
            rtv: None,
            swap_chain: None,
            context: None,
            device: None,
            width: 320,
            height: 200,
            cached: None,
            layer_targets: Vec::new(),
            backdrop: None,
            blur_target: None,
            dirty: Some(vec![super::RectI32 {
                left: 0,
                top: 0,
                right: 16,
                bottom: 16,
            }]),
            dirty_preclipped: false,
            frames: 0,
            force_full: false,
            snapshot_requested: false,
            snapshot: None,
            images: std::collections::HashMap::new(),
            next_image: 0,
            images_pending_restore: false,
            gpu_timer: None,
            #[cfg(test)]
            last_submit_probe: SubmitProbe::default(),
        }
    }

    fn gfx_with_pending_image(device: Device, context: Context) -> Gfx {
        let mut gfx = uninitialized_gfx();
        gfx.device = Some(device);
        gfx.context = Some(context);
        gfx.images.insert(
            7,
            ImageTexture {
                texture: None,
                srv: None,
                width: 2,
                height: 2,
                refs: 1,
                rgba: vec![0x80; 2 * 2 * 4],
            },
        );
        gfx.images_pending_restore = true;
        gfx
    }

    #[test]
    fn dirty_bounds_defaults_to_the_safe_scissor_path() {
        let mut gfx = uninitialized_gfx();
        let rects = Some(vec![(0, 0, 16, 16)]);
        gfx.set_dirty_bounds(rects.clone());
        assert!(
            !gfx.dirty_preclipped,
            "未显式声明预裁剪时必须走逐脏区 scissor 兼容路径"
        );
        gfx.set_dirty_bounds_preclipped(rects);
        assert!(gfx.dirty_preclipped, "显式 opt-in 后合并提交才允许启用");
    }

    /// 只给测试用的 COM 对象骨架：第一个字段必须是 vtable 指针。
    #[repr(C)]
    struct MockCom {
        vtbl: *const usize,
    }

    fn dummy_slot() {}

    unsafe extern "system" fn mock_release(_: *mut c_void) -> u32 {
        0
    }

    /// 按目标 vtable 的实际字节布局分配槽位；只覆盖需要调用的函数。
    ///
    /// 这不是在模拟完整的 D3D ABI，而是让测试真正走到 `vtbl::<T>` 和
    /// 函数指针调用路径，而不是只测外部抽出的纯逻辑辅助函数。
    fn mock_vtable<T>(overrides: &[(usize, usize)]) -> (MockCom, Vec<usize>) {
        let word = std::mem::size_of::<usize>();
        assert_eq!(std::mem::size_of::<T>() % word, 0);
        let mut words = vec![dummy_slot as usize; std::mem::size_of::<T>() / word];
        // COM 的 Release 固定在第 3 个槽；测试对象 drop 时必须可回收。
        words[2] = mock_release as usize;
        for &(offset, function) in overrides {
            words[offset / word] = function;
        }
        let object = MockCom {
            vtbl: words.as_ptr(),
        };
        (object, words)
    }

    fn mock_unknown_object() -> (MockCom, Vec<usize>) {
        mock_vtable::<[usize; 3]>(&[])
    }

    #[test]
    fn missing_gpu_state_fails_closed_and_preserves_dirty_work() {
        let mut gfx = uninitialized_gfx();
        let hr = unsafe { gfx.render_batched_timed(&[], &[], 0, None) };
        assert_eq!(hr, HRESULT_E_FAIL, "内部渲染失败不得伪装成 S_OK");
        assert!(gfx.force_full, "失败后下一帧必须整窗重绘");
        assert_eq!(
            gfx.dirty.as_ref().map(Vec::len),
            Some(1),
            "失败不得消费待重绘区域"
        );
    }

    #[test]
    fn map_failure_is_an_explicit_error() {
        match checked_map_result(0, MappedSubresource::default()) {
            Err(hr) => assert_eq!(hr, HRESULT_E_FAIL),
            Ok(_) => panic!("Map 失败不能返回成功"),
        }
    }

    #[test]
    fn map_failure_preserves_device_lost_hresult() {
        let mapped = MappedSubresource {
            data: std::ptr::dangling_mut::<std::ffi::c_void>(),
            row_pitch: 16,
            depth_pitch: 0,
        };
        match checked_map_result(DXGI_ERROR_DEVICE_REMOVED as i32, mapped) {
            Err(hr) => assert_eq!(hr as u32, DXGI_ERROR_DEVICE_REMOVED),
            Ok(_) => panic!("设备丢失不能让 Map 返回成功"),
        }
        assert!(GfxError::hresult("Map", DXGI_ERROR_DEVICE_REMOVED as i32).is_device_lost());
    }

    #[test]
    fn resize_buffers_failure_preserves_original_hresult() {
        match checked_resize_result(DXGI_ERROR_DEVICE_REMOVED as i32) {
            Err(hr) => assert_eq!(hr as u32, DXGI_ERROR_DEVICE_REMOVED),
            Ok(()) => panic!("ResizeBuffers 的设备丢失不能被折叠成成功"),
        }
    }

    #[test]
    fn context_map_discard_real_vtable_call_preserves_driver_hresult() {
        unsafe extern "system" fn map_device_removed(
            _: *mut c_void,
            _: *mut c_void,
            _: u32,
            _: u32,
            _: u32,
            mapped: *mut MappedSubresource,
        ) -> Hresult {
            if !mapped.is_null() {
                (*mapped).data = ptr::null_mut();
            }
            DXGI_ERROR_DEVICE_REMOVED as i32
        }

        let (mut context_object, _context_vtable) = mock_vtable::<ContextVtbl>(&[(
            std::mem::offset_of!(ContextVtbl, map),
            map_device_removed as usize,
        )]);
        let (mut buffer_object, _buffer_vtable) = mock_unknown_object();
        let context =
            unsafe { Context::from_raw(&mut context_object as *mut MockCom as *mut c_void) }
                .expect("mock context");
        let buffer = unsafe { Buffer::from_raw(&mut buffer_object as *mut MockCom as *mut c_void) }
            .expect("mock buffer");

        match unsafe { context.map_discard(&buffer) } {
            Err(hr) => assert_eq!(hr as u32, DXGI_ERROR_DEVICE_REMOVED),
            Ok(_) => panic!("Map 真实调用失败不能返回成功"),
        }
    }

    #[test]
    fn swapchain_resize_real_vtable_call_preserves_device_lost() {
        unsafe extern "system" fn resize_device_removed(
            _: *mut c_void,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
        ) -> Hresult {
            DXGI_ERROR_DEVICE_REMOVED as i32
        }

        let (mut chain_object, _chain_vtable) = mock_vtable::<SwapChainVtbl>(&[(
            std::mem::offset_of!(SwapChainVtbl, resize_buffers),
            resize_device_removed as usize,
        )]);
        let chain =
            unsafe { SwapChain::from_raw(&mut chain_object as *mut MockCom as *mut c_void) }
                .expect("mock swapchain");
        match unsafe { chain.resize_buffers(640, 480) } {
            Err(error) => assert!(
                error.is_device_lost(),
                "ResizeBuffers 的设备丢失必须保留为可重建错误：{error}"
            ),
            Ok(()) => panic!("真实 ResizeBuffers 失败不能返回成功"),
        }
    }

    #[test]
    fn atlas_create_real_vtable_call_fails_without_publishing_partial_atlas() {
        unsafe extern "system" fn create_texture_device_removed(
            _: *mut c_void,
            _: *const Texture2DDesc,
            _: *const SubresourceData,
            out: *mut *mut c_void,
        ) -> Hresult {
            if !out.is_null() {
                *out = ptr::null_mut();
            }
            DXGI_ERROR_DEVICE_REMOVED as i32
        }

        let (mut device_object, _device_vtable) = mock_vtable::<DeviceVtbl>(&[(
            std::mem::offset_of!(DeviceVtbl, create_texture_2d),
            create_texture_device_removed as usize,
        )]);
        let device = unsafe { Device::from_raw(&mut device_object as *mut MockCom as *mut c_void) }
            .expect("mock device");
        let mut gfx = uninitialized_gfx();
        gfx.atlas_size = 2;
        gfx.atlas_data = vec![0x5A; 2 * 2 * 4];
        gfx.device = Some(device);

        let error = unsafe { gfx.create_atlas() }.expect_err("真实 CreateTexture2D 失败必须上报");
        assert!(
            error.to_string().contains("CreateTexture2D"),
            "错误必须来自真实 CreateTexture2D 路径：{error}"
        );
        assert!(
            error.is_device_lost(),
            "图集资源创建阶段也必须保留设备丢失 HRESULT：{error}"
        );
        assert!(gfx.atlas.is_none(), "失败时不得发布半成品图集");
    }

    #[test]
    fn image_restore_keeps_non_lost_failure_pending() {
        unsafe extern "system" fn create_texture_failed(
            _: *mut c_void,
            _: *const Texture2DDesc,
            _: *const SubresourceData,
            out: *mut *mut c_void,
        ) -> Hresult {
            if !out.is_null() {
                *out = ptr::null_mut();
            }
            HRESULT_E_FAIL
        }

        let (mut device_object, _device_vtable) = mock_vtable::<DeviceVtbl>(&[(
            std::mem::offset_of!(DeviceVtbl, create_texture_2d),
            create_texture_failed as usize,
        )]);
        let (mut context_object, _context_vtable) = mock_unknown_object();
        let device = unsafe { Device::from_raw(&mut device_object as *mut MockCom as *mut c_void) }
            .expect("mock device");
        let context =
            unsafe { Context::from_raw(&mut context_object as *mut MockCom as *mut c_void) }
                .expect("mock context");
        let mut gfx = gfx_with_pending_image(device, context);

        let restored = unsafe { gfx.restore_pending_images() };
        assert!(restored.is_ok(), "普通失败必须留给后续帧重试：{restored:?}");
        assert!(gfx.images_pending_restore, "普通失败必须保持 pending");
        let image = gfx.images.get(&7).expect("图片条目必须保留");
        assert!(
            image.texture.is_none() && image.srv.is_none(),
            "普通失败不得发布半成品句柄"
        );
    }

    #[test]
    fn image_restore_propagates_device_lost_without_publishing_handles() {
        unsafe extern "system" fn create_texture_device_removed(
            _: *mut c_void,
            _: *const Texture2DDesc,
            _: *const SubresourceData,
            out: *mut *mut c_void,
        ) -> Hresult {
            if !out.is_null() {
                *out = ptr::null_mut();
            }
            DXGI_ERROR_DEVICE_REMOVED as i32
        }

        let (mut device_object, _device_vtable) = mock_vtable::<DeviceVtbl>(&[(
            std::mem::offset_of!(DeviceVtbl, create_texture_2d),
            create_texture_device_removed as usize,
        )]);
        let (mut context_object, _context_vtable) = mock_unknown_object();
        let device = unsafe { Device::from_raw(&mut device_object as *mut MockCom as *mut c_void) }
            .expect("mock device");
        let context =
            unsafe { Context::from_raw(&mut context_object as *mut MockCom as *mut c_void) }
                .expect("mock context");
        let mut gfx = gfx_with_pending_image(device, context);

        let error =
            unsafe { gfx.restore_pending_images() }.expect_err("恢复期间设备丢失必须向上返回错误");
        assert!(error.is_device_lost(), "必须保留设备丢失 HRESULT：{error}");
        assert!(
            gfx.images_pending_restore,
            "设备丢失后必须保留 pending，等待整套重建"
        );
        let image = gfx.images.get(&7).expect("图片条目必须保留");
        assert!(
            image.texture.is_none() && image.srv.is_none(),
            "设备丢失时不得发布新设备的半成品句柄"
        );
    }

    #[test]
    fn cached_target_creation_preserves_device_lost() {
        unsafe extern "system" fn create_texture_device_removed(
            _: *mut c_void,
            _: *const Texture2DDesc,
            _: *const SubresourceData,
            out: *mut *mut c_void,
        ) -> Hresult {
            if !out.is_null() {
                *out = ptr::null_mut();
            }
            DXGI_ERROR_DEVICE_REMOVED as i32
        }

        let (mut device_object, _device_vtable) = mock_vtable::<DeviceVtbl>(&[(
            std::mem::offset_of!(DeviceVtbl, create_texture_2d),
            create_texture_device_removed as usize,
        )]);
        let (mut swap_chain_object, _swap_chain_vtable) = mock_vtable::<SwapChainVtbl>(&[]);
        let mut gfx = uninitialized_gfx();
        gfx.device = Some(
            unsafe { Device::from_raw(&mut device_object as *mut MockCom as *mut c_void) }
                .expect("mock device"),
        );
        gfx.swap_chain = Some(
            unsafe { SwapChain::from_raw(&mut swap_chain_object as *mut MockCom as *mut c_void) }
                .expect("mock swapchain"),
        );

        let error = unsafe { gfx.ensure_cached() }.expect_err("cached RT 创建失败必须上报");
        assert!(error.is_device_lost(), "不得吞掉设备丢失 HRESULT：{error}");
        assert!(gfx.cached.is_none(), "失败时不得发布半成品 cached RT");
    }

    #[test]
    fn layer_target_creation_preserves_device_lost() {
        unsafe extern "system" fn create_texture_device_removed(
            _: *mut c_void,
            _: *const Texture2DDesc,
            _: *const SubresourceData,
            out: *mut *mut c_void,
        ) -> Hresult {
            if !out.is_null() {
                *out = ptr::null_mut();
            }
            DXGI_ERROR_DEVICE_REMOVED as i32
        }

        let (mut device_object, _device_vtable) = mock_vtable::<DeviceVtbl>(&[(
            std::mem::offset_of!(DeviceVtbl, create_texture_2d),
            create_texture_device_removed as usize,
        )]);
        let mut gfx = uninitialized_gfx();
        gfx.device = Some(
            unsafe { Device::from_raw(&mut device_object as *mut MockCom as *mut c_void) }
                .expect("mock device"),
        );

        let error = unsafe { gfx.ensure_layer_targets(2) }.expect_err("图层目标创建失败必须上报");
        assert!(error.is_device_lost(), "不得吞掉设备丢失 HRESULT：{error}");
        assert!(
            gfx.layer_targets.is_empty(),
            "失败时不得发布半成品图层目标池"
        );
    }

    #[test]
    fn effect_target_creation_preserves_device_lost() {
        unsafe extern "system" fn create_texture_device_removed(
            _: *mut c_void,
            _: *const Texture2DDesc,
            _: *const SubresourceData,
            out: *mut *mut c_void,
        ) -> Hresult {
            if !out.is_null() {
                *out = ptr::null_mut();
            }
            DXGI_ERROR_DEVICE_REMOVED as i32
        }

        let (mut device_object, _device_vtable) = mock_vtable::<DeviceVtbl>(&[(
            std::mem::offset_of!(DeviceVtbl, create_texture_2d),
            create_texture_device_removed as usize,
        )]);
        let mut gfx = uninitialized_gfx();
        gfx.device = Some(
            unsafe { Device::from_raw(&mut device_object as *mut MockCom as *mut c_void) }
                .expect("mock device"),
        );

        let error =
            unsafe { gfx.ensure_effect_targets(true) }.expect_err("特效目标创建失败必须上报");
        assert!(error.is_device_lost(), "不得吞掉设备丢失 HRESULT：{error}");
        assert!(
            gfx.backdrop.is_none() && gfx.blur_target.is_none(),
            "失败时不得发布半成品 backdrop/blur 目标"
        );
    }

    #[test]
    fn instance_capacity_growth_preserves_device_lost() {
        unsafe extern "system" fn create_buffer_device_removed(
            _: *mut c_void,
            _: *const BufferDesc,
            _: *const SubresourceData,
            out: *mut *mut c_void,
        ) -> Hresult {
            if !out.is_null() {
                *out = ptr::null_mut();
            }
            DXGI_ERROR_DEVICE_REMOVED as i32
        }

        let (mut device_object, _device_vtable) = mock_vtable::<DeviceVtbl>(&[(
            std::mem::offset_of!(DeviceVtbl, create_buffer),
            create_buffer_device_removed as usize,
        )]);
        let mut gfx = uninitialized_gfx();
        gfx.device = Some(
            unsafe { Device::from_raw(&mut device_object as *mut MockCom as *mut c_void) }
                .expect("mock device"),
        );

        let error =
            unsafe { gfx.ensure_instance_capacity(1) }.expect_err("实例缓冲扩容失败必须上报");
        assert!(error.is_device_lost(), "不得吞掉设备丢失 HRESULT：{error}");
        assert!(gfx.pipeline.is_none(), "失败时不得发布半成品管线状态");
    }

    #[test]
    fn render_error_fallback_only_applies_to_non_hresult_failures() {
        let lost = GfxError::hresult("CreateTexture2D failed", DXGI_ERROR_DEVICE_REMOVED as i32);
        assert_eq!(
            lost.hresult_or(HRESULT_E_FAIL),
            DXGI_ERROR_DEVICE_REMOVED as i32
        );
        assert_eq!(
            GfxError::message("incomplete state").hresult_or(HRESULT_E_FAIL),
            HRESULT_E_FAIL
        );
    }

    #[test]
    fn failed_stage_requests_a_full_redraw() {
        let mut force_full = false;
        let hr = fail_frame(&mut force_full, "blit_cached", HRESULT_E_FAIL);
        assert_eq!(hr, HRESULT_E_FAIL);
        assert!(force_full, "失败帧必须安排整窗重绘，不能丢掉重试机会");
    }

    #[test]
    fn resize_failure_keeps_old_dimensions_and_requests_full_redraw() {
        let mut gfx = uninitialized_gfx();
        let error = unsafe { gfx.resize(640, 480) }.expect_err("未初始化 Gfx 必须拒绝 resize");
        assert!(error.contains("核心资源"), "{error}");
        assert_eq!((gfx.width, gfx.height), (320, 200), "失败不得推进尺寸");
        assert!(gfx.force_full, "失败后必须安排整窗重绘/重试");
        assert!(gfx.needs_rebuild(), "核心资源缺失时必须要求重建");
        let error = unsafe { gfx.resize(320, 200) }.expect_err("同尺寸但核心资源缺失不得返回成功");
        assert!(error.contains("重建"), "{error}");
        assert_eq!((gfx.width, gfx.height), (320, 200), "失败不得推进尺寸");
    }
}

#[cfg(test)]
mod pipeline_capacity_tests {
    /// **容量必须在建管线时初始化**（且只在 `Pipeline` 里）。
    ///
    /// 背景（2026-11-27 实测）：旧实现把容量存在 `Gfx` 上，`rebuild()` 重建管线后
    /// 忘了重置 —— 下一帧 `ensure_instance_capacity()` 认为"还够大"直接返回，
    /// `Map` 之后的 `copy_nonoverlapping` 写过了映射区尾部。WARP 上稳定
    /// `STATUS_HEAP_CORRUPTION`（0xc0000374），真实 GPU 上则是驱动内存被踩。
    ///
    /// 为什么用源码守卫：这条路径需要真 GPU（`rebuild` 走设备重建），CI 跑不到。
    /// 删掉 `instance_capacity: INSTANCE_CAPACITY` 这一行会让本用例立刻红。
    #[test]
    fn create_pipeline_initialises_the_capacity_with_the_buffer() {
        let src = include_str!("d3d11.rs");
        let start = src
            .find("fn create_pipeline")
            .expect("create_pipeline 存在");
        let rest = &src[start..];
        let end = rest[1..].find("\nfn ").map(|i| i + 1).unwrap_or(rest.len());
        let body = &rest[..end];
        assert!(
            body.contains("instance_capacity: INSTANCE_CAPACITY"),
            "建管线时必须同时初始化容量；否则扩容后重建会让容量与缓冲不一致：\n{body}"
        );
        assert!(
            !body.contains("byte_width: (INSTANCE_CAPACITY * INSTANCE_SIZE) as u32\n        ."),
            "（提示）容量与缓冲的尺寸必须用同一个常量推导"
        );
        // 容量不能再挂在 `Gfx` 上（两处各记一份 = 必然会漂移）。
        let gfx_start = src.find("pub struct Gfx {").expect("Gfx 结构存在");
        let gfx_rest = &src[gfx_start..];
        let gfx_end = gfx_rest.find("\n}").expect("结构体结束");
        assert!(
            !gfx_rest[..gfx_end].contains("instance_capacity"),
            "容量必须由 `Pipeline` 独占持有，`Gfx` 上不得再存一份"
        );
    }
}

#[cfg(test)]
mod device_object_lifetime_tests {
    /// **重建设备必须扔掉所有"由设备创建"的对象**。
    ///
    /// 这条用例抓的是这一类 bug 的共性：某个 `Gfx` 字段持有设备对象，但
    /// `rebuild()` 忘了清它 —— 重建之后还拿旧设备的指针去绑定新上下文。
    /// 已发生过两次：
    /// 1. 实例缓冲容量（`Gfx` 上记一份、`Pipeline` 里有缓冲）→ 写过界 →
    ///    WARP 上 `STATUS_HEAP_CORRUPTION`；
    /// 2. 图片纹理表 `images`（漏了）→ 设备丢失后一直用外设备 SRV。
    ///
    /// 为什么用源码守卫而不是行为测试：真要触发设备丢失需要拔显卡/驱动更新，
    /// CI 与开发机都造不出来。这里改成"结构断言 + 源码断言"：
    /// `rebuild` 的方法体里必须出现每个设备对象字段的清理语句。
    #[test]
    fn rebuild_resets_every_device_owned_field() {
        let src = include_str!("d3d11.rs");
        let start = src
            .find("pub(crate) unsafe fn rebuild_typed(")
            .expect("Gfx::rebuild_typed 存在");
        let rest = &src[start..];
        let end = rest[1..]
            .find("\n    /// # Safety")
            .map(|i| i + 1)
            .unwrap_or(rest.len());
        let body = &rest[..end];

        // 每个设备对象字段都必须被显式清掉。
        for field in [
            "self.atlas = None",
            "self.pipeline = None",
            "self.cached = None",
            "self.layer_targets.clear()",
            "self.backdrop = None",
            "self.blur_target = None",
            "self.rtv = None",
            "self.swap_chain = None",
            "self.context = None",
            "self.device = None",
        ] {
            assert!(
                body.contains(field),
                "rebuild 必须清掉设备对象 `{field}`；漏一个就会在重建后绑定旧设备的指针"
            );
        }
        // 图片纹理：必须释放旧设备的 GPU 句柄，但要保留 CPU 阴影/引用计数，
        // 让控件缓存的 TextureId 在重建后仍然有效。
        assert!(
            body.contains("image.drop_gpu()"),
            "rebuild 必须释放图片纹理的旧设备 GPU 句柄：\n{body}"
        );
        assert!(
            !body.contains("self.images.clear()"),
            "rebuild 不能清空 `images`：控件仍缓存原 TextureId，清空会导致图片永久消失"
        );
        // 图集要由 CPU 侧数据重建（不是清空了事）。
        assert!(
            body.contains("Self::build_atlas_for"),
            "rebuild 必须从 CPU 侧图集数据重建纹理，否则整屏缺字"
        );
        let atlas_created = body
            .find("Self::build_atlas_for")
            .expect("rebuild 必须先构造图集");
        let first_publish = body
            .find("self.pipeline = Some(pipeline)")
            .expect("rebuild 必须发布 pipeline");
        assert!(
            atlas_created < first_publish,
            "所有核心资源（含图集）必须在第一次发布前构造完成"
        );
        let restore = body
            .find("Self::stage_pending_image_restores")
            .expect("rebuild 必须在新设备上暂存恢复图片纹理");
        assert!(
            restore < first_publish,
            "图片纹理恢复必须在核心资源发布前完成，设备丢失时才能不发布半套状态"
        );
        assert!(
            body.contains("self.images_pending_restore = images_pending_restore"),
            "rebuild 必须把图片恢复的 pending 结果发布回 Gfx"
        );
        let attach = body
            .find("image.texture = Some(texture)")
            .expect("rebuild 必须把暂存句柄装回图片表");
        assert!(
            first_publish < attach,
            "图片 GPU 句柄只能在核心资源发布后装回"
        );
        assert!(
            body.contains("self.gpu_timer = None"),
            "rebuild 必须释放旧设备的 timestamp 查询对象"
        );
        assert!(
            body.contains("GpuTimer::new(&device)"),
            "rebuild 必须在新设备上重建 timestamp 查询对象"
        );
    }
}

#[cfg(test)]
mod gpu_layer_tests {
    use super::{
        layer_blend_supported, layer_blur_instance, layer_composite_instance,
        layer_composite_instance_full, layer_composite_supported, layer_scissor, rect_scissor,
        validate_layer_composite_resources, validate_layer_ops, GpuLayer, GpuLayerComposite,
        GpuRenderOp, ImageTexture, RectI32, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
        DXGI_FORMAT_B8G8R8A8_UNORM, MAX_LAYER_DEPTH, SHADER_SOURCE,
    };
    use y901_render::GpuBatch;
    use y901_ui::image::TextureId;
    use y901_ui::{Affine2D, BlendMode, LayerMask, MaskMode, Rect};

    fn outer_layer() -> GpuLayer {
        GpuLayer {
            start: 0,
            end: 2,
            bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
            opacity: 0.5,
            depth: 0,
        }
    }

    fn inner_layer() -> GpuLayer {
        GpuLayer {
            start: 1,
            end: 2,
            bounds: Rect::new(10.0, 10.0, 50.0, 50.0),
            opacity: 0.25,
            depth: 1,
        }
    }

    fn valid_nested_ops() -> Vec<GpuRenderOp> {
        let outer = outer_layer();
        let inner = inner_layer();
        vec![
            GpuRenderOp::BeginLayer(outer),
            GpuRenderOp::Draw(GpuBatch {
                start: 0,
                count: 1,
                image: None,
            }),
            GpuRenderOp::BeginLayer(inner),
            GpuRenderOp::Draw(GpuBatch {
                start: 1,
                count: 1,
                image: Some(7),
            }),
            GpuRenderOp::EndLayer(inner),
            GpuRenderOp::EndLayer(outer),
        ]
    }

    #[test]
    fn layer_composite_quad_keeps_top_left_uv_and_applies_opacity_once() {
        let layer = GpuLayer {
            start: 0,
            end: 1,
            bounds: Rect::new(10.0, 20.0, 100.0, 50.0),
            opacity: 0.25,
            depth: 0,
        };
        let instance = layer_composite_instance(&layer, 320.0, 200.0);
        assert_eq!(instance.pos, [10.0, 20.0]);
        assert_eq!(instance.size, [100.0, 50.0]);
        assert_eq!(
            instance.uv_rect,
            [10.0 / 320.0, 20.0 / 200.0, 110.0 / 320.0, 70.0 / 200.0,],
            "D3D11 不用翻转 V，左上角直接采样离屏纹理左上角"
        );
        assert_eq!(instance.color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(
            instance.params[3], 0.25,
            "组透明度只能在 ps_layer 合成时乘一次"
        );

        let mut nan = layer;
        nan.opacity = f32::NAN;
        assert_eq!(layer_composite_instance(&nan, 320.0, 200.0).params[3], 0.0);
        let mut clamped = layer;
        clamped.opacity = 4.0;
        assert_eq!(
            layer_composite_instance(&clamped, 320.0, 200.0).params[3],
            1.0
        );
    }

    #[test]
    fn layer_scissor_intersects_parent_and_clamps_to_viewport() {
        let layer = GpuLayer {
            start: 0,
            end: 1,
            bounds: Rect::new(10.2, 20.2, 100.0, 50.0),
            opacity: 1.0,
            depth: 0,
        };
        let parent = RectI32 {
            left: 0,
            top: 0,
            right: 80,
            bottom: 100,
        };
        let scissor = layer_scissor(&layer, parent, 320.0, 200.0);
        assert_eq!(
            (scissor.left, scissor.top, scissor.right, scissor.bottom),
            (10, 20, 80, 71)
        );

        let outside = GpuLayer {
            bounds: Rect::new(130.0, 0.0, 20.0, 20.0),
            ..layer
        };
        let empty = layer_scissor(&outside, parent, 320.0, 200.0);
        assert_eq!(
            (empty.left, empty.top, empty.right, empty.bottom),
            (0, 0, 0, 0)
        );

        let full = RectI32 {
            left: 0,
            top: 0,
            right: 320,
            bottom: 200,
        };
        let clipped = layer_scissor(
            &GpuLayer {
                bounds: Rect::new(-5.0, -8.0, 400.0, 300.0),
                ..layer
            },
            full,
            320.0,
            200.0,
        );
        assert_eq!(
            (clipped.left, clipped.top, clipped.right, clipped.bottom),
            (0, 0, 320, 200)
        );
    }

    #[test]
    fn layer_plan_validation_accepts_nesting_and_rejects_malformed_ops() {
        let ops = valid_nested_ops();
        assert_eq!(validate_layer_ops(2, &ops, 320.0, 200.0), Ok(2));
        assert_eq!(validate_layer_ops(0, &[], 320.0, 200.0), Ok(0));
        assert_eq!(
            validate_layer_ops(1, &[], 320.0, 200.0),
            Err("绘制指令未覆盖全部实例")
        );

        let mut bad_depth = ops.clone();
        bad_depth[0] = GpuRenderOp::BeginLayer(GpuLayer {
            depth: 1,
            ..outer_layer()
        });
        assert_eq!(
            validate_layer_ops(2, &bad_depth, 320.0, 200.0),
            Err("图层开始深度与嵌套栈不一致")
        );

        let missing_end = &ops[..ops.len() - 1];
        assert_eq!(
            validate_layer_ops(2, missing_end, 320.0, 200.0),
            Err("图层指令在帧末仍未闭合")
        );

        let mut mismatched_end = ops.clone();
        mismatched_end[4] = GpuRenderOp::EndLayer(outer_layer());
        assert_eq!(
            validate_layer_ops(2, &mismatched_end, 320.0, 200.0),
            Err("图层结束指令与栈顶不匹配")
        );

        let mut non_finite = ops.clone();
        non_finite[0] = GpuRenderOp::BeginLayer(GpuLayer {
            bounds: Rect::new(f32::NAN, 0.0, 10.0, 10.0),
            ..outer_layer()
        });
        assert_eq!(
            validate_layer_ops(2, &non_finite, 320.0, 200.0),
            Err("图层边界无效或越出视口")
        );

        let mut outside = ops.clone();
        outside[0] = GpuRenderOp::BeginLayer(GpuLayer {
            bounds: Rect::new(310.0, 0.0, 20.0, 10.0),
            ..outer_layer()
        });
        assert_eq!(
            validate_layer_ops(2, &outside, 320.0, 200.0),
            Err("图层边界无效或越出视口")
        );

        let gap = vec![GpuRenderOp::Draw(GpuBatch {
            start: 1,
            count: 1,
            image: None,
        })];
        assert_eq!(
            validate_layer_ops(2, &gap, 320.0, 200.0),
            Err("绘制批次未连续覆盖实例流")
        );

        let too_deep = GpuRenderOp::BeginLayer(GpuLayer {
            depth: MAX_LAYER_DEPTH as u16,
            ..outer_layer()
        });
        assert_eq!(
            validate_layer_ops(1, &[too_deep], 320.0, 200.0),
            Err("图层深度超过上限")
        );
    }

    #[test]
    fn layer_plan_validation_accepts_supported_add_composite() {
        let mut ops = valid_nested_ops();
        ops[4] = GpuRenderOp::EndLayerWithBlend(inner_layer(), BlendMode::Add);
        assert_eq!(validate_layer_ops(2, &ops, 320.0, 200.0), Ok(2));
        assert!(layer_blend_supported(BlendMode::Normal));
        assert!(layer_blend_supported(BlendMode::Add));
    }

    #[test]
    fn add_blend_state_uses_one_one_and_layer_composite_restores_normal() {
        let src = include_str!("d3d11.rs");
        let start = src
            .find("let mut blend_add_desc = BlendDesc::default();")
            .expect("add blend state 定义存在");
        let rest = &src[start..];
        let end = rest
            .find("let blend_add = device.create_blend_state(&blend_add_desc)?;")
            .expect("add blend state 创建存在");
        let body = &rest[..end];
        for required in [
            "add_target.src_blend = D3D11_BLEND_ONE;",
            "add_target.dest_blend = D3D11_BLEND_ONE;",
            "add_target.blend_op = D3D11_BLEND_OP_ADD;",
            "add_target.src_blend_alpha = D3D11_BLEND_ONE;",
            "add_target.dest_blend_alpha = D3D11_BLEND_ONE;",
            "add_target.blend_op_alpha = D3D11_BLEND_OP_ADD;",
        ] {
            assert!(body.contains(required), "Add blend state 缺少：{required}");
        }

        let draw_start = src
            .find("unsafe fn draw_layered_scene(")
            .expect("draw_layered_scene 存在");
        let draw = &src[draw_start..];
        for required in [
            "GpuRenderOp::EndLayerWithBlend(layer, blend)",
            "BlendMode::Add => &pipeline.blend_add",
            "context.set_blend_state(blend_state);",
            "context.set_blend_state(&pipeline.blend);",
        ] {
            assert!(draw.contains(required), "图层合成混合状态缺少：{required}");
        }
    }

    #[test]
    fn general_layer_composite_encodes_inverse_transform_mask_blend_and_opacity() {
        let layer = GpuLayer {
            start: 0,
            end: 1,
            bounds: Rect::new(10.0, 20.0, 100.0, 50.0),
            opacity: 0.25,
            depth: 0,
        };
        let transform = Affine2D::new(0.0, 2.0, -0.5, 0.0, 10.0, 20.0);
        let mask = LayerMask::new(
            TextureId(7),
            MaskMode::Luminance,
            true,
            Rect::new(2.0, 3.0, 40.0, 30.0),
        );
        let composite = GpuLayerComposite {
            blend: BlendMode::Multiply,
            mask: Some(mask),
            transform: Some(transform),
            output_bounds: Rect::new(14.0, 18.0, 100.0, 50.0),
            blur: 2.0,
        };
        assert!(layer_composite_supported(&composite, 320.0, 200.0));

        let instance =
            layer_composite_instance_full(&layer, &composite, 320.0, 200.0).expect("有效实例");
        assert_eq!(instance.pos, [14.0, 18.0]);
        assert_eq!(instance.size, [100.0, 50.0]);
        assert_eq!(
            instance.uv_rect,
            [14.0 / 320.0, 18.0 / 200.0, 114.0 / 320.0, 68.0 / 200.0]
        );
        assert_eq!(instance.color, [0.0, -2.0, 0.5, 0.0]);
        assert_eq!(instance.color_end, [2.0, 3.0, 40.0, 30.0]);
        assert_eq!(instance.gradient, [-10.0, 20.0, 2.0, 1.0]);
        assert_eq!(instance.params, [0.0, 1.0, 0.0, 0.25]);

        let scissor = rect_scissor(
            composite.output_bounds,
            RectI32 {
                left: 0,
                top: 0,
                right: 60,
                bottom: 50,
            },
            320.0,
            200.0,
        );
        assert_eq!(
            (scissor.left, scissor.top, scissor.right, scissor.bottom),
            (14, 18, 60, 50)
        );
    }

    #[test]
    fn blur_instance_uses_full_viewport_quad_and_axis_kernel_parameters() {
        let instance = layer_blur_instance([1.0, 0.0], 2.0, 0.1875, 320.0, 200.0);
        assert_eq!(instance.pos, [0.0, 0.0]);
        assert_eq!(instance.size, [320.0, 200.0]);
        assert_eq!(instance.uv_rect, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(instance.gradient, [1.0, 0.0, 2.0, 0.1875]);
        assert_eq!(instance.params, [0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn layer_plan_validation_rejects_invalid_general_composite_fields() {
        let valid = GpuLayerComposite {
            blend: BlendMode::Screen,
            mask: None,
            transform: None,
            output_bounds: Rect::new(10.0, 10.0, 50.0, 50.0),
            blur: 0.0,
        };
        let mut ops = valid_nested_ops();
        ops[4] = GpuRenderOp::EndLayerWithComposite(inner_layer(), valid);
        assert_eq!(validate_layer_ops(2, &ops, 320.0, 200.0), Ok(2));

        let cases = [
            GpuLayerComposite {
                blur: f32::NAN,
                ..valid
            },
            GpuLayerComposite {
                blur: -1.0,
                ..valid
            },
            GpuLayerComposite {
                output_bounds: Rect::new(310.0, 0.0, 20.0, 10.0),
                ..valid
            },
            GpuLayerComposite {
                transform: Some(Affine2D::scale(0.0, 1.0)),
                ..valid
            },
            GpuLayerComposite {
                mask: Some(LayerMask::new(
                    TextureId::INVALID,
                    MaskMode::Alpha,
                    false,
                    Rect::new(0.0, 0.0, 10.0, 10.0),
                )),
                ..valid
            },
        ];
        for bad in cases {
            assert!(!layer_composite_supported(&bad, 320.0, 200.0));
            ops[4] = GpuRenderOp::EndLayerWithComposite(inner_layer(), bad);
            assert_eq!(
                validate_layer_ops(2, &ops, 320.0, 200.0),
                Err("图层通用合成参数无效")
            );
        }
    }

    #[test]
    fn composite_resource_validation_rejects_missing_mask_srv_before_any_pass() {
        let mask = LayerMask::new(
            TextureId(42),
            MaskMode::Alpha,
            false,
            Rect::new(0.0, 0.0, 20.0, 20.0),
        );
        let masked = GpuLayerComposite {
            blend: BlendMode::Screen,
            mask: Some(mask),
            transform: None,
            output_bounds: Rect::new(10.0, 10.0, 50.0, 50.0),
            blur: 2.0,
        };
        let mut ops = valid_nested_ops();
        ops[4] = GpuRenderOp::EndLayerWithComposite(inner_layer(), masked);

        let images = std::collections::HashMap::new();
        assert_eq!(
            validate_layer_composite_resources(&ops, &images),
            Err("图层遮罩纹理缺失"),
            "纹理表完全没有遮罩条目时必须在前置校验失败"
        );

        let mut images = std::collections::HashMap::new();
        images.insert(
            42,
            ImageTexture {
                texture: None,
                srv: None,
                width: 1,
                height: 1,
                refs: 1,
                rgba: Vec::new(),
            },
        );
        assert_eq!(
            validate_layer_composite_resources(&ops, &images),
            Err("图层遮罩纹理缺失"),
            "设备丢失后只保留 CPU 阴影的图片不能作为已绑定遮罩 SRV"
        );

        let mut plain = valid_nested_ops();
        plain[4] = GpuRenderOp::EndLayerWithComposite(
            inner_layer(),
            GpuLayerComposite {
                blend: BlendMode::Screen,
                mask: None,
                transform: None,
                output_bounds: Rect::new(10.0, 10.0, 50.0, 50.0),
                blur: 2.0,
            },
        );
        assert_eq!(
            validate_layer_composite_resources(&plain, &std::collections::HashMap::new()),
            Ok(())
        );
    }

    #[test]
    fn ps_layer_samples_premultiplied_target_and_scales_opacity_once() {
        let start = SHADER_SOURCE
            .find("float4 ps_layer")
            .expect("ps_layer 存在");
        let rest = &SHADER_SOURCE[start..];
        let end = rest.find("float4 ps_blit").expect("ps_blit 紧随 ps_layer");
        let body = &rest[..end];
        assert!(
            body.contains("image_texture.Sample(atlas_sampler, input.uv)"),
            "ps_layer 必须采样当前绑定的离屏图层纹理"
        );
        assert_eq!(
            body.matches("input.params.w").count(),
            1,
            "组透明度只能在预乘图层样本上乘一次"
        );
        assert!(body.contains("* input.params.w;"));
    }

    #[test]
    fn ps_image_uses_explicit_mip_lod_and_shared_cpu_chain() {
        let start = SHADER_SOURCE
            .find("float4 ps_image")
            .expect("ps_image 存在");
        let rest = &SHADER_SOURCE[start..];
        let end = rest
            .find("float4 ps_layer")
            .expect("ps_layer 紧随 ps_image");
        let body = &rest[..end];
        assert!(
            body.contains("image_texture.SampleLevel(atlas_sampler, input.uv, input.gradient.x)"),
            "图片着色器必须按实例 gradient.x 采离散 mip，不能依赖硬件自动 LOD"
        );

        let src = include_str!("d3d11.rs");
        assert!(src.contains("let mip_levels = y901_render::mip::full_rgba_mip_levels("));
        assert!(
            src.contains("mip_levels: 1 + mip_levels.len() as u32,"),
            "纹理描述必须声明 L0 加完整降采样链的总级数"
        );
        let production = src
            .split("#[cfg(test)]")
            .next()
            .expect("d3d11.rs 在测试模块前应有生产代码");
        assert!(
            !production.contains("fn downsample_2x2("),
            "后端不得保留与共享 mip 实现分叉的本地降采样副本"
        );
    }

    #[test]
    fn layered_render_uses_same_ops_for_diagnostics_and_restores_root_state() {
        let src = include_str!("d3d11.rs");
        let start = src
            .find("pub(crate) unsafe fn render_batched_layered_timed(")
            .expect("render_batched_layered_timed 存在");
        let rest = &src[start..];
        let end = rest
            .find("    /// 请求下一帧快照")
            .expect("render_batched_layered_timed 方法体边界存在");
        let body = &rest[..end];
        assert!(body.contains("self.ensure_layer_targets(required_layers)"));
        assert!(body.contains("self.ensure_effect_targets(needs_effects)"));
        assert!(body.contains("let layer_targets = self.layer_targets.as_slice();"));
        assert!(body.contains("let backdrop = self.backdrop.as_ref();"));
        assert!(body.contains("let blur_target = self.blur_target.as_ref();"));

        for name in ["draw_full_scene(", "draw_scene("] {
            let mut rest = body;
            let mut count = 0usize;
            while let Some(offset) = rest.find(name) {
                let tail = &rest[offset..];
                let image_at = tail
                    .find("&self.images,")
                    .expect("场景绘制调用必须传入图片表");
                let args = &tail[..image_at];
                assert!(
                    args.contains("layer_targets,")
                        && args.contains("backdrop,")
                        && args.contains("blur_target,")
                        && args.contains("ops,"),
                    "{name} 调用必须复用本帧图层目标与指令：\n{args}"
                );
                count += 1;
                rest = &tail[image_at + "&self.images,".len()..];
            }
            assert!(count > 0, "未找到 {name} 调用");
        }

        let helper_start = src
            .find("unsafe fn draw_layered_scene(")
            .expect("draw_layered_scene 存在");
        let helper_rest = &src[helper_start..];
        let helper_end = helper_rest
            .find("unsafe fn blit_cached(")
            .expect("blit_cached 紧随图层执行器");
        let helper = &helper_rest[..helper_end];
        for required in [
            "validate_layer_ops(count, ops, w, h)",
            "context.clear_ps_image_texture()",
            "context.clear(&target.rtv, [0.0, 0.0, 0.0, 0.0])",
            "context.set_ps_image_texture(&target.srv)",
            "context.set_ps_shader(&pipeline.layer_ps)",
            "GpuRenderOp::EndLayerWithBlend(layer, blend)",
            "GpuRenderOp::EndLayerWithComposite(layer, composite)",
            "context.set_blend_state(blend_state)",
            "context.set_blend_state(&pipeline.blend)",
            "context.set_blend_state(&pipeline.blend_replace)",
            "context.set_ps_shader(&pipeline.layer_composite_ps)",
            "context.set_ps_shader(&pipeline.blur_ps)",
            "context.set_ps_layer_textures(",
            ".copy_resource(",
            "context.clear_ps_layer_textures()",
            "layer_blur_instance(",
            "bind_scene_instance_buffer(context, &pipeline.instance_buffer)",
            "context.set_render_target(Some(&cached.rtv))",
            "context.set_scissor(rect)",
            "composite_layers.contains(&layer)",
            "let uses_composite = composite_layers.contains(&layer)",
            "if uses_composite {",
        ] {
            assert!(helper.contains(required), "图层执行器缺少：{required}");
        }
        let closure = helper.find("let result = (||").expect("图层执行闭包存在");
        let cleanup = helper
            .rfind("context.set_render_target(Some(&cached.rtv))")
            .expect("恢复根目标");
        assert!(cleanup > closure, "错误路径也必须在闭包之后恢复根目标");
    }

    #[test]
    fn layer_targets_match_viewport_format_and_device_lifecycle() {
        let src = include_str!("d3d11.rs");
        let start = src
            .find("unsafe fn ensure_layer_targets(")
            .expect("ensure_layer_targets 存在");
        let rest = &src[start..];
        let end = rest
            .find("unsafe fn ensure_instance_capacity(")
            .expect("ensure_instance_capacity 紧随图层目标池");
        let body = &rest[..end];
        for required in [
            "let width = self.width.max(1)",
            "let height = self.height.max(1)",
            "format: DXGI_FORMAT_B8G8R8A8_UNORM",
            "bind_flags: D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE",
            "device.create_texture_2d_empty(&desc)",
            "device.create_render_target(&texture)",
            "device.create_shader_resource_view(&texture)",
            "self.layer_targets.append(&mut created)",
        ] {
            assert!(body.contains(required), "图层目标池缺少：{required}");
        }
        assert_eq!(DXGI_FORMAT_B8G8R8A8_UNORM, 87);
        assert_eq!(D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, 0x28);

        let effect_start = src
            .find("unsafe fn ensure_effect_targets(")
            .expect("ensure_effect_targets 存在");
        let effect_rest = &src[effect_start..];
        let effect_end = effect_rest
            .find("unsafe fn ensure_instance_capacity(")
            .expect("ensure_instance_capacity 紧随效果目标");
        let effect_body = &effect_rest[..effect_end];
        for required in [
            "let width = self.width.max(1)",
            "let height = self.height.max(1)",
            "Self::build_full_viewport_target(device, width, height)",
            "self.backdrop = Some(target)",
            "self.blur_target = Some(target)",
        ] {
            assert!(
                effect_body.contains(required),
                "效果目标生命周期缺少：{required}"
            );
        }

        let resize_start = src
            .find("pub(crate) unsafe fn resize_typed(")
            .expect("resize_typed 存在");
        let resize_rest = &src[resize_start..];
        let resize_end = resize_rest
            .find("    /// 上传一张图片纹理")
            .expect("resize_typed 边界存在");
        assert!(
            resize_rest[..resize_end].contains("self.layer_targets.clear()"),
            "交换链改尺寸后旧图层目标必须失效并重建"
        );
        assert!(
            resize_rest[..resize_end].contains("self.backdrop = None"),
            "交换链改尺寸后旧 backdrop 目标必须失效并重建"
        );
        assert!(
            resize_rest[..resize_end].contains("self.blur_target = None"),
            "交换链改尺寸后旧模糊目标必须失效并重建"
        );
    }
}
