# Win32 IME：IMM32 现状与 TSF 集成评估

> 状态：**评估记录**。当前 Win32 后端使用手写 IMM32 兼容层；TSF（Text Services
> Framework）文本服务与平台 TextStore 读写**未实现**，真实 Windows 输入法验收为
> **NOT VERIFIED**。
> 相关：[ime-composition-metadata.md](ime-composition-metadata.md)、
> [TEXT_EDITING.md](../TEXT_EDITING.md)、[PLATFORMS.md](../PLATFORMS.md)。

## 1. 当前 IMM32 路径

`crates/y901-backend-win32/src/ime.rs` 只声明实际使用的 imm32 入口，不依赖
`windows-sys` 的 imm32 绑定：

- `ImmGetContext` / `ImmReleaseContext`：所有调用在窗口创建线程上执行，上下文
  跨线程调用会返回空指针，代码对空指针 fail closed。
- `ImmGetCompositionStringW`：读取 `GCS_COMPSTR`、`GCS_RESULTSTR`、`GCS_CURSORPOS`、
  `GCS_COMPATTR` 与 `GCS_COMPCLAUSE`。返回值按字节数解析，UTF-16 光标/子句与
  Unicode 标量属性口径分别换算为 UTF-8 字节偏移。
- `ImmSetCompositionWindow`（`CFS_POINT`，客户区坐标）与
  `ImmSetCandidateWindow`（`CFS_CANDIDATEPOS`，屏幕坐标）：候选窗/组合窗定位；
  `try_set_composition_position` 保留每一步结果供诊断与失败重试。
- `ImmNotifyIME`：`NI_COMPOSITIONSTR` + `CPS_CANCEL` 取消未提交组合，
  `NI_CLOSECANDIDATE` 关闭候选列表。

`crates/y901-backend-win32/src/window.rs` 的 `WM_IME_STARTCOMPOSITION` /
`WM_IME_COMPOSITION` / `WM_IME_ENDCOMPOSITION` 统一进入 `dispatch_ime_message`，
按窗口分桶保存 `ImeState`（组合串、UTF-16 原位属性/子句、事件世代），并在焦点
切换、失焦、原生弹层 owner 变化时取消旧组合。控制级只读
`TextStoreSnapshot`/`ime_caret_rect` 已在 `TextInput`/`TextArea` 提供，但 Win32
后端尚未消费它们。

## 2. IMM32 的能力边界

IMM32 兼容层覆盖：

- 组合生命周期、预编辑串/提交串、取消；
- `GCS_CURSORPOS`、`GCS_COMPATTR`、`GCS_COMPCLAUSE` 元数据；
- 组合窗/候选窗定位；
- 失焦与内部焦点切换时的取消。

IMM32 **没有**以下能力：

- 向输入法提供光标前后的正文与选区（surrounding text）；
- 文档级 TextStore、异步编辑会话、reconversion（重新转换已有文本）；
- 应用与 TSF 文本服务之间的结构化属性/选区查询协议。

因此 Win32 的 surrounding-text 不能通过增加一个 `imm32` 调用完成：它需要 TSF
文本服务（`ITfContext`/`ITfRange` 与 `ITfThreadMgr`）或输入法私有接口。当前
`Widget::ime_text_store_snapshot` 返回的只读快照保持在平台无关层，等待 TSF
适配器消费；不得在 Win32 上伪造 surrounding-text 支持或声称已接线。

## 3. TSF 集成评估（未实施）

若后续实现 TSF，最小可用路径需要：

1. **COM 生命周期**：在 UI 线程调用 `CoInitializeEx(COINIT_APARTMENTTHREADED)`
   （或由宿主应用显式初始化，库不得重复改变套间模型），创建并持有
   `ITfThreadMgr`；窗口销毁时释放，注意 STA 消息泵与重入。
2. **文档与焦点**：为每个顶层 HWND 与原生弹层表面维护 `ITfDocumentMgr` /
   `ITfContext`；焦点变化时 `Push`/`Pop` 文档，失焦/取消时清理组合。
3. **文本服务接收器**：实现 `ITfTextInputProcessor`、`ITfThreadMgrEventSink`、
   `ITfTextEditSink` 与 `ITfContextOwnerCompositionSink`，把 TSF 组合/提交事件
   映射到现有 `RawEvent::ImePreedit` / `Ime` 与 `Composition` 元数据。
4. **只读 TextStore 投影**：在 `ITfEditSession` 中通过 `ITfContext::GetStart` /
   `ITfRange` 读取 caret 前后有界文本与选区，复用 `TextStoreSnapshot` 的
   4000 字节窗口/字素边界/fail-closed 契约；注意 UTF-16 与 UTF-8 偏移换算。
5. **与 IMM32 路径隔离**：同一 HWND 不能同时让 IMM32 兼容层和 TSF 接收器各自
   维护组合状态；需要显式模式选择（TSF 激活时禁用 IMM32 组合窗口/取消路径，
   必要时使用 TSF compartment 控制 IMM 兼容模式），并在失败时原子回退 IMM32。
6. **候选窗**：TSF 输入法通常自绘候选 UI，`ImmSetCandidateWindow` 只服务 IMM
   模式；caret rectangle 通过 `ITfContextView::GetTextExt` 或现有 `ime_caret_rect`
   投影，需处理 DPI 与多显示器坐标。

风险：

- COM 回调的 reentrancy 与对象生命周期难以做纯安全封装，需要逐调用写明
  safety 契约；
- 需要新增 `windows-sys` 的 `Win32_UI_TextServices` 等 COM 特征（会改变
  Cargo.lock 与编译时间），且 TSF 只在 Windows 生效；
- 与现有原生弹层焦点/owner 状态机、`ImeState` 世代隔离、测试夹具（无真实
  输入法进程）耦合复杂；
- TSF 文本服务测试无法在无输入法的 CI 上覆盖真实行为，仍需人工/交互验收。

## 4. 决策

- 保持 IMM32 兼容层作为 Win32 当前实现；不引入 TSF COM 代码、不新增 Cargo
  特征或依赖。
- surrounding-text 的平台接线先在 Linux/X11 IBus 与实验性 Wayland
  `zwp_text_input_v3` 完成（见 [ime-composition-metadata.md](ime-composition-metadata.md)）。
- Win32 TSF 作为独立后续阶段评估；在此之前 Win32 surrounding-text 明确标记
  **NOT IMPLEMENTED / NOT VERIFIED**，不得在发布说明中宣称已完成。
