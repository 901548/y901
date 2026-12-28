# Win32 IME：IMM32 兼容层与 TSF 适配实现

> 状态：**受限 TSF 适配层、display attribute 投影、clause 值模型与 sink 通知
> 模型已接入并通过本地单测；TSF 标准预定义属性中没有
> `GUID_PROP_COMPCLAUSE`，子句边界不能仅由显示属性范围可靠恢复，因此 clause
> 保持为空；真实输入法 NOT VERIFIED**。
> Win32 后端保留手写 IMM32 兼容层，同时在
> `crates/y901-backend-win32/src/ime/tsf.rs` 与
> `crates/y901-backend-win32/src/ime/tsf_state.rs` 提供 `ITextStoreACP` /
> `ITfContextOwnerCompositionSink` 适配、源码世代隔离与原生弹层 focus source
> 生命周期。真实 Microsoft Pinyin、日/韩输入法、候选窗显示、焦点切换与高 DPI
> 运行时验收仍未执行。相关：[ime-composition-metadata.md](ime-composition-metadata.md)、
> [TEXT_EDITING.md](../TEXT_EDITING.md)、[TEXT_PIPELINE.md](../TEXT_PIPELINE.md)、
> [PLATFORMS.md](../PLATFORMS.md)。

## 1. 当前实现概览

Win32 后端保留两条输入路径，并共用同一套 owner/source 世代事实源：

- **IMM32 兼容层**：`crates/y901-backend-win32/src/ime.rs` 手写 imm32 入口，
  处理 `WM_IME_STARTCOMPOSITION` / `WM_IME_COMPOSITION` /
  `WM_IME_ENDCOMPOSITION` 的回退路径。
- **TSF 适配层**：`ime/tsf.rs` 把 `TsfDocument` 纯状态机桥接到
  `ITextStoreACP` 与 `ITfContextOwnerCompositionSink`；`ime/tsf_state.rs`
  保存文档窗口、选区、组合、锁与在途替换状态；`ime/tsf_metadata.rs`
  提供 display attribute 映射、clause 值模型与 UTF-16/UTF-8 投影；TSF COM
  读取器不会填充 clause（见 §3.2）。

`WindowShared.ime` 仍记录当前 owner 的 IME 事实源 HWND 与单调世代。主窗口和
原生弹层共用该事实源；弹层身份表额外保存绑定 token 与世代，迟到消息只能命中
同一 `(owner, source, epoch)`。`dispatch_ime_message` 在
`tsf_source_is_owned(owner, source)` 为真时直接返回，避免 IMM32 兼容消息与
TSF effect 双写同一组合状态。

TSF 会话初始化失败（例如 `CoInitializeEx` 返回 `RPC_E_CHANGED_MODE`、无法创建
`ITfThreadMgr` 或激活失败）会把会话标记为不可用，随后沿用 IMM32 路径；不会在
同一线程反复重试或改变宿主套间模型。

## 2. IMM32 兼容层

`ime.rs` 只声明实际使用的 imm32 入口，不依赖 `windows-sys` 的 imm32 绑定：

- `ImmGetContext` / `ImmReleaseContext`：调用都发生在窗口创建线程；空上下文
  fail closed。
- `ImmGetCompositionStringW`：读取 `GCS_COMPSTR`、`GCS_RESULTSTR`、
  `GCS_CURSORPOS`、`GCS_COMPATTR` 与 `GCS_COMPCLAUSE`。UTF-16 光标/子句与
  Unicode 标量属性口径分别换算为 UTF-8 字节偏移。
- `ImmSetCompositionWindow`（`CFS_POINT`，客户区坐标）与
  `ImmSetCandidateWindow`（`CFS_CANDIDATEPOS`，屏幕坐标）：候选窗/组合窗定位；
  `try_set_composition_position` 保留每一步结果供诊断与失败重试。
- `ImmNotifyIME`：`NI_COMPOSITIONSTR` + `CPS_CANCEL` 取消未提交组合，
  `NI_CLOSECANDIDATE` 关闭候选列表。

IMM32 没有 surrounding-text / 文档级 TextStore 协议；TSF 不可用或回退时，
Win32 仍不伪造这些能力。窗口级失焦、同 HWND 内切焦、原生弹层打开/关闭与来源
重绑统一推进 owner 世代并清理旧组合；只有仍匹配当前来源的失焦路径才补发空
`ImePreedit`。

## 3. TSF 适配层

### 3.1 COM 会话与来源生命周期

- 每个 UI 线程首次需要时初始化 STA COM，激活 `ITfThreadMgr`，并以
  `(owner, source)` 为键维护 `ITfDocumentMgr` / `ITfContext`。
