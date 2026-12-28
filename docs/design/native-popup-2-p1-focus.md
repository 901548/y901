# Native Popup 2 P1a/P1b：焦点、IME 与独立无障碍根

> 归档说明：本文是实现与验证设计记录；文中 `tests/`、`scripts/` 与设备证据路径
> 指向 Git 标签 `v0.14.0`，当前 `main` 只保留最小守卫。

## 0. 范围与状态

本文最初冻结 P1a 的键盘焦点、IME owner、失败降级和验收边界；总契约仍以
`docs/design/native-popup-2-contract.md` 为准。截至 2026-12-06，P1a 的焦点与
owner-local IME、P1b 的有序多原生表面，以及每个表面的独立 UIA/AT-SPI 根均已
落盘。本文保留 P0 的“单表面”描述仅作为历史设计背景；当前后端事实如下：

- `UiTree` 继续是唯一事实源，发布 `NativePopupStack.layers[].native` 的连续
  后缀、generation、`focus_owner`、`pointer_owner` 与 owner-local `ime_anchor`。
- Win32 为每个原生弹层 HWND 挂独立 `WindowsUia` 根；主窗口 UIA 树剔除这些
  原生弹层子树，窗口内 Overlay 仍留在主树。真实 UIAutomation 测试覆盖独立根、
  动作回派和 surface-local bounds。
- X11 为每个原生 `override-redirect` 表面创建独立
  `NativePopupA11y + UnixAtspi + NodeIdMap`；主窗口 AT-SPI 树同样剔除原生表面，
  每个表面推送自己的快照子树。表面关闭或整栈回退时先释放 adapter，再销毁 XID。
- 两个后端共用 `y901_a11y::rebase_subtree_to_surface_with_size`，把弹层子树从
  主窗口坐标平移到表面局部坐标，并按该表面实际物理尺寸缩放；不同弹层拥有
  独立整数或分数 scale 时，bounds 与目标缓冲保持一致，不各自复制坐标规则。
- Win32 UIA 的平台补偿是弹层客户区屏幕原点；X11 AT-SPI adapter 的根窗口 bounds
  使用表面实际屏幕矩形（主窗口原点 + 弹层矩形），子树保持 surface-local。
- 无障碍是 best-effort：Win32 UIA 挂载失败只写诊断并保留原生表面；X11 adapter
  创建/推送失败不参与 surface fallback；无效坐标会跳过本次 a11y 更新。
- 真实测试边界：Win32 已有 UIAutomation 真实窗口查询；X11 已在 Xvfb 验证独立
  adapter、子树、bounds、焦点和生命周期，但尚未用 Orca/pyatspi 查询真实
  AT-SPI 多根，不能把该条写成读屏器人工验收通过。

## 1. 唯一事实源

### 1.1 树发布什么

`UiTree::native_popup_stack()` 返回的 `NativePopupStack` 是平台层唯一可消费的
焦点/IME 快照。平台需要关注：

- `focus_owner: PopupFocusOwner`：只能是 `PopupFocusOwner::Main` 或
  `PopupFocusOwner::Popup(id)`；
- `ime_anchor: Option<PopupImeAnchor>`：候选点所属 owner 与 owner-local
  `rect`，当前是退化点；
- `generation`：快照内容变化代号；
- `layers`：仅用于几何、z-order、可见性和 owner id 对齐。

`focus_owner` 由实际焦点控件所属的打开浮层计算，不保证等于栈顶。上层
Tooltip 没有可聚焦内容时，下层 popup 或主窗口仍可能是 owner。平台不得根据
`GetActiveWindow`、`GetForegroundWindow`、X11 `GetInputFocus` 或自身最近点击的
窗口反推这个值。

### 1.2 owner 解析规则

后端每一帧按以下顺序解析键盘宿主，而不是直接把栈顶当作焦点表面：

```text
match stack.focus_owner {
    Main => 主窗口是键盘宿主；
    Popup(id) => {
        if 当前已应用原生表面表中存在 id {
            对应原生表面是键盘宿主；
        } else {
            主窗口是该 owner 的实际事件宿主；
            // 例如 owner 仍是主窗口内 Overlay，没有独立表面
        }
    }
}
```

