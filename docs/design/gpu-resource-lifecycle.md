# GPU 资源生命周期契约（P7.4）

> 状态：P7.4 的 CPU 所有权、错误传播、重建与失效路径已实现并覆盖单测。
> 真实 D3D11/WARP、X11 EGL/GLES3 与浏览器 WebGL2 的像素/上下文丢失验收仍为
> **NOT VERIFIED**。

## 1. 范围

本文冻结渲染后端在以下八个阶段的行为：

1. Device creation
2. Device lost
3. Device recreation
4. Resource upload
5. Resource eviction
6. Atlas invalidation
7. Synchronization
8. Shutdown

它约束 D3D11、EGL/GLES3、WebGL2 与共享的 `GpuScene` / `FontEngine`，不改变
`RenderCtx` 的绘制语义，也不新增公开 API。`SoftBackend` 继续作为确定性回退与
几何/像素 oracle。

以下内容不在本轮范围内：

- 通用 GPU 显存预算器、后台回收线程或按压力动态降级质量；
- 图层目标池的预算/降级策略（当前只有 8 层硬上限与惰性分配）；
- 通用 GPU fence、跨队列同步或显式异步上传流水线；
- 生产 `UiTree` 路径新增对私有 mapping/fallback 的接入；
- 真实设备拔出、驱动更新、浏览器切页与 X11 实体桌面上的手工验收。

## 2. 所有权与稳定身份

### 2.1 持久 CPU 状态

- **`GpuScene` 不属于任何 GPU 后端**。它保存实例流、图集增量请求以及图片的
  完整 CPU RGBA 阴影，归窗口层所有：
  - Web：`WasmState.gpu`；
  - X11：`X11Window.gpu_scene`；
  - D3D11：由后端自己持有等价 CPU 状态（实例流、图集像素与图片阴影）。
- **`FontEngine` 归软后端所有**，只保存 CPU 字形缓存与图集像素；GPU 纹理由各
  后端以 `AtlasDelta` 增量同步。
- **易失 GL/D3D COM 对象归 GPU 后端所有**：`X11GpuBackend` 的 EGL surface/
  context 与 `SceneResources`、`Gfx` 的 device/context/swapchain/pipeline/
  atlas/RTV 等、`WebGlRenderer` 的 `GlResources`。重建设备时只丢弃这一层。

### 2.2 身份稳定规则

- `TextureId` 与全局图片表绑定，在同一窗口生命周期内单调递增，设备/上下文
  重建后不复位；GPU 句柄可以更换，但 ID 不改变。
- 后端新增的 `resources_generation`（WebGL2）只表示易失 GL 资源的代数，不
  表示 `TextureId` 变化。
- D3D11 重建不删除图片表项，只清空其 GPU 句柄；恢复成功后沿用原 ID。
- 上下文的丢失或重建不得清空 `GpuScene` 的实例、图片阴影或引用计数。

## 3. Device creation

### 3.1 D3D11

- `create_device_and_swap_chain` 先尝试硬件设备，失败后再尝试 WARP；每次失败
  保留原始 HRESULT。
- `Device::create_*` 内部统一返回 crate 私有 `GfxError`。只有 `Hresult` 变体
  携带驱动返回码；空对象或策略错误使用 `Message`，状态不完整使用
  `RebuildRequired`。
- `Gfx::rebuild_typed` 在发布任何新字段前完成 device/context/swapchain、
  pipeline、RTV 与图集的构造。任一步失败都不发布半套状态，下一次 `present`
  会因 `needs_rebuild()` 重新尝试。
- GPU timestamp 查询属于诊断资源：创建失败只令 GPU 计时不可测，不阻断渲染。

### 3.2 X11 EGL/GLES3

- 首帧按需创建 `X11GpuBackend`；永久能力/策略失败（如非 GLES3 或默认拒绝的
  WSL Mesa D3D12）在当前窗口内禁用 GPU（新窗口重新评估），瞬态失败进入有界
  退避重试。