- 主窗口与原生弹层各自有独立 context；焦点变化时通过
  `AssociateFocus` / `SetFocus` 切换，非目标来源失焦并解除关联。
- `WM_SETFOCUS` / `WM_KILLFOCUS`、原生弹层创建/销毁/失焦、
  `WM_NCDESTROY` 与窗口销毁兜底路径都会收口对应 TSF source；销毁兜底先校验
  `WindowLifecycle` 身份，避免 HWND 复用后误删新窗口的 owner。
- `after_event` 与 `after_frame` 调用 `sync_tsf_for_tree`：从树焦点与
  `native_popup_stack` 解析实际 source，核对系统 `GetFocus()`，取得焦点控件的
  只读 `TextStoreSnapshot`、完整 caret rect 与客户区矩形后同步到 TSF。
  树焦点与 OS 焦点不一致（过渡帧）时 fail closed，解除 owner 的 TSF 焦点。
- 内部控件切焦调用 `prepare_focus_change`：目标 source 取消组合与在途替换，
  同 owner 其他 source 彻底失焦；随后调用方推进 owner 世代并同步新快照，不把
  旧空预编辑投到新焦点控件。

### 3.2 `ITextStoreACP` 与 `TsfDocument`

`TsfComStore` 实现 `ITextStoreACP` 的锁、状态、选区、文本读取/写入、
`QueryInsert`、`InsertTextAtSelection`、属性查询占位、`GetEndACP`、`GetTextExt`、
`GetScreenExt` 与 `GetWnd`。`TsfDocument` 是平台无关纯状态机：

- 对焦点控件发布的有界快照做 revision/window/selection 校验；快照之外的完整
  文档长度按 `document_len + window` 记账，不猜未观察文本。
- 写锁同步、异步升级、同步重入拒绝、组合取消、在途替换与帧过期规则均显式建模；
  revision 或 UTF-16/UTF-8 边界不匹配时 fail closed 并从新快照重置。
- TSF 的编辑先进入 `TsfDocument` 的影子缓冲；组合期通过 `Composition`
  发布预编辑（文本、光标/选区，以及已传入的 display attribute 投影；clause
  列表当前为空），
  结束时生成带 revision/epoch/字素边界校验的 `RawEvent::ImeReplace` 受控替换
  事务，由控件原子应用；TSF 不直接改控件正文。
- `TsfCompositionMetadata::project` 把组合内相对 `inserted_start..inserted_end`
  的 `TF_ATTR_*`、下划线样式与 `TF_CT_COLORREF` 颜色映射为
  `CompositionAttributeRange` / `CompositionClauseRange`；越界部分裁剪、切断
  代理对的端点保守收缩或拒绝。`TsfDisplayAttribute` 同时保留
  `fBoldLine`/`crLine`；COM 读取边界只接受 Win32 公开系统颜色索引并在读取时经
  `GetSysColor` 解析为 RGB24，非法索引 fail closed。公共
  `CompositionAttribute` 尚无下划线粗细/颜色变体，因此这两个字段保留在私有
  metadata 中参与变化检测，不伪造公共投影。
  `TsfCompositionMetadata::project` 的 clause 值模型与裁剪逻辑由单测覆盖，但
  TSF COM 读取器不填充 clause：TSF 标准预定义属性中没有
  `GUID_PROP_COMPCLAUSE`，且子句边界不能仅由 `GUID_PROP_ATTRIBUTE` 的显示属性
  范围可靠恢复，因此不会伪造 GUID、区间或映射；IMM32 兼容层仍解析
  `GCS_COMPCLAUSE`。
  `OnLayoutChange(TS_LC_CHANGE, TSF_VIEW_COOKIE)` 与只读态的
  `OnStatusChange(TS_SD_READONLY)` 经过去重与锁内延迟，在解锁/释放抑制后发布；
  组合属性出现、变化、清空或结束时按受影响 ACP 并集区间发布
  `OnAttrsChange(start, end, [GUID_PROP_ATTRIBUTE])`，仅在 sink mask 含
  `TS_AS_ATTR_CHANGE` 时触发，且回调前已释放全部状态 borrow。
- 帧边界由 `sync_document(begin_frame = true)` 推进；事件边界只同步快照与几何，
  不 flush，避免 TSF 重入产生的新替换被同帧过期逻辑误删。

当前明确未实现或不完整的 TSF 能力：

