# Native Popup 2.0 P1b：多原生表面实现决策

> 归档说明：本文是实现与验证设计记录；文中 `tests/`、`scripts/` 与设备证据路径
> 指向 Git 标签 `v0.14.0`，当前 `main` 只保留最小守卫。

> 状态：核心实现已落盘（2026-12-06）。上游契约见
> [native-popup-2-contract.md](native-popup-2-contract.md)。
>
> 本文覆盖 P1b：在 P1a 的焦点、IME 与外部失焦基础上，把“只托管栈顶一层”
> 扩展为“按快照托管有序多层”。当前 Win32/X11 已在 `a11y` feature 下实现
> 每个原生表面独立的 UIA/AT-SPI 根，并共用
> `y901_a11y::rebase_subtree_to_surface` 生成 surface-local 子树。
>
> X11 的 Xvfb 回归已覆盖 adapter 数量、稳定根 id、bounds、焦点与逐层释放；
> 但尚未用 Orca/pyatspi 查询真实会话总线上的 AT-SPI 多根，真实读屏器人工
> 验收仍未完成，详见第 10 节。

## 1. 当前基线

> 历史说明：P0/P1a 曾只托管 `layers.last()` 的单个原生表面。该状态已经被
> 当前按 `id + token` 索引的有序多表面表取代；下文的“已完成”均指
> 2026-12-06 工作树，而不是旧的单表面规划稿。

- `UiTree::native_popup_stack()` 已输出完整有序层、generation、焦点 owner、
  指针 owner 与 owner-local IME anchor。
- 布局阶段把从最低越界层到栈顶的连续后缀标为 `native`；后端只消费
  `layers[].native`，不再通过 `Popup::is_native()` 猜层序。
- Win32 / X11 都已维护按 id + token 索引的有序表面表，支持 2/3 层同时原生、
  逐层关闭、外部销毁单层重建和失败整栈回退。
- P1a 的焦点回灌、owner-local IME、外部失焦与捕获丢失路径被多表面复用。
- Win32 每个原生 HWND 有独立 `WindowsUia` 根；X11 每个原生 XID 有独立
  `NativePopupA11y + UnixAtspi + NodeIdMap`。两边共用
  `y901_a11y::rebase_subtree_to_surface` 生成 surface-local 子树。

## 2. 新的唯一事实源

`UiTree` 继续唯一拥有：

- 哪些 popup 可见、顺序、几何与是否需要原生表面；
- 当前焦点 owner、指针 owner 与 IME anchor；
- 关闭、回焦、捕获丢失和业务状态。

后端只拥有：

- `id -> surface` 表；
- 每个表面的 HWND/XID、渲染器、OS 焦点与输入抓取状态；
- 每个表面的唯一 token，用于防止句柄复用误删。

后端不得：

- 重新推导层序；
- 把 `HashMap` 遍历顺序当 z-order；
- 用平台窗口焦点反推树内焦点；
- 在部分层创建失败时保留“半原生半 Overlay”的混合栈。

## 3. 快照扩展

`NativePopupLayer` 增加显式字段：

```rust
pub struct NativePopupLayer {
    pub id: String,
    pub rect: Rect,
    pub anchor: Rect,
    pub z_index: u32,
    pub modal: bool,
    pub wants_focus: bool,
    /// 布局阶段已决定该层由平台表面托管。
    pub native: bool,
}
```

要求：

1. `native` 是快照事实，后端不得再读 `Popup::is_native()`；
2. `z_index` 必须等于 `layers` 下标；
3. `native == true` 的层必须形成从某一层到栈顶的连续后缀；
4. 若最上层需要原生表面，则它下面的所有可见层也必须进入该后缀，避免
   “上层在主窗口 Overlay、下层在独立窗口”导致 z-order 反转；
5. `generation` 在层集合、顺序、几何、native 标志、焦点/指针 owner 或
   IME anchor 变化时递增。

## 4. 布局选择算法

输入：全部打开且非空的可见 popup、`NativeWhenClipped`、模态状态。