- `X11GpuBackend::new` 只有在 EGL、GL 入口、版本检查和 shader/VAO/texture
  资源全部成功后才返回成功。
- 失败只记录到窗口层并回退 CPU 帧，不销毁 `X11Window.gpu_scene`。

### 3.3 WebGL2

- `WebGlRenderer::create_resources` 先构造 blit 资源，再尝试场景资源。场景
  shader/资源失败可降级为“CPU 场景 + WebGL 纹理上屏”；blit 资源失败才使
  本轮上传失败。
- `resources_generation` 仅在 `GlResources` 完整构造并发布后递增；失败不会
  推进代次。

## 4. Device lost

- **D3D11**：`Present`、`Map`/`Map(DISCARD)`、`ResizeBuffers` 以及所有资源
  `Create*` 调用都保留原始 HRESULT。`D3dBackend::present_with_delta` 只识别
  `DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET`，回滚失败 attempt 的
  GPU 统计，调用一次 `Gfx::rebuild` 后重试本帧。
- **X11**：初始化、surface resize 或提交失败只丢弃 `self.gpu`（易失 EGL/GL
  资源），保留 `gpu_scene`。窗口层按 250/500/1000 ms 有界退避重试，最多允许
  3 次瞬态重试；耗尽或永久失败后固定使用 CPU 上屏。
- **WebGL2**：上下文丢失由浏览器状态与 `webglcontextlost` / `restored` 信号
  观察。丢失状态不上发 GL delete；持久 `GpuScene` 不因丢失而清空。
- 公共 `Gfx::new` / `rebuild` / `resize` 签名仍返回 `String`；类型化错误只在
  crate 内部传播，避免破坏已发布 API。

## 5. Device recreation

### 5.1 清空顺序与发布点

- D3D11 重建先释放旧设备的 atlas、pipeline、cached RT、layer targets、RTV、
  swapchain、context、timestamp queries 与 device，再创建新设备。所有核心资源
  及可恢复的图片句柄先在局部状态构造，完成前不发布任何字段。
- 重建后 `force_full = true`，下一帧必须整帧清屏/重绘；旧图集内容不能当作
  新设备上的有效纹理。
- 交换链 resize 只创建新的 back-buffer RTV 并清空尺寸相关目标；失败时保留旧
  逻辑尺寸，下一次 resize 重试。

### 5.2 图片与图集恢复

- D3D11 保留图片表与 `next_image`，只清空 GPU 句柄；重建在发布核心资源前按
  CPU RGBA 阴影暂存恢复句柄，所有可恢复项完成后再与核心资源一起发布。普通单张
  失败不会删除条目，而是设置 `images_pending_restore`，后续帧继续重试；恢复期间
  出现设备丢失则直接向上传播，不发布新核心资源。
- X11 新 EGL 后端创建成功后，窗口复用同一个 `GpuScene`，调用
  `request_image_reupload_all()`；下一帧 `finish` 输出所有存活图片的完整上传，
  并按原 ID 发送。新后端的 `force_atlas_reset` 保证图集整张重传。
- WebGL2 恢复后创建全新的 blit/scene GL 对象并递增 `resources_generation`。
  上屏路径发现代次变化后设置一次性重传请求；`WasmState::render` 在录制帧之前
  消费该请求并调用 `GpuScene::request_image_reupload_all()`。

## 6. Resource upload

- 图集上传分两种模式：
  - `reset = true`：整张 RGBA 覆盖上传；
  - 局部更新：只上传 `AtlasDelta.updates` 中裁剪在界内的矩形。
- 图片上传携带完整的 CPU RGBA 阴影；后端不依赖外部缓冲在上传后继续存活。
- `request_image_reupload_all()` 是幂等请求：`GpuScene::finish` 只把当前存活
  的图片 ID 排序、去重后加入一次上传列表，不包含已释放 ID，也不会跨连续两帧
  重复发送。同一帧内“上传后释放”会取消待上传项，只保留最终释放事件。
