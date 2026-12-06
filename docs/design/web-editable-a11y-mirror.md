# Web 可编辑 ARIA 镜像设计草案

> 状态：**M5-A 已实现（2026-12-06）；M5-B 未实现** · 日期：2026-12-06 ·
> 范围：`y901-backend-web` 的 `a11y` feature · 平台定位：Web Tier 3

## 1. 结论先行

**当前可以编辑的焦点面不是 ARIA 镜像，而是隐藏的原生 IME 代理。**

- 单行非敏感 `TextInput`：隐藏 `<input id="y901-ime">`；
- 多行非敏感 `TextArea`：隐藏 `<textarea id="y901-ime-multiline">`；
- 敏感字段：隐藏 `type=password` 单行代理，不进入全文代理；
- ARIA 镜像（`#y901-a11y`）是只读语义投影，只负责角色、名字、状态、
  `aria-activedescendant` 与焦点摘要。

真实 Chrome AXTree、真实 NVDA 2026.2 语音事件与 Firefox/WebKit DOM 编辑都已
证明这条路径可用：

- [`../evidence/ime-b2-axtree-2026-12-06.log`](../evidence/ime-b2-axtree-2026-12-06.log)
- [`../evidence/cross-platform/a11y-nvda-web-2026-12-06.log`](../evidence/cross-platform/a11y-nvda-web-2026-12-06.log)
- [`../evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log`](../evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log)

因此，**“可编辑 ARIA 镜像”不是让 Web 文本输入可用的前置条件**。它最多是
一条实验性的第二实现；在 Tier 3 定位下，不应为了形式上的“镜像可编辑”替换
已经过真实读屏器验收的原生代理。

## 2. “可编辑 ARIA 镜像”到底指什么

本文把候选目标分成三种，避免把不同东西混成一个词：

| 方案 | 真实焦点 | 编辑事件来源 | 无障碍值来源 | 评价 |
|---|---|---|---|---|
| A. 原生代理 + 只读镜像（现状） | 隐藏 `<input>` / `<textarea>` | 原生代理 `input` / `composition*` | 原生代理 AX value + 焦点摘要 | **已验收，推荐继续维护** |
| B. `contenteditable` 镜像 | 镜像里的可编辑 `div` | 镜像 `beforeinput` / `input` / `composition*` | 镜像自身文本节点 | 需要重写焦点、IME、选区与回写 |
| C. 双焦点混合 | 两个都可能获得焦点 | 取决于浏览器最后聚焦谁 | 两套 | **禁止**；必然出现双写、丢字与焦点争抢 |

方案 B 只有同时满足以下条件才算真正完成：

1. 镜像节点在语义树重建后仍保持同一个 DOM 身份；
2. 同一时刻只有一个可编辑焦点面；
3. 输入法 composition 只路由到一个目标；
4. 框架 `set_text_selection` 与用户 DOM 编辑不会互相回声；
5. 敏感字段仍然不把明文放进镜像/AXTree。

## 3. 现状架构

### 3.1 语义镜像

`crates/y901-backend-web/src/aria.rs` 在每次语义指纹变化时清空并重建
`#y901-a11y > div[role=none]` 的子树。每个节点是带 `role` 的 `div`，
文本输入的可访问值走 `textContent`，焦点节点带 `data-y901-focused="true"`。

容器使用 1px + `clip` / `clip-path` 对视觉隐藏，而不是 `display:none`，
否则节点会从无障碍树消失。

### 3.2 焦点代理

真实浏览器焦点始终在隐藏原生代理上。镜像只把当前 Y901 控件的：

- `aria-label`（名字）；
- `aria-description`（角色提示、当前值摘要、活动项摘要）；
- `aria-required` / `aria-invalid`；

写到真实获得焦点的 `<input>` 或 `<textarea>`。它**不写**原生 `value`，
也不改原生 `role`。全文与选区由 B1/B2 的 `PendingImeEdit` /
`set_text_selection` 单独维护。

### 3.3 为什么现状能读

读屏器读的是“当前真实焦点元素”的无障碍属性。原生 `<input>` / `<textarea>`
本身就有可编辑角色与完整 value，焦点代理再补上 Y901 的业务名字与摘要，
所以 NVDA 实际播报“备注 / 编辑框 / 多行 / 当前值：…”。

镜像节点只提供结构导航（表格、树、列表、标签、菜单、对话框等），
不承担文本输入。

## 4. 四个硬问题

### 4.1 镜像重建导致节点丢失

现状的 `publish()` 在语义指纹变化时 `set_text_content("")` 后整棵重建。
如果可编辑节点正在镜像里持有焦点：

