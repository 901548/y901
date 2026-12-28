# 无障碍集成指南

> 版本基线 / Version baseline: `0.16.0`

> 事实基线：crates.io 最新已发布版本为 `0.16.0`（上一版 `0.15.0`）；`y901::app` 为实验性 v1。本文描述当前源码的无障碍映射与平台接线，
> 不把旧版本验收日志当成当前版本的证据。所有真实读屏器验收以
> [PLATFORMS.md](PLATFORMS.md) 与 [STATUS.md](STATUS.md) 为准。

Y901 的无障碍能力由 `a11y` feature 显式开启，默认关闭。核心流程是：

```text
Widget::semantics / UiTree 语义树
        ├─ AccessKit TreeUpdate → Windows UIA / Linux AT-SPI
        └─ ARIA 纯映射 → Web 隐藏 DOM 镜像
```

映射层位于 `y901_a11y`，平台适配器由各后端按目标平台和 feature 接入。

## 1. 语义树到 AccessKit / ARIA

### 1.1 语义字段

`Semantics` 定义在 [y901-ui/src/widget.rs](../crates/y901-ui/src/widget.rs)，主要
字段与用途如下：

| 字段 | 用途 |
|---|---|
| `label` | 可访问名称。必须是静态元数据（字段名、按钮名等），不得拼接用户输入或密码 |
| `value` / `description` | 当前值与补充说明；敏感节点会在出口脱敏 |
| `role` | Y901 角色，映射到 AccessKit 或 ARIA 角色 |
| `actions` | 节点支持的 `ActionSpec` 列表 |
| `exposed_to_ai` | 是否进入无障碍/外部工具树；默认关闭，false 时整棵子树跳过 |
| `sensitive` | 敏感标记；触发所有无障碍出口的最后一道脱敏 |
| `disabled` / `focused` / `state` | 控件状态；`focused` 由框架注入，组件不应自行伪造 |
| `expanded` / `has_popup` / `selected` / `checked` / `level` | 展开、弹层、选择、勾选、层级状态 |
| `value_range` / `value_step` / `orientation` | 数值范围、步进与方向 |
| `controls` / `active_descendant` / `labelled_by` / `described_by` | 节点关系 |
| `live` / `modal` / `required` / `invalid` | 实时区域、模态、必填与校验状态 |
| `text_selection` | 文本编辑控件的选区/光标（UTF-8 字节偏移，相对 `value`） |

`level` 约定为 1-based（与 ARIA `aria-level` 一致）。AccessKit 0.25 的
`Node::level()` 是 0-based，映射层会把正值 `level - 1` 后再写入 AccessKit；
`level(0)` 不会写入。`TreeView` 虚拟项以 `depth + 1` 设置 `level`，同时保留
0-based 的 `level` 兼容 prop。

### 1.2 角色映射

- AccessKit：未知角色映射为 `Role::Unknown`，不猜测；`panel` / `split_view` 映射为
  `GenericContainer`；`text_input` 根据 `sensitive` 与多行属性细化为
  `PasswordInput` / `MultilineTextInput` / `TextInput`。
- ARIA：角色表独立维护，未知角色落到 `generic`；`window` 映射为 `application`，
  `panel` / `split_view` / `scroll_view` 映射为 `group`。

### 1.3 动作与关系

- 动作映射覆盖 `click` / `toggle` / `dismiss` / `close` / `select*` / `open` →
  `Click`，`focus` → `Focus`，`set_text` / `set_value` / `set` → `SetValue`，
  `scroll_up*` / `scroll_down*` → `ScrollUp` / `ScrollDown`，`step` →
  `Increment` / `Decrement`，`expand` / `collapse` → `Expand` / `Collapse`。
- `route_action` 把 AccessKit 动作转换为 `Focus` / `Blur` / `UiEvent::Action`；
  `SetValue` 只有在 `ActionData` 类型匹配时才派发，不猜测值。
- `dispatch_action_request` 使用最近一次推送的 `NodeIdMap` 反查 Y901 节点，并用
  `UiTree::a11y_focus_target` 校验节点仍存在。真实控件按记录的默认激活动作精确回派；
  虚拟子节点保留 `click` 给父容器翻译；已删除节点返回 `NodeGone`。
- `ListView` / `Table` / `TreeView` / `MenuBar` 的虚拟节点同时接受平台默认
  `click` 与其语义声明的规范动作名，且只为当前导出、可见/可排序的目标生成父容器
  索引动作；小数、非有限值、越界索引与禁用态均 fail closed。