```text
if hosting != NativeWhenClipped: 不标 native
if 可见层数 > MAX_NATIVE_POPUP_LAYERS: 全部不标 native
if 存在可见模态层: 全部不标 native
else:
    first_native = 最低的“自然矩形 != 视口夹取矩形”层下标
    if first_native 存在:
        从 first_native 到栈顶全部标 native
    else:
        全部保持 Overlay
```

该算法保证：

- 只有越界层及其上层离开主窗口；
- 下层仍在主窗口 Overlay，且位于所有原生表面之下；
- 不会出现原生层被后绘制的 Overlay 覆盖；
- 失败回退时仍是一次整栈决策。

## 5. 后端表面身份

每个表面在创建时生成后端本地唯一 token：

```rust
struct PopupSurfaceToken(u64);
```

表面表项保存：

- `id`；
- `token`；
- `generation`；
- 平台句柄；
- 最近一次成功应用的 `Rect`；
- 键盘焦点状态与抓取状态。

所有注销、销毁、焦点释放和抓取释放都必须同时校验 `id + token`。裸
HWND/XID 只能用于系统调用，不能作为长期身份。外部销毁后句柄被系统复用时，
旧 token 的 Drop 不得删除或销毁新表面。

## 6. 同步算法

每帧只消费一次 `NativePopupStack` 快照，按以下顺序执行：

```text
1. 校验快照结构性不变量；失败 -> fallback whole stack
2. 计算 desired = native==true 的层（连续后缀）
3. 删除 desired 中不存在的旧表面（先解焦点/抓取，再销毁）
4. 按 z_index 从底到顶创建缺失表面
5. 按 z_index 从底到顶更新几何与渲染
6. 只有 focus_owner 对应表面可拥有 OS 键盘焦点
7. 只有 pointer_owner 对应表面可拥有指针抓取
8. 完成创建后才应用 IME anchor
```

任何创建或几何更新失败：

- 立即销毁本次已创建的全部新表面；
- 保留 `UiTree` 的 popup、焦点和业务状态；
- 整栈切回 `PopupHosting::InWindow`；
- 整窗标脏；
- 不在同一帧重试创建，避免抖动。

单层渲染失败可先销毁失败层并要求整栈回退；表情绪不得只留在后端。

## 7. 焦点与输入

- `focus_owner` 最多对应一个表面。焦点从 A 切到 B 时，先释放 A 的 OS
  焦点与 IME，再设置 B；顺序由快照中的 owner 变化驱动。
- `focus_owner == Main` 时，所有表面恢复 `NOACTIVATE`/未抓键盘状态，主窗口
  持有键盘焦点。
- 键盘、CHAR、IME 消息仍换算为统一事件并投递主窗口队列，目标 id 由树校验。
- 指针抓取只允许 `pointer_owner` 对应表面；其它表面不得抢占。
- 外部失焦统一关闭全部原生层，不在后端逐层自行决定业务关闭。

## 8. z-order

- Win32：按 `layers` 从底到顶，对需要原生托管的表面依次建立相对顺序；
  不抢其它应用的前台层级。
- X11：使用显式 sibling 顺序，不能依赖创建时间或窗口管理器自行排列。
- 更新几何时不得隐式改变 z-order；只有快照层序变化才执行 restack。
- 栈内容未变时不重复 restack。

## 9. IME

- `ime_anchor.owner` 必须等于 `focus_owner`，否则丢弃。
- Popup owner 必须匹配对应表面 token、id 与 generation。
- 新表面尚未创建时保留 pending IME，不得退回主窗口坐标。
- 表面关闭、重建、几何变化导致 owner 坐标系失效时，清除 pending。
- Win32 在 owner 表面 HWND 上设置 composition/candidate window。
- X11 仍使用单一 IBus context 时，候选点必须按 owner 表面换算到根坐标；
  per-owner focus object 留到后续切片。

## 10. 每表面独立无障碍根

每个原生表面必须拥有自己的平台根对象，而不是把同一弹层节点重复挂到主窗口根：

- Win32：每个 popup HWND 在显示前建立独立 `WindowsUia` 根，`WM_GETOBJECT`
  返回该根的 provider；主窗口 UIA 快照剔除已有原生根的 popup 子树，窗口内
  Overlay 仍保留。共享 rebase 先把子树变成 surface-local，UIA 适配层再补偿
  popup 客户区屏幕原点。
