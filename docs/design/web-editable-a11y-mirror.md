# Web 可编辑 ARIA 镜像设计与验收记录

> 状态：**M5-A 已实现（2026-12-06）；M5-B 实验性单行 `TextInput` 与多行
> `TextArea` 镜像已实现，并通过真实 Chrome CDP 单实例 + 双实例 + 多行
> （2026-12-07），Firefox 159 / WebKit 27.2 的 DOM 编辑阶段也已通过（真实 IME
> composition 仅 Chrome/CDP）；真实 Chrome 外部 `Ctrl+V` 与框架 `Ctrl+Z` /
> `Ctrl+Y` 已通过；真实 NVDA 2026.2 已对多行镜像完成“正文变化 + 播报”双断言；
> 默认路径仍是隐藏原生 IME 代理，真人读屏器走查未做** ·
> 日期：2026-12-07 · 范围：`y901-backend-web` 的 `a11y` /
> `web-editable-mirror` feature · 平台定位：Web Tier 3

## 1. 结论先行

**默认路径可以编辑的焦点面不是 ARIA 镜像，而是隐藏的原生 IME 代理。**

- 单行非敏感 `TextInput`：隐藏 `<input id="y901-ime">`；
- 多行非敏感 `TextArea`：隐藏 `<textarea id="y901-ime-multiline">`；
- 敏感字段：隐藏 `type=password` 单行代理，不进入全文代理；
- ARIA 镜像（`#y901-a11y`）默认是只读语义投影，只负责角色、名字、状态、
  `aria-activedescendant` 与焦点摘要。

**实验例外（feature `web-editable-mirror`，默认关闭）**：一个非敏感、启用、
未只读、单行 `TextInput` 或多行 `TextArea` 且声明 `set_text` 的 textbox
可以改由镜像节点持有真实焦点。该节点写
`contenteditable="plaintext-only"`、显式 `aria-multiline` 与实例所有权标记，
隐藏原生 `<input>` / `<textarea>` 同时退出焦点并被清空。密码、禁用/只读控件
和其他焦点仍回退到隐藏原生代理；同一时刻只有一个可编辑焦点面。

真实 Chrome AXTree、真实 NVDA 2026.2 语音事件与 Firefox/WebKit DOM 编辑都已
证明这条路径可用：

- [`../evidence/ime-b2-axtree-2026-12-06.log`](../evidence/ime-b2-axtree-2026-12-06.log)
- [`../evidence/cross-platform/a11y-nvda-web-2026-12-06.log`](../evidence/cross-platform/a11y-nvda-web-2026-12-06.log)
- [`../evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log`](../evidence/cross-platform/web-cross-browser-2026-12-06-ime-b2.log)
- [`../evidence/cross-platform/web-smoke-2026-12-07-final.log`](../evidence/cross-platform/web-smoke-2026-12-07-final.log)
- [`../evidence/cross-platform/web-smoke-2026-12-07-editable-mirror.log`](../evidence/cross-platform/web-smoke-2026-12-07-editable-mirror.log)
- [`../evidence/cross-platform/web-smoke-2026-12-07-editable-textarea.log`](../evidence/cross-platform/web-smoke-2026-12-07-editable-textarea.log)
- [`../evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log`](../evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log)
- [`../evidence/cross-platform/web-smoke-2026-12-07-default-clipboard-normalize.log`](../evidence/cross-platform/web-smoke-2026-12-07-default-clipboard-normalize.log)
- [`../evidence/cross-platform/web-smoke-2026-12-07-full.log`](../evidence/cross-platform/web-smoke-2026-12-07-full.log)
- [`../evidence/cross-platform/web-cross-browser-2026-12-07-editable.log`](../evidence/cross-platform/web-cross-browser-2026-12-07-editable.log)（NON-RELEASE；composition=SKIP，末尾裸 `PASS` 不作发布证据）
- [`../evidence/cross-platform/web-cross-browser-2026-12-07-editable-textarea.log`](../evidence/cross-platform/web-cross-browser-2026-12-07-editable-textarea.log)
- [`../evidence/cross-platform/a11y-nvda-web-mirror-2026-12-07.log`](../evidence/cross-platform/a11y-nvda-web-mirror-2026-12-07.log)