- 文本选区：设置了 `Semantics::text_selection` 的非敏感节点会额外生成一个
  `Role::TextRun` 子节点，`value` 来自 `Semantics::value`，`character_lengths`
  按字素簇的 UTF-8 字节长度生成（病态超长簇退回逐 `char`）。文本控件节点持有
  `text_selection` 并声明 `Action::SetTextSelection`；平台动作回派时把
  `TextPosition.character_index` 还原成 UTF-8 字节偏移，经
  `UiEvent::SetTextSelection` 交给 `TextInput`/`TextArea`，由控件收敛越界值并
  吸附到字素边界。`TextRun` 是出口合成的虚拟节点，不进入 Y901 语义树或外部
  工具网关。
- `labelled_by`、`described_by`、`controls`、`active_descendant` 的悬空引用会被丢弃。
  敏感节点屏蔽 `described_by`，但保留 `labelled_by`（字段名通常仍是必要的名称语义）。
- 几何 bounds 来自语义 `rect`；原生弹层子树通过
  `rebase_subtree_to_surface_with_size` 平移到 surface-local 坐标并按目标表面实际
  物理尺寸缩放（兼容独立整数或分数缩放），根 bounds 固定为完整表面尺寸。任一
  坐标或尺寸非法时事务式失败，不提交独立根更新并保留主树中的弹层子树（fail open）。

### 1.4 敏感字段

敏感内容在所有无障碍出口执行统一脱敏：

- `value` / `description` 使用固定占位“敏感内容已隐藏”；空密码框仍导出空串，避免
  误报“有值”或丢失可编辑值语义。
- `text_selection` 在敏感节点上整体忽略：密码框不生成 `TextRun`，也不导出选区，
  因为掩码文本的字节长度与原文不等，偏移会泄露原文结构。
- AccessKit 不导出敏感节点的当前数字值（min/max/step 仍保留），改用固定占位文本；
  ARIA 不输出敏感节点动作参数表，并标记 `data-y901-sensitive`。
- `label` 不参与自动脱敏，因此组件必须把密码、令牌、动态用户内容放进
  `value` / `description`，绝不能放进 `label`。

### 1.5 稳定节点身份

AccessKit 的 `NodeId` 由 Y901 节点 id 的 FNV-1a 64 哈希生成，碰撞时线性探测，跨帧
稳定。这样列表删行不会让后续节点的动作落到邻居；但动作仍必须使用当帧 `NodeIdMap`
校验，旧节点被删除后不能命中。

### 1.6 应用级 live announcements

`UiTree::announce(text, priority)` 提供有界的应用级公告队列，`priority` 为
`AnnouncementPriority::Polite` 或 `Assertive`：

- 文本首尾空白会被去除；空文本忽略并返回 `0`。连续重复的同优先级同文本返回
  上一次序号（去重），否则分配单调递增序号；`clear_announcements()` 只清空历史，
  不回退序号。
- 历史窗口上限为 32 条（`announcements()` / `latest_announcement(priority)` 可查），
  无界增长不会泄漏内存。
- 有公告时，`UiTree::snapshot()` 在根节点末尾暴露两个**稳定虚拟节点**：
  `__y901_live_polite`（`status` + `LiveRegion::Polite`）与
  `__y901_live_assertive`（`alert` + `LiveRegion::Assertive`），文本取对应优先级
  最新公告；`state["sequence"]` 携带序号供平台层判断是否已消费。无公告时不会
  凭空多出节点；若用户控件占用了保留 id，虚拟节点让位而不是制造重复 id。
- AccessKit 出口导出为 `Role::Status` / `Role::Alert` 与
  `Live::Polite` / `Live::Assertive`；ARIA 出口导出为 `role="status|alert"`、
  `aria-live`、`aria-atomic="true"`，并把公告文本写进**元素文本内容**（不写
  `aria-label`），以标准的 live region 内容变化触发浏览器播报。
- 平台桥仍依赖现有的“帧后推送语义快照”路径：`announce` 会请求整窗重绘，下一帧
  的语义变化经各后端适配器推给 UIA / AT-SPI / DOM。真实 Narrator / Orca /
  浏览器读屏器的朗读效果仍未人工验收（**NOT VERIFIED**）。

## 2. 平台适配器

### 2.1 Windows UIA

- 使用 `accesskit_windows` 的 `SubclassingAdapter`；适配器必须在 `ShowWindow` 之前
  挂载，失败时按降级路径运行。