- 节点被删除，浏览器焦点掉回 `body`；
- composition 被中止；
- 读屏器看到一棵全新的树；
- 框架下一帧再重建一个新节点，用户输入已经丢失。

**必须先做**：可编辑节点不能参与整树重建。可选做法：

- 为可编辑节点建立稳定节点池，按 `data-y901-id` 复用；
- 或把可编辑节点放在长期存活的独立容器里，语义树只更新它的属性和文本；
- 或引入增量 patch，只更新变化节点。

在任何方案落地前，不能把镜像节点设为 `contenteditable`。

### 4.2 焦点与隐藏代理冲突

浏览器同一时刻只有一个 `document.activeElement`。现状的隐藏原生代理已经
持有焦点、监听 `keydown` / `composition*` / `input`，并负责 B1/B2 全文同步。

如果再把镜像节点改成 `contenteditable` 并调用 `focus()`：

- 原生代理收到 `blur`，可能清空/隐藏自身；
- 镜像节点收到焦点，但它的 `input` 监听器尚未接线；
- 键盘事件、Tab、Esc、方向键会走两套逻辑；
- NVDA 可能从“表单焦点模式”切到“浏览模式”，行为与现在不同。

方案 B 必须**二选一**：

1. 可编辑文本控件不再使用隐藏代理，镜像承担唯一焦点面；或
2. 镜像仍然不可聚焦，只声明 `aria-readonly="false"`，真实编辑继续由原生代理
   承担。

不能两个都 `focus()`，也不能靠“谁最后聚焦谁生效”碰运气。

### 4.3 IME composition 路由

原生代理的 `compositionstart/update/end` 事件目标明确，`value` 与
`selectionStart/End` 是浏览器维护的可靠快照。`contenteditable` 则要处理：

- composition 期间 DOM 里出现候选串、`<br>`、`<div>`、零宽字符；
- `beforeinput` / `input` 的 `inputType` 差异（Chrome/Firefox/WebKit）；
- 中文、日文、韩文与 emoji 的 cluster 边界；
- 组字期间框架回写会抹掉候选串；
- 提交后浏览器可能再次触发 `input`，造成重复插入。

需要一条与现有 `PendingImeEdit` 等价的“单次快照 + 回声抑制”协议，但
快照来源从原生 `value` / `selectionStart` 改为 DOM Range → UTF-16 偏移。

### 4.4 DOM 文本编辑与 `set_text_selection` 回写

框架已经有 `set_text_selection` 原子写回协议。若镜像可编辑，必须定义：

- 用户编辑 → DOM 快照 → UTF-16/grapheme 吸附 → `set_text_selection`；
- 程序写回 → 设置 DOM Range → 设置“刚写过”的 epoch，避免下一帧把用户输入
  当成新编辑；
- 选区方向（anchor/focus）与浏览器规范化的折叠方向；
- 换行归一化（`\n`、`<br>`、`<div>`）；
- 粘贴、拖放、全选、撤销/重做是否走原生 `beforeinput` 还是框架快捷键。

现状只对**隐藏原生代理**做这套同步，没有 DOM Range 映射。直接复用会写出
两套不一致的光标。

补充实测（2026-12-06）：Chrome 对 `div role="textbox"` 的 AX `value` 会把
换行折叠成空格（`第一行\n第二行` → `第一行 第二行`），而原生 `<textarea>` 的
AX value 保留 `\n`。因此“完整多行正文”的权威出口仍是原生代理；镜像只保证
归一化后的文本一致，不能拿镜像 AX value 证明换行逐字一致。

## 5. 方案对比

### 5.1 方案 A：保持原生代理，增强镜像“可编辑语义”（低风险）

不改变真实焦点，只让只读镜像更准确：

- 文本输入镜像节点声明 `aria-readonly="false"`；
- 多行节点声明 `aria-multiline="true"`；
- 继续用 `textContent` 暴露当前值；
- 焦点摘要继续由隐藏代理播报；
- 不设置 `contenteditable`，不调用 `mirror.focus()`；
- 对敏感节点保持脱敏，不写 value。

优点：

- 不碰已经通过真实 NVDA 的焦点/IME 路径；
- 不引入双焦点；
- 可在现有 Chrome AXTree、Firefox/WebKit 与 NVDA 测试上增量断言。

缺点：

- 严格意义上仍不是“镜像自身可编辑”；
- 读屏器的编辑动作仍发生在隐藏原生代理上。

这是当前 Tier 3 下**推荐先做**的方案。

