# Native Popup 2.0 契约草案

> 归档说明：本文是实现与验证设计记录；文中 `tests/`、`scripts/` 与设备证据路径
> 指向 Git 标签 `v0.14.0`，当前 `main` 只保留最小守卫。

> 状态：设计草案（2026-12-05），对应 `PLAN_0.12.0.md` 的 M2。
> 本文定义 Win32 与 X11 原生弹层要继续实现的共同语义；不代表功能已经完成。

## 1. 目标与边界

Native Popup 2.0 要把当前“一个最上层非模态越界浮层能显示、能回灌输入”
的首切片，推进到以下能力：

1. 弹层拥有可验证的键盘焦点，Tab/Shift+Tab 只在弹层内循环；
2. 每个原生弹层有独立的无障碍根，UIA / AT-SPI 能读到当前弹层、焦点项和动作；
3. 支持有序多弹层栈，关闭最上层后焦点回到下一层或触发控件；
4. 弹层内 IME 组合、候选窗定位和提交语义与主窗口一致；
5. 跨窗口拖拽至少能正确报告指针捕获丢失并清理半完成手势。

不在本阶段：

- 不做 macOS / Wayland；
- 不做透明、亚像素阴影或窗口管理器的额外装饰；
- 不让 Web 伪装成独立 OS 窗口；
- 不改变“窗口内 Overlay 是默认路径”，原生表面仍是可按窗口启用的能力；
- 不让平台后端拥有控件、焦点或语义的第二份事实源。

## 2. 唯一事实源

`UiTree` 始终唯一拥有：

- 浮层顺序、可见性、锚点与最终客户区矩形；
- 控件实例、焦点 id、指针捕获、事件路由；
- 语义树、动作、无障碍焦点通知；
- IME 目标控件与候选点请求。

平台原生表面只拥有：

- 窗口句柄 / XID 与图形资源；
- 屏幕位置、z-order 与输入抓取；
- 平台焦点句柄、IME 关联和无障碍宿主对象。

平台不得根据自身窗口焦点反推“哪个控件有焦点”。它只消费 `UiTree` 输出的
快照，并把所有按键、文本、IME、指针与无障碍动作换算回同一棵树。

## 3. 快照模型

现有 `UiTree::native_popup_surface() -> Option<NativePopupSurface>` 只够表达
一个表面。M2 改为栈快照，建议命名为 `NativePopupStack`：

```rust
pub struct NativePopupStack {
    pub generation: u64,
    pub layers: Vec<NativePopupLayer>, // 从底到顶
    pub focus_owner: PopupFocusOwner,
    pub pointer_owner: PopupPointerOwner,
    pub ime_anchor: Option<PopupImeAnchor>,
}

pub struct NativePopupLayer {
    pub id: String,
    pub rect: Rect,       // 主窗口客户区坐标，允许越界
    pub anchor: Rect,     // 触发控件客户区矩形
    pub z_index: u32,     // 与 layers 顺序一致，显式便于诊断
    pub modal: bool,
    pub wants_focus: bool,
}

pub enum PopupFocusOwner {
    Main,
    Popup(String),
}

pub enum PopupPointerOwner {
    Main,
    Popup(String),
    Lost,
}

pub struct PopupImeAnchor {
    pub owner: PopupFocusOwner,
    pub rect: Rect,       // owner 自己的坐标系
}
```

具体字段可以在实现时调整，但必须保持三条语义：

1. **ordered layers**：从底到顶，不能靠平台临时枚举窗口反推；
2. **single focus owner**：主窗口或一个弹层，不允许两个键盘/IME 所有者；
3. **generation**：任何栈内容、顺序、矩形或焦点变化都递增，后端据此做差分，
   不靠字符串比较猜测生命周期。

快照只包含需要平台托管的浮层。普通窗口内 Overlay 与纯 Tooltip 不进入栈。

## 4. 多弹层不变量