- 原生弹层拥有独立 UIA 根；桥与表面销毁顺序已加固，避免读屏器短暂持有已失效节点。
- 动作队列为有界队列（上限 256，满时丢最旧），推送时保存最新树供新客户端初始化并
  触发 UIA 事件。
- `scripts/uia-smoke.ps1` 在当前 Windows 桌面启动 `a11y_smoke` 示例的真实 HWND，
  并通过 Windows UI Automation 客户端驱动 `InvokePattern` / `TogglePattern` /
  `ValuePattern` / `RangeValuePattern`，同时断言密码节点 `IsPassword=true` 且 UIA
  树中不出现口令原文。该冒烟覆盖真实 HWND 的 UIA 树与动作回派，但不等同于
  Narrator 朗读、焦点顺序和完整控件矩阵的人工验收（**NOT VERIFIED**）。

### 2.2 Linux AT-SPI

- 使用 `accesskit_unix::Adapter` 经 D-Bus 暴露 AT-SPI，不绑定具体窗口类型。
- 依赖在 crate 内仍以 `accesskit_unix` 别名导入；实际包是精确固定的
  `nexaccess-unix 0.3.11`（基于 `zbus 6.9.0`），用于避开上游 `zbus 5.19`
  的 `RUSTSEC-2026-0724`。待官方 AccessKit 支持 `zbus >= 6.9` 后评估回切；
  该第三方端口的来源、许可证与行为差异需持续复核，详见
  [DEPENDENCIES.md](DEPENDENCIES.md)。
- 已接入主窗口与原生弹层的独立 AT-SPI root bounds 与 window focused 状态。
- 实验性原生 Wayland 后端在同时启用 `wayland,a11y` 后接入同一个
  `accesskit_unix` 桥：主 surface 与每个原生 `xdg_popup` surface 各自拥有独立
  AT-SPI 根，各自维护最近一次推送的 `NodeIdMap`。Wayland 没有全局窗口原点，
  因此所有根 bounds 固定为 surface-local 物理像素 `(0,0)..(width,height)`，不能
  当作真实桌面全局坐标。键盘焦点来自 `wl_keyboard` 的 enter/leave，并按
  `keyboard_surface` 区分主窗口与具体弹层；动作经产生它的适配器的映射回派，
  未知、已删除或合成根节点直接丢弃。适配器失败不影响窗口生命周期。
- 独立弹层根只在当前帧成功提交且 AT-SPI 客户端已连接时才从主树过滤对应弹层；
  快照缺失、重基准失败或适配器未激活时 fail-open，弹层仍留在主树中。
- 弹层 adapter 未激活或提交失败时 fail-open：弹层仍保留在主树，不因无障碍失败阻断
  原生弹层；动作队列与 UIA 同类，上限 256。
- 同时存在 IBus raw D-Bus 与 AT-SPI D-Bus 两套连接，二者职责独立。
- `scripts/atspi-smoke.sh` 在私有 session bus + AT-SPI registry + Xvfb 中启动
  `a11y_smoke`，通过真实 D-Bus 查询应用/窗口/控件角色与名称，调用按钮 `click`
  更新状态文本、复选框 `click` 切换 `Checked`、`EditableText.SetTextContents`
  更新输入框，并检查滑块 `Value` 的 0.4 / 0.0..1.0 / 0.1 以及密码
  `PasswordText` 不暴露 `Text`/`EditableText`、口令原文不进入 AT-SPI 树。
- 迁移到固定 `nexaccess-unix` 端口后已重跑该私有总线冒烟：AT-SPI 树、按钮/
  复选框动作、文本编辑、滑块值与密码脱敏均通过；X11 `a11y,shaping` 单测与
  workspace `--all-features --lib` 也通过。
- 该脚本证明 AT-SPI 自动化客户端能看到并操作真实 AccessKit 适配器树，但没有
  启动 Orca；读屏器朗读、焦点顺序、真实桌面会话与原生弹层多根验收仍未执行
  （**NOT VERIFIED**）。
- Wayland 的 AT-SPI 适配器（主 surface 与每个原生弹层的独立根）目前只有 crate
  级单测覆盖（surface-local bounds、焦点同步、独立映射动作回派、主树过滤与
  fail-open），尚未在真实 GNOME/KDE compositor 或 Orca 下验收（**NOT VERIFIED**）。

### 2.3 Web ARIA 镜像