- `GetFormattedText`、嵌入对象接口返回 `E_NOTIMPL` / `TS_E_FORMAT`；
- `OnUpdateComposition` 通过同步只读 edit session 有界读取
  `GUID_PROP_ATTRIBUTE`（最多 128 段，`VT_EMPTY`/`VT_I4` atom），解析失败、
  越界、重叠或超限时 fail closed 为空 metadata；clause 列表仍为空：
  `GUID_PROP_COMPCLAUSE` 不是 TSF 标准预定义属性，且子句边界不能仅由显示属性
  范围可靠恢复，不伪造该属性；`FindNextAttrTransition` 因没有通用 ACP 属性索引而返回“未找到”，
  `RequestAttrsAtPosition` /
  `RequestAttrsTransitioningAtPosition` 保持空查询（`RetrieveRequestedAttrs`
  返回 0）；
- `GetACPFromPoint` 返回 `TS_E_NOLAYOUT`（没有逐字几何）；
- 不提供 reconversion、持久文档或 `ITfTextInputProcessor` 级完整文本服务；
- 属性读取已接线，平台提供 display attributes 时真实 TSF 预编辑会投影到
  `Composition` 的语义、线型与 RGB24 颜色；下划线粗细/颜色未进入公共
  `CompositionAttribute`，clause 仍为空，真实 Microsoft Pinyin 等输入法下的属性
  链仍是 **NOT VERIFIED**；IMM32 兼容层仍解析 `GCS_COMPCLAUSE`；其他元数据
  来源仍由 IMM32、X11 IBus 与 Web 路径提供。

### 3.3 定位与弹层

`sync_tsf_for_tree` 为当前 caret 窗口写入 `TextStoreSnapshot`、完整 caret
rectangle 与客户区 `screen_ext`；弹层坐标先换算为弹层本地坐标再交给
`ClientToScreen`。`ITextStoreACP::GetTextExt` 仅在请求范围覆盖 caret 时返回该
矩形，否则返回 `TS_E_NOLAYOUT`，不伪造逐字几何。候选窗由 TSF 输入法依据这些
接口自绘；几何变化经 `OnLayoutChange` 通知 sink，只读态变化经
`OnStatusChange` 通知，避免相同状态重复发送。真实候选窗位置、DPI 与多显示器
行为仍未验收。

## 4. 验证边界

当前本地验证覆盖：

- `ime::tsf_state::tests`：状态机锁、选区、读写校验、组合/提交、epoch/帧过期、
  grapheme 扩展、几何与只读态通知去重、metadata 投影与几何 fail-closed；
- `ime::tsf_metadata` / `ime::tsf`：`TF_ATTR_*`/`TF_LS_*`/COLORREF 映射、代理对
  边界裁剪、损坏范围丢弃、`fBoldLine`/`crLine` 与系统颜色解析，以及 fake COM
  sink 下的 `OnAttrsChange`/`OnLayoutChange`/`OnStatusChange` 锁内延迟与去重；
- `ime::tsf_display`：VARIANT 解码与 `VariantClear`、display attribute/颜色转换与
  非法值拒绝、系统颜色索引解析/拒绝、范围越界/重叠/128 段上限 fail closed，以及
  `FindNextAttrTransition` 的锁与位置校验；
- Win32 库测试：IMM 元数据、IME 世代过滤、窗口失焦空预编辑、弹层 IME 目标
  选择与 TSF 适配相关回归；
- Win32 `cargo check` 与 `cargo clippy -- -D warnings`。

以下项目仍为 **NOT VERIFIED**，不能用单测替代：

- 真实 Microsoft Pinyin、中文/日文/韩文/Emoji 输入与候选词窗口；
- 真实焦点切换、窗口失焦、原生弹层切换、多行滚动与高 DPI/多显示器；
- TSF 输入法是否调用属性/嵌入/point 接口以及真实 COM 重入时序；
- 真实桌面读屏器与完整 Windows TSF 文本服务验收。

## 5. 当前决策

- 保留 IMM32 兼容层作为回退；TSF 适配作为当前 Win32 文本控件的主路径，
  两者共享 owner/source/epoch 事实源，不再各自维护独立组合状态。
- 不新增公开 API；`windows` / `windows-core` 依赖保持在
  `cfg(windows)` 目标依赖中，由 TSF 生产代码与 DirectWrite 测试辅助共用。
- 后续工作优先补真实输入法验收矩阵与缺口证据；有界属性 reader 与纯投影已接线并
  由单测覆盖；clause 尚无可移植的标准预定义来源（不能仅由显示属性范围恢复），
  补齐需先确定可靠的子句边界来源并补齐公共下划线粗细/颜色契约，再用真实 IME
  驱动验证后，才可宣称 TSF 属性链端到端完成。