1. `layers` 顺序必须与 `UiTree.popups` 中可见、需要原生托管的浮层一致；
2. 每个 `id` 在栈内唯一，表面生命周期与 id 绑定；
3. 只有最上层非模态层可成为 `pointer_owner`；模态层阻断下层；
4. 只有 `focus_owner` 对应的表面接收 OS 键盘焦点与 IME 关联；
5. Esc 关闭最上层可关闭弹层；若它已无父层，则焦点回到 `prev_focus`；
6. 点击外部由同一棵 `UiTree` 决定关闭哪些层，平台不得自行按窗口矩形关闭；
7. 任一层被删除，后端必须在同一帧销毁对应表面或 XID；不得留下空窗口；
8. 弹层矩形/尺寸变化只更新受影响表面，但 z-order 与焦点变化必须整栈校验；
9. 默认最多 8 层；超过上限或任一顶层表面创建失败，**整栈**回退窗口内 Overlay，
   不做一半原生、一半 Overlay 的混合模式。

## 5. 焦点语义

### 5.1 打开

- `UiTree` 选中的第一个可聚焦控件决定弹层焦点；无焦点控件时保持主窗口焦点；
- 平台只在 `focus_owner` 从 `Main` 变为 `Popup(id)` 时把 OS 键盘焦点交给
  顶层表面；
- 键盘事件仍被翻译成统一 `RawEvent`，复用同一 keymap、repeat、IME 过滤与
  快捷键逻辑；
- Tab/Shift+Tab 由 `UiTree` 在弹层子树内循环，不交给 Win32 默认对话框导航或
  X11 窗口管理器遍历。

### 5.2 关闭与回焦

- `UiTree` 先执行 `Focus(false)`、关闭副作用和焦点恢复，再输出新栈快照；
- 平台看到快照变化后，把 OS 焦点切到新的 `focus_owner`；
- 关闭后的焦点优先级：下一层弹层的记忆焦点 → 原始触发器 `prev_focus` →
  主窗口首个可聚焦控件；
- 目标控件已删除、隐藏或禁用时继续向下一优先级回退，不能把焦点丢进空窗口。

### 5.3 外部失焦

- 整个应用窗口失活时，关闭所有原生弹层并恢复触发链，不关闭主窗口；
- 弹层之间切换焦点不算外部失焦；
- 指针捕获丢失只清理捕获与半完成手势，不等同于关闭全部弹层；
- IME 组合进行中失去目标时，取消预编辑并清空 repeat 状态，避免下一次按键
  被误判为重复。

## 6. 无障碍语义

每个原生层必须有**独立可发现的根对象**，而不是把同一个弹层节点再挂一次：

### Win32

- 弹层 `HWND` 的 `WM_GETOBJECT` 返回该层的 UIA/AccessKit 根；
- 根下只暴露该浮层子树，不复制主窗口同级节点；
- 焦点项、活动后代、菜单/列表框角色、`ExpandCollapse`、`SelectionItem`
  与默认动作继续由 `y901-a11y` 映射；
- 动作回派到主窗口事件队列，目标 id 必须经 `UiTree` 校验仍存在；
- 模态时把背景根标为不可交互；非模态时背景仍可读，但焦点通知只发给当前
  `focus_owner`。

### X11 / AT-SPI

- 每个 `override-redirect` 表面有独立可访问对象与稳定 id；
- `GetItems` / `GetChildren` 返回弹层根，不伪装成主窗口的直接子节点；
- 焦点、动作和文本接口与 Win32 共用同一份语义快照与动作路由；
- 抓取失败但表面仍显示时，无障碍仍必须可读、可执行点击/选择；
- 表面销毁或整栈回退时必须发送 `StateChanged`/`Focus` 清理事件，不能让读屏器
  持有失效节点。

Web 继续使用窗口内 ARIA 镜像，不进入本契约。

## 7. IME 契约