**实现状态（2026-12-06）**：M5-A 已落地。`y901-a11y` 的 ARIA 映射会给
`textbox` 写 `aria-readonly="false"`（禁用控件写 `true`），多行控件再写
`aria-multiline="true"`。真实 Chrome AXTree 断言镜像节点为 `textbox`、
`multiline=true`、`readonly=false`、`focused=false`；真实焦点仍在
`#y901-ime-multiline`。证据
[`web-smoke-2026-12-06-mirror-editable-semantics.log`](../evidence/cross-platform/web-smoke-2026-12-06-mirror-editable-semantics.log)。

这仍然只是**语义声明**：镜像不是 `contenteditable`，不获得焦点，不接收输入。

### 5.2 方案 B：实验性 `contenteditable` 镜像（高风险，feature gate）

建议新增独立 feature（例如 `web-editable-mirror`），只在显式开启时替换
原生代理路径。默认关闭，且不进入发布门禁的默认矩阵。

前置条件：

1. 稳定节点池/增量 patch 完成；
2. 可编辑节点成为唯一焦点面，原生代理在该控件上停止聚焦；
3. composition 快照协议与回声抑制完成；
4. Firefox/WebKit/Chrome 三端 DOM Range 映射通过；
5. 真实 NVDA 语音事件与真实输入通过；
6. 敏感字段永远走密码代理，不进入 contenteditable。

在 1–6 全部完成前，不应把 `contenteditable` 写进默认路径。

### 5.3 方案 C：双焦点混合

不采纳。它把 4.2 的冲突从设计问题变成运行时竞态，无法给出稳定验收。

## 6. 推荐路线

### M5-A（现在可做）

1. 在镜像文本输入节点补 `aria-readonly="false"` / `aria-multiline`，
   不改焦点归属；
2. 在 Chrome AXTree 断言 `editable` / `multiline` / `readonly=false`；
3. 保持真实 NVDA 机器语音测试为回归；
4. 更新 `docs/A11Y_ACCEPTANCE.md` 与 `docs/WASM.md` 的边界说明；
5. 不声称“可编辑 ARIA 镜像完成”。

### M5-B（独立实验）

只有当出现明确的“必须让镜像自身可编辑”的产品需求时再启动：

1. 先写 DOM 节点池与增量 patch，不动焦点；
2. 加 `web-editable-mirror` feature，只切换一个非敏感单行控件；
3. 用 Chrome CDP 做 DOM Range / composition / 全选替换；
4. 再接多行、Firefox/WebKit；
5. 最后接真实 NVDA；
6. 任何一步出现丢字、重复、焦点争抢，立即回退到方案 A。

## 7. 验收矩阵

| 层 | 方案 A | 方案 B |
|---|---|---|
| Rust 单测 | UTF-16/UTF-8 吸附、换行归一化 | 增加 DOM Range 映射纯函数 |
| Chrome AXTree | 已验：`textbox` / `multiline=true` / `readonly=false` / `focused=false` | 增加 `contenteditable` 节点 AX 角色与 selection |
| Chrome CDP 输入 | 现有 B1/B2 全文/选区 | DOM Range 编辑、composition、全选替换 |
| Firefox/WebKit | 现有 Playwright 代理矩阵 | 新增 contenteditable 阶段 |
| 真实 NVDA | 现有 `nvda-web-smoke.ps1` | 必须新增“键入后正文变化 + 播报”双断言 |
| 敏感字段 | 密码代理、AX value 为空 | 不进入可编辑镜像 |
| 多实例 | `y901-ime` 归属隔离 | 每个实例独立可编辑节点池 |

## 8. 非目标与风险

- 不把 Web 提升为产品级 Tier 1；
- 不承诺 Safari/macOS 与真实 OS 输入法候选窗；
- 不让 `contenteditable` 接受富文本 HTML；
- 不把镜像节点放进 `display:none` / `visibility:hidden`；
- 不在同一控件上同时保留“隐藏原生代理焦点”和“镜像可编辑焦点”；
- 不把机器 AXTree / NVDA speech 事件写成“人耳主观听感通过”。

## 9. 决策记录

| 日期 | 决策 | 理由 |
|---|---|---|
| 2026-12-06 | 默认继续使用隐藏原生 IME 代理；镜像保持只读结构 | B1/B2 已通过 Chrome AXTree、Firefox/WebKit 与真实 NVDA；contenteditable 重建/焦点/IME/Range 四个问题未解决 |
| 2026-12-06 | 可编辑镜像如实现，必须 feature gate 且单焦点 | 双焦点会产生不可复现的丢字与读屏器模式切换 |
| 2026-12-06 | 先补 `aria-readonly` / `aria-multiline` 语义，不宣称镜像可编辑 | 低风险提升 AX 语义，不破坏已验证输入路径 |
| 2026-12-06 | M5-A 已实现并通过真实 Chrome AXTree | 镜像声明 `readonly=false` / `multiline=true`，真实焦点仍在原生代理；不进入 contenteditable |
