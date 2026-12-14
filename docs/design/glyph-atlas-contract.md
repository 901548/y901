# 字形图集更新契约

> 归档说明：本文是实现与验证设计记录；文中 `tests/`、`scripts/` 与设备证据路径
> 指向 Git 标签 `v0.14.0`，当前 `main` 只保留最小守卫。

> 状态：0.13 M0 冻结（2026-12-07）
> 相关 issue：#11

## 1. 结论

字形图集采用**三层所有权**：

| 层 | 所有者 | 职责 |
|---|---|---|
| CPU 图集与脏区队列 | `FontEngine`（`TextEngine` / `MyFontEngine` / 测试替身） | 光栅化字形、分配图集、记录脏矩形 |
| 本帧增量快照 | `y901_render::AtlasDelta` | 一次性提交脏区、过滤非法矩形、归一化 reset |
| GPU 纹理 | 各渲染后端 | 按快照上传像素，不再自行读取脏区 |

核心规则：

1. **`AtlasDelta::commit(font)` 是唯一允许调用 `FontEngine::take_dirty()` 的入口。**
2. 一帧只提交一次；提交后字体引擎的脏区队列为空。
3. 后端不得再次调用 `take_dirty()`，也不得重排、合并或静默过滤已提交矩形。
4. `Frame.atlas_updates` 与 `GpuFrameMeta.atlas_updates` 都必须是该快照的副本。
5. `reset = true` 时 `updates` 必须为空；整张图集矩形统一归一化为 `reset = true`。
6. `atlas_size = 0` 在 `Frame` 中表示“调用方未声明”，后端可回退到自身字体引擎尺寸；
   非零值必须与字体引擎一致，否则拒绝提交。

## 2. 归一化规则

`AtlasDelta::from_parts(size, reset, updates)`：

- `reset = true` → 清空 `updates`；
- 过滤零宽/零高、越界、`x + w` / `y + h` 溢出的矩形；
- 唯一一条 `(0, 0, size, size)` 矩形 → `reset = true, updates = []`；
- 其余矩形保留字体引擎产出顺序。

非法矩形属于 producer 缺陷。后端在 debug/test 下应返回错误而不是继续上传；
release 下不得把错误矩形传给 GPU API。

## 3. 后端路径

### 3.1 D3D11 原生窗口路径

`Window::render` → `tree.render(backend)` 光栅化字形 → `D3dBackend::present`
→ `AtlasDelta::commit` → `sync_atlas` → `Gfx::update_atlas`。

D3D11 自己持有字体引擎，因此由它在 present 时提交；提交点位于设备初始化之后，
避免设备初始化失败时白丢脏区。

### 3.2 D3D11 `RenderBackend::present(Frame)`

trait 入口直接消费 `Frame` 中的 `atlas_size` / `atlas_reset` / `atlas_updates`，
经 `frame_atlas_delta` 校验并归一化后走同一个 `sync_atlas`。
它**不再**从 `TextEngine` 二次取脏区。

### 3.3 X11/GLES 与 Web/WebGL

`GpuCanvas` 渲染 → `GpuScene::finish(font)` → `AtlasDelta::commit`
→ `GpuFrameMeta` → `upload_atlas`。图集像素仍由字体引擎提供，
快照只携带尺寸、reset 与矩形，不复制整张图集。

### 3.4 CPU 软渲染

`SoftBackend` 直接读 CPU 图集，不上传纹理。`SoftBackend::begin_frame`
会消费并丢弃脏区，防止 `pending_dirty_len` 单调增长；这是**故意保留的例外**，
GPU 路径不得复用它。

## 4. 错误语义

- 图集尺寸不一致 → `present` 返回 `Err`；
- 矩形越界 → `present` 返回 `Err`；
- GPU 上传失败 → `present` 返回 `Err`，不再“只打日志然后采样脏纹理”；
- 上层收到 `Err` 后可走 `rebuild` 或终止窗口渲染。

## 5. 回归测试

- `gpu::tests::finish_reports_atlas_dirty_once_and_resets_pending_state`
- `gpu::tests::atlas_delta_reset_discards_updates`
- `gpu::tests::atlas_delta_normalizes_full_rect_and_filters_invalid_rects`
- `backend::atlas_contract_tests::recording_backend_and_d3d_plan_see_the_same_delta`
- `backend::atlas_contract_tests::full_rect_normalizes_to_reset_for_both_paths`
- `backend::atlas_contract_tests::frame_atlas_size_mismatch_is_rejected`
- `backend::atlas_contract_tests::out_of_bounds_delta_is_rejected_by_backend_plan`

## 6. 不做什么

- 不把整张图集像素放进 `Frame`：每帧 MiB 级复制不可接受。
- 不让 `RecordingBackend` 拥有字体引擎：它只验证调用方提交的同一份快照。
- 不把设备丢失后的“后端私有全量重传”写回 `Frame.atlas_reset`：那是 GPU 资源状态，
  不是逻辑图集增量。