1. `UiTree` 输出形如 `PopupImeAnchor { owner, rect }` 的候选点请求；
2. `owner == Main` 时沿用现有主窗口坐标换算；
3. `owner == Popup(id)` 时，平台把 `rect` 从该弹层客户区换算到屏幕坐标；
4. Win32 的 `ImmSetCompositionWindow` / `ImmSetCandidateWindow` 必须绑定当前
   焦点表面；X11 的 IBus 焦点对象必须切到同一 `focus_owner`；
5. composition commit 只能插入一次；焦点在组合中切换时取消预编辑；
6. 候选点请求在表面延迟创建、失败回退或关闭帧中不得使用旧根坐标。

## 8. 输入与捕获

- 指针事件统一换算成主窗口客户区坐标后进入 `UiTree`；
- 只有最上层非模态层可安装弹层抓取；多层的下层不抢抓取；
- 指针捕获的 owner 由 `UiTree` 决定，平台只在 owner 变化时调用
  `SetCapture` / `XGrabPointer`；
- 抓取失败不阻止弹层显示，但必须输出可诊断状态并周期性退避重试；
- 跨窗口拖拽离开 owner 后，`pointer_capture_lost()` 必须清理：
  - 捕获 owner 与按钮状态；
  - 悬停链、光标形状；
  - 半完成的选择/拖拽/分隔条手势；
  - 任何只存在一次的延迟 MouseUp 配对；
- 不允许因为丢失 MouseUp 而让下一次普通点击被吞掉。

## 9. 平台映射

### Win32

- 主窗口保持 owner；每层使用 `WS_POPUP | WS_EX_TOOLWINDOW`；
- 非焦点层可继续 `WS_EX_NOACTIVATE`，焦点层必须允许接收键盘焦点；
- `WM_MOUSEACTIVATE` 不负责切换框架焦点，仍由 `UiTree` 决定；
- 键盘、字符、IME、指针消息统一换算并投递到主窗口队列；
- `WM_ACTIVATE(WA_INACTIVE)` 触发“外部失焦关闭”，但弹层之间切换要过滤；
- z-order 只使用 owner-owned popup 的相对顺序，不抢其他应用的前台层级。

### X11

- 每层使用独立 `override-redirect` 顶层窗口与连接；
- 只有焦点层选择 `FocusChangeMask`、`GrabKeyboard` 并绑定 IBus；
- 非焦点层保留指针/Expose 掩码，不做键盘抓取；
- `SetInputFocus` 只由 `focus_owner` 变化驱动，不能跟随每次重绘；
- `ConfigureWindow` 显式维持从底到顶的 sibling 顺序；
- 表面销毁时先解键盘抓取、再解指针抓取，最后释放 GC 与 XID；
- 任何抓取冲突继续按现有 100ms→2s 退避，不阻塞渲染或无障碍。

## 10. 失败与回退

| 失败 | 行为 |
|---|---|
| 第一层建窗失败 | 整栈降级为窗口内 Overlay，浮层逻辑与焦点不回退 |
| 后续层建窗失败 | 整栈降级，不允许焦点在“原生层 + Overlay 层”之间跳 |
| 焦点设置失败 | 标记 shaping-like 诊断状态；保留表面，键盘回灌主窗口，但焦点语义仍由树维护 |
| 无障碍根挂载失败 | 表面可继续显示；诊断计数递增，不能伪报 UIA/AT-SPI 已可用 |
| 指针/键盘抓取失败 | 表面显示；退避重试；输入仍按普通窗口事件尽力处理 |
| IME 绑定失败 | 禁用该层 composition；提交退回字符事件，不吞键 |
| 表面被外部销毁 | 同帧重建一次；再失败则整栈 Overlay 回退 |

整栈回退不是关闭浮层：`UiTree.popups`、焦点、选择和业务回调保持不变。

## 11. 可观测性

调试快照至少包含：