- 后端不得静默重新生成/修复图集或图片内容；上传失败应保留失败事实，由调用方
  回退 CPU 路径或在后续帧重试。

## 7. Resource eviction

- **字形图集 LRU**：`FontEngine::evict_one` 移除一个最久未使用字形，同时清零
  L0 与全部 mip 槽位的像素，并为每个槽位各发出一条精确脏矩形；驱逐不是整张
  reset，不会丢失其他仍存活字形。
- **图片纹理**：由引用计数驱动。引用归零后从存活表移除并排队释放；重复释放
  幂等。GPU 句柄释放不改变其他图片 ID。
- **图层目标**：按 depth 惰性创建，最多 8 个；视口尺寸变化或设备重建时整个池
  失效。D3D11 在本批目标全部创建成功后才追加到池，失败不发布半批；WebGL/
  GLES 在单目标失败时清理该失败目标。
- 本轮范围内的 GPU 后端与 `FontEngine` 没有全局显存压力预算或抢占策略；
  驱逐由字形图集容量与图片引用计数触发。独立公开的
  `y901_render::atlas::Atlas` 数据容器保留其容量压力下的 LRU/compact 语义，
  但不参与当前 GPU 后端资源管理。

## 8. Atlas invalidation

- `FontEngine::clear_atlas` 清空字形缓存、重置 packer、清零像素，并**清空已有
  局部脏区**，然后设置一次性的 `reset_pending = true`。这样后端收到的是一次
  完整 reset，而不是“reset 加过期局部矩形”。
- 字体引擎替换/热刷新会通过上下文重建或 `mark_font_rebuilt` 触发整张图集
  重传。
- D3D11 新设备创建图集必须从头构造纹理；构造失败不发布半成品。
- WebGL2 在 `meta.atlas_reset` 或图集尺寸变化时使用 `texImage2D` 整张覆盖；
  否则只上传界内 `atlas_updates`。
- X11 在新 EGL 后端、字体重建或图集尺寸变化时强制整张上传。

## 9. Synchronization

- 所有 GPU 提交在拥有窗口/上下文的线程执行；X11 在同线程多窗口场景下每帧
  提交前重新 `make_current()`。
- 动态实例数据在 CPU 侧完成布局后复制进后端缓冲（D3D11 `Map(DISCARD)` +
  `Unmap`，GL/WebGL 的 `bufferData`），提交后再修改 CPU 端场景对象不会改变已
  提交命令的数据。
- 图集/图片更新只在 `GpuScene::finish` 产出的 `GpuFrameMeta` 中交付，后端按
  同一帧的元数据上传后立即绘制；释放事件不会在帧中途生效。
- **没有通用 GPU fence**。正常渲染不等待 GPU 完成；只有显式渲染统计开启时，
  D3D11 才提交 timestamp query 并带 2 秒上限轮询读取。诊断结果不可用时如实
  标为不可测，不写 0。
- `Present` / `eglSwapBuffers` / WebGL 帧回调是上屏边界，但不提供“全部 GPU
  工作已完成”的 CPU 可观察保证。

## 10. Shutdown

- **X11**：`X11Window::drop` 先丢弃 `gpu`，使 GL buffer/VAO/texture/FBO 在
  仍 current 的 EGL context 中删除，再由 `EglContext` 释放 surface/context，
  最后才释放 X11 连接，避免 `BadWindow`。`X11GpuBackend::drop` 会先切回本对象
  的 context。
- **WebGL2**：`WebGlRenderer::drop` 仅在 context 未丢失时删除 blit/scene 的
  program、VAO、buffer、texture、layer FBO；丢失状态下跳过 GL 调用。
  `WasmState` 的 `dispose` 负责取消 rAF、移除监听器与隐藏 IME 节点。