- 使用视觉隐藏但仍在无障碍树中的 DOM 容器（1px + clip，不能使用 `display:none`）。
- 默认路径下真实浏览器焦点在隐藏的 `<input>` / `<textarea>` IME 代理上；镜像节点
  默认只读，只提供角色、名称、状态、关系与导航结构，不抢焦点。
- 文本 selection/caret 由隐藏原生代理持有并由浏览器自身暴露；只读 ARIA 镜像
  不复制选区，也不声称提供屏幕放大镜所需的字符级选区几何。
- 镜像按稳定 DOM id 维护节点池，语义指纹未变时走快速路径；语义变化时增量
  reconcile，只有拓扑变化才移动子节点，并对外部脚本破坏做 ownership/freshness
  校验。
- 容器上使用不随树重建而替换的委托 `click` 将 AT 激活转成 `UiEvent::Action`。
- live region 仅用于校验错误公告（固定 `role="alert"` 区域，`data-y901-live-region`），
  承载输入校验的即时错误；`UiTree::announce` 的应用级公告则作为语义镜像里的
  稳定 `status`/`alert` 节点同步（文本内容 + `aria-live` + `aria-atomic`）。
  浏览器是否朗读仍受其自身 live region 策略约束，未做真实读屏器验收（**NOT VERIFIED**）。
- `scripts/web-smoke.mjs --page a11y-form` 通过 Chrome DevTools Protocol 的
  `Accessibility.getFullAXTree` 断言真实浏览器无障碍树中的 application/alert/
  textbox/table/row/cell/columnheader 角色、required/invalid 属性和活动单元格；
  敏感密码仍只暴露固定占位。该自动化不能替代真人读屏器、键盘/IME 或完整交互
  验收（**NOT VERIFIED**）。

### 2.4 实验性 `web-editable-mirror`

该 feature 默认关闭，不属于 release 体积预算矩阵：

- 仅接管非敏感、启用、未只读且声明 `set_text` 的单行 `TextInput` 或多行
  `TextArea`；密码、禁用、只读和其他控件仍回退隐藏原生代理。
- 镜像节点设为 `contenteditable="plaintext-only"`，显式写 `aria-multiline`，并保证
  同一时刻只有一个可编辑焦点面；隐藏代理退出焦点并清空。
- 使用 DOM Range ↔ UTF-16/grapheme/UTF-8 映射、回声抑制与 U+200B 尾随哨兵处理
  多行末尾换行。
- [design/web-editable-a11y-mirror.md](design/web-editable-a11y-mirror.md) 中的真实
  Chrome/NVDA 证据指向 `v0.14.0` 归档；当前 `main` 只有最小守卫，不能冒充当前版本
  已通过真实验收。

## 3. 动态更新与空闲刷新

- 正常渲染路径在帧后更新平台树；空闲且本帧未上屏时，运行时按
  `A11Y_REFRESH = 500ms` 调用 `WindowBackend::refresh_a11y`，使读屏器在应用静止后
  启动仍能拿到树。无客户端连接时该推送应为空操作。
- 平台适配器收到动作后在 UI 线程用最近一次推送的映射回派；不在主线程之外修改
  `UiTree`。
- `focused` 由 UI 树焦点路径注入，语义变化后应通过现有帧/刷新流程推送，不要从
  平台适配器反推并写回框架焦点。
- 应用级公告通过 `UiTree::announce` 进入同一份语义快照；普通动画帧不得每帧调用
  `announce`，否则会反复触发 live region 播报与整窗重绘。

## 4. Widget 集成清单

1. 为参与导航/自动化的节点设置稳定、唯一的节点 id，并显式设置
   `exposed_to_ai = true`（现有构建器 `.exposed(true)`）。
2. `label` 使用静态、可读的名称；动态值放 `value` / `description`，敏感内容标记
   `sensitive = true`。
3. 按控件实际语义声明角色、`actions` 与状态字段（`expanded`、`checked`、`selected`、
   `value_range`、`value_step`、`orientation`、`modal`、`required`、`invalid` 等）。
   编辑态校验失败时应同时设置 `invalid = true` 与可读的 `description`（Table
   编辑单元格还会导出 `error` prop），避免只把错误显示在像素上。
4. 需要关联时填写 `labelled_by` / `described_by` / `controls` / `active_descendant`，
   目标必须在同一棵已暴露语义树内；虚拟化列表/表格/菜单按现有控件的虚拟子节点约定
   提供语义，不要伪造父容器动作。