```json
{
  "generation": 42,
  "hosting": "native",
  "fallback": null,
  "layers": [
    {"id": "menu", "rect": [10, 10, 180, 200], "z": 0, "focus": true}
  ],
  "focus_owner": "menu",
  "pointer_owner": "menu",
  "ime_owner": "menu",
  "surface_errors": [],
  "grants": {"win32_pointer": "ok", "win32_keyboard": "ok", "a11y_root": "ok"}
}
```

字段命名应与现有 render stats / debug.html 的稳定 JSON 规则一致；默认关闭，
`Y901_DEBUG_POPUP=1` 或应用显式开启时输出。日志不得按每帧重复刷屏。

## 12. 实施切片

### P0：栈快照与生命周期

- 把单表面选择改为 `NativePopupStack`；
- Win32/X11 后端维护按 id 索引的表面表，按 generation 做增删改；
- 仍复用现有焦点行为，只验证多表面 z-order、移动、关闭与资源回收；
- 先保持最多 1 个焦点表面：最顶层。

验收：双/三层打开、移动、逐层关闭，无资源泄漏，失败整栈回退。

### P1：焦点与 IME

- 引入 `focus_owner` / `pointer_owner` / `ime_anchor`；
- 顶部表面接收 OS 焦点并复用同一事件翻译；
- Tab 循环、Esc 逐层关闭、外部失焦、焦点恢复矩阵；
- Win32 IME 切上下文，X11 IBus 切焦点对象。

验收：真实 Win32 窗口与 Xvfb 各跑同一组焦点/IME 操作脚本。

### P2：无障碍根

- Win32 `WM_GETOBJECT` 与 X11 AT-SPI 根接到当前层语义树；
- 焦点/动作/模态背景状态事件；
- 读屏器至少一次人工抽检，机器 AXTree/AT-SPI 只作回归证据。

### P3：拖拽与诊断

- 跨窗口拖拽捕获丢失清理；
- `Y901_DEBUG_POPUP=1` 快照、surface error 计数与测试探针；
- 性能护栏：多层移动/关闭不触发整窗重复建表面。

## 13. 验收矩阵

| 场景 | Win32 真窗口 | X11/Xvfb | 单元/契约 |
|---|---:|---:|---:|
| 越界打开、移动、缩放 | 必须 | 必须 | 矩形换算 |
| Tab / Shift+Tab 弹层内循环 | 必须 | 必须 | 焦点事务 |
| Esc 逐层关闭并回焦 | 必须 | 必须 | 栈顺序 |
| 点击外部关闭最上层 | 必须 | 必须 | 命中/捕获 |
| 模态阻断背景 | 必须 | 必须 | 事件路由 |
| 双/三层菜单 | 必须 | 必须 | 表面差分 |
| 外部失焦关闭栈 | 必须 | 必须 | 生命周期 |
| IME 候选点跟随焦点层 | 必须 | 必须 | 坐标换算 |
| UIA / AT-SPI 根与动作 | 必须 | 必须 | 语义快照 |
| 指针捕获丢失清理 | 必须 | 必须 | 手势状态 |
| 建窗/A11y 失败整栈回退 | 必须 | 必须 | 失败注入 |
| 关闭/重建资源计数不增长 | 必须 | 必须 | 诊断计数 |

所有“必须”项都要有可复现脚本或测试名；只用人工截图不算验收。

## 14. 待定问题

1. 菜单是否一律 `wants_focus = true`，Tooltip 是否恒为 false？当前倾向：是。
2. X11 焦点层是否保留 `GrabKeyboard`，还是只依赖 `SetInputFocus`？当前倾向：
   保留抓取，确保 WM 不改变层级与按键目标。
3. 每个弹层一个 AccessKit 根会增加节点 id 映射复杂度；先做“一个顶层根 + 子层
   虚拟节点”还是“每表面一根”？当前倾向：每表面一根，符合读屏器实际导航模型。
4. Win32 是否共享 D3D11 device 以减少多表面显存？首版按表面独立，P0 后再评估。
5. 跨窗口拖拽是否支持真正跨应用 drop？M2 只要求本应用内主窗口↔弹层，不承诺
   任意第三方窗口。