因此，**“可编辑 ARIA 镜像”不是让 Web 文本输入可用的前置条件**。现在的
M5-B 是单行 + 多行实验切片，不替换默认路径；在 Tier 3 定位下，不应为了
形式上的“镜像可编辑”放弃已经过真实读屏器验收的原生代理。

## 2. “可编辑 ARIA 镜像”到底指什么

本文把候选目标分成三种，避免把不同东西混成一个词：

| 方案 | 真实焦点 | 编辑事件来源 | 无障碍值来源 | 评价 |
|---|---|---|---|---|
| A. 原生代理 + 只读镜像（默认） | 隐藏 `<input>` / `<textarea>` | 原生代理 `input` / `composition*` | 原生代理 AX value + 焦点摘要 | **默认路径，已验收，继续维护** |
| B. `contenteditable` 镜像 | 镜像里的可编辑 `div` | 镜像 `beforeinput` / `input` / `composition*` | 镜像自身文本节点 | **实验单行 + 多行切片已通过 Chrome CDP、Firefox/WebKit DOM 编辑与真实 NVDA 机器双断言；跨引擎真实 IME composition 与真人读屏器走查待验** |
| C. 双焦点混合 | 两个都可能获得焦点 | 取决于浏览器最后聚焦谁 | 两套 | **禁止**；必然出现双写、丢字与焦点争抢 |

方案 B 的实验切片已满足以下条件（非敏感单行 `TextInput` 与多行
`TextArea`；Chrome 覆盖真实 composition）：

1. ✅ 镜像节点在语义树重建后仍保持同一个 DOM 身份；
2. ✅ 同一时刻只有一个可编辑焦点面；
3. ✅ 输入法 composition 只路由到一个目标；
4. ✅ 框架 `set_text_selection` 与用户 DOM 编辑通过 DOM Range 快照和
   observer 暂停避免互相回声；
5. ✅ 敏感字段仍然不把明文放进镜像/AXTree。

## 3. 现状架构

### 3.1 语义镜像

`crates/y901-backend-web/src/aria.rs` 现在按 **scoped DOM id → Element**
维护稳定节点池。语义指纹变化时不再清空 `#y901-a11y > div[role=none]`：

- 同一 Y901 id 复用原 DOM 元素，只更新 `role`、`aria-*` / `data-y901-*`
  属性与文本；
- 已消失的旧属性会被删除，避免 `aria-selected` / `aria-invalid` 等状态残留；
- 只有父子结构或顺序真正变化时才移动子节点；状态-only 变化不触发
  `appendChild`；
- 消失的节点从节点池删除，缺失节点才新建；
- 外部脚本删掉内容层、容器或单个镜像节点后，下一次 publish 会优先把缓存
  节点重新挂回，而不是认领同 id 的页面伪造节点。

语义指纹相同帧仍走快速路径：只读校验根节点身份与
`[data-y901-id]` 节点计数；发现单节点丢失才进入 reconcile。每个节点仍是带
`role` 的 `div`，文本输入的可访问值走 `textContent`，焦点节点带
`data-y901-focused="true"`。live region 始终是内容 wrapper 的兄弟，不参与
语义树 reconcile。

容器使用 1px + `clip` / `clip-path` 对视觉隐藏，而不是 `display:none`，
否则节点会从无障碍树消失。

真实 Chrome 已保存节点对象引用并断言：焦点从邮箱切到电话、表格选中行变化、
ARIA 容器/内容层被外部删除再恢复、单个表格行被删除且行序被颠倒后，邮箱、
表格、行节点仍是同一 DOM 对象，行顺序也恢复；同时旧 `data-y901-focused`
被删除、`aria-selected` 正确转移。证据
[`../evidence/cross-platform/web-smoke-2026-12-07-aria-reconcile.log`](../evidence/cross-platform/web-smoke-2026-12-07-aria-reconcile.log)。