- X11：每个 `override-redirect` 表面拥有独立 `NativePopupA11y`、`UnixAtspi`
  和 `NodeIdMap`；根对象使用稳定的非用户文本名称，根下只暴露该 popup 子树。
  AT-SPI adapter 的 root window bounds 使用 `pos + surface size` 的实际屏幕
  矩形，树本身保持 surface-local。
- 动作必须用产生它的 adapter 的 `NodeIdMap` 反查，再回派同一个 `UiTree`；
  合成根动作忽略，已删除节点丢弃并做有界诊断。
- Accessibility 是 best-effort：Win32 UIA 挂载失败只写诊断，X11 adapter
  创建/推送失败不影响原生表面；任何 a11y 失败都不能升级为 `fallback_native_popups`。
- surface 销毁或整栈回退时先释放 adapter，再销毁 HWND/XID，确保读屏器收到
  根失效而不是继续持有已销毁窗口。

测试边界：

- Win32 已有真实窗口 UIAutomation 查询，覆盖独立根、动作回派和
  `ClientToScreen + surface-local` bounds；不等同于 Narrator 人工验收。
- X11 已在 Xvfb 覆盖独立 adapter 数、稳定根 id、root bounds、焦点状态和逐层
  生命周期；尚未用 Orca/pyatspi 查询真实会话总线上的多根可见性，不能声称
  读屏器人工验收通过。

## 11. 测试矩阵

共享 UI/契约测试：

- 连续后缀选择：无越界、底层越界、中层越界、栈顶越界；
- 模态与超限整栈失败闭合；
- `native` 与 `z_index`、栈顺序一致；
- 快照 generation 对 native 标志变化敏感；
- 关闭中间层后代理层重排与回焦顺序。

Win32 真窗口（`native_popup_win32.rs`）：

- 2/3 层同时越界、z-order、逐层打开/关闭：
  `native_popup_three_layers_z_order_focus_ime_and_incremental_close`；
- 焦点只在 owner 层、IME 绑定 owner HWND：
  `native_popup_keyboard_focus_and_ime_route_to_owner`、
  `native_popup_ime_anchor_uses_popup_hwnd_and_defers_until_surface_ready`；
- 外部销毁一个表面后只重建该层：
  `native_popup_external_destroy_rebuilds_only_the_lost_layer_once`；
- 创建/几何/渲染失败整栈回退：
  `native_popup_create_geometry_or_render_failure_falls_back_whole_stack`；
- 独立 UIA 根、surface-local bounds、失败保留表面：
  `native_popup_a11y_independent_root_and_action_roundtrip`、
  `native_popup_a11y_bounds_are_surface_local`、
  `native_popup_a11y_mount_failure_keeps_native_surface`。

X11/Xvfb（`real_window.rs`）：

- 2/3 层 sibling 顺序稳定、逐层关闭不泄漏 XID/grab；
- 只有焦点层抓键盘，外部失焦关闭全栈；
- IME owner-local 坐标与 generation/延迟消费；
- 每表面独立 AT-SPI 根：
  `native_popup_atspi_adapters_are_per_surface_and_lifecycle_scoped`；
- 该用例验证 2 个 adapter、稳定根 id、实际 X11 屏幕 bounds、焦点唯一性、
  关闭顶层只释放对应 adapter、全部关闭后 adapter 数为 0。

## 12. 交付状态

1. UI 快照 `native` 与连续后缀选择：已完成；
2. Win32/X11 token 化有序表面表：已完成，支持 2/3 层；
3. 多层 creation/restack/逐层销毁：已完成并有真窗口回归；
4. 焦点/IME/抓取跨层矩阵：主路径已完成，真实第三方输入法矩阵仍待补；
5. 每层独立无障碍根：Win32/X11 已实现，X11 Orca/pyatspi 真实查询未验收。

后续工作不得重新引入“后端二次猜 native 层序”或“部分原生、部分 Overlay”
的第二套事实源。