5. 只有真正需要主动播报的区域才设置 `live`；不要把普通状态栏、聊天流和全部错误
   都标成 assertive。
6. 密码/令牌/密钥等字段设置 `sensitive = true`，并避免在 `label`、调试日志或自定义
   动作参数中泄漏原文。
7. 控件卸载或树重建时保持稳定 id；不要让同一语义节点在不同帧随机换 id，否则读屏器
   焦点与动作缓存会失效。

## 5. 已知缺口

- Web 只读 ARIA 镜像不镜像文本选区；Web 的选区语义由隐藏原生 `<input>` /
  `<textarea>` 代理提供，字符级选区几何（屏幕放大镜）未验证。
- `UiTree::announce` 只提供公告队列与快照节点，不做平台级播报优先级调度或打断；
  真实 Narrator / Orca / 浏览器读屏器对公告的实际朗读尚未人工验收（**NOT VERIFIED**）。
- 平台对 `described_by` 的解析不保证完整；复杂关系应以平台最低公共能力为准。
- macOS `NSAccessibility` 未实现，因此 macOS 没有无障碍后端。
- 真实 Windows UIA 自动化冒烟已在当前源码上通过（按钮 Invoke、复选框 Toggle、
  文本 Value、密码脱敏、滑块 RangeValue，见 §6），但 Narrator 人工朗读、焦点
  顺序与完整控件矩阵仍未验收（**NOT VERIFIED**）。Linux AT-SPI 自动化树/动作
  冒烟在历史环境中已通过、本轮未重跑；Orca 人工朗读与真实桌面验收仍未执行；
  Web 当前浏览器读屏器验收也未重跑（**NOT VERIFIED**）。
- 实验性 Wayland AT-SPI 已覆盖主 surface 与每个原生 `xdg_popup` 的独立根，但
  bounds 仍是 surface-local 坐标，且没有真实 GNOME/KDE/Orca 验收
  （**NOT VERIFIED**）。
  [A11Y_ACCEPTANCE.md](A11Y_ACCEPTANCE.md) 是已归档说明，不能作为新版本证据。

## 6. 测试方法

分四层验证，不要把结果混写：

1. **纯映射测试**：在普通单元测试中构造 `Semantics`/`NodeInfo`，断言 AccessKit
   角色、动作、关系、敏感脱敏、`NodeId` 稳定性与 ARIA 属性映射。
   `crates/y901-widgets/src/a11y_tests.rs` 提供真实 `UiTree::snapshot()` 到最终
   AccessKit `TreeUpdate` 与 ARIA 镜像的集成测试，覆盖 11 类基础控件、动态增删
   与值/焦点/选择/Live region 更新，以及 AccessKit 动作回派。
2. **平台适配器测试**：在对应后端测试动作队列、弹层独立根、fail-open、销毁顺序与
   合成事件；这些测试仍不等同于真实系统读屏器。
3. **真实平台自动化冒烟**：Windows 运行
   `pwsh -NoProfile -File scripts/uia-smoke.ps1 -TargetDir <独立 target 目录>`，
   构建并启动 `crates/y901/examples/a11y_smoke.rs`，通过 Windows UI Automation
   查找真实窗口、调用按钮/复选框/文本框/滑块模式并检查密码脱敏；Linux 运行
   `bash scripts/atspi-smoke.sh --target-dir <独立 target 目录>`，在私有
   session bus、AT-SPI registry 与 Xvfb 中查询真实 AT-SPI 树、调用
   `click`/`EditableText` 并检查滑块与密码脱敏；Web 运行
   `node scripts/web-smoke.mjs --page a11y-form`，检查序列化 DOM 与 Chrome
   AXTree。它们证明平台自动化客户端能看到并操作真实窗口/浏览器树，但不证明
   Narrator/Orca 的朗读质量。
4. **真实读屏器验收**：必须在目标版本的 Windows Narrator、Linux Orca/AT-SPI
   与 Web 浏览器/读屏器环境中另行执行并记录证据；未执行就明确写 **NOT VERIFIED**。

相关文档：[PLATFORMS.md](PLATFORMS.md)、[STATUS.md](STATUS.md)、
[A11Y_ACCEPTANCE.md](A11Y_ACCEPTANCE.md)、
[design/web-editable-a11y-mirror.md](design/web-editable-a11y-mirror.md)、
[FRAMEWORK_GUIDE.md](FRAMEWORK_GUIDE.md)、[API_STABILITY.md](API_STABILITY.md)。