### 3.2 焦点代理

默认路径下真实浏览器焦点始终在隐藏原生代理上。镜像只把当前 Y901 控件的：

- `aria-label`（名字）；
- `aria-description`（角色提示、当前值摘要、活动项摘要）；
- `aria-required` / `aria-invalid`；

写到真实获得焦点的 `<input>` 或 `<textarea>`。它**不写**原生 `value`，
也不改原生 `role`。全文与选区由 B1/B2 的 `PendingImeEdit` /
`set_text_selection` 单独维护。

### 3.3 实验性可编辑镜像

`web-editable-mirror` 接管一个满足条件的非敏感 textbox：单行 `TextInput`
或多行 `TextArea`，均已启用、未只读并声明 `set_text`。运行时在帧末：

1. 取得镜像里唯一聚焦的 textbox 节点；
2. 写 `contenteditable="plaintext-only"`、`tabindex="-1"`、关闭拼写/自动更正，
   显式写 `aria-multiline="true|false"`，多行再写
   `style="white-space:pre-wrap"`；并写 `data-y901-editable-owner` 证明节点归属；
3. 仅在“框架原本持有焦点”或“之前焦点就在这个镜像”时调用 `focus()`，
   避免抢走用户主动移到页面其他元素的焦点；
4. 将单行 `<input>` 与多行 `<textarea>` 都设为 `aria-hidden` 并清空 value；
5. 非组字期间把控件全文和选区写回同一镜像节点；多行文本以单个文本节点 +
   `pre-wrap` 保留真实 `\n`；若文本以换行结尾，DOM 临时追加一个 U+200B
   零宽哨兵并写 `data-y901-tail-sentinel="1"`。捕获时只剥离这一个带标记的
   末尾哨兵，正文内部/末尾合法输入的 U+200B 保留；该哨兵避免 Chromium 把
   尾随换行后的光标折回上一行。框架写回前暂停 `MutationObserver`，避免自己的
   DOM 改动被误判为外部篡改。

编辑事件读取 DOM Range：先把起点/终点映射为扁平化文本的 UTF-16 偏移，再
吸附到 Y901 的 UTF-8 grapheme 字节边界，形成一次 `PendingImeEdit` 全文快照，
下一帧交给控件 `set_text_selection`。`input`、`composition*`、Backspace、Unicode
字符与全选替换都走同一快照路径。单行归一化会把 CR/LF/U+2028/U+2029 折成空格；
多行统一折成 `\n`，保留空行与末尾换行。`beforeinput` 会拒绝
`insertParagraph` / `insertLineBreak`（换行统一由框架 `KeyDown Enter` 处理）、
`insertFromPaste` / `insertFromDrop`、富文本格式化和浏览器原生 history；
纯文本 `Ctrl+V` 由 window `paste` 缓存单独接管，不属于
`beforeinput` 原生插入路径。多行 `insertText` 载荷仍可含换行，供替换与 IME
提交使用。

真实 Chrome 实测：`abc` → Backspace `ab` → Unicode `ab你` → 真实 composition
`ni` 提交为 `ab你你` → 全选替换 `全选替换`；Enter 不产生换行；电话字段仍可
切换镜像焦点；密码字段回到空值 `type=password` 代理且镜像/AXTree 无明文。
同数量克隆替换、纯重排、文本/伪节点/ARIA 属性注入、单节点删除与内容层清空
都能恢复同一镜像 DOM 节点；`dispose()` 移除镜像属性/容器与隐藏代理。证据
[`../evidence/cross-platform/web-smoke-2026-12-07-editable-mirror.log`](../evidence/cross-platform/web-smoke-2026-12-07-editable-mirror.log)。