“主窗口是实际事件宿主”不改变树内的 owner。键盘事件仍进入主窗口唯一事件
队列，再由 `UiTree` 交给当前焦点控件；IME 候选点仍使用
`PopupImeAnchor.owner` 判断来源。当前 P1b 已支持下层独立表面获得自己的 OS
焦点；后端仍不得为了满足“必须有焦点窗口”而把栈顶表面当成另一个 owner 的
替身。

`focus_owner` 变化时，先释放旧表面（如果它实际持有 OS 焦点），再按新 owner
获取或回退到主窗口。不能在同一帧把同一个按键或同一次组合输入投递给两个
宿主。

### 1.3 OS 状态缓存

`PopupOwnerEntry.keyboard_focused`（Win32）和
`NativePopupSurface.keyboard_wanted` / `keyboard_focus_registration`（X11）只是
“树要求已经落实到哪个 OS 表面”的缓存，不是第二份事实源。它们只能由平台
同步函数写入，不能反过来修改 `focus_owner`。AT-SPI adapter 的
`window focused` 也只读取这份已落实状态，不能在 D-Bus 侧制造第二份焦点。

## 2. Win32 映射

### 2.1 焦点获取与释放

原生弹层创建时使用 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`，默认不抢主窗口
焦点。只有 `focus_owner == Popup(当前原生表面 id)` 时，才执行：

1. `set_no_activate(popup, false)` 清除 `WS_EX_NOACTIVATE`；
2. `SetFocus(popup)`；
3. 用 `GetFocus()` 验证焦点确实落在 popup；
4. 成功后更新 `PopupOwnerEntry.keyboard_focused`。

释放焦点时：

1. 恢复 `WS_EX_NOACTIVATE`；
2. 只有 `GetFocus() == popup` 时才 `SetFocus(主窗口)`，避免抢走外部应用的
   前台焦点；
3. 更新已落实状态；失败只记录并等待下一次同步，不改变树事实源。

不使用 `SetForegroundWindow`、`ShowWindow` 激活或“点击时临时激活”来伪造
焦点。`WM_MOUSEACTIVATE` 必须与实际已落实状态一致：

- 焦点 owner 弹层：返回 `MA_ACTIVATE`；
- 非焦点弹层：返回 `MA_NOACTIVATE`。

### 2.2 消息矩阵

| 消息/条件 | P1a 处理 | owner 与队列 | 失败/边界 |
|---|---|---|---|
| `WM_MOUSEACTIVATE` | `keyboard_focused(hwnd)` 为真返回 `MA_ACTIVATE`，否则 `MA_NOACTIVATE` | 不改变队列 | 不能仅凭鼠标点击把栈顶变成焦点 |
| `WM_SETFOCUS` / `WM_KILLFOCUS` | 只用于验证/诊断 OS 已落实状态 | 不修改 `focus_owner` | `WM_KILLFOCUS` 不等于外部失焦，不能立即销毁表面 |
| 主窗口 `WM_ACTIVATE(WA_INACTIVE, next)` | 若 `is_popup_owned_by(main, next)`，忽略；否则置 `dismiss_native_popups` | 外部失焦关闭由 `after_frame` 消费 | 同进程未登记窗口、外部应用或子窗口不能被误认为 popup |
| 弹层自身 `WM_ACTIVATE` | 不根据它反推 owner；不得触发“关闭浮层” | 仍以树快照为准 | 可由默认窗口过程处理或忽略 |
| `WM_KEYDOWN` / `WM_KEYUP` / `WM_SYSKEYDOWN` / `WM_SYSKEYUP` | `dispatch_keyboard_message(owner, msg, ...)` | 回灌主窗口唯一队列与 `CharFilter` | 不建立第二份按键去重状态 |
| `WM_CHAR` | `dispatch_keyboard_message(owner, WM_CHAR, ...)` | 同一主窗口队列 | `WM_SYSCHAR` 继续保持吞掉，避免系统菜单提示音 |
| `WM_IME_STARTCOMPOSITION` / `WM_IME_COMPOSITION` / `WM_IME_ENDCOMPOSITION` | `dispatch_ime_message(popup_hwnd, queue_owner, ...)` | `WindowShared.ime` 只有主窗口一份 | 候选点定位必须使用实际宿主 HWND，见第 4 节 |
| `WM_IME_CHAR` / `WM_IME_SETCONTEXT` / `WM_IME_NOTIFY` | P1a 必须先核验现有路径；未验证前不得宣称完成 | 仍归主窗口 IME 状态 | 失败不得吞普通键或关闭浮层 |
| `WM_GETOBJECT` | 启用 `a11y` 且桥可用时返回该弹层独立 UIA provider；否则返回 0 | 只暴露该弹层子树 | UIA 挂载失败只记诊断，保留原生表面 |
| `WM_NCDESTROY` | 注销 `OWNERS` 登记，正常结束窗口生命周期 | 不向线程队列伪造关闭事件 | 弹层销毁不应无条件 `PostQuitMessage` |

`dispatch_keyboard_message` 与 `dispatch_ime_message` 的现有实现分别位于
`crates/y901-backend-win32/src/window.rs`，弹层消息入口位于
`crates/y901-backend-win32/src/popup_surface.rs`。键盘、字符和 IME 必须共享
主窗口队列；不能因为消息最初落在 popup HWND 就建立第二个事件队列。

### 2.3 外部失焦与关闭回焦

主窗口收到的 `WM_ACTIVATE(WA_INACTIVE, next)` 只接受直接登记过的本窗口弹层：

```text
if is_popup_owned_by(main, next) {
    // 焦点进入本进程原生弹层，保持浮层与 IME 组字
} else {
    shared.dismiss_native_popups = true;
}
```

`after_frame` 消费该一次性标记后才调用 `tree.close_native_popups()`，不能在
wndproc 内直接销毁窗口或修改树。关闭/回退时先让表面释放键盘焦点，再销毁
HWND；`NativePopupSurface::Drop` 不能把焦点留给已销毁的 HWND。

## 3. X11 映射

### 3.1 焦点与键盘 grab

X11 原生弹层是独立连接上的 `override-redirect` 顶层窗口。焦点主路径按需执行：

1. `Connection::set_input_focus(popup_wid)`（`RevertToParent + CurrentTime`）；
2. `Connection::grab_keyboard(popup_wid)`；
3. 抓取失败进入 `GrabBackoff`，按 100ms 到 2s 退避重试；
4. 成功后将 `KeyPress` / `KeyRelease` 转成 `PopupInput::Key`，继续使用主窗口的
   keymap、IME 过滤和重复键状态。

P1a 只在树要求当前原生表面拥有焦点时这么做。`POPUP_VALUES` 选择
`FocusChangeMask` 仅用于让表面报告自己的 `FocusOut`；该事件不是事实源，
不能在弹层连接上直接推断 owner。收到事件后仍由主连接 `GetInputFocus` 校验
当前焦点：主窗口或本弹层表示内部转移，根窗口、PointerRoot、None 或其它窗口
才是外部失焦。主窗口自身的 `FocusOut` 也走同一条复核路径。

### 3.2 FocusOut、外部失焦与关闭顺序

主窗口连接或弹层连接收到 `FocusOut` 时，都会调用
`X11Window::input_focus_stays_in_window()`（主连接 `GetInputFocus`）：

- `GetInputFocus() == 主窗口 wid`：焦点仍在主窗口；
- `GetInputFocus() == 当前 popup wid`：焦点进入本窗口原生弹层；
- 其他窗口或根窗口：外部失焦，置 `dismiss_native_popups` 并让 IME
  `focus_out`；
- 弹层连接只能报告“看到 FocusOut”，不能凭该事件直接关闭；必须由主连接
  复核当前焦点后再决定；
- `GetInputFocus` 查询失败：不能误判为“内部焦点”，不能据此修改
  `focus_owner`，也不能直接吞掉事件；记录日志，保留表面和主窗口按键通路，
  下一轮重新查询。若实现最终选择按外部失焦关闭，必须作为单独策略测试并
  明确它不会被归类为 `SetInputFocus`/`GrabKeyboard` 应用失败。

焦点进入本窗口弹层时不得关闭浮层，也不得结束 IME 组字。只有确认焦点去了
外部窗口或根窗口，才走关闭路径。

表面关闭或回退时必须按以下顺序释放资源：

1. `set_keyboard_focused(false, owner_wid)`：在焦点仍属于该表面时
   `SetInputFocus(owner_wid)`，然后 `UngrabKeyboard`；
2. `UngrabPointer`；
3. `FreeGC`；
4. `DestroyWindow`（销毁 XID）；
5. 清空 `popup_applied_generation` / `popup_applied_id`，必要时回退
   `PopupHosting::InWindow` 并刷新布局。

这是 `crates/y901-backend-x11/src/popup_surface.rs` 的 `Drop` 与
`crates/y901-backend-x11/src/window.rs` 的 `drop_native_popup_surface` /
`fallback_native_popups` 共同负责的契约。释放键盘 grab 必须在指针/GC/XID
清理前完成，避免服务器仍把按键投递到即将销毁的窗口。

### 3.3 X11 消息/协议矩阵

| 事件或请求 | P1a 处理 | 验证点 |
|---|---|---|
| `SetInputFocus` | owner 表面按需取得 input focus | 失败保留表面并重试，不关闭浮层 |
| `GrabKeyboard` | 焦点 owner 表面按需抓取；冲突进入退避 | 失败时主窗口继续收键，不能吞键 |
| `GrabPointer` | 弹层现有指针路径 | 与焦点独立；失败不阻止表面显示 |
| popup `KeyPress` / `KeyRelease` | 经 `PopupInput::Key` 回灌主窗口 keymap | 不产生第二套修饰键或 repeat 状态 |
| 主窗口 `FocusOut` | `GetInputFocus` 区分主窗口/本 popup/外部 | 内部 FocusOut 不关闭、不结束 IME |
| popup `Focus` 事件 | `FocusChangeMask` 只报告 `FocusOut`，再由主连接复核 | 不能凭弹层事件直接推断 owner 或关闭 |
| 弹出窗口销毁/连接错误 | 回退 Overlay 或报告失败 | 清理不泄漏 XID、GC、grab |

### 3.4 XDND 文件拖放目标

X11 文件拖放的接收状态机仍只有主连接一份。原生弹层需要作为直接目标参与
XDND，而不是把落在弹层上的指针事件绕回主窗口再依赖坐标猜测：

- 弹层在 `MapWindow` 之前写入 `XdndAware`（type `ATOM`、format 32、值为
  `XDND_VERSION`），与主窗口使用同一协议版本；
- 弹层独立连接在 `poll` 中收集 `ClientMessage`，交回主连接
  `X11Window::handle_xdnd`；只有主窗口或仍在表面表中的 XID 可以成为目标，
  已销毁/未知弹层的迟到消息 fail closed；
- `XdndStatus` / `XdndFinished` 的 target 字段保留源端最初发送 `Enter` 的 XID；
  `Position` 的根坐标只换算一次到主窗口客户区，弹层目标保留负值或越界值，
  主窗口目标继续使用历史边界夹取；
- pending drop 等待 `SelectionNotify` 时若目标弹层关闭或被外部销毁，主连接销毁
  临时 requestor 并向源回 `XdndFinished(false)`；hover 阶段清理不伪造 drop 回执。

Xvfb 合成源测试覆盖 `XdndAware` 属性、`Enter -> Position -> Drop ->
SelectionNotify -> FileDrop` 全链路、弹层负坐标保留以及 pending drop 期间的外部
销毁取消。真实 GTK/Qt/Chromium 拖放源与真实桌面 E2E 仍为 **NOT VERIFIED**。

## 4. IME 候选点

### 4.1 owner-local 坐标

`PopupImeAnchor` 的 `rect` 已在树侧换算为 owner 自己的客户区坐标：

- `owner = Main`：主窗口客户区坐标；
- `owner = Popup(id)`：该层自己的客户区坐标。

后端不得把 popup 的候选点直接套到主窗口原点，也不得用“当前栈顶矩形”代替
owner 矩形。解析方式是：

```text
anchor = stack.ime_anchor
host = resolve_host(anchor.owner, applied_surface, stack.layers)
screen = host.origin + owner_layer.rect.origin + anchor.rect.origin
```

若 owner 有当前原生表面，host 必须是该表面；若 owner 是主窗口 Overlay，host
是主窗口，但 owner-local 点仍要加上对应的 `NativePopupLayer.rect`。任何情况下
都不能把下层 owner 的候选点换算到栈顶 Tooltip 或栈顶原生表面上。

### 4.2 pending 请求失效条件

候选点是一次瞬时请求，必须和 owner、geometry、表面生命周期一起保存。以下
任一条件发生时应立即丢弃，不能把旧坐标重新套到新根或新 HWND：

- `focus_owner` 改变，或候选 `owner` 不再等于当前 `focus_owner`；
- owner 隐藏、关闭、矩形为空、被移出栈或 id 被重建；
- 原生表面重建、回退 Overlay、宿主 HWND/XID 改变；
- 主窗口或弹层 origin、尺寸、DPI 变化，且没有本帧新的 owner-local 请求；
- 外部失焦、弹层关闭、`take_pending_ime()` 已被消费；
- 快照 `generation` 与捕获请求时不一致，或请求已过期；
- 布局发生移动后旧候选未在新 owner-local 坐标下重新上报。

`UiTree::native_popup_stack()` 的 `prune_stale_pending_ime`、
`native_popup_ime_anchor` 的 owner 匹配，以及关闭路径的
`clear_pending_ime_for_popup` 是树侧已有保护；后端仍需自己保存并校验 owner/
generation，不能只看坐标。

### 4.3 Win32 IMM/TSF 当前实现

Win32 在 `after_frame` 消费 pending 之前读取 `NativePopupStack`，用
`native_popup_ime_snapshot` 保存 owner、surface id 和 applied generation。
定位规则是：

- `owner == Main`：使用主窗口 HWND；
- `owner == Popup(id)`：只有对应表面、id 和 generation 全部匹配时才使用该
  popup HWND；表面尚未创建或 generation 未追上时保留 pending，下一帧再试；
- 候选坐标使用 owner 客户区坐标；popup owner 的点不再投到主窗口；
- `submit_ime_target` 在调用 `ImmSetCompositionWindow` 前再次检查 HWND 存活，
  并记录最近一次目标供测试诊断；
- owner、表面 id/generation 或窗口状态不匹配时丢弃旧 anchor，不能复活旧候选点。

TSF 适配层复用同一 owner-local 定位规则：`sync_tsf_for_tree` 在解析主窗口或已
应用原生弹层的 focus source 后，将树焦点控件的 `TextStoreSnapshot`、弹层本地
caret rect 与 `screen_ext` 同步到对应 `ITfContext`；OS `GetFocus()` 与解析结果
不一致时解除 owner 的 TSF 焦点。主窗口与弹层 source 的创建、切换和销毁都通过
owner/source/epoch 身份校验，避免迟到消息命中旧表面。

真实窗口测试 `native_popup_ime_anchor_uses_popup_hwnd_and_defers_until_surface_ready`
覆盖 popup HWND、延迟一帧和关闭后失效；`WM_IME_SETCONTEXT` / `WM_IME_NOTIFY`
的第三方输入法差异仍属于真实桌面验收边界，不能用单元测试替代。

### 4.4 X11 IBus 当前实现与边界

`crates/y901-backend-x11/src/ime/ibus.rs` 的 `IbusIme` 每个 `X11Window` 仍只有
一个 input context；接口只有 `focus_in`、`focus_out` 和
`set_cursor_location`。当前已经完成的是候选点的 owner-local 定位：

- `NativePopupStack.ime_anchor.owner` 是 `Main` 时使用主窗口客户区；
- owner 是 popup 时使用当前主窗口原点 + 同帧 `NativePopupLayer.rect` +
  `ime_anchor.rect`，不读取可能尚未随移动更新的 surface `root_pos`；
- 新表面尚未创建、id/generation 不匹配、焦点 owner 不一致或表面已关闭时
  不消费 pending，等待下一帧或丢弃旧请求；
- owner 切换时只对单一 IBus context 调 `Reset`，避免旧控件组合态泄漏。

这**不等于**弹层拥有独立 IBus focus object 或 per-popup input context；当前
交付范围止于单一 IBus context，不能宣称该能力已完成。IBus 的 XID 级焦点、候选窗真实显示和关闭回退需要在真实
Linux 桌面/输入法会话验收；Xvfb 只验证坐标与生命周期状态机，不能作为 IBus
人工验收证据。

## 5. P1a/P1b 验收证据

| 类别 | 已有覆盖 | 当前验收证据/边界 |
|---|---|---|
| 纯适配：owner 可低于栈顶 | `crates/y901-ui/tests/native_popup_stack.rs` 的焦点、候选点和隐藏/关闭用例 | 后端按 owner id 取表面；owner 下层时不得返回栈顶焦点 |
| 纯适配：单表面与失败闭合 | Win32 单元测试 `plan_native_popup_stack`、X11 `select_native_popup_plan` | 明确 `focus_owner=Popup(下层)` 的单表面行为；不得把 Tooltip 当替身 |
| 真实 Win32 | `crates/y901-backend-win32/tests/native_popup_win32.rs` 的 `native_popup_keyboard_focus_and_ime_route_to_owner` | `SetFocus` 失败不触发 fallback；外部 `WM_ACTIVATE` 关闭；owner 低于栈顶；IME owner-local |
| 真实 Win32 消息覆盖 | 现有测试覆盖正常键盘、CHAR、IME 和内部 `WM_ACTIVATE` | `WM_SYSKEY*`、`WM_IME_CHAR`/`WM_IME_SETCONTEXT`/`NOTIFY`（如目标 IMM 路径需要）、外部 HWND、关闭后回焦 |
| Xvfb | `crates/y901-backend-x11/tests/real_window.rs` 的 `native_popup_keyboard_focus_follows_tree_and_retains_main_focus_out`、`native_popup_external_focus_after_popup_owns_focus_closes_surface`、`native_popup_without_focusable_content_keeps_main_keyboard_focus`、`native_popup_degrades_when_pointer_and_keyboard_are_grabbed` | 内部焦点转移不关闭、popup FocusOut -> root 外部关闭、owner 下层+上层无焦点 Tooltip、`SetInputFocus` 失败、候选点 owner/generation 失效 |
| 资源清理 | 现有 Win32 关闭断言 `GetFocus()==main`、Xvfb 关闭/重建用例 | Win32 HWND/OWNERS；X11 keyboard ungrab → pointer ungrab → FreeGC → DestroyWindow；无悬空焦点/XID |
| 失败注入 | X11 已有 grab 冲突降级；Win32 正常路径 | `SetFocus`/`SetInputFocus`/`GrabKeyboard`/IMM 失败均不销毁浮层、不吞普通键；失败后下一次同步可重试 |

当前 P1a 的键盘/IME owner-local 主路径和 P1b 的多表面生命周期均有实现与定向
测试；验收结论仍必须同时满足“输入归属唯一”和“失败不改变可见性”。真实 IBus/
Orca 与第三方 UIA 客户端的行为按第 8 节边界单独留证，不能由 Xvfb 结构测试
替代。

## 6. 失败语义

| 失败 | 降级 | 禁止行为 |
|---|---|---|
| Win32 `SetFocus(popup)` 失败 | 恢复 `WS_EX_NOACTIVATE`，保留表面，记录并下次同步重试 | 不能 `fallback_native_popups`、销毁 HWND 或关闭树浮层 |
| Win32 `SetFocus(main)` 归还失败 | 记录日志，表面仍按请求关闭；避免继续持有已销毁焦点 | 不能吞掉后续外部焦点事件或让按键永久无宿主 |
| X11 `SetInputFocus` 失败 | 保留表面；焦点仍在主窗口时继续由主窗口队列收键；下次同步重试 | 不能关闭浮层、不能重复抓取/重复投递 |
| X11 `GrabKeyboard` 冲突/失败 | 100ms→2s 退避；按键留给主窗口 | 不能吞键、不能因为冲突销毁表面 |
| IME 不可用或候选定位失败 | 普通键仍按主窗口/owner 路径处理；仅丢弃候选点并记录 | 不能把 IME 失败当成关闭浮层或丢弃按键的理由 |
| owner/表面在同步中途消失 | 释放已落实的焦点并回退主窗口，下一帧按新栈处理 | 不能继续写旧 owner 的焦点缓存 |

当前 Win32 已把焦点同步错误分为瞬时可重试与永久失效：瞬时错误保留表面并
在下一次 sync 重试，永久身份/样式错误丢弃表面并走整栈回退。X11 同样区分
可重试的 `SetInputFocus`/`GrabKeyboard` 失败与已失效表面的收口；不会把一次
瞬时焦点失败直接当成 Overlay fallback。无障碍挂载失败与焦点失败分离：
UIA/AT-SPI 失败只记诊断，不能改变原生表面的存活和输入归属。

## 7. P1b 已实现范围与剩余边界

P1b 已在 P1a 的唯一 owner 语义之上落地：

- `id + token` 索引的有序表面表，支持 2/3 层原生表面、z-order、逐层关闭、
  外部销毁单层重建和失败整栈回退；
- `focus_owner` 只让对应表面获得 OS 键盘焦点；焦点可位于下层，不再等于栈顶；
- `pointer_owner`、owner-local IME anchor 和 applied generation 一起校验；
- Win32 每个原生 HWND、X11 每个原生 XID 各自拥有独立 UIA/AT-SPI 根；
- 主窗口与各表面使用同一份 `UiTree` 语义快照和动作回派路径；
- 弹层渲染在独立表面上按自身物理尺寸与 DPI 重新测量、排版，返回前恢复主窗口
  度量布局与全局矩形，避免不同表面 scale 污染下一帧命中或布局缓存；
- `y901_a11y::rebase_subtree_to_surface_with_size` 是两端共享的 surface-local
  物理像素坐标层；输入仍按主树矩形投回，不混用无障碍输出坐标。

已明确保留或未验收的边界：

- X11 的 per-popup IBus input context/focus object；当前仍是单一 context；
- 真实 Orca/pyatspi 对 X11 多根 AT-SPI 的发现、导航和播报验收；
- 所有真实第三方输入法在弹层组合、候选窗定位和关闭回退上的全矩阵；
- 跨应用原生弹层、透明/阴影/Wayland/macOS 等本契约之外的平台能力。

因此当前合法语义仍是：owner 没有已应用原生表面时由主窗口承载事件；owner
有对应表面时只把 OS 焦点交给该表面；绝不把栈顶当成另一个 owner 的默认替身。

## 8. 剩余验收项

- Win32 `WM_IME_SETCONTEXT` / `WM_IME_NOTIFY` 的第三方 IMM 行为仍需真实
  输入法矩阵补证；未验证的语言/引擎不得标为已通过。
- X11 per-popup IBus context/focus object 当前仍缺失，不能把单 context 的
  owner-local 候选点写成独立输入法上下文。
- X11 需要真实 Linux 桌面、会话 D-Bus/AT-SPI 与 Orca/pyatspi 抽检；Xvfb
  的 adapter 生命周期和 bounds 测试不能替代读屏器人工验收。
- X11 IBus 候选窗在真实候选 UI 上的显示位置仍需桌面验收；当前只证明坐标源、
  generation 和延迟消费状态机。
- 多表面焦点切换、抓取丢失和外部销毁已有回归，但第三方应用/窗口管理器组合
  仍需持续补充平台矩阵，不能从 Xvfb 结果外推完整桌面行为。