- **D3D11**：COM 包装器以 RAII 释放；重建路径显式按依赖顺序清空设备对象，
  正常退出依靠包装器 `Drop` 回收。图集与图片 CPU 阴影只占 CPU 内存，不持有
  GPU 句柄。
- **`GpuScene` / `FontEngine`**：只拥有 CPU 数据，随窗口/软后端正常析构；
  不需要发声明的 GL/COM 清理调用。

## 11. 验证矩阵

当前已执行的自动化覆盖：

- `y901-render`：
  - `gpu::tests::upload_then_release_within_frame_cancels_upload_and_is_idempotent`
  - `gpu::tests::request_image_reupload_all_emits_exact_sorted_live_set_once`
  - `font_engine::engine::mip_guard_tests::evict_clears_l0_and_mips_and_reports_exact_dirty_rects`
  - `font_engine::engine::mip_guard_tests::clear_atlas_invalidates_all_glyphs_and_consumes_reset_once`
- `y901-backend-win32`：
  - `backend::d3d11::render_failure_tests::atlas_create_real_vtable_call_fails_without_publishing_partial_atlas`
  - `backend::d3d11::render_failure_tests::cached_target_creation_preserves_device_lost`
  - `backend::d3d11::render_failure_tests::layer_target_creation_preserves_device_lost`
  - `backend::d3d11::render_failure_tests::instance_capacity_growth_preserves_device_lost`
  - `backend::d3d11::render_failure_tests::image_restore_keeps_non_lost_failure_pending`
  - `backend::d3d11::render_failure_tests::image_restore_propagates_device_lost_without_publishing_handles`
  - `backend::d3d11::render_failure_tests::map_failure_preserves_device_lost_hresult`
  - `backend::d3d11::render_failure_tests::swapchain_resize_real_vtable_call_preserves_device_lost`
  - `backend::rebuild_source_tests::device_rebuild_atlas_reupload_failure_is_reported`
  - `backend::d3d11::device_object_lifetime_tests::rebuild_resets_every_device_owned_field`
  - `window::device_rebuild_image_tests::image_survives_device_rebuild_with_same_texture_id`
  - `window::device_rebuild_image_tests::shared_texture_refcount_and_content_survive_device_rebuild`
- `y901-backend-x11`（Windows 主机上的 Linux 目标类型检查/测试编译）：
  - `gpu::tests::gpu_backend_does_not_own_the_persistent_scene`
  - `gpu::tests::gpu_recreation_keeps_scene_and_requests_image_reupload`
  - `gpu::tests::layered_draw_uses_planar_ops_and_always_restores_default_target`
- `y901-backend-web`（`--features webgl`）：
  - `webgl::tests::layered_render_uses_planar_ops_and_always_restores_default_target`
  - `webgl::tests::resource_generation_only_advances_after_all_resources_are_published`
  - `webgl::tests::context_loss_drops_gl_resources_without_deleting_on_a_lost_context`
  - `present::tests::rebuilt_scene_resources_are_observed_and_schedule_image_reupload`
  - `webgl_resource_lifecycle_tests::gpu_scene_is_owned_by_wasm_state_not_the_webgl_renderer`
  - `webgl_resource_lifecycle_tests::render_consumes_both_reupload_signals_before_recording_a_frame`

**NOT VERIFIED**：

- 真实 D3D11/WARP 设备丢失、rebuild 后逐像素恢复与图片纹理恢复的运行时验收；
- 真实 X11 EGL/GLES3 surface 重建与驱动差异；
- 真实浏览器中 WebGL2 context loss/restore、跨页签回收与像素恢复；
- 多窗口共享设备的实际资源压力、显存峰值与观众可感知卡顿。

## 12. 相关文档

- [RENDERER.md](../RENDERER.md)
- [design/gpu-layer-isolation.md](gpu-layer-isolation.md)
- [design/glyph-atlas-contract.md](glyph-atlas-contract.md)
- [WASM.md](../WASM.md)