多行专用页 `www/textarea-editable.html` 另行实测：初始 `第一行\n第二行`，
ASCII 输入与 Backspace、一次 Enter 只产生一个换行且后续字符落在新行、真实
composition `ni → 你`、`Ctrl+A` 全选后 `替换` + Enter + `完成` 得到
`替换\n完成`；切到单行 `after-in` 时 `aria-multiline="false"`、无 `pre-wrap`，
Enter 不换行；切回多行后正文与换行保持；`dispose()` 清理镜像与两个原生代理。
Chrome AXTree 同时断言多行镜像 `multiline=true`、单行镜像 `multiline=false`。
另有合法 U+200B 输入、镜像保留、Backspace 删除与 `tail-sentinel` 标记回归，
确认生成的末尾哨兵与用户输入不会互相混淆。
证据
[`../evidence/cross-platform/web-smoke-2026-12-07-editable-textarea.log`](../evidence/cross-platform/web-smoke-2026-12-07-editable-textarea.log)。

真实剪贴板路径不再被“粘贴一律拒绝”截断：浏览器原生 `insertFromPaste` 仍拒绝，
但 window 级 `paste` 先把 `text/plain` 同步登记到框架剪贴板缓存，随后框架
`Ctrl+V` 从缓存插入一次，因此不会出现浏览器默认粘贴与框架插入双份。剪贴板入口
把 Windows CRLF、CR、U+2028、U+2029 统一为 `\n`。单行与多行镜像均实测外部
种子文本 `PASTE-901` / `粘贴\n甲`，再以框架 `Ctrl+Z` 撤销、`Ctrl+Y` 重做；
正文、镜像 DOM、光标与 Chrome AX value 同步。这是 Chrome/CDP 的浏览器剪贴板
与框架快捷键栈，不是跨引擎真实剪贴板或真人读屏器验收。证据
[`../evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log`](../evidence/cross-platform/web-smoke-2026-12-07-editable-clipboard-undo.log)。

真实 NVDA 镜像验收另走 `scripts/nvda-web-smoke.ps1 -Mirror`：CDP 键入
`第一行\n第二行nvda镜` 后 widget、镜像 DOM 与 AX value 一致；Chrome UIA 对
“备注”执行真实 `SetFocus()`，NVDA `speech.speak` 出现更新标记“镜”，随后
只读 `nvda-editable-read` 确认正文未丢。末行 `NVDA_WEB_MIRROR_SMOKE_OK`，
证据
[`../evidence/cross-platform/a11y-nvda-web-mirror-2026-12-07.log`](../evidence/cross-platform/a11y-nvda-web-mirror-2026-12-07.log)。
CDP 合成键入本身未稳定产生逐字 speech，播报证据来自键入后的真实 UIA 焦点读回。

该 feature 默认关闭，独立产物为 `www/pkg-a11y-editable`，**不进入发布 wasm
体积矩阵**；默认 `a11y` smoke 继续验证隐藏原生代理路径。

### 3.4 为什么默认路径能读

读屏器读的是“当前真实焦点元素”的无障碍属性。原生 `<input>` / `<textarea>`
本身就有可编辑角色与完整 value，焦点代理再补上 Y901 的业务名字与摘要，
所以 NVDA 实际播报“备注 / 编辑框 / 多行 / 当前值：…”。

默认路径下镜像节点只提供结构导航（表格、树、列表、标签、菜单、对话框等），
不承担文本输入。实验可编辑镜像只接管单个合格单行/多行控件，其余结构导航不变。

## 4. 四个硬问题

### 4.1 镜像重建导致节点丢失（前置已解决）

旧实现曾在语义指纹变化时 `set_text_content("")` 后整棵重建。如果可编辑节点
正在镜像里持有焦点：

- 节点被删除，浏览器焦点掉回 `body`；
- composition 被中止；
- 读屏器看到一棵全新的树；
- 框架下一帧再重建一个新节点，用户输入已经丢失。

**2026-12-07 已完成**：镜像节点按稳定 DOM id 复用并增量 reconcile，
焦点/选中/属性变化与容器篡改后都保持同一 DOM 身份。随后 M5-B 在这个稳定节点
上接入了单行与多行 `contenteditable` 路径；默认路径仍继续使用隐藏原生 IME 代理。

### 4.2 焦点与隐藏代理冲突

浏览器同一时刻只有一个 `document.activeElement`。默认路径的隐藏原生代理已经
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

实验实现选择了第 1 条，但只在单行/多行合格控件上执行：进入镜像时同时隐藏并清空
两个原生代理，离开镜像时先把焦点迁回对应的原生代理，再清理镜像的
`contenteditable` / `tabindex` / 所有权属性。因此两个表面不会同时可编辑。

### 4.3 IME composition 路由

原生代理的 `compositionstart/update/end` 事件目标明确，`value` 与
`selectionStart/End` 是浏览器维护的可靠快照。`contenteditable` 则要处理：

- composition 期间 DOM 里出现候选串、`<br>`、`<div>`、零宽字符；
- `beforeinput` / `input` 的 `inputType` 差异（Chrome/Firefox/WebKit）；
- 中文、日文、韩文与 emoji 的 cluster 边界；
- 组字期间框架回写会抹掉候选串；
- 提交后浏览器可能再次触发 `input`，造成重复插入。

实验实现已接入与现有 `PendingImeEdit` 等价的“单次快照 + 回声抑制”协议：
快照来源从原生 `value` / `selectionStart` 改为 DOM Range → 扁平化 UTF-16
偏移，再吸附到 Y901 的 UTF-8 grapheme 边界。组字期间暂停框架回写，真实 Chrome
已验证组字 `ni` 与提交 `你` 不会重复插入。Firefox/WebKit 已覆盖
`insertText`、Backspace、单行 Enter 拒绝、多行 Enter 单换行与全选替换的
`beforeinput` 差异；真实 IME composition 仍只在 Chrome/CDP 验证，真实 OS
候选窗仍未验证。

### 4.4 DOM 文本编辑与 `set_text_selection` 回写

框架已经有 `set_text_selection` 原子写回协议。若镜像可编辑，必须定义：

- 用户编辑 → DOM 快照 → UTF-16/grapheme 吸附 → `set_text_selection`；
- 程序写回 → 设置 DOM Range → 设置“刚写过”的 epoch，避免下一帧把用户输入
  当成新编辑；
- 选区方向（anchor/focus）与浏览器规范化的折叠方向；
- 换行归一化（`\n`、`<br>`、`<div>`）；
- 粘贴、拖放、全选、撤销/重做是否走原生 `beforeinput` 还是框架快捷键。

默认路径只对**隐藏原生代理**做这套同步；实验路径新增了 DOM Range 映射：
读选区时把端点转成扁平化 UTF-16 偏移，写回时把 UTF-8 字节选区反向映射为
DOM Range，并在框架写 DOM 前暂停内容观察器。单行路径已验证折叠/反向选区、
Backspace、Unicode 与全选替换；多行路径已验证 `\n` 归一化、空行、末尾换行、
Enter 单换行与尾随换行哨兵。

`beforeinput` 明确拒绝 `insertParagraph` / `insertLineBreak`、
`insertFromPaste` / `insertFromDrop`、格式化命令与浏览器原生
`historyUndo` / `historyRedo`，避免浏览器默认换行或粘贴与框架路径双写，
也避免 `contenteditable` 产生富文本或第二套撤销栈。纯文本 `Ctrl+V` 仍由
window `paste` → 框架同步缓存 → 控件插入一次；镜像内的 `Ctrl+Z` / `Ctrl+Y`
由框架文本控件自己的撤销栈处理。拖放仍未接入可编辑镜像，继续由框架拒绝。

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

默认 `a11y` 路径仍然只是**语义声明**：镜像不是 `contenteditable`，不获得焦点，
不接收输入。下面的 `web-editable-mirror` 是显式开启的独立实验。

### 5.2 方案 B：实验性 `contenteditable` 镜像（高风险，feature gate）

独立 feature 已落地为 `web-editable-mirror`，只在显式开启时替换**单个合格
单行 `TextInput` 或 `TextArea` 控件**的原生代理路径。默认关闭，且不进入发布
门禁的默认矩阵。

前置条件：

1. ✅ 稳定节点池/增量 patch 完成（2026-12-07）；
2. ✅ 可编辑节点成为唯一焦点面，原生代理在该控件上停止聚焦（Chrome 单行/多行）；
3. ✅ composition 快照协议与回声抑制完成（Chrome 单行/多行；真实 composition 已验）；
4. ✅ Chrome/Firefox/WebKit 三端 DOM Range 与 `plaintext-only` 编辑：三端均通过
   单行 ASCII/Backspace/Unicode/Enter 拒绝、多行 ASCII/Backspace/Enter 单换行/
   尾随换行后继续输入、全选替换、敏感回退与 `dispose()`；真实 IME
   composition/preedit 仍只在 Chrome/CDP 验过；
5. ✅ 真实 NVDA 语音事件与真实输入：2026-12-07 对多行可编辑镜像完成
   “CDP 键入后正文/AX 变化 + UIA 真实焦点读回播报”双断言；
6. ✅ 敏感字段永远走密码代理，不进入 contenteditable（真实 Chrome 泄漏计数 0）。

因此当前实现的是 Chrome + Firefox/WebKit 的非敏感单行 `TextInput` 与多行
`TextArea` DOM 编辑实验切片，真实 IME composition 仍以 Chrome/CDP 为准。
真实 NVDA 已通过机器双断言，但它不是真人读屏器走查；因此仍不把
`contenteditable` 写进默认发布路径，也不声称 Safari/macOS 或人耳主观听感通过。

### 5.3 方案 C：双焦点混合

不采纳。它把 4.2 的冲突从设计问题变成运行时竞态，无法给出稳定验收。

## 6. 推荐路线

### M5-A（已实现）

1. 在镜像文本输入节点补 `aria-readonly="false"` / `aria-multiline`，
   不改焦点归属；
2. 在 Chrome AXTree 断言 `editable` / `multiline` / `readonly=false`；
3. 保持真实 NVDA 机器语音测试为回归；
4. 更新 `docs/A11Y_ACCEPTANCE.md` 与 `docs/WASM.md` 的边界说明；
5. 不声称“可编辑 ARIA 镜像完成”。

### M5-B（独立实验，单行 + 多行切片已实现）

1. ~~先写 DOM 节点池与增量 patch，不动焦点~~（2026-12-07 已完成）；
2. ✅ 加 `web-editable-mirror` feature，只切换一个非敏感单行/多行控件；
3. ✅ 用 Chrome CDP 做 DOM Range / composition / 全选替换；
4. ✅ 接 Firefox/WebKit 单行 + 多行 DOM 编辑；⏳ 跨引擎真实 IME composition；
5. ✅ 最后接真实 NVDA（机器双断言；真人走查仍另列）；
6. 任何一步出现丢字、重复、焦点争抢，立即回退到方案 A。

## 7. 验收矩阵

| 层 | 方案 A | 方案 B |
|---|---|---|
| Rust 单测 | UTF-16/UTF-8 吸附、换行归一化 | ✅ DOM Range 选区映射、单行/多行归一化、带标记尾随换行哨兵与合法 U+200B 保留 |
| Chrome AXTree | ✅ `textbox` / `multiline=true/false` / `readonly=false` / `focused=false` | ✅ 可编辑节点为唯一真实焦点；单行 `multiline=false`、多行 `multiline=true`；密码回退代理 value 为空 |
| Chrome CDP 输入 | ✅ B1/B2 全文/选区 | ✅ 单行：真实 composition/Backspace/Unicode/全选替换/Enter 拒绝；多行：Enter 单换行、尾随换行继续输入、composition、全选替换、合法 U+200B 保留 |
| DOM 篡改恢复 | ✅ 结构/属性/live region/IME 恢复 | ✅ 克隆替换、重排、文本/伪节点/ARIA 注入、单节点删除、内容层清空 |
| Firefox/WebKit | ✅ 现有 Playwright 代理矩阵 | ✅ 新增单/双实例与多行 contenteditable 阶段；单行 ASCII/Backspace/Unicode/Enter/全选替换、多行 Enter 单换行/Backspace/继续输入/全选替换、敏感回退/dispose 均 PASS，真实 IME composition SKIP |
| 真实 NVDA | ✅ 默认代理：UIA 实际鼠标点击 + `NVDA+Tab` 读回；末行 `NVDA_WEB_SMOKE_OK` | ✅ 镜像：CDP 键入后 widget/DOM/AX 一致，UIA 对“备注”`SetFocus()`，NVDA 播报“镜”，只读 CDP 复核；末行 `NVDA_WEB_MIRROR_SMOKE_OK` |
| 敏感字段 | ✅ 密码代理、AX value 为空 | ✅ 不进入可编辑镜像；真实 Chrome 泄漏计数 0 |
| 多实例 | ✅ `y901-ime` 归属隔离 | ✅ 双实例唯一镜像焦点、owner token / 文本隔离、right 销毁后 left 恢复 |
| 发布体积 | ✅ 默认矩阵 | ✅ 实验 bundle 独立生成，明确排除在 release budget 之外 |

## 8. 非目标与风险

- 不把 Web 提升为产品级 Tier 1；
- 不承诺 Safari/macOS 与真实 OS 输入法候选窗；
- 不让 `contenteditable` 接受富文本 HTML；
- 多行 `TextArea` 可编辑镜像仍是实验 feature；默认路径继续使用隐藏
  `<textarea>`，带标记的 U+200B 哨兵只存在于镜像 DOM，不进入控件正文；
- 当前实验接受框架剪贴板路径的纯文本 `Ctrl+V` 与框架 `Ctrl+Z` / `Ctrl+Y`；
  浏览器原生 `insertFromPaste` / `insertFromDrop` / history 仍拒绝，拖放未接入；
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
| 2026-12-07 | 镜像改为稳定节点池 + 增量 reconcile | 节点身份与属性清理已通过真实 Chrome 对象身份断言，为单行可编辑镜像提供稳定载体 |
| 2026-12-07 | 启用 feature-gated 单行可编辑镜像（随后扩展多行） | 先只接管非敏感、启用、未只读、单行且声明 `set_text` 的 textbox；Chrome CDP 覆盖 ASCII/Backspace/Unicode/真实 composition/全选替换/Enter/敏感回退/DOM 篡改/dispose；同日稍后扩到 `TextArea` |
| 2026-12-07 | 双实例专用 smoke 通过 | 两个 runtime 不会同时进入可编辑镜像；owner 标记与文本缓冲隔离；销毁一个实例先 disconnect MutationObserver，另一个实例仍可重新进入镜像并输入 |
| 2026-12-07 | Firefox 159 / WebKit 27.2 单行可编辑镜像阶段通过 | Playwright 无跨引擎 IME composition 原语；DOM Range 编辑、选区回写、Enter 拒绝、敏感回退与双实例所有权均通过，真实 composition 继续由 Chrome/CDP 覆盖 |
| 2026-12-07 | 多行 `TextArea` 可编辑镜像扩展完成 | `aria-multiline=true`、`pre-wrap`、`\n` 归一化与 U+200B 尾随哨兵；Chrome 覆盖 Enter 单换行/继续输入/composition/全选替换，Firefox/WebKit 同阶段 PASS；默认路径不变 |
| 2026-12-07 | 尾随哨兵改为显式标记 | `data-y901-tail-sentinel="1"` 只标识框架生成的末尾 U+200B；捕获和选区映射只剥离这一个哨兵，合法 U+200B 输入保留，避免 `replace` 误删正文 |
| 2026-12-07 | 单行 + 多行切片通过后仍不切换默认路径 | 真实 NVDA 镜像机器双断言已通过，但跨引擎真实 IME composition、Safari/macOS 与真人读屏器走查未完成；默认隐藏原生代理继续作为发布路径 |
| 2026-12-07 | 镜像播报用真实 UIA `SetFocus()` 读回，不把 CDP 合成键入当逐字播报 | CDP 能更新正文/AX 但不稳定生成 NVDA speech；真实 UIA 焦点事件能看到键入后的新值，证据边界明确 |
