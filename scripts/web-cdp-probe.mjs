// 原始 CDP 探针：按**真实时间**运行页面并读取验收结果。
//
// 多种模式：
// - `title`（默认）：等 smoke 页面跑完 rAF / ResizeObserver，再读 `document.title`；
// - `interaction`：点击真实 canvas、发送键盘事件，再通过只读语义树探针断言焦点与文本。
// - `ime`：通过 CDP 输入法接口组字并提交，断言预编辑串与最终正文。
// - `focus`：在页面外部输入框与 Y901 之间切换焦点，验证事件隔离与恢复。
// - `keys`：验证长按自动重复与 keyup 穿过框架事件层。
// - `touch`：用 CDP touchStart / touchMove / touchEnd 验证触摸指针事件进入框架。
//   同一次验收还会发双指触摸，确认第二根手指不会产生第二套 MouseDown/Up。
// - `drop`：用 CDP 真实文件拖放验证浏览器 FileDrop 元数据。
// - `a11y`：读取 Chrome 无障碍树，验证隐藏 ARIA 镜像暴露角色、名字、值与
//   `aria-activedescendant`，并确认 IME 桥上的焦点代理同步名字/值摘要而不抢焦点。
// - `a11y-form`：在专用表单页验证 required / invalid 焦点代理属性、alert live region
//   文本与去重、无效→有效→再无效的状态重置，以及敏感错误公告脱敏；同页检查
//   `role="none"` 内容包装层未破坏 application / 语义节点 / activedescendant；
//   再删除 IME 焦点节点与代理属性、清空 live region，确认同一语义帧下一帧恢复，
//   恢复后连续帧不重复写入公告。
// - `ime-impostor`：页面预置同 id `#y901-ime`，确认首次安装失败且不留下 runtime、
//   ARIA 或键盘/剪贴板控制；删除抢占节点后同一实例重试成功，旧节点保持断开，
//   新 IME 用新的所有权标记接管，并验证真实键入进入 TextInput。
// - `tab`：从真实点击后的 TextInput 出发，验证 Tab / Shift+Tab 在 Y901 控件间遍历，
//   且浏览器默认动作不会把焦点带离 IME 桥；同步检查 ARIA 镜像焦点与代理摘要。
// - `tab-exit`：在 debug.html 从真实点击的 user-in 出发，连续 Tab 记录语义树
//   焦点路径；验证最后一项放行浏览器默认动作离开 canvas、语义树清空焦点；
//   Shift+Tab 重新进入只回到 IME 代理而不恢复旧焦点；再次 Tab 从实际树顺序
//   首项继续。随后验证未注册的 Alt+Left / Ctrl+PageUp 不 preventDefault、
//   不进入 UiTree，Alt+Left 确实触发同页 popstate。
// - `table`：Tab 到表格后用方向键 / Home / End 导航，验证活动单元格、焦点代理与
//   Chrome AXTree 的 `aria-activedescendant` 同步移动。
// - `collections`：在专用验收页验证 TreeView / ListView 的 Tab、方向键、
//   Home / End、可访问项名、焦点代理和 Chrome AXTree 活动后代同步。
// - `tabs`：在专用验收页验证 Tabs 的 Tab、左右键、Home / End、ARIA tablist、
//   活动页签、焦点代理和 Chrome AXTree 活动后代同步。
// - `a11y-dock`：在专用验收页验证 Dock 三条分隔条的 separator 角色、方向、
//   当前值、默认激活后的 Dock 焦点 / activedescendant，以及方向键调整后的
//   焦点代理播报与 ARIA 数值同步。
// - `a11y-split`：在专用验收页验证 SplitView 的 separator 角色、方向、
//   默认激活聚焦、方向键 2% 步进，以及焦点代理和 ARIA 数值同步。
// - `a11y-slider`：在专用验收页验证 Slider 的滑杆角色、水平方向、
//   默认激活聚焦、方向键 5% 步进，以及焦点代理和 ARIA 数值同步。
// - `a11y-composite-focus`：在专用验收页验证 Tabs / TreeView / ListView /
//   Table / Accordion 虚拟子项默认激活后的父控件归焦、活动后代、焦点代理
//   与 Chrome AXTree 同步，并确认禁用手风琴节不会抢焦点。
// - `a11y-date-picker`：在专用验收页验证 DatePicker 的 combobox → grid 展开、
//   焦点代理、方向键/PageDown 导航、越界日期 no-op、选中与收起后的焦点归还。
// - `composites`：在专用验收页验证 ComboBox 的 Enter 弹层、listbox / option、
//   键盘选择与 MenuBar 的 menubar / menu / menuitem、命令回写。
// - `fullscreen`：在 fullscreen.html 验证无手势调用被拒绝，真实按钮点击进入/
//   退出 Fullscreen API，并读取 document.fullscreenElement 与异步拒绝错误。
// - `multi`：在 multi.html 验证两个 canvas 的输入、IME、事件探针、ARIA 镜像、
//   重复挂载拒绝、单实例销毁与左 canvas 重挂载互不串台。
// - `a11y-editable-multi`：在 multi-editable.html 验证两个实例各自最多一个
//   可编辑镜像焦点面，左右输入、文本、DOM 所有权与销毁互不串台。
// - `a11y-editable`：在 a11y-editable.html 验证单行镜像的真实焦点、IME、
//   全选替换、真实 Ctrl+V 单次粘贴与框架 Ctrl+Z/Ctrl+Y。
// - `a11y-editable-textarea`：在 textarea-editable.html 验证多行 `TextArea`
//   可编辑镜像的 `aria-multiline` / `pre-wrap`、合法 U+200B 保留、带标记
//   tail-sentinel、真实 Enter 单换行、含换行替换、真实 Ctrl+V 粘贴与
//   框架 Ctrl+Z/Ctrl+Y、单行/多行镜像切换与销毁清理。
// - `nvda-editable-textarea`：真实 NVDA 验收的精简镜像模式。聚焦“备注”后
//   键入 `nvda` 与中文标记，返回 widget、镜像 DOM、AX value 三方状态，供脚本
//   同时断言正文变化与 NVDA speech.speak 播报。
// - `nvda-editable-read`：不修改页面，只读取 NVDA 验收后的镜像/widget/AX
//   当前状态，供 UIA 真实焦点往返后确认正文仍一致。
// - `debug`：在 debug.html 验证统一诊断快照、按需帧统计、原始输入计数与
//   统计开关；同时检查 runtime 列表、渲染器/树/宿主探针聚合，以及可筛选节点树。
// - `debug-trace`：在 debug.html 验证 UI actionTrace 的默认关闭、显式开启、
//   真实 action 记录、清空保留 enabled、关闭恢复 disabled，以及 trace 不泄漏
//   action/command 参数 sentinel。
// - `tick`：在 ticks.html 验证 rAF 循环按统一节拍广播 `UiEvent::Tick`：
//   心跳 / 帧 / 上传计数持续增长，Spinner 与 Skeleton 的 canvas 像素摘要确实变化。
// - `clipboardnonsecure`：在不安全上下文里验证 navigator.clipboard 缺失时，
//   execCommand 回退与框架缓存仍完成真实 Ctrl+C/V 双向回环；再强制 execCommand
//   失败，确认内部缓存仍更新且没有未处理异常。
// - `clipboarddenied`：通过 CDP 拒绝 clipboard-read/write 权限，强制同步写失败，
//   验证 navigator.clipboard.writeText 的异步拒绝被接住，随后恢复 execCommand
//   并完成真实双向回环。
// - `template`：在独立 `y901-app` 模板页验证 `create_runtime()` 的单实例登记、
//   Quit 命令在 Host 借用期间请求销毁时的延迟收尾（microtask）、IME 移除与
//   注册表清空、重复 create_runtime() 返回可处理错误；防止“临时 Box
//   析构后 rAF 停摆”、“销毁静默失败”和初始化 trap 回归。
// - `a11y-lazy`：在 a11y.html 上先销毁 runtime，再在无 body 的页面里重建
//   runtime，随后补回 body；断言下一帧惰性创建 #y901-a11y，而不是永久关闭。
// - `workbench`：在 `examples/workbench` 的 Web 单窗口降级页验证真实首帧、
//   核心语义节点、canvas 非空像素，以及 Ctrl+K 打开/关闭命令面板和焦点归还。
// - `workbench-release`：同一路径的生产 release 验收，只读真实 ARIA DOM /
//   canvas / 键盘交互，并断言 devtools 导出没有进入发布 bundle。
//
// 为什么不用 `--dump-dom`：Chrome 的 dump-dom + virtual-time-budget 不会推进
// requestAnimationFrame，也不会投递 ResizeObserver 回调（最小页面反证 rAF=0）。
// 只用 Node 22+ 自带的 fetch / WebSocket，不引 puppeteer / playwright / npm 包。
//
// 用法：
//   node scripts/web-cdp-probe.mjs <debug-port> [url-fragment] [timeout-ms] [mode]

import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const port = Number(process.argv[2]);
const urlFragment = process.argv[3] ?? 'smoke.html';
const timeoutMs = Number(process.argv[4] ?? '15000');
const mode = process.argv[5] ?? 'title';
const commandTimeoutMs = Math.max(
  5000,
  Number.isFinite(timeoutMs) ? timeoutMs : 15000
);

if (!Number.isInteger(port) || port <= 0) {
  console.error('CDP_ERROR=invalid debug port');
  process.exit(2);
}
if (typeof WebSocket === 'undefined') {
  console.error('CDP_ERROR=Node 需要 >= 22（全局 WebSocket 不可用）');
  process.exit(2);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const uniqueMarker = (prefix) =>
  `${prefix}-${globalThis.crypto.randomUUID().slice(0, 8)}`;
const diagnostics = [];
const fatalDiagnostics = [];

async function findPageTarget() {
  const deadline = Date.now() + 10000;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/list`);
      if (response.ok) {
        const targets = await response.json();
        const page = targets.find(
          (target) => target.type === 'page' && target.url.includes(urlFragment)
        );
        if (page) return page;
      }
    } catch {
      // Chrome 可能还没监听端口，继续等。
    }
    await sleep(100);
  }
  throw new Error(`没有找到 URL 含 ${urlFragment} 的页面目标`);
}

function connect(webSocketDebuggerUrl) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(webSocketDebuggerUrl);
    const pending = new Map();
    let nextId = 1;
    let opened = false;
    let closed = false;

    const failPending = (error) => {
      for (const entry of pending.values()) {
        if (entry.timer) clearTimeout(entry.timer);
        entry.reject(error);
      }
      pending.clear();
    };
    const failSocket = (error) => {
      if (closed) return;
      closed = true;
      failPending(error);
      if (!opened) reject(error);
    };

    ws.addEventListener('message', (event) => {
      let message;
      try {
        message = JSON.parse(String(event.data));
      } catch {
        return;
      }
      if (message.method === 'Runtime.exceptionThrown') {
        const details = message.params?.exceptionDetails;
        const text = `exception: ${
          details?.exception?.description ?? details?.text ?? 'unknown'
        }`;
        diagnostics.push(text);
        fatalDiagnostics.push(text);
      } else if (message.method === 'Runtime.consoleAPICalled') {
        const text = (message.params?.args ?? [])
          .map((arg) => arg.value ?? arg.description ?? '')
          .join(' ');
        const entry = `console.${message.params?.type ?? 'log'}: ${text}`;
        diagnostics.push(entry);
        if (message.params?.type === 'error') fatalDiagnostics.push(entry);
      }
      if (!message.id || !pending.has(message.id)) return;
      const { resolve: done, reject: fail, timer } = pending.get(message.id);
      pending.delete(message.id);
      if (timer) clearTimeout(timer);
      if (message.error) fail(new Error(message.error.message));
      else done(message.result);
    });
    ws.addEventListener('error', () =>
      failSocket(new Error('CDP WebSocket 连接失败'))
    );
    ws.addEventListener('close', () =>
      failSocket(new Error('CDP WebSocket 已关闭'))
    );
    ws.addEventListener('open', () => {
      if (closed) return;
      opened = true;
      const send = (method, params = {}) =>
        new Promise((done, fail) => {
          if (closed || ws.readyState !== WebSocket.OPEN) {
            fail(new Error('CDP WebSocket 未连接'));
            return;
          }
          const id = nextId++;
          const timer = setTimeout(() => {
            if (pending.delete(id)) {
              fail(new Error(`CDP 命令超时：${method}（${commandTimeoutMs}ms）`));
            }
          }, commandTimeoutMs);
          timer.unref?.();
          pending.set(id, { resolve: done, reject: fail, timer });
          try {
            ws.send(JSON.stringify({ id, method, params }));
          } catch (error) {
            pending.delete(id);
            clearTimeout(timer);
            fail(error);
          }
        });
      resolve({ ws, send });
    });
  });
}

async function evaluate(send, expression) {
  const result = await send('Runtime.evaluate', {
    expression,
    returnByValue: true,
    awaitPromise: true,
  });
  if (result.exceptionDetails) {
    const details = result.exceptionDetails;
    throw new Error(
      details.exception?.description ??
        details.exception?.value ??
        details.text ??
        'Runtime.evaluate 抛异常'
    );
  }
  return result.result?.value;
}

async function runTitleMode(send) {
  const expression = `(() => {
    const canvas = document.getElementById('y901-canvas');
    return {
      title: document.title,
      width: canvas ? canvas.width : 0,
      height: canvas ? canvas.height : 0,
      dpr: window.devicePixelRatio
    };
  })()`;

  let last = { title: '', width: 0, height: 0, dpr: 0 };
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    last = (await evaluate(send, expression)) ?? last;
    if (/^SMOKE (OK|FAIL)/.test(last.title)) {
      return last;
    }
    await sleep(100);
  }

  return { ...last, timedOut: true };
}

function findNode(node, id) {
  if (!node || typeof node !== 'object') return null;
  if (node.id === id) return node;
  for (const child of node.children ?? []) {
    const found = findNode(child, id);
    if (found) return found;
  }
  for (const popup of node.popups ?? []) {
    const found = findNode(popup, id);
    if (found) return found;
  }
  return null;
}

async function readTree(send) {
  const raw = await evaluate(
    send,
    `typeof window.y901TreeProbe === 'function' ? window.y901TreeProbe() : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForTree(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readTree(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
      // wasm 尚未初始化完成，继续等。
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次语义树=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readTextInput(send, id) {
  const raw = await evaluate(
    send,
    `typeof window.y901TextInputProbe === 'function' ? ` +
      `window.y901TextInputProbe(${JSON.stringify(id)}) : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForTextInput(send, id, predicate, description, timeout = null) {
  const deadline = Date.now() + (timeout ?? timeoutMs);
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readTextInput(send, id);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次 TextInput=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readTextArea(send, id) {
  const raw = await evaluate(
    send,
    `typeof window.y901TextAreaProbe === 'function' ? ` +
      `window.y901TextAreaProbe(${JSON.stringify(id)}) : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForTextArea(send, id, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readTextArea(send, id);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次 TextArea=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readEditableMirrorState(send) {
  return evaluate(
    send,
    `(() => {
      const container = document.getElementById('y901-a11y');
      const active = document.activeElement;
      const isElement = Boolean(active && active.nodeType === 1);
      const owner = isElement
        ? active.getAttribute('data-y901-editable-owner') || ''
        : '';
      const hasTailSentinel = (node) =>
        Boolean(
          node &&
            node.getAttribute('aria-multiline') === 'true' &&
            node.getAttribute('data-y901-tail-sentinel') === '1'
        );
      const visibleText = (node) => {
        const text = node?.textContent || '';
        return hasTailSentinel(node) && text.endsWith('\u200B')
          ? text.slice(0, -1)
          : text;
      };
      const owned = Array.from(
        container?.querySelectorAll('[data-y901-editable-owner]') || []
      ).map((node) => ({
        id: node.getAttribute('data-y901-id') || '',
        domId: node.id || '',
        owner: node.getAttribute('data-y901-editable-owner') || '',
        contenteditable: node.getAttribute('contenteditable') || '',
        multiline: node.getAttribute('aria-multiline') || '',
        style: node.getAttribute('style') || '',
        tabindex: node.getAttribute('tabindex') || '',
        tailSentinel: hasTailSentinel(node),
        text: visibleText(node),
        rawText: node.textContent || ''
      }));
      const contenteditable = Array.from(
        container?.querySelectorAll('[contenteditable]') || []
      ).map((node) => ({
        id: node.getAttribute('data-y901-id') || '',
        value: node.getAttribute('contenteditable') || '',
        multiline: node.getAttribute('aria-multiline') || '',
        style: node.getAttribute('style') || ''
      }));
      const selection = document.getSelection();
      const stripTailSentinel = hasTailSentinel(active);
      const offsetOf = (node, offset) => {
        if (!isElement || !node || !container?.contains(node)) return -1;
        const range = document.createRange();
        range.selectNodeContents(active);
        try {
          range.setEnd(node, offset);
        } catch {
          return -1;
        }
        const text = range.toString();
        return stripTailSentinel && text.endsWith('\u200B')
          ? text.length - 1
          : text.length;
      };
      const anchorOffset = selection
        ? offsetOf(selection.anchorNode, selection.anchorOffset)
        : -1;
      const focusOffset = selection
        ? offsetOf(selection.focusNode, selection.focusOffset)
        : -1;
      const ime = document.getElementById('y901-ime');
      const textarea = document.getElementById('y901-ime-multiline');
      const secret = String(
        window.y901EditableConfig?.sensitiveSecret ?? ''
      );
      const proxy = (element) =>
        element
          ? {
              exists: true,
              id: element.id || '',
              type: String(element.type || ''),
              valueLength: String(element.value || '').length,
              valueEmpty: String(element.value || '') === '',
              ariaHidden: element.getAttribute('aria-hidden') || '',
              active: document.activeElement === element,
              insideA11y: Boolean(container?.contains(element)),
              tabIndex: element.getAttribute('tabindex') || ''
            }
          : { exists: false };
      const sensitiveNodes = [container, ime, textarea].filter(Boolean);
      const attributeNames = [
        'aria-label',
        'aria-description',
        'aria-roledescription',
        'aria-valuetext',
        'data-y901-action-args',
        'data-y901-value',
        'value'
      ];
      const secretLeak = {
        configured: secret !== '',
        containerText:
          secret !== '' &&
          String(container?.textContent || '').includes(secret),
        proxyValues:
          secret !== '' &&
          sensitiveNodes.some((node) =>
            String(node.value || '').includes(secret)
          ),
        attributes:
          secret !== '' &&
          sensitiveNodes.some((node) =>
            attributeNames.some((name) =>
              String(node.getAttribute(name) || '').includes(secret)
            )
          )
      };
      secretLeak.any =
        secretLeak.containerText ||
        secretLeak.proxyValues ||
        secretLeak.attributes;
      return {
        activeTag: isElement ? active.tagName || '' : '',
        activeId: isElement ? active.id || '' : '',
        activeRole: isElement ? active.getAttribute('role') || '' : '',
        activeOwner: owner,
        activeContenteditable: isElement
          ? active.getAttribute('contenteditable') || ''
          : '',
        activeMultiline: isElement
          ? active.getAttribute('aria-multiline') || ''
          : '',
        activeStyle: isElement ? active.getAttribute('style') || '' : '',
        activeTailSentinel: isElement ? hasTailSentinel(active) : false,
        activeInsideContainer: Boolean(isElement && container?.contains(active)),
        activeY901Id: isElement
          ? active.getAttribute('data-y901-id') || ''
          : '',
        activeText: isElement ? visibleText(active) : '',
        activeRawText: isElement ? active.textContent || '' : '',
        owned,
        contenteditable,
        selection: {
          anchorOffset,
          focusOffset,
          direction: selection?.direction || '',
          collapsed: anchorOffset === focusOffset
        },
        ime: proxy(ime),
        textarea: proxy(textarea),
        secretLeak
      };
    })()`
  );
}

async function waitForEditableMirror(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readEditableMirrorState(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次镜像=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function waitForDomValue(send, expression, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await evaluate(send, expression);
      if (predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次 DOM=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

function utf16OffsetFromUtf8Byte(text, byteOffset) {
  const encoded = new TextEncoder().encode(String(text ?? ''));
  let end = Math.max(0, Math.min(Number(byteOffset) || 0, encoded.length));
  while (end > 0 && end < encoded.length && (encoded[end] & 0xc0) === 0x80) {
    end -= 1;
  }
  return new TextDecoder().decode(encoded.slice(0, end)).length;
}

function utf8OffsetFromUtf16(text, utf16Offset) {
  const value = String(text ?? '');
  const end = Math.max(0, Math.min(Number(utf16Offset) || 0, value.length));
  return new TextEncoder().encode(value.slice(0, end)).length;
}

function expectedImeProxyState(state) {
  const value = String(state?.text ?? '');
  const anchor = utf16OffsetFromUtf8Byte(value, state?.anchor);
  const cursor = utf16OffsetFromUtf8Byte(value, state?.cursor);
  const reversed = cursor < anchor;
  return {
    value,
    selectionStart: Math.min(anchor, cursor),
    selectionEnd: Math.max(anchor, cursor),
    selectionDirection: reversed
      ? 'backward'
      : cursor > anchor
        ? 'forward'
        : 'none',
  };
}

function imeProxyMatches(proxy, state) {
  if (!proxy) return false;
  const expected = expectedImeProxyState(state);
  const directionMatches =
    expected.selectionStart === expected.selectionEnd ||
    String(proxy.selectionDirection ?? '') === expected.selectionDirection;
  return (
    String(proxy.value ?? '') === expected.value &&
    Number(proxy.selectionStart) === expected.selectionStart &&
    Number(proxy.selectionEnd) === expected.selectionEnd &&
    directionMatches
  );
}

async function readImeProxy(send, imeId = 'y901-ime') {
  return evaluate(
    send,
    `(() => {
      const el = document.getElementById(${JSON.stringify(imeId)});
      if (!el) return null;
      return {
        type: String(el.type || ''),
        value: String(el.value || ''),
        selectionStart: el.selectionStart,
        selectionEnd: el.selectionEnd,
        selectionDirection: String(el.selectionDirection || ''),
        active: document.activeElement === el
      };
    })()`
  );
}

async function waitForImeProxy(
  send,
  predicate,
  description,
  imeId = 'y901-ime'
) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readImeProxy(send, imeId);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} timed out; lastError=${lastError || 'none'}; ` +
      `lastProxy=${JSON.stringify(last)}; ` +
      `events=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readAxNodeBySelector(send, selector) {
  await send('DOM.enable');
  await send('Accessibility.enable');
  const documentNode = await send('DOM.getDocument', { depth: 1 });
  const found = await send('DOM.querySelector', {
    nodeId: documentNode.root.nodeId,
    selector,
  });
  if (!found?.nodeId) {
    return {
      found: false,
      backendDOMNodeId: 0,
      ignored: false,
      role: '',
      name: '',
      value: '',
      description: '',
      focused: false,
      multiline: false,
      properties: {},
    };
  }
  let described;
  try {
    described = await send('DOM.describeNode', { nodeId: found.nodeId });
  } catch (error) {
    throw new Error(
      `DOM.describeNode(${found.nodeId}) failed: ${
        error?.message ?? String(error)
      }; found=${JSON.stringify(found)}`
    );
  }
  const backendDOMNodeId = described?.node?.backendNodeId ?? 0;
  if (backendDOMNodeId <= 0) {
    throw new Error(
      `DOM.describeNode(${found.nodeId}) returned no backendNodeId: ` +
        `${JSON.stringify(described)}`
    );
  }
  const tree = backendDOMNodeId
    ? await send('Accessibility.getPartialAXTree', {
        backendNodeId: backendDOMNodeId,
        fetchRelatives: true,
      })
    : { nodes: [] };
  const raw =
    (tree.nodes ?? []).find(
      (node) => node.backendDOMNodeId === backendDOMNodeId
    ) ?? null;
  const properties = Object.fromEntries(
    (raw?.properties ?? []).map((entry) => [
      entry.name,
      entry.value?.value ?? null,
    ])
  );
  const axPropertyIsTrue = (value) => value === true || value === 'true';
  return {
    found: Boolean(raw),
    backendDOMNodeId,
    ignored: raw?.ignored === true,
    ignoredReasons: (raw?.ignoredReasons ?? []).map((entry) => ({
      name: entry.name ?? '',
      value: entry.value?.value ?? '',
    })),
    role: raw?.role?.value ?? '',
    name: raw?.name?.value ?? '',
    value: raw?.value?.value ?? '',
    description: raw?.description?.value ?? '',
    focused: axPropertyIsTrue(properties.focused),
    multiline: axPropertyIsTrue(properties.multiline),
    properties,
  };
}

async function readImeProxyAxNode(send, imeId = 'y901-ime') {
  return readAxNodeBySelector(send, `#${imeId}`);
}

async function readMirrorAxNode(send, y901Id) {
  const domId = await evaluate(
    send,
    `(() => {
      const container = document.getElementById('y901-a11y');
      const node = Array.from(
        container?.querySelectorAll('[data-y901-id]') || []
      ).find(
        (candidate) =>
          candidate.getAttribute('data-y901-id') === ${JSON.stringify(y901Id)}
      );
      return node?.id || '';
    })()`
  );
  if (!domId) return null;
  return readAxNodeBySelector(send, `[id=${JSON.stringify(domId)}]`);
}

function normalizeAxText(value) {
  return String(value ?? '').replace(/\r\n?|\n/g, ' ');
}

async function waitForImeProxyAx(send, imeId, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readImeProxyAxNode(send, imeId);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} timed out; lastError=${lastError || 'none'}; ` +
      `lastAx=${JSON.stringify(last)}; ` +
      `events=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function waitForMirrorAx(send, y901Id, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readMirrorAxNode(send, y901Id);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} timed out; lastError=${lastError || 'none'}; ` +
      `lastAx=${JSON.stringify(last)}`
  );
}

async function readEventProbe(send) {
  const raw = await evaluate(
    send,
    `typeof window.y901EventProbe === 'function' ? window.y901EventProbe() : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForEventProbe(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readEventProbe(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次事件探针=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function probeMultiValue(send, expression) {
  const result = await evaluate(
    send,
    `(() => {
      const api = window.y901Multi;
      if (!api || !api.ready) {
        return { phase: 'waiting', ok: false, error: 'multi 页面尚未就绪' };
      }
      try {
        return { phase: 'ready', ok: true, value: (${expression}) };
      } catch (error) {
        return {
          phase: 'ready',
          ok: false,
          error: String(error && (error.message || error)),
        };
      }
    })()`
  );
  return result ?? {
    phase: 'waiting',
    ok: false,
    error: 'Runtime.evaluate 没有返回值',
  };
}

async function probeMultiTree(send, instanceId) {
  const probe = await probeMultiValue(
    send,
    `api.treeProbeFor(${JSON.stringify(instanceId)})`
  );
  if (!probe.ok) return probe;
  try {
    return { ...probe, tree: JSON.parse(probe.value) };
  } catch (error) {
    return {
      ...probe,
      ok: false,
      error: `语义树 JSON 无效：${error.message}`,
    };
  }
}

async function probeMultiTextInput(send, instanceId, nodeId) {
  const probe = await probeMultiValue(
    send,
    `api.textInputProbeFor(${JSON.stringify(instanceId)}, ${JSON.stringify(nodeId)})`
  );
  if (!probe.ok) return probe;
  try {
    return { ...probe, input: JSON.parse(probe.value) };
  } catch (error) {
    return {
      ...probe,
      ok: false,
      error: `TextInput JSON 无效：${error.message}`,
    };
  }
}

async function probeMultiEvents(send, instanceId) {
  const probe = await probeMultiValue(
    send,
    `api.eventProbeFor(${JSON.stringify(instanceId)})`
  );
  if (!probe.ok) return probe;
  try {
    return { ...probe, events: JSON.parse(probe.value) };
  } catch (error) {
    return {
      ...probe,
      ok: false,
      error: `事件探针 JSON 无效：${error.message}`,
    };
  }
}

async function waitForMultiTree(send, instanceId, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await probeMultiTree(send, instanceId);
    if (last?.ok && last.tree && predicate(last.tree)) return last.tree;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；instance=${instanceId}；最后一次语义树=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function waitForMultiTextInput(
  send,
  instanceId,
  nodeId,
  predicate,
  description
) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await probeMultiTextInput(send, instanceId, nodeId);
    if (last?.ok && last.input && predicate(last.input)) return last.input;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；instance=${instanceId} node=${nodeId}；` +
      `最后一次 TextInput=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function waitForMultiEvents(
  send,
  instanceId,
  predicate,
  description
) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await probeMultiEvents(send, instanceId);
    if (last?.ok && last.events && predicate(last.events)) return last.events;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；instance=${instanceId}；` +
      `最后一次事件探针=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function waitForActiveElement(send, expectedId, description) {
  const deadline = Date.now() + timeoutMs;
  let last = '';
  while (Date.now() < deadline) {
    last = String(
      await evaluate(
        send,
        `(() => {
          const el = document.activeElement;
          return el && el.id ? el.id : '';
        })()`
      )
    );
    if (last === expectedId) return last;
    await sleep(50);
  }
  throw new Error(`${description} 超时；activeElement=${JSON.stringify(last)}`);
}

async function focusMultiNode(send, instanceId, canvasId, nodeId) {
  const tree = await waitForMultiTree(
    send,
    instanceId,
    (candidate) => {
      const node = findNode(candidate, nodeId);
      return node && node.rect && node.rect.w > 0 && node.rect.h > 0;
    },
    `等待 ${instanceId}.${nodeId} 完成布局`
  );
  const node = findNode(tree, nodeId);
  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById(${JSON.stringify(canvasId)}).getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  const x = canvas.left + (node.rect.x + node.rect.w - 4) / canvas.dpr;
  const y = canvas.top + (node.rect.y + node.rect.h / 2) / canvas.dpr;
  await dispatchClick(send, x, y);
  await waitForActiveElement(
    send,
    `y901-ime-${instanceId}`,
    `点击 ${instanceId}.${nodeId} 后等待本实例 IME 聚焦`
  );
  const focused = await waitForMultiTree(
    send,
    instanceId,
    (candidate) => findNode(candidate, nodeId)?.focused === true,
    `等待 ${instanceId}.${nodeId} 获得框架焦点`
  );
  return { node, tree: focused, click: { x, y } };
}

async function focusMultiMirrorNode(
  send,
  instanceId,
  canvasId,
  nodeId,
  edgeInset = 4
) {
  const tree = await waitForMultiTree(
    send,
    instanceId,
    (candidate) => {
      const node = findNode(candidate, nodeId);
      return node && node.rect && node.rect.w > 0 && node.rect.h > 0;
    },
    `等待 ${instanceId}.${nodeId} 完成布局`
  );
  const node = findNode(tree, nodeId);
  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById(${JSON.stringify(canvasId)}).getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  const x =
    canvas.left +
    (node.rect.x + node.rect.w - Math.max(4, edgeInset)) / canvas.dpr;
  const y = canvas.top + (node.rect.y + node.rect.h / 2) / canvas.dpr;
  await dispatchClick(send, x, y);
  const focused = await waitForMultiTree(
    send,
    instanceId,
    (candidate) => findNode(candidate, nodeId)?.focused === true,
    `等待 ${instanceId}.${nodeId} 获得框架焦点`
  );
  return { node, tree: focused, click: { x, y } };
}

async function readMultiEditableState(send, instanceId) {
  return evaluate(
    send,
    `(() => {
      const instance = ${JSON.stringify(instanceId)};
      const container = document.getElementById('y901-a11y-' + instance);
      const ime = document.getElementById('y901-ime-' + instance);
      const textarea = document.getElementById(
        'y901-ime-' + instance + '-multiline'
      );
      const active = document.activeElement;
      const isElement = Boolean(active && active.nodeType === 1);
      const owned = Array.from(
        container?.querySelectorAll('[data-y901-editable-owner]') || []
      ).map((node) => ({
        id: node.getAttribute('data-y901-id') || '',
        domId: node.id || '',
        owner: node.getAttribute('data-y901-editable-owner') || '',
        text: node.textContent || ''
      }));
      const contenteditable = Array.from(
        container?.querySelectorAll('[contenteditable]') || []
      ).map((node) => ({
        id: node.getAttribute('data-y901-id') || '',
        value: node.getAttribute('contenteditable') || '',
        text: node.textContent || ''
      }));
      const proxy = (element) =>
        element
          ? {
              exists: true,
              active: document.activeElement === element,
              type: String(element.type || ''),
              value: String(element.value || ''),
              ariaHidden: element.getAttribute('aria-hidden') || ''
            }
          : { exists: false, active: false, type: '', value: '', ariaHidden: '' };
      return {
        instance,
        containerExists: Boolean(container),
        activeTag: isElement ? active.tagName || '' : '',
        activeId: isElement ? active.id || '' : '',
        activeOwner: isElement
          ? active.getAttribute('data-y901-editable-owner') || ''
          : '',
        activeY901Id: isElement
          ? active.getAttribute('data-y901-id') || ''
          : '',
        activeText: isElement ? active.textContent || '' : '',
        activeContenteditable: isElement
          ? active.getAttribute('contenteditable') || ''
          : '',
        activeInsideContainer: Boolean(
          isElement && container && container.contains(active)
        ),
        owned,
        contenteditable,
        containerText: container ? container.textContent || '' : '',
        ime: proxy(ime),
        textarea: proxy(textarea)
      };
    })()`
  );
}

async function waitForMultiEditable(
  send,
  instanceId,
  predicate,
  description
) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readMultiEditableState(send, instanceId);
    if (last && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；instance=${instanceId}；最后一次状态=${JSON.stringify(last)}`
  );
}

async function waitForMultiA11y(
  send,
  instanceId,
  predicate,
  description
) {
  return waitForA11ySurface(
    send,
    predicate,
    description,
    `y901-a11y-${instanceId}`,
    `y901-ime-${instanceId}`
  );
}

async function readMultiDomState(send, ids) {
  return evaluate(
    send,
    `(() => {
      const ids = ${JSON.stringify(ids)};
      const elements = {};
      for (const id of ids) elements[id] = Boolean(document.getElementById(id));
      return {
        activeId: document.activeElement?.id || '',
        elements,
      };
    })()`
  );
}

async function waitForMultiDomState(send, ids, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readMultiDomState(send, ids);
    if (last && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；最后一次 DOM 状态=${JSON.stringify(last)}`
  );
}

async function readRendererProbe(send) {
  const raw = await evaluate(
    send,
    `typeof window.y901RendererProbe === 'function' ? window.y901RendererProbe() : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function readWebglGpuInfo(send) {
  return evaluate(
    send,
    `(() => {
      const canvas = document.getElementById('y901-canvas') ||
        document.querySelector('canvas');
      const gl = canvas && canvas.getContext('webgl2');
      if (!gl) {
        return {
          ok: false,
          debugRendererInfo: false,
          vendor: '',
          renderer: '',
          unmaskedVendor: '',
          unmaskedRenderer: '',
        };
      }
      const info = gl.getExtension('WEBGL_debug_renderer_info');
      return {
        ok: true,
        debugRendererInfo: !!info,
        vendor: String(gl.getParameter(gl.VENDOR) || ''),
        renderer: String(gl.getParameter(gl.RENDERER) || ''),
        unmaskedVendor: info
          ? String(gl.getParameter(info.UNMASKED_VENDOR_WEBGL) || '')
          : '',
        unmaskedRenderer: info
          ? String(gl.getParameter(info.UNMASKED_RENDERER_WEBGL) || '')
          : '',
      };
    })()`
  );
}

async function waitForRendererProbe(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readRendererProbe(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次渲染器探针=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function capturePng(send, name) {
  const result = await send('Page.captureScreenshot', {
    format: 'png',
    fromSurface: true,
    captureBeyondViewport: false,
  });
  const path = join(process.cwd(), 'target', name);
  await writeFile(path, Buffer.from(result.data, 'base64'));
  return name;
}

async function waitForTitle(send, prefix, description) {
  const deadline = Date.now() + timeoutMs;
  let last = '';
  while (Date.now() < deadline) {
    last = String(await evaluate(send, 'document.title'));
    if (last.startsWith(prefix)) return last;
    await sleep(50);
  }
  throw new Error(`${description} 超时；最后 title=${JSON.stringify(last)}`);
}

async function readClipboardProbe(send) {
  const value = await evaluate(
    send,
    `typeof window.y901ClipboardProbe === 'function' ? window.y901ClipboardProbe() : null`
  );
  return value ?? null;
}

async function waitForClipboard(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readClipboardProbe(send);
    if (predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；最后一次剪贴板探针=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readFullscreenProbe(send) {
  const raw = await evaluate(
    send,
    `typeof window.y901FullscreenProbe === 'function' ? window.y901FullscreenProbe() : null`
  );
  return raw ? JSON.parse(raw) : null;
}

async function waitForFullscreenProbe(send, predicate, description, timeout = null) {
  const deadline = Date.now() + (timeout ?? timeoutMs);
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readFullscreenProbe(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次 Fullscreen 探针=${JSON.stringify(last)}`
  );
}

async function dispatchClick(send, x, y) {
  await send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    x,
    y,
    button: 'none',
  });
  await send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    x,
    y,
    button: 'left',
    buttons: 1,
    clickCount: 1,
  });
  await send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    x,
    y,
    button: 'left',
    buttons: 0,
    clickCount: 1,
  });
}

async function clickElement(send, id) {
  const point = await evaluate(
    send,
    `(() => {
      const element = document.getElementById(${JSON.stringify(id)});
      if (!element) return null;
      const rect = element.getBoundingClientRect();
      return {
        x: rect.left + rect.width / 2,
        y: rect.top + rect.height / 2,
        width: rect.width,
        height: rect.height
      };
    })()`
  );
  if (!point || point.width <= 0 || point.height <= 0) {
    throw new Error(`元素 ${id} 不存在或没有可点击尺寸`);
  }
  await dispatchClick(send, point.x, point.y);
}

async function dispatchRightClick(send, x, y) {
  await send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    x,
    y,
    button: 'none',
  });
  await send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    x,
    y,
    button: 'right',
    buttons: 2,
    clickCount: 1,
  });
  await send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    x,
    y,
    button: 'right',
    buttons: 0,
    clickCount: 1,
  });
}

async function dispatchKey(send, { key, code, virtualKeyCode, text }) {
  const common = {
    key,
    code,
    windowsVirtualKeyCode: virtualKeyCode,
    nativeVirtualKeyCode: virtualKeyCode,
  };
  await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...common });
  if (text) {
    await send('Input.dispatchKeyEvent', {
      type: 'char',
      text,
      unmodifiedText: text,
      ...common,
    });
  }
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common });
}

async function dispatchModifierKey(send, key, code, virtualKeyCode, modifiers) {
  // CDP 的 modifiers 位掩码：Alt=1 / Ctrl=2 / Meta=4 / Shift=8。
  // 这里不传 text：Cmd/Ctrl+C/V 要的是浏览器默认的 copy/paste，而不是字符输入。
  const common = {
    key,
    code,
    modifiers,
    windowsVirtualKeyCode: virtualKeyCode,
    nativeVirtualKeyCode: virtualKeyCode,
  };
  await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...common });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common });
}

async function dispatchCtrlKey(send, key, code, virtualKeyCode) {
  await dispatchModifierKey(send, key, code, virtualKeyCode, 2);
}

async function dispatchMetaKey(send, key, code, virtualKeyCode) {
  await dispatchModifierKey(send, key, code, virtualKeyCode, 4);
}

async function copyExternalTextToClipboard(send, text) {
  const seeded = await evaluate(
    send,
    `(() => {
      let source = document.getElementById('__y901_clipboard_source');
      if (!source) {
        source = document.createElement('textarea');
        source.id = '__y901_clipboard_source';
        source.setAttribute('aria-hidden', 'true');
        source.style.cssText =
          'position:fixed;left:0;top:0;width:1px;height:1px;' +
          'opacity:0;pointer-events:none;z-index:2147483647;';
        document.body.appendChild(source);
      }
      source.value = ${JSON.stringify(text)};
      source.focus();
      source.select();
      return {
        value: source.value,
        focused: document.activeElement === source,
        selectionStart: source.selectionStart,
        selectionEnd: source.selectionEnd
      };
    })()`
  );
  if (
    !seeded ||
    seeded.value !== text ||
    seeded.focused !== true ||
    seeded.selectionStart !== 0 ||
    seeded.selectionEnd !== text.length
  ) {
    throw new Error(
      `外部剪贴板种子准备失败：${JSON.stringify(seeded)}`
    );
  }
  await dispatchCtrlKey(send, 'c', 'KeyC', 67);
  await sleep(120);
  const removed = await evaluate(
    send,
    `(() => {
      const source = document.getElementById('__y901_clipboard_source');
      if (!source) return false;
      source.remove();
      return true;
    })()`
  );
  if (!removed) {
    throw new Error('外部剪贴板种子没有清理');
  }
}

async function dispatchTabEvent(
  send,
  type,
  shift = false,
  autoRepeat = false
) {
  const common = {
    key: 'Tab',
    code: 'Tab',
    windowsVirtualKeyCode: 9,
    nativeVirtualKeyCode: 9,
    modifiers: shift ? 8 : 0,
  };
  const event = { type, ...common };
  if (type === 'rawKeyDown') event.autoRepeat = autoRepeat;
  await send('Input.dispatchKeyEvent', event);
}

async function dispatchTab(send, shift = false) {
  await dispatchTabEvent(send, 'rawKeyDown', shift, false);
  await dispatchTabEvent(send, 'keyUp', shift, false);
}

async function waitForAnimationFrames(send, count = 2) {
  await evaluate(
    send,
    `new Promise((resolve) => {
      let remaining = ${Number(count)};
      const tick = () => {
        remaining -= 1;
        if (remaining <= 0) resolve(true);
        else requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    })`
  );
}

async function readExternalInput(send) {
  return evaluate(
    send,
    `(() => {
      const el = document.getElementById('external-in');
      return el ? {
        value: el.value,
        focused: document.activeElement === el,
        rect: (() => {
          const r = el.getBoundingClientRect();
          return { left: r.left, top: r.top, width: r.width, height: r.height };
        })()
      } : null;
    })()`
  );
}

async function waitForExternalInput(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readExternalInput(send);
    if (last && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；最后一次外部输入框=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readClipboardEnvironment(send) {
  return evaluate(
    send,
    `(async () => {
      const queryPermission = async (name) => {
        try {
          if (!navigator.permissions ||
              typeof navigator.permissions.query !== 'function') {
            return { supported: false, state: 'unavailable', error: '' };
          }
          const status = await navigator.permissions.query({ name });
          return { supported: true, state: status.state, error: '' };
        } catch (error) {
          return { supported: false, state: 'error', error: String(error) };
        }
      };
      return {
        href: location.href,
        origin: location.origin,
        secureContext: window.isSecureContext === true,
        navigatorClipboard: Boolean(navigator.clipboard),
        execCommand: typeof document.execCommand === 'function',
        permissions: {
          read: await queryPermission('clipboard-read'),
          write: await queryPermission('clipboard-write')
        }
      };
    })()`
  );
}

async function waitForInteractionApplication(send, fragment) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await evaluate(
      send,
      `({
        href: location.href,
        readyState: document.readyState,
        hasTreeProbe: typeof window.y901TreeProbe === 'function',
        hasClipboardProbe: typeof window.y901ClipboardProbe === 'function'
      })`
    );
    if (
      last?.href?.includes(fragment) &&
      last.hasTreeProbe &&
      last.hasClipboardProbe
    ) {
      return last;
    }
    await sleep(50);
  }
  throw new Error(
    `等待 interaction 页面完成 wasm 初始化超时；最后状态=${JSON.stringify(last)}`
  );
}

async function denyClipboardPermissions(send) {
  const origin = await evaluate(send, 'location.origin');
  const result = {
    origin,
    read: '',
    write: '',
    errors: [],
  };
  for (const [key, name] of [
    ['read', 'clipboard-read'],
    ['write', 'clipboard-write'],
  ]) {
    try {
      await send('Browser.setPermission', {
        permission: { name },
        setting: 'denied',
        origin,
      });
      result[key] = 'denied';
    } catch (error) {
      result[key] = 'error';
      result.errors.push(`${name}: ${error?.message ?? String(error)}`);
    }
  }
  return result;
}

async function installClipboardFailureProbe(send) {
  return evaluate(
    send,
    `(() => {
      const state = {
        writeTextCalls: 0,
        writeTextResolved: 0,
        writeTextRejections: 0,
        writeTextSyncErrors: 0,
        writeTextErrors: [],
        unhandledRejections: [],
        wrapperError: ''
      };
      window.__y901ClipboardAsyncProbe = state;
      window.addEventListener('unhandledrejection', (event) => {
        state.unhandledRejections.push(String(event.reason));
      });

      window.__y901ExecCommandOriginal = document.execCommand;
      document.execCommand = () => false;

      try {
        const clipboard = navigator.clipboard;
        if (clipboard && typeof clipboard.writeText === 'function') {
          const original = clipboard.writeText.bind(clipboard);
          clipboard.writeText = (...args) => {
            state.writeTextCalls += 1;
            try {
              return original(...args).then(
                (value) => {
                  state.writeTextResolved += 1;
                  return value;
                },
                (error) => {
                  state.writeTextRejections += 1;
                  state.writeTextErrors.push(String(error));
                  throw error;
                }
              );
            } catch (error) {
              state.writeTextSyncErrors += 1;
              state.writeTextErrors.push(String(error));
              throw error;
            }
          };
        }
      } catch (error) {
        state.wrapperError = String(error);
      }

      return {
        execPatched: document.execCommand !== window.__y901ExecCommandOriginal,
        hasAsyncClipboard: Boolean(navigator.clipboard),
        wrapperError: state.wrapperError
      };
    })()`
  );
}

async function readClipboardAsyncProbe(send) {
  return evaluate(
    send,
    `window.__y901ClipboardAsyncProbe ? {
      writeTextCalls: window.__y901ClipboardAsyncProbe.writeTextCalls,
      writeTextResolved: window.__y901ClipboardAsyncProbe.writeTextResolved,
      writeTextRejections: window.__y901ClipboardAsyncProbe.writeTextRejections,
      writeTextSyncErrors: window.__y901ClipboardAsyncProbe.writeTextSyncErrors,
      writeTextErrors: window.__y901ClipboardAsyncProbe.writeTextErrors.slice(-3),
      unhandledRejections:
        window.__y901ClipboardAsyncProbe.unhandledRejections.slice(-3),
      wrapperError: window.__y901ClipboardAsyncProbe.wrapperError
    } : null`
  );
}

async function waitForClipboardAsyncProbe(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readClipboardAsyncProbe(send);
    if (last && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；最后一次异步剪贴板探针=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function restoreExecCommand(send) {
  return evaluate(
    send,
    `(() => {
      if (typeof window.__y901ExecCommandOriginal === 'function') {
        document.execCommand = window.__y901ExecCommandOriginal;
      }
      delete window.__y901ExecCommandOriginal;
      return typeof document.execCommand === 'function';
    })()`
  );
}

async function waitForUserActivationInactive(send) {
  const deadline = Date.now() + Math.max(timeoutMs, 8000);
  let last = null;
  while (Date.now() < deadline) {
    last = await evaluate(
      send,
      `({
        supported: Boolean(navigator.userActivation),
        active: navigator.userActivation
          ? navigator.userActivation.isActive === true
          : null
      })`
    );
    if (!last?.supported || last.active === false) return last;
    await sleep(100);
  }
  throw new Error(
    `等待瞬时用户激活过期超时；最后状态=${JSON.stringify(last)}`
  );
}

async function runClipboardRoundTrip(send, label) {
  const { input } = await focusTextInput(send, 'user-in');
  const initialValue = String(input.value ?? '');

  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'c', 'KeyC', 67);
  const copied = await waitForClipboard(
    send,
    (value) => value === initialValue,
    `等待 ${label} Ctrl+C 写入框架剪贴板缓存`
  );

  const externalBefore = await readExternalInput(send);
  await dispatchClick(
    send,
    externalBefore.rect.left + externalBefore.rect.width / 2,
    externalBefore.rect.top + externalBefore.rect.height / 2
  );
  await waitForExternalInput(
    send,
    (state) => state.focused === true,
    `等待 ${label} 外部输入框获得焦点`
  );
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const externalPasted = await waitForExternalInput(
    send,
    (state) => state.value === initialValue,
    `等待 ${label} Y901 复制内容经真实 Ctrl+V 进入外部输入框`
  );

  const marker = uniqueMarker(`EXTERNAL-${label}`);
  await evaluate(
    send,
    `(() => {
      const el = document.getElementById('external-in');
      el.value = ${JSON.stringify(marker)};
      el.focus();
      el.select();
      return { value: el.value, focused: document.activeElement === el };
    })()`
  );
  await dispatchCtrlKey(send, 'c', 'KeyC', 67);
  await sleep(80);

  await focusTextInput(send, 'user-in');
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const pastedTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') === marker,
    `等待 ${label} 外部内容经真实 Ctrl+V 进入 Y901`
  );

  return {
    initialValue,
    clipboardOut: copied,
    externalPasted: externalPasted.value,
    clipboardIn: String(findNode(pastedTree, 'user-in').value ?? ''),
    marker,
  };
}

async function dispatchSyntheticCtrlCopy(send) {
  return evaluate(
    send,
    `(() => {
      const dispatch = (key, code) => {
        const init = {
          key,
          code,
          ctrlKey: true,
          bubbles: true,
          cancelable: true
        };
        const down = new KeyboardEvent('keydown', init);
        window.dispatchEvent(down);
        const up = new KeyboardEvent('keyup', init);
        window.dispatchEvent(up);
        return { downPrevented: down.defaultPrevented };
      };
      return {
        selectAll: dispatch('a', 'KeyA'),
        copy: dispatch('c', 'KeyC')
      };
    })()`
  );
}

async function forceClipboardWriteFailure(
  send,
  { syntheticKeyboard = false } = {}
) {
  const { input } = await focusTextInput(send, 'user-in');
  const initialValue = String(input.value ?? '');
  const setup = await installClipboardFailureProbe(send);
  if (!setup.execPatched) {
    throw new Error('无法覆盖 document.execCommand，不能验证同步写失败');
  }

  const activation = syntheticKeyboard
    ? await waitForUserActivationInactive(send)
    : null;
  const keyboard = syntheticKeyboard
    ? await dispatchSyntheticCtrlCopy(send)
    : null;
  if (!syntheticKeyboard) {
    await dispatchCtrlKey(send, 'a', 'KeyA', 65);
    await dispatchCtrlKey(send, 'c', 'KeyC', 67);
  }
  const cached = await waitForClipboard(
    send,
    (value) => value === initialValue,
    '等待强制系统剪贴板写失败后框架缓存仍更新'
  );
  if (setup.hasAsyncClipboard) {
    await waitForClipboardAsyncProbe(
      send,
      (probe) =>
        probe.writeTextCalls > 0 &&
        probe.writeTextResolved +
          probe.writeTextRejections +
          probe.writeTextSyncErrors >
          0,
      '等待 writeText Promise 结束'
    );
  }
  // 给 unhandledrejection 事件一个独立的事件循环窗口；Promise 已观测到失败时
  // 浏览器仍可能延后一轮投递未处理拒绝通知。
  await sleep(150);
  const asyncProbe = await readClipboardAsyncProbe(send);
  if (!asyncProbe) {
    throw new Error('异步剪贴板探针没有安装');
  }
  const restored = await restoreExecCommand(send);
  if (!restored) {
    throw new Error('无法恢复 document.execCommand');
  }
  return {
    initialValue,
    cached,
    setup,
    activation,
    keyboard,
    asyncProbe,
    restored,
  };
}

async function runClipboardNonSecureMode(send) {
  await waitForInteractionApplication(send, 'interaction.html');
  const environment = await readClipboardEnvironment(send);
  if (environment.secureContext) {
    throw new Error(`非安全上下文验收跑在了安全上下文：${environment.href}`);
  }
  if (environment.navigatorClipboard) {
    throw new Error('非安全上下文下 navigator.clipboard 仍存在，不能证明回退路径');
  }
  if (!environment.execCommand) {
    throw new Error('浏览器既没有 navigator.clipboard 也没有 execCommand');
  }

  const forced = await forceClipboardWriteFailure(send);
  if (forced.asyncProbe.unhandledRejections.length > 0) {
    throw new Error(
      `强制写失败泄漏未处理拒绝：${JSON.stringify(
        forced.asyncProbe.unhandledRejections
      )}`
    );
  }
  const roundTrip = await runClipboardRoundTrip(send, 'INSECURE');
  return {
    ...environment,
    forcedFailure: forced,
    roundTrip,
  };
}

async function runClipboardDeniedMode(send) {
  await waitForInteractionApplication(send, 'interaction.html');
  const permissionSetup = await denyClipboardPermissions(send);
  const environment = await readClipboardEnvironment(send);
  const permissionDenied =
    environment.permissions.read.state === 'denied' &&
    environment.permissions.write.state === 'denied';

  if (!permissionDenied) {
    return {
      ...environment,
      permissionSetup,
      permissionDenied: false,
      forcedFailure: null,
      roundTrip: null,
    };
  }

  // 合成 keydown 不携带用户激活；权限被拒绝时 writeText 会真实 reject，
  // 而不是因为 Ctrl+C 的瞬时激活得到放行。
  const forced = await forceClipboardWriteFailure(send, {
    syntheticKeyboard: true,
  });
  const attempts =
    forced.asyncProbe.writeTextRejections +
    forced.asyncProbe.writeTextSyncErrors;
  if (forced.asyncProbe.writeTextCalls < 1 || attempts < 1) {
    throw new Error(
      `权限拒绝后没有观测到 writeText 失败：${JSON.stringify(forced.asyncProbe)}`
    );
  }
  if (forced.asyncProbe.unhandledRejections.length > 0) {
    throw new Error(
      `权限拒绝泄漏未处理拒绝：${JSON.stringify(
        forced.asyncProbe.unhandledRejections
      )}`
    );
  }
  const roundTrip = await runClipboardRoundTrip(send, 'DENIED');
  return {
    ...environment,
    permissionSetup,
    permissionDenied: true,
    forcedFailure: forced,
    roundTrip,
  };
}

async function focusNode(send, id) {
  const ready = await waitForTree(
    send,
    (tree) => {
      const input = findNode(tree, id);
      return input && input.rect && input.rect.w > 0 && input.rect.h > 0;
    },
    `等待 ${id} 完成布局`
  );
  const input = findNode(ready, id);
  const canvas = await evaluate(
    send,
    `(() => {
      const canvasId = window.__y901ProbeCanvasId || 'y901-canvas';
      const canvas = document.getElementById(canvasId) ||
        document.getElementById('y901-canvas');
      const r = canvas.getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  // UI 矩形是设备像素；CDP 鼠标坐标是 CSS 像素。
  const x = canvas.left + (input.rect.x + input.rect.w - 4) / canvas.dpr;
  const y = canvas.top + (input.rect.y + input.rect.h / 2) / canvas.dpr;

  await dispatchClick(send, x, y);
  const focusedTree = await waitForTree(
    send,
    (tree) => findNode(tree, id)?.focused === true,
    `点击后等待 ${id} 获得焦点`
  );
  return {
    input,
    focusedTree,
    click: { x, y },
  };
}

async function focusTextInput(send, id) {
  return focusNode(send, id);
}

async function runInteractionMode(send) {
  const { input, focusedTree, click } = await focusTextInput(send, 'user-in');
  const initialValue = String(input.value ?? '');

  await dispatchKey(send, {
    key: 'Z',
    code: 'KeyZ',
    virtualKeyCode: 90,
    text: 'Z',
  });
  const typedTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') !== initialValue,
    '等待键盘输入进入 TextInput'
  );
  const typedValue = String(findNode(typedTree, 'user-in').value ?? '');

  await dispatchKey(send, {
    key: 'Backspace',
    code: 'Backspace',
    virtualKeyCode: 8,
  });
  const restoredTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') === initialValue,
    '等待 Backspace 删除字符'
  );

  // ---- 默认隐藏代理：文本编辑键盘链路（原生 + 框架单一路由） ----
  // 这些键必须由浏览器原生编辑动作与框架缓冲区协同完成，不能出现双插入、
  // 双删除或撤销/重做丢失。
  const waitUserInput = (predicate, description) =>
    waitForTextInput(send, 'user-in', predicate, description, 2500);
  const expectUserInputText = async (expected, description) => {
    const state = await waitUserInput(
      (candidate) =>
        candidate.focused === true && candidate.text === expected,
      description
    );
    return String(state.text ?? '');
  };

  await dispatchKey(send, {
    key: 'Q',
    code: 'KeyQ',
    virtualKeyCode: 81,
    text: 'Q',
  });
  const qTypedValue = await expectUserInputText(
    'adminQ',
    '键入 Q 后 TextInput 应精确为 adminQ'
  );

  await dispatchCtrlKey(send, 'z', 'KeyZ', 90);
  const undoQValue = await expectUserInputText(
    'admin',
    'Ctrl+Z 后 TextInput 应精确回到 admin'
  );

  await dispatchCtrlKey(send, 'y', 'KeyY', 89);
  const redoQValue = await expectUserInputText(
    'adminQ',
    'Ctrl+Y 后 TextInput 应精确回到 adminQ'
  );

  await dispatchKey(send, {
    key: 'Backspace',
    code: 'Backspace',
    virtualKeyCode: 8,
  });
  const backspaceQValue = await expectUserInputText(
    'admin',
    '重做后 Backspace 应精确回到 admin'
  );

  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await waitUserInput(
    (state) =>
      state.focused === true &&
      state.text === 'admin' &&
      state.anchor === 0 &&
      state.cursor === state.len,
    'Ctrl+A 后应选中完整 admin'
  );
  await dispatchKey(send, {
    key: 'K',
    code: 'KeyK',
    virtualKeyCode: 75,
    text: 'K',
  });
  const selectAllReplaceValue = await expectUserInputText(
    'K',
    'Ctrl+A 后键入 K 应只替换为 K'
  );

  await dispatchCtrlKey(send, 'z', 'KeyZ', 90);
  const selectAllReplaceUndoValue = await expectUserInputText(
    'admin',
    '全选替换后 Ctrl+Z 应精确回到 admin'
  );

  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await send('Input.insertText', { text: 'alpha beta  gamma' });
  await expectUserInputText(
    'alpha beta  gamma',
    '按词删除测试前应写入 alpha beta  gamma'
  );
  await dispatchCtrlKey(send, 'Backspace', 'Backspace', 8);
  const wordDeleteLeftValue = await expectUserInputText(
    'alpha beta  ',
    'Ctrl+Backspace 应只删除 gamma 一次'
  );
  await dispatchKey(send, {
    key: 'Home',
    code: 'Home',
    virtualKeyCode: 36,
  });
  await waitUserInput(
    (state) =>
      state.focused === true &&
      state.text === 'alpha beta  ' &&
      state.anchor === 0 &&
      state.cursor === 0,
    'Home 后应把 caret 移到文首'
  );
  await dispatchCtrlKey(send, 'Delete', 'Delete', 46);
  const wordDeleteRightValue = await expectUserInputText(
    'beta  ',
    'Ctrl+Delete 应只删除 alpha 与词后分隔符一次'
  );
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await send('Input.insertText', { text: 'admin' });
  await expectUserInputText('admin', '按词删除测试后应恢复 admin');

  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await waitUserInput(
    (state) =>
      state.focused === true &&
      state.text === 'admin' &&
      state.anchor === 0 &&
      state.cursor === state.len,
    '剪切前 Ctrl+A 应选中完整 admin'
  );
  const clipboardBeforeCut = await readClipboardProbe(send);
  await dispatchCtrlKey(send, 'x', 'KeyX', 88);
  const cutValue = await expectUserInputText(
    '',
    'Ctrl+X 后 TextInput 应为空'
  );
  const cutClipboardValue = await readClipboardProbe(send);

  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const pasteAfterCutValue = await expectUserInputText(
    'admin',
    'Ctrl+X 后 Ctrl+V 应精确恢复一次 admin'
  );
  const textEditingDualPath = {
    initialValue,
    qTypedValue,
    undoQValue,
    redoQValue,
    backspaceQValue,
    selectAllReplaceValue,
    selectAllReplaceUndoValue,
    wordDeleteLeftValue,
    wordDeleteRightValue,
    clipboardBeforeCut,
    cutValue,
    cutClipboardValue,
    pasteAfterCutValue,
  };
  if (cutClipboardValue !== initialValue) {
    throw new Error(
      `Ctrl+X 未把原文写入 Y901 剪贴板缓存：${JSON.stringify(
        textEditingDualPath
      )}`
    );
  }

  // ---- 同帧批处理：DOM input 快照必须先于同批 keydown 生效 ----
  // dispatchKey / dispatchCtrlKey 之间不等待语义树；只在一整批结束后等稳定。
  const focusUserInputAtEnd = async (expectedText, description) => {
    await focusTextInput(send, 'user-in');
    await dispatchModifierKey(send, 'End', 'End', 35, 2);
    await waitUserInput(
      (state) =>
        state.focused === true &&
        state.text === expectedText &&
        state.anchor === state.len &&
        state.cursor === state.len,
      description
    );
  };

  await copyExternalTextToClipboard(send, 'RACED');
  await focusUserInputAtEnd('admin', 'RACED 批处理前应聚焦 admin 文末');
  await dispatchKey(send, {
    key: 'Q',
    code: 'KeyQ',
    virtualKeyCode: 81,
    text: 'Q',
  });
  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const batchPasteValue = await expectUserInputText(
    'adminQRACED',
    '同帧 Q+Ctrl+V 应得到 adminQRACED'
  );
  await dispatchCtrlKey(send, 'z', 'KeyZ', 90);
  const batchPasteUndoValue = await expectUserInputText(
    'adminQ',
    '同帧粘贴后 Ctrl+Z 应只撤销粘贴'
  );
  await dispatchCtrlKey(send, 'y', 'KeyY', 89);
  const batchPasteRedoValue = await expectUserInputText(
    'adminQRACED',
    '同帧粘贴后 Ctrl+Y 应重做粘贴'
  );

  await dispatchCtrlKey(send, 'z', 'KeyZ', 90);
  await expectUserInputText(
    'adminQ',
    'COPYRACE 前第一次撤销应回到 adminQ'
  );
  await dispatchCtrlKey(send, 'z', 'KeyZ', 90);
  await expectUserInputText('admin', 'COPYRACE 前第二次撤销应回到 admin');

  await copyExternalTextToClipboard(send, 'COPYRACE');
  await focusUserInputAtEnd('admin', 'COPYRACE 批处理前应聚焦 admin 文末');
  await dispatchKey(send, {
    key: 'Q',
    code: 'KeyQ',
    virtualKeyCode: 81,
    text: 'Q',
  });
  // 输入 Q 后 caret 折叠在文末；真实 copy 必须先把同批文本全选，否则浏览器
  // 标准 Ctrl+C 没有选区、不会写入任何内容。
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'c', 'KeyC', 67);
  await expectUserInputText(
    'adminQ',
    '同帧 Q+Ctrl+C 后 TextInput 应为 adminQ'
  );
  const batchCopyClipboard = await waitForClipboard(
    send,
    (value) => value === 'adminQ',
    '等待同帧 Q+Ctrl+A+Ctrl+C 把 adminQ 写入剪贴板缓存'
  );
  await dispatchCtrlKey(send, 'z', 'KeyZ', 90);
  const batchCopyUndoValue = await expectUserInputText(
    'admin',
    '同帧复制后 Ctrl+Z 应回到 admin'
  );

  // ---- 真实 Ctrl+C / Ctrl+V 回环 ----
  // 先让 Y901 自己复制全部文本；再用真实 Ctrl+V 粘到页面外部输入框，
  // 证明浏览器默认 copy/paste 确实接到了系统剪贴板（而不是只改 Rust 缓存）。
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'c', 'KeyC', 67);
  const copied = await waitForClipboard(
    send,
    (value) => value === initialValue,
    '等待 Ctrl+C 把 TextInput 选区写入剪贴板缓存'
  );

  const externalBefore = await readExternalInput(send);
  await dispatchClick(
    send,
    externalBefore.rect.left + externalBefore.rect.width / 2,
    externalBefore.rect.top + externalBefore.rect.height / 2
  );
  await waitForExternalInput(
    send,
    (state) => state.focused === true,
    '等待外部输入框获得焦点以验证 Ctrl+V'
  );
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const externalPasted = await waitForExternalInput(
    send,
    (state) => state.value === initialValue,
    '等待 Y901 复制的内容经真实 Ctrl+V 进入外部输入框'
  );

  // 反向：外部输入框复制一个唯一标记，再回到 Y901 粘贴。
  const marker = uniqueMarker('EXTERNAL');
  await evaluate(
    send,
    `(() => {
      const el = document.getElementById('external-in');
      el.value = ${JSON.stringify(marker)};
      el.focus();
      el.select();
      return { value: el.value, focused: document.activeElement === el };
    })()`
  );
  await dispatchCtrlKey(send, 'c', 'KeyC', 67);
  await sleep(80);

  await focusTextInput(send, 'user-in');
  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const pastedTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') === marker,
    '等待外部输入框复制的内容经真实 Ctrl+V 进入 Y901'
  );

  // ---- Meta/Cmd 快捷键：CDP modifiers=4 必须和 Ctrl 走同一条命令路径 ----
  const metaSentinel = 'META-SENTINEL-901';
  await focusTextInput(send, 'user-in');
  await evaluate(
    send,
    `(() => {
      const data = new DataTransfer();
      data.setData('text/plain', ${JSON.stringify(metaSentinel)});
      window.dispatchEvent(new ClipboardEvent('paste', {
        clipboardData: data,
        bubbles: true
      }));
      return true;
    })()`
  );
  await waitForClipboard(
    send,
    (value) => value === metaSentinel,
    '等待合成 paste 先把哨兵文本写入 Y901 剪贴板缓存'
  );
  await dispatchMetaKey(send, 'a', 'KeyA', 65);
  await dispatchMetaKey(send, 'c', 'KeyC', 67);
  const metaCopied = await waitForClipboard(
    send,
    (value) => value === marker,
    '等待 Cmd+A / Cmd+C 走 Y901 剪贴板路径'
  );

  // ---- Space 激活按钮：keydown 必须穿过框架，不能只由 input 插入空格 ----
  const saveFocus = await focusNode(send, 'save');
  const beforeSpace = await readEventProbe(send);
  await dispatchKey(send, {
    key: ' ',
    code: 'Space',
    virtualKeyCode: 32,
  });
  const afterSpace = await waitForEventProbe(
    send,
    (probe) =>
      probe.commandCount > (beforeSpace?.commandCount ?? 0) &&
      probe.lastCommand === 'save',
    '等待 Space 激活保存按钮'
  );

  return {
    id: 'user-in',
    rect: input.rect,
    focused: findNode(focusedTree, 'user-in').focused,
    initialValue,
    typedValue,
    restoredValue: String(findNode(restoredTree, 'user-in').value ?? ''),
    qTypedValue,
    undoQValue,
    redoQValue,
    backspaceQValue,
    selectAllReplaceValue,
    selectAllReplaceUndoValue,
    wordDeleteLeftValue,
    wordDeleteRightValue,
    clipboardBeforeCut,
    cutValue,
    cutClipboardValue,
    pasteAfterCutValue,
    batchPasteValue,
    batchPasteUndoValue,
    batchPasteRedoValue,
    batchCopyClipboard,
    batchCopyUndoValue,
    clipboardOut: copied,
    externalPasted: externalPasted.value,
    clipboardIn: String(findNode(pastedTree, 'user-in').value ?? ''),
    marker,
    metaClipboard: metaCopied,
    spaceCommandCount: afterSpace.commandCount,
    spaceLastCommand: afterSpace.lastCommand,
    spaceButton: saveFocus.focusedTree ? 'save' : '',
    click,
  };
}

async function runWebglMode(send) {
  // 1) 必须真正跑完实例化 GPU 场景首帧，而不是悄悄回退到 2D。
  const first = await waitForRendererProbe(
    send,
    (state) =>
      state.renderer === 'webgl2' &&
      state.webglSceneReady === true &&
      state.gpuFrames > 0 &&
      state.uploadedFrames > 0,
    '等待 WebGL2 实例化场景首帧'
  );
  // 页面在真字体换装完成后再改标题；等它稳定，避免把字体触发的那一帧
  // 误判成"无变化帧"。
  await waitForTitle(send, 'Y901 WEBGL READY', '等待字体换装完成');
  await sleep(250);
  const ready = await readRendererProbe(send);
  const gpu = await readWebglGpuInfo(send);
  const expectedMinBatches =
    Number(
      await evaluate(
        send,
        'Number(window.__y901ExpectedMinBatches || 1)'
      )
    ) || 1;
  if (
    ready.renderer !== 'webgl2' ||
    ready.webglSceneReady !== true ||
    ready.webglSceneError ||
    ready.webglSceneDisabled
  ) {
    throw new Error(
      `WebGL2 场景管线未就绪：renderer=${ready.renderer} ` +
        `ready=${ready.webglSceneReady} disabled=${ready.webglSceneDisabled} ` +
        `error=${ready.webglSceneError || ready.webglError || 'none'}`
    );
  }
  if (
    Number(ready.gpuInstances) <= 0 ||
    Number(ready.gpuDrawnInstances) <= 0 ||
    Number(ready.gpuBatches) <= 0
  ) {
    throw new Error(
      `GPU 场景没有实际提交实例：instances=${ready.gpuInstances} ` +
        `drawn=${ready.gpuDrawnInstances} batches=${ready.gpuBatches}`
    );
  }
  if (Number(ready.gpuBatches) < expectedMinBatches) {
    throw new Error(
      `GPU 场景批次数不足：${ready.gpuBatches} < ${expectedMinBatches}`
    );
  }

  // 2) 没有脏区的帧必须完全跳过 GPU 提交。
  //    rAF 会持续跑，但静态界面不应重复上传实例/图集或重绘 canvas。
  const beforeIdle = await readRendererProbe(send);
  const idle = await waitForRendererProbe(
    send,
    (state) =>
      state.renderCalls > beforeIdle.renderCalls &&
      state.skippedFrames > beforeIdle.skippedFrames,
    '等待一次无脏区的跳过帧'
  );
  if (
    idle.gpuFrames !== beforeIdle.gpuFrames ||
    idle.uploadedFrames !== beforeIdle.uploadedFrames
  ) {
    throw new Error(
      `无脏区帧不应提交 GPU：gpuFrames=${idle.gpuFrames}` +
        `（此前 ${beforeIdle.gpuFrames}）uploadedFrames=${idle.uploadedFrames}` +
        `（此前 ${beforeIdle.uploadedFrames}）`
    );
  }

  // 3) 运行期上下文丢失/恢复：用 WEBGL_lose_context 扩展真实丢上下文。
  //    恢复后必须重建 shader/program/VAO/texture，并强制整帧重传；
  //    截图比较允许 GPU/CPU 字形抗锯齿差异，但界面结构必须仍可见。
  const beforeLossShot = await capturePng(send, 'webgl-before-loss.png');
  const beforeLoss = await readRendererProbe(send);
  const lostRequest = await evaluate(
    send,
    `(window.y901WebglTest && window.y901WebglTest.lose()) || ` +
      `{ ok: false, error: 'y901WebglTest 未安装' }`
  );
  if (!lostRequest?.ok) {
    throw new Error(`无法触发 WebGL 上下文丢失：${lostRequest?.error ?? 'unknown'}`);
  }
  const lost = await waitForRendererProbe(
    send,
    (state) =>
      state.webglContextLost === true &&
      state.webglLostEvents > (beforeLoss.webglLostEvents ?? 0),
    '等待 WebGL 上下文丢失事件'
  );
  await sleep(150);

  const restoreRequest = await evaluate(
    send,
    `(window.y901WebglTest && window.y901WebglTest.restore()) || ` +
      `{ ok: false, error: 'y901WebglTest 未安装' }`
  );
  if (!restoreRequest?.ok) {
    throw new Error(`无法恢复 WebGL 上下文：${restoreRequest?.error ?? 'unknown'}`);
  }
  const recovered = await waitForRendererProbe(
    send,
    (state) =>
      state.webglContextLost === false &&
      state.webglRestoredEvents > (lost.webglRestoredEvents ?? 0) &&
      state.webglRebuilds > (beforeLoss.webglRebuilds ?? 0) &&
      state.uploadedFrames > lost.uploadedFrames &&
      state.webglSceneReady === true &&
      state.lastUpload === 'full' &&
      !state.webglError,
    '等待 WebGL 资源重建并整帧恢复'
  );
  await sleep(200);
  const afterRestoreShot = await capturePng(send, 'webgl-after-restore.png');

  // 4) 真实输入必须重新进入实例化 GPU 场景；图集重传已由恢复阶段的
  //    累计 `gpuAtlasUploads` 增量证明，不能要求输入帧再次上传图集：
  //    输入字形可能已在恢复时重建的图集中，单帧 `gpuAtlasBytes` 会是 0。
  const { input } = await focusTextInput(send, 'user-in');
  const initialValue = String(input.value ?? '');
  const beforeInput = await readRendererProbe(send);

  await dispatchKey(send, {
    key: 'Z',
    code: 'KeyZ',
    virtualKeyCode: 90,
    text: 'Z',
  });
  const typedTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') !== initialValue,
    '等待 WebGL 页面键盘输入进入 TextInput'
  );
  const typedValue = String(findNode(typedTree, 'user-in').value ?? '');
  const changed = await waitForRendererProbe(
    send,
    (state) =>
      state.gpuFrames > beforeInput.gpuFrames &&
      state.uploadedFrames > beforeInput.uploadedFrames &&
      state.gpuAtlasUploads > (beforeLoss.gpuAtlasUploads ?? 0) &&
      state.webglSceneReady === true,
    '等待输入后重新进入 GPU 场景并重传图集'
  );
  if (
    changed.webglSceneDisabled ||
    Number(changed.gpuAtlasUploads) <= Number(beforeLoss.gpuAtlasUploads ?? 0) ||
    Number(changed.gpuDrawnInstances) <= 0 ||
    Number(changed.gpuBatches) < expectedMinBatches
  ) {
    throw new Error(
      `输入后的 GPU 场景统计不完整：disabled=${changed.webglSceneDisabled} ` +
        `atlasUploads=${changed.gpuAtlasUploads}/` +
        `${beforeLoss.gpuAtlasUploads ?? 0} ` +
        `drawn=${changed.gpuDrawnInstances} ` +
        `batches=${changed.gpuBatches} < ${expectedMinBatches}`
    );
  }

  return {
    renderer: changed.renderer,
    webglFeature: changed.webglFeature,
    webglError: changed.webglError ?? '',
    webglSceneReady: changed.webglSceneReady,
    webglSceneDisabled: changed.webglSceneDisabled,
    webglSceneError: changed.webglSceneError ?? '',
    canvasWidth: changed.canvasWidth,
    canvasHeight: changed.canvasHeight,
    dpr: changed.dpr,
    firstPlan: first.lastPlan,
    firstUpload: first.lastUpload,
    idleSkippedDelta: idle.skippedFrames - beforeIdle.skippedFrames,
    idleGpuDelta: idle.gpuFrames - beforeIdle.gpuFrames,
    idleUploadDelta: idle.uploadedFrames - beforeIdle.uploadedFrames,
    beforeLossShot,
    afterRestoreShot,
    lostEvents: recovered.webglLostEvents,
    restoredEvents: recovered.webglRestoredEvents,
    webglRebuilds: recovered.webglRebuilds,
    recoveredPlan: recovered.lastUpload,
    recoveredUploadedFrames: recovered.uploadedFrames,
    recoveredGpuFrames: recovered.gpuFrames,
    initialValue,
    typedValue,
    lastUpload: changed.lastUpload,
    uploadedFrames: changed.uploadedFrames,
    gpuFrames: changed.gpuFrames,
    gpuInstances: changed.gpuInstances,
    gpuDrawnInstances: changed.gpuDrawnInstances,
    gpuBatches: changed.gpuBatches,
    gpuAtlasBytes: changed.gpuAtlasBytes,
    gpuAtlasUploads: changed.gpuAtlasUploads,
    gpuAtlasUploadsAfterLoss:
      Number(changed.gpuAtlasUploads) - Number(beforeLoss.gpuAtlasUploads ?? 0),
    gpuAtlasBytesTotal: changed.gpuAtlasBytesTotal,
    expectedMinBatches,
    gpuDebugRendererInfo: gpu?.debugRendererInfo === true,
    gpuVendor: String(gpu?.vendor ?? ''),
    gpuRenderer: String(gpu?.renderer ?? ''),
    gpuUnmaskedVendor: String(gpu?.unmaskedVendor ?? ''),
    gpuUnmaskedRenderer: String(gpu?.unmaskedRenderer ?? ''),
  };
}

async function runAltGrMode(send) {
  const { input } = await focusTextInput(send, 'user-in');
  const initial = await waitForTextInput(
    send,
    'user-in',
    (state) => state.focused === true && state.text === String(input.value ?? ''),
    '等待 AltGr 测试前 TextInput 探针就绪'
  );
  const initialProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, initial),
    '等待 AltGr 测试前隐藏 IME 代理同步'
  );
  const before = await readEventProbe(send);
  const mutation = await evaluate(
    send,
    `(() => {
      const event = new KeyboardEvent('keydown', {
        key: '@',
        code: 'KeyQ',
        ctrlKey: true,
        altKey: true,
        modifierAltGraph: true,
        bubbles: true,
        cancelable: true
      });
      const reported = event.getModifierState('AltGraph');
      window.dispatchEvent(event);
      const el = document.getElementById('y901-ime');
      if (!el) throw new Error('找不到隐藏 IME 代理');
      const value = String(el.value ?? '');
      const start = Number.isInteger(el.selectionStart)
        ? el.selectionStart
        : value.length;
      const end = Number.isInteger(el.selectionEnd) ? el.selectionEnd : start;
      const insertedValue = value.slice(0, start) + '@' + value.slice(end);
      const caret = start + 1;
      el.value = insertedValue;
      el.setSelectionRange(caret, caret, 'none');
      el.dispatchEvent(
        new Event('input', { bubbles: true, cancelable: true, composed: true })
      );
      return { reported, insertedValue, caret };
    })()`
  );
  const expectedCursor = utf8OffsetFromUtf16(
    mutation.insertedValue,
    mutation.caret
  );
  const typed = await waitForTextInput(
    send,
    'user-in',
    (state) =>
      state.focused === true &&
      state.text === mutation.insertedValue &&
      state.preedit === '' &&
      state.cursor === expectedCursor &&
      state.anchor === expectedCursor,
    '等待 AltGr 字符经隐藏代理进入 TextInput'
  );
  const proxy = await waitForImeProxy(
    send,
    (state) => imeProxyMatches(state, typed),
    '等待 AltGr 编辑后的隐藏 IME 代理与 TextInput 重新同步'
  );
  // 给下一帧留时间：旧实现会在这里再补一个 KeyDown 字符。
  await sleep(150);
  const tree = await readTree(send);
  const after = await readEventProbe(send);
  return {
    initial: initial.text,
    value: String(findNode(tree, 'user-in')?.value ?? ''),
    insertedValue: mutation.insertedValue,
    cursor: typed.cursor,
    anchor: typed.anchor,
    len: typed.len,
    initialCursor: initial.cursor,
    initialAnchor: initial.anchor,
    initialCursorUtf16: utf16OffsetFromUtf8Byte(initial.text, initial.cursor),
    initialAnchorUtf16: utf16OffsetFromUtf8Byte(initial.text, initial.anchor),
    initialProxy,
    proxy,
    altGraphReported: Boolean(mutation.reported),
    keyDownDelta: after.keyDown - (before?.keyDown ?? 0),
  };
}

async function runImeMode(send) {
  const { input, focusedTree, click } = await focusTextInput(send, 'user-in');
  const initial = await waitForTextInput(
    send,
    'user-in',
    (state) => state.focused === true && state.text === String(input.value ?? ''),
    '等待 TextInput 探针就绪'
  );
  const initialProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, initial),
    '等待 IME 测试前隐藏代理与 TextInput 同步'
  );
  const preCompositionProxy = await readImeProxy(send);
  const compositionStart = utf16OffsetFromUtf8Byte(
    initial.text,
    initial.cursor
  );

  await send('Input.imeSetComposition', {
    text: 'ni',
    selectionStart: 2,
    selectionEnd: 2,
    replacementStart: compositionStart,
    replacementEnd: compositionStart,
  });
  const composing = await waitForTextInput(
    send,
    'user-in',
    (state) => state.text === initial.text && state.preedit === 'ni',
    '等待 IME 预编辑串进入 TextInput'
  );
  // 组字阶段浏览器拥有隐藏 input 的 value/selection；这里只记录现场作为诊断，
  // 不能要求它与控件正文相同，因为 DOM 里此时包含候选串。
  const composingProxy = await readImeProxy(send);

  await send('Input.insertText', { text: '你' });
  const committed = await waitForTextInput(
    send,
    'user-in',
    (state) => state.text === `${initial.text}你` && state.preedit === '',
    '等待 IME 提交文本并清空预编辑串'
  ).catch((error) => {
    throw new Error(
      `${error.message}; initial=${JSON.stringify(initial)}; ` +
        `initialProxy=${JSON.stringify(initialProxy)}; ` +
        `preCompositionProxy=${JSON.stringify(preCompositionProxy)}; ` +
        `composingProxy=${JSON.stringify(composingProxy)}`
    );
  });
  const committedProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, committed),
    '等待 IME 提交后的隐藏代理与全文/选区同步'
  ).catch((error) => {
    throw new Error(
      `${error.message}; initial=${JSON.stringify(initial)}; ` +
        `composingProxy=${JSON.stringify(composingProxy)}`
    );
  });

  // compositionend 后浏览器可能补发同值 input；下一次真实按键必须清掉去重标记，
  // 否则用户第二次输入同一个字会被永久吞掉。
  await dispatchKey(send, {
    key: 'n',
    code: 'KeyN',
    virtualKeyCode: 78,
  });
  await send('Input.insertText', { text: '你' });
  const repeated = await waitForTextInput(
    send,
    'user-in',
    (state) => state.text === `${initial.text}你你`,
    '等待提交后的下一次相同输入正常进入控件'
  );
  const repeatedProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, repeated),
    '等待第二次提交后的隐藏代理与全文/选区同步'
  );

  return {
    id: 'user-in',
    rect: input.rect,
    focused: findNode(focusedTree, 'user-in').focused,
    initialText: initial.text,
    composingText: composing.text,
    preedit: composing.preedit,
    committedText: committed.text,
    clearedPreedit: committed.preedit,
    repeatedCommittedText: repeated.text,
    initialCursor: initial.cursor,
    initialAnchor: initial.anchor,
    initialCursorUtf16: utf16OffsetFromUtf8Byte(initial.text, initial.cursor),
    initialAnchorUtf16: utf16OffsetFromUtf8Byte(initial.text, initial.anchor),
    committedCursor: committed.cursor,
    committedAnchor: committed.anchor,
    committedCursorUtf16: utf16OffsetFromUtf8Byte(
      committed.text,
      committed.cursor
    ),
    committedAnchorUtf16: utf16OffsetFromUtf8Byte(
      committed.text,
      committed.anchor
    ),
    repeatedCursor: repeated.cursor,
    repeatedAnchor: repeated.anchor,
    repeatedCursorUtf16: utf16OffsetFromUtf8Byte(repeated.text, repeated.cursor),
    repeatedAnchorUtf16: utf16OffsetFromUtf8Byte(repeated.text, repeated.anchor),
    initialProxy,
    composingProxy,
    committedProxy,
    repeatedProxy,
    click,
  };
}

async function probeCdpTextareaInsert(send, text) {
  const controlId = 'y901-cdp-insert-control';
  const before = await evaluate(
    send,
    `(() => {
      const el = document.createElement('textarea');
      el.id = ${JSON.stringify(controlId)};
      el.style.cssText =
        'position:fixed;opacity:0;left:0;top:0;width:1px;height:1px;border:0;padding:0;';
      el.value = 'control';
      document.body.appendChild(el);
      el.focus();
      el.select();
      return {
        active: document.activeElement === el,
        value: el.value,
        selectionStart: el.selectionStart,
        selectionEnd: el.selectionEnd
      };
    })()`
  );
  if (
    before?.active !== true ||
    before.selectionStart !== 0 ||
    before.selectionEnd !== before.value.length
  ) {
    throw new Error(
      `CDP textarea 对照未建立全选：${JSON.stringify(before)}`
    );
  }

  await send('Input.insertText', { text });
  const after = await evaluate(
    send,
    `(() => {
      const el = document.getElementById(${JSON.stringify(controlId)});
      if (!el) return null;
      const state = {
        value: el.value,
        selectionStart: el.selectionStart,
        selectionEnd: el.selectionEnd,
        selectionDirection: String(el.selectionDirection || '')
      };
      el.remove();
      return state;
    })()`
  );
  if (!after) throw new Error('CDP textarea 对照节点丢失');
  const retainedSelection =
    after.selectionStart === 0 && after.selectionEnd === after.value.length;
  const collapsedAtEnd =
    after.selectionStart === after.value.length &&
    after.selectionEnd === after.value.length;
  if (!retainedSelection && !collapsedAtEnd) {
    throw new Error(
      `CDP textarea 对照出现未知选区：${JSON.stringify(after)}`
    );
  }
  return { before, after, retainedSelection, collapsedAtEnd };
}

async function runTextAreaMode(send) {
  const id = 'note-in';
  const multilineId = 'y901-ime-multiline';
  const replacement = '替换\n完成';
  // Chrome 的调试目标在导航开始时就已存在，此时 document.body 可能尚未解析。
  // 页面在 wasm 初始化完成后才改标题，先等这个信号再插入 CDP 对照节点。
  await waitForTitle(
    send,
    'Y901 textarea ready',
    '等待 TextArea 页面初始化'
  );
  const cdpInsertControl = await probeCdpTextareaInsert(send, replacement);
  const { input, focusedTree, click } = await focusNode(send, id);
  const initial = await waitForTextArea(
    send,
    id,
    (state) =>
      state.focused === true &&
      state.text === '第一行\n第二行' &&
      state.preedit === '',
    '等待 TextArea 初始状态'
  );
  const initialProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, initial),
    '等待多行隐藏代理与 TextArea 同步',
    multilineId
  );
  const initialDom = await evaluate(
    send,
    `(() => {
      const input = document.getElementById('y901-ime');
      const textarea = document.getElementById('${multilineId}');
      return {
        activeId: String(document.activeElement?.id || ''),
        inputHidden: input?.getAttribute('aria-hidden') || '',
        textareaHidden: textarea?.getAttribute('aria-hidden') || '',
        ariaLabel: textarea?.getAttribute('aria-label') || ''
      };
    })()`
  );
  const initialAx = await waitForImeProxyAx(
    send,
    multilineId,
    (ax) =>
      ax.found === true &&
      ax.ignored === false &&
      ax.role === 'textbox' &&
      ax.name === '备注' &&
      normalizeAxText(ax.value) === normalizeAxText(initial.text) &&
      ax.multiline === true &&
      ax.focused === true,
    '等待多行隐藏 textarea 暴露完整 AXTree 值'
  );
  const initialMirrorAx = await waitForImeProxyAx(
    send,
    'y901-a11y-note-in',
    (ax) =>
      ax.found === true &&
      ax.ignored === false &&
      ax.role === 'textbox' &&
      ax.name === '备注' &&
      normalizeAxText(ax.value) === normalizeAxText(initial.text) &&
      ax.multiline === true &&
      ax.focused === false &&
      (ax.properties.readonly === false ||
        ax.properties.readonly === 'false'),
    '等待 ARIA 多行镜像声明可编辑语义'
  );

  const insertAtSelection = (proxy, text) => {
    const start = Math.min(
      Number(proxy.selectionStart),
      Number(proxy.selectionEnd)
    );
    const end = Math.max(
      Number(proxy.selectionStart),
      Number(proxy.selectionEnd)
    );
    const value = String(proxy.value ?? '');
    const expected = value.slice(0, start) + text + value.slice(end);
    const caret = start + text.length;
    return { expected, caret };
  };

  const compositionStart = Math.min(
    Number(initialProxy.selectionStart),
    Number(initialProxy.selectionEnd)
  );
  const compositionEnd = Math.max(
    Number(initialProxy.selectionStart),
    Number(initialProxy.selectionEnd)
  );
  await send('Input.imeSetComposition', {
    text: 'ni',
    selectionStart: 2,
    selectionEnd: 2,
    replacementStart: compositionStart,
    replacementEnd: compositionEnd,
  });
  const composing = await waitForTextArea(
    send,
    id,
    (state) =>
      state.text === initial.text &&
      state.preedit === 'ni' &&
      state.cursor === initial.cursor &&
      state.anchor === initial.anchor,
    '等待多行 IME 预编辑串进入 TextArea'
  );
  // 组字阶段浏览器拥有隐藏 textarea 的 value/selection，这里只留诊断现场。
  const composingProxy = await readImeProxy(send, multilineId);

  const firstEdit = insertAtSelection(initialProxy, '你');
  const firstCursor = utf8OffsetFromUtf16(firstEdit.expected, firstEdit.caret);
  await send('Input.insertText', { text: '你' });
  const inserted = await waitForTextArea(
    send,
    id,
    (state) =>
      state.text === firstEdit.expected &&
      state.preedit === '' &&
      state.cursor === firstCursor &&
      state.anchor === firstCursor,
    '等待多行 IME 插入写回 TextArea'
  ).catch((error) => {
    throw new Error(
      `${error.message}; initial=${JSON.stringify(initial)}; ` +
        `initialProxy=${JSON.stringify(initialProxy)}; ` +
        `composing=${JSON.stringify(composing)}; ` +
        `composingProxy=${JSON.stringify(composingProxy)}`
    );
  });
  const insertedProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, inserted),
    '等待多行 IME 插入后的代理同步',
    multilineId
  );

  const newlineEdit = insertAtSelection(insertedProxy, '\n');
  const newlineCursor = utf8OffsetFromUtf16(
    newlineEdit.expected,
    newlineEdit.caret
  );
  await send('Input.insertText', { text: '\n' });
  const newline = await waitForTextArea(
    send,
    id,
    (state) =>
      state.text === newlineEdit.expected &&
      state.preedit === '' &&
      state.cursor === newlineCursor &&
      state.anchor === newlineCursor,
    '等待多行换行写回 TextArea'
  );
  const newlineProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, newline),
    '等待多行换行后的代理同步',
    multilineId
  );

  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  const selected = await waitForImeProxy(
    send,
    (proxy) =>
      Number(proxy.selectionStart) === 0 &&
      Number(proxy.selectionEnd) === String(proxy.value ?? '').length,
    '等待 Ctrl+A 选中 TextArea 全文',
    multilineId
  );
  const replacementCursor = utf8OffsetFromUtf16(
    replacement,
    replacement.length
  );
  await send('Input.insertText', { text: replacement });
  const rawReplacementProxy = await readImeProxy(send, multilineId);
  const rawSelectionRetained =
    Number(rawReplacementProxy.selectionStart) === 0 &&
    Number(rawReplacementProxy.selectionEnd) ===
      String(rawReplacementProxy.value ?? '').length;
  if (rawSelectionRetained !== cdpInsertControl.retainedSelection) {
    throw new Error(
      'TextArea 全选替换的 CDP 选区行为与普通 textarea 对照不一致：' +
        JSON.stringify({ cdpInsertControl, rawReplacementProxy })
    );
  }
  // 不再用 ArrowRight“规范”CDP 合成选区：同页普通 textarea 对照证明当前
  // Chrome 的 Input.insertText 会在替换全选后折叠到文末；若框架代理与对照
  // 不一致就直接失败，避免方向键掩盖真实的选区回归。
  const replaced = await waitForTextArea(
    send,
    id,
    (state) =>
      state.text === replacement &&
      state.preedit === '' &&
      state.cursor === replacementCursor &&
      state.anchor === replacementCursor,
    '等待多行全选替换写回 TextArea'
  );
  const replacedProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, replaced),
    '等待多行全选替换后的代理同步',
    multilineId
  );
  const replacedAx = await waitForImeProxyAx(
    send,
    multilineId,
    (ax) =>
      ax.found === true &&
      ax.ignored === false &&
      ax.role === 'textbox' &&
      ax.name === '备注' &&
      normalizeAxText(ax.value) === normalizeAxText(replaced.text) &&
      ax.multiline === true &&
      ax.focused === true,
    '等待多行全选替换同步到 AXTree'
  );
  const replacedMirrorAx = await waitForImeProxyAx(
    send,
    'y901-a11y-note-in',
    (ax) =>
      ax.found === true &&
      ax.ignored === false &&
      ax.role === 'textbox' &&
      ax.name === '备注' &&
      normalizeAxText(ax.value) === normalizeAxText(replaced.text) &&
      ax.multiline === true &&
      ax.focused === false &&
      (ax.properties.readonly === false ||
        ax.properties.readonly === 'false'),
    '等待 ARIA 镜像多行正文与可编辑语义'
  );

  await focusNode(send, 'after-in');
  const after = await waitForTextInput(
    send,
    'after-in',
    (state) => state.focused === true && state.text === 'tail',
    '等待单行切换目标获得焦点'
  );
  const inputProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, after),
    '等待切回单行隐藏 input 代理'
  );
  const afterDom = await evaluate(
    send,
    `(() => {
      const input = document.getElementById('y901-ime');
      const textarea = document.getElementById('${multilineId}');
      return {
        activeId: String(document.activeElement?.id || ''),
        textareaHidden: textarea?.getAttribute('aria-hidden') || ''
      };
    })()`
  );

  await focusNode(send, id);
  const back = await waitForTextArea(
    send,
    id,
    (state) => state.focused === true && state.text === replacement,
    '等待切回 TextArea 并保留正文'
  );
  const backProxy = await waitForImeProxy(
    send,
    (proxy) => imeProxyMatches(proxy, back),
    '等待切回多行隐藏 textarea 代理',
    multilineId
  );
  const backDom = await evaluate(
    send,
    `(() => {
      const input = document.getElementById('y901-ime');
      return {
        activeId: String(document.activeElement?.id || ''),
        inputHidden: input?.getAttribute('aria-hidden') || ''
      };
    })()`
  );

  return {
    id,
    rect: input.rect,
    click,
    focused: findNode(focusedTree, id).focused,
    initialText: initial.text,
    initialCursor: initial.cursor,
    initialAnchor: initial.anchor,
    initialProxy,
    initialDom,
    initialAx,
    initialMirrorAx,
    composingText: composing.text,
    composingPreedit: composing.preedit,
    composingCursor: composing.cursor,
    composingAnchor: composing.anchor,
    composingProxy,
    insertedText: inserted.text,
    insertedExpectedText: firstEdit.expected,
    insertedCursor: inserted.cursor,
    insertedExpectedCursor: firstCursor,
    insertedProxy,
    newlineText: newline.text,
    newlineExpectedText: newlineEdit.expected,
    newlineCursor: newline.cursor,
    newlineExpectedCursor: newlineCursor,
    newlineProxy,
    selectedProxy: selected,
    replacedText: replaced.text,
    replacedCursor: replaced.cursor,
    replacedExpectedCursor: replacementCursor,
    cdpInsertControl,
    rawReplacementProxy,
    replacedProxy,
    replacedAx,
    replacedMirrorAx,
    afterText: after.text,
    afterCursorUtf16: utf16OffsetFromUtf8Byte(after.text, after.cursor),
    afterAnchorUtf16: utf16OffsetFromUtf8Byte(after.text, after.anchor),
    inputProxy,
    afterDom,
    backText: back.text,
    backCursorUtf16: utf16OffsetFromUtf8Byte(back.text, back.cursor),
    backAnchorUtf16: utf16OffsetFromUtf8Byte(back.text, back.anchor),
    backProxy,
    backDom,
  };
}

async function runFocusMode(send) {
  const ready = await waitForTree(
    send,
    (tree) => {
      const input = findNode(tree, 'user-in');
      return input && input.rect && input.rect.w > 0 && input.rect.h > 0;
    },
    '等待 user-in 完成布局'
  );
  const y901Initial = String(findNode(ready, 'user-in').value ?? '');
  const externalInitial = await waitForExternalInput(
    send,
    () => true,
    '读取外部输入框'
  );
  await dispatchClick(
    send,
    externalInitial.rect.left + externalInitial.rect.width / 2,
    externalInitial.rect.top + externalInitial.rect.height / 2
  );
  await waitForExternalInput(
    send,
    (state) => state.focused === true,
    '点击后等待外部输入框获得焦点'
  );

  await dispatchKey(send, {
    key: 'X',
    code: 'KeyX',
    virtualKeyCode: 88,
    text: 'X',
  });
  const externalTyped = await waitForExternalInput(
    send,
    (state) => state.value === `${externalInitial.value}X`,
    '等待字符进入外部输入框'
  );

  // 给 Y901 的 rAF 至少一帧时间；若事件隔离失效，这里会看到值被改掉。
  await sleep(100);
  const duringTree = await readTree(send);
  const y901WhileExternal = String(findNode(duringTree, 'user-in')?.value ?? '');

  // 模拟切走标签页再回来：外部 input 仍有焦点时，window focus 处理器不能抢回去。
  const activeAfterBlurCycle = await evaluate(
    send,
    `(() => {
      window.dispatchEvent(new Event('blur'));
      window.dispatchEvent(new Event('focus'));
      return document.activeElement?.id || '';
    })()`
  );
  await sleep(100);
  const externalAfterBlurCycle = await readExternalInput(send);

  const { click } = await focusTextInput(send, 'user-in');
  await dispatchKey(send, {
    key: 'Y',
    code: 'KeyY',
    virtualKeyCode: 89,
    text: 'Y',
  });
  const resumedTree = await waitForTree(
    send,
    (tree) => String(findNode(tree, 'user-in')?.value ?? '') === `${y901Initial}Y`,
    '等待重新点击后字符进入 Y901 TextInput'
  );

  return {
    id: 'user-in',
    externalInitial: externalInitial.value,
    externalTyped: externalTyped.value,
    y901Initial,
    y901WhileExternal,
    y901Resumed: String(findNode(resumedTree, 'user-in').value ?? ''),
    activeAfterBlurCycle,
    externalFocusedAfterBlurCycle: Boolean(externalAfterBlurCycle?.focused),
    y901Click: click,
  };
}

async function runTouchMode(send) {
  const ready = await waitForTree(
    send,
    (tree) => {
      const input = findNode(tree, 'user-in');
      return input && input.rect && input.rect.w > 0 && input.rect.h > 0;
    },
    '等待 user-in 完成布局'
  );
  const input = findNode(ready, 'user-in');
  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return {
        left: r.left,
        top: r.top,
        width: r.width,
        dpr: window.devicePixelRatio
      };
    })()`
  );
  const startX = canvas.left + (input.rect.x + input.rect.w / 2) / canvas.dpr;
  const startY = canvas.top + (input.rect.y + input.rect.h / 2) / canvas.dpr;
  const endX = Math.min(canvas.left + canvas.width - 4, startX + 24);
  const endY = startY + 4;

  await send('Emulation.setTouchEmulationEnabled', {
    enabled: true,
    maxTouchPoints: 2,
  });
  await send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [{ x: startX, y: startY, id: 1 }],
  });
  await sleep(50);
  await send('Input.dispatchTouchEvent', {
    type: 'touchMove',
    touchPoints: [{ x: endX, y: endY, id: 1 }],
  });
  await sleep(50);
  await send('Input.dispatchTouchEvent', {
    type: 'touchEnd',
    touchPoints: [],
  });

  const focusedTree = await waitForTree(
    send,
    (tree) => findNode(tree, 'user-in')?.focused === true,
    '触摸后等待 user-in 获得焦点'
  );
  const probe = await waitForEventProbe(
    send,
    (p) => p.mouseDown >= 1 && p.mouseMove >= 1 && p.mouseUp >= 1,
    '等待触摸转成 MouseDown / MouseMove / MouseUp'
  );

  // pointercancel：触摸被系统手势打断时，框架必须补发 MouseUp 收尾。
  const beforeCancel = await readEventProbe(send);
  await send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [{ x: startX, y: startY, id: 3 }],
  });
  await sleep(50);
  await send('Input.dispatchTouchEvent', {
    type: 'touchCancel',
    touchPoints: [],
  });
  await waitForEventProbe(
    send,
    (p) =>
      p.mouseDown >= beforeCancel.mouseDown + 1 &&
      p.mouseUp >= beforeCancel.mouseUp + 1,
    '等待 pointercancel 补发 MouseUp'
  );
  await sleep(100);
  const afterCancel = await readEventProbe(send);

  // 取消后再来一次正常触摸：不能残留 ignored pointer / 按下原点。
  const beforeResume = afterCancel;
  await send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [{ x: startX, y: startY, id: 4 }],
  });
  await sleep(30);
  await send('Input.dispatchTouchEvent', {
    type: 'touchMove',
    touchPoints: [{ x: endX, y: endY, id: 4 }],
  });
  await sleep(30);
  await send('Input.dispatchTouchEvent', {
    type: 'touchEnd',
    touchPoints: [],
  });
  await waitForEventProbe(
    send,
    (p) =>
      p.mouseDown >= beforeResume.mouseDown + 1 &&
      p.mouseUp >= beforeResume.mouseUp + 1,
    '等待取消后的下一次触摸完整产生按下与抬起'
  );
  await sleep(100);
  const afterResume = await readEventProbe(send);

  // 双指同时按下：框架只应接受第一根主指针。第二根手指不得再发一套
  // MouseDown/MouseUp，否则两指触摸会把单指拖拽状态冲掉。
  const beforeMulti = await readEventProbe(send);
  await send('Input.dispatchTouchEvent', {
    type: 'touchStart',
    touchPoints: [
      { x: startX, y: startY, id: 1 },
      { x: startX + 72, y: startY + 36, id: 2 },
    ],
  });
  await sleep(60);
  await send('Input.dispatchTouchEvent', {
    type: 'touchMove',
    touchPoints: [
      { x: endX, y: endY, id: 1 },
      { x: endX + 72, y: endY + 36, id: 2 },
    ],
  });
  await sleep(60);
  await send('Input.dispatchTouchEvent', {
    type: 'touchEnd',
    touchPoints: [],
  });
  // 先等主指针事件到齐，再留一个短静默窗口；随后按**精确增量**检查，
  // 不能只用 >=，否则“第二根手指多发一套事件”的回归会被漏掉。
  await waitForEventProbe(
    send,
    (p) =>
      p.mouseDown >= beforeMulti.mouseDown + 1 &&
      p.mouseUp >= beforeMulti.mouseUp + 1,
    '等待双指触摸产生主指针事件'
  );
  await sleep(100);
  const afterMulti = await readEventProbe(send);

  // DOM 层高频 pointermove 合并：同一个 JS task 内连续派发 48 个移动，
  // 队列里只应留下一个 MouseMove（最后位置）。旧实现会把 48 个事件
  // 全部排到下一帧，Host 计数会明显大于 1。
  await sleep(100);
  const beforeBurst = await readEventProbe(send);
  const burstCount = 48;
  await evaluate(
    send,
    `(() => {
      const canvas = document.getElementById('y901-canvas');
      const rect = canvas.getBoundingClientRect();
      for (let i = 0; i < ${burstCount}; i += 1) {
        canvas.dispatchEvent(new PointerEvent('pointermove', {
          clientX: rect.left + 20 + i,
          clientY: rect.top + 20 + (i % 7),
          pointerId: 7,
          pointerType: 'mouse',
          bubbles: true,
          cancelable: true
        }));
      }
      return ${burstCount};
    })()`
  );
  await waitForEventProbe(
    send,
    (p) => p.mouseMove >= beforeBurst.mouseMove + 1,
    '等待合并后的 pointermove 进入 Host'
  );
  await sleep(100);
  const afterBurst = await readEventProbe(send);
  const burstMove = afterBurst.mouseMove - beforeBurst.mouseMove;
  if (burstMove !== 1) {
    throw new Error(
      `pointermove 合并不正确：派发 ${burstCount} 个，Host 收到 ${burstMove} 个`
    );
  }

  const textRaw = await evaluate(
    send,
    `typeof window.y901TextInputProbe === 'function' ? window.y901TextInputProbe('user-in') : null`
  );
  const text = textRaw ? JSON.parse(textRaw) : null;
  return {
    focus: focusedTree ? 'user-in' : '',
    textFocused: Boolean(text?.focused),
    mouseDown: probe.mouseDown,
    mouseMove: probe.mouseMove,
    mouseUp: probe.mouseUp,
    cancelDown: afterCancel.mouseDown - beforeCancel.mouseDown,
    cancelMove: afterCancel.mouseMove - beforeCancel.mouseMove,
    cancelUp: afterCancel.mouseUp - beforeCancel.mouseUp,
    resumeDown: afterResume.mouseDown - beforeResume.mouseDown,
    resumeMove: afterResume.mouseMove - beforeResume.mouseMove,
    resumeUp: afterResume.mouseUp - beforeResume.mouseUp,
    multiDown: afterMulti.mouseDown - beforeMulti.mouseDown,
    multiMove: afterMulti.mouseMove - beforeMulti.mouseMove,
    multiUp: afterMulti.mouseUp - beforeMulti.mouseUp,
    burstCount,
    burstMove,
    start: { x: startX, y: startY },
    end: { x: endX, y: endY },
  };
}

async function runWheelMode(send) {
  const tree = await waitForTree(
    send,
    (value) => Boolean(findNode(value, 'user-in')),
    '等待演示页完成布局以验证滚轮'
  );
  if (!findNode(tree, 'user-in')) throw new Error('缺少 user-in');
  // 树已安装不等于 DPR 背存储已更新：ResizeObserver 是异步的，
  // 过早读 `canvas.height` 会拿到 CSS 尺寸（dpr=2 时正好差一倍）。
  // 这里等到 width/height == clientWidth/clientHeight × dpr 再发事件。
  const canvasDeadline = Date.now() + timeoutMs;
  let canvasSize = null;
  while (Date.now() < canvasDeadline) {
    canvasSize = await evaluate(
      send,
      `(() => {
        const canvas = document.getElementById('y901-canvas');
        return {
          width: canvas.width,
          height: canvas.height,
          cssWidth: canvas.clientWidth,
          cssHeight: canvas.clientHeight,
          dpr: window.devicePixelRatio
        };
      })()`
    );
    const dpr = Number(canvasSize?.dpr);
    const expectedW = Math.round(Number(canvasSize?.cssWidth) * dpr);
    const expectedH = Math.round(Number(canvasSize?.cssHeight) * dpr);
    if (
      expectedW > 0 &&
      expectedH > 0 &&
      canvasSize.width === expectedW &&
      canvasSize.height === expectedH
    ) {
      break;
    }
    await sleep(50);
  }
  if (
    !canvasSize ||
    canvasSize.width !==
      Math.round(Number(canvasSize.cssWidth) * Number(canvasSize.dpr)) ||
    canvasSize.height !==
      Math.round(Number(canvasSize.cssHeight) * Number(canvasSize.dpr))
  ) {
    throw new Error(
      `canvas 背存储没有跟上 DPR：${JSON.stringify(canvasSize ?? null)}`
    );
  }

  const dispatched = await evaluate(
    send,
    `(() => {
      const canvas = document.getElementById('y901-canvas');
      canvas.focus();
      const rect = canvas.getBoundingClientRect();
      const event = new WheelEvent('wheel', {
        deltaY: -1,
        deltaMode: 2,
        clientX: rect.left + 100,
        clientY: rect.top + 100,
        bubbles: true,
        cancelable: true
      });
      const accepted = canvas.dispatchEvent(event);
      return {
        defaultPrevented: event.defaultPrevented,
        dispatchAccepted: accepted,
        canvasWidth: canvas.width,
        canvasHeight: canvas.height,
        dpr: window.devicePixelRatio
      };
    })()`
  );
  const probe = await waitForEventProbe(
    send,
    (value) => value.wheel >= 1,
    '等待页模式滚轮进入 Host'
  );

  const beforeBurst = await readEventProbe(send);
  const burstCount = 32;
  await evaluate(
    send,
    `(() => {
      const canvas = document.getElementById('y901-canvas');
      const rect = canvas.getBoundingClientRect();
      for (let i = 0; i < ${burstCount}; i += 1) {
        canvas.dispatchEvent(new WheelEvent('wheel', {
          deltaY: -1,
          deltaMode: 0,
          clientX: rect.left + 100,
          clientY: rect.top + 100,
          bubbles: true,
          cancelable: true
        }));
      }
      return ${burstCount};
    })()`
  );
  await waitForEventProbe(
    send,
    (value) => value.wheel >= beforeBurst.wheel + 1,
    '等待合并后的滚轮进入 Host'
  );
  await sleep(100);
  const afterBurst = await readEventProbe(send);
  const burstWheel = afterBurst.wheel - beforeBurst.wheel;
  if (burstWheel !== 1) {
    throw new Error(
      `wheel 合并不正确：派发 ${burstCount} 个，Host 收到 ${burstWheel} 个`
    );
  }
  const expectedBurstDelta = 1.2 * burstCount * Number(dispatched.dpr);
  if (Math.abs(afterBurst.wheelDelta - expectedBurstDelta) > 0.5) {
    throw new Error(
      `wheel 合并 delta 不正确：期望≈${expectedBurstDelta}，实际=${afterBurst.wheelDelta}`
    );
  }
  return {
    wheel: probe.wheel,
    delta: probe.wheelDelta,
    burstCount,
    burstWheel,
    burstDelta: afterBurst.wheelDelta,
    focused: String(probe.focus ?? '') === 'user-in',
    ...dispatched,
  };
}

async function runKeysMode(send) {
  const { click } = await focusTextInput(send, 'user-in');
  const common = {
    key: 'ArrowDown',
    code: 'ArrowDown',
    windowsVirtualKeyCode: 40,
    nativeVirtualKeyCode: 40,
  };
  await send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    autoRepeat: false,
    ...common,
  });
  await send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    autoRepeat: true,
    ...common,
  });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common });

  const probe = await waitForEventProbe(
    send,
    (p) => p.keyDown >= 1 && p.keyRepeat >= 1 && p.keyUp >= 1,
    '等待 keydown / keyRepeat / keyUp 都进入 Host'
  );
  return {
    click,
    keyDown: probe.keyDown,
    keyRepeat: probe.keyRepeat,
    keyUp: probe.keyUp,
    lastKey: probe.lastKey,
  };
}

async function runDropMode(send) {
  const ready = await waitForTree(
    send,
    (tree) => {
      const status = findNode(tree, 'status');
      return status && status.rect && status.rect.w > 0 && status.rect.h > 0;
    },
    '等待演示页完成布局'
  );
  const initialStatus = String(findNode(ready, 'status').value ?? '');
  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return {
        left: r.left,
        top: r.top,
        width: r.width,
        height: r.height,
        dpr: window.devicePixelRatio
      };
    })()`
  );
  const x = canvas.left + canvas.width * 0.5;
  const y = canvas.top + canvas.height * 0.5;

  const dir = await mkdtemp(join(tmpdir(), 'y901-drop-'));
  const specs = [
    ['FILE_SECRET_901.txt', 'alpha\n'],
    ['beta.csv', 'a,b\n1,2\n'],
    ['gamma.bin', '0123456789abcdef'],
  ];
  const files = specs.map(([name]) => join(dir, name));
  try {
    await Promise.all(specs.map(([name, body]) => writeFile(join(dir, name), body)));
    const data = {
      items: [{ mimeType: 'text/plain', data: 'drop' }],
      files,
      dragOperationsMask: 1,
    };
    await send('Input.dispatchDragEvent', { type: 'dragEnter', x, y, data });
    await send('Input.dispatchDragEvent', { type: 'dragOver', x, y, data });
    await send('Input.dispatchDragEvent', { type: 'drop', x, y, data });

    const probe = await waitForEventProbe(
      send,
      (p) => p.dropCount >= 1 && p.fileCount === specs.length,
      '等待浏览器文件拖放进入 Host'
    );
    const tree = await waitForTree(
      send,
      (t) => String(findNode(t, 'status')?.value ?? '') !== initialStatus,
      '等待状态行显示拖入文件'
    );
    const privacy = await evaluate(
      send,
      `(() => {
        const rawProbe = window.y901EventProbe();
        const rawSnapshot = window.y901DebugSnapshot();
        const probe = JSON.parse(rawProbe);
        const snapshot = JSON.parse(rawSnapshot);
        const sentinel = 'FILE_SECRET_901';
        return {
          eventHasFilesField: Object.prototype.hasOwnProperty.call(probe, 'files'),
          snapshotFilesField:
            Object.prototype.hasOwnProperty.call(snapshot.hostEvents || {}, 'files'),
          eventSentinelLeaked: rawProbe.includes(sentinel),
          snapshotSentinelLeaked: rawSnapshot.includes(sentinel),
          bodySentinelLeaked: document.body.innerText.includes(sentinel),
          status: String(document.body.innerText || '')
        };
      })()`
    );
    if (
      privacy.eventHasFilesField ||
      privacy.snapshotFilesField ||
      privacy.eventSentinelLeaked ||
      privacy.snapshotSentinelLeaked ||
      privacy.bodySentinelLeaked
    ) {
      throw new Error(`文件拖放隐私泄漏：${JSON.stringify(privacy)}`);
    }
    return {
      initialStatus,
      status: String(findNode(tree, 'status').value ?? ''),
      dropCount: probe.dropCount,
      fileCount: probe.fileCount,
      privacy,
    };
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

async function readA11ySurface(
  send,
  containerId = 'y901-a11y',
  imeId = 'y901-ime',
  liveRegionBackendId = 0
) {
  const dom = await evaluate(
    send,
    `(() => {
      const container = document.getElementById(${JSON.stringify(containerId)});
      if (!container) return null;
      const nodes = Array.from(container.querySelectorAll('[data-y901-id]'));
      const contentWrappers = Array.from(container.children).filter(
        (node) => node.getAttribute('role') === 'none'
      );
      const contentWrapper =
        contentWrappers.length === 1 ? contentWrappers[0] : null;
      const wrappedNodes = contentWrapper
        ? Array.from(contentWrapper.querySelectorAll('[data-y901-id]'))
        : [];
      const liveRegions = Array.from(
        container.querySelectorAll('[data-y901-live-region="true"]')
      );
      const liveRegion = liveRegions.length === 1 ? liveRegions[0] : null;
      const htmlIds = nodes.map((node) => node.id).filter(Boolean);
      const activeDescendants = nodes
        .filter((node) => node.hasAttribute('aria-activedescendant'))
        .map((node) => {
          const target = node.getAttribute('aria-activedescendant') || '';
          const targetNode = target ? document.getElementById(target) : null;
          return {
            source: node.getAttribute('data-y901-id') || '',
            target,
            valid: Boolean(targetNode && container.contains(targetNode)),
          };
        });
      const byId = (id) => {
        const el = nodes.find((node) => node.getAttribute('data-y901-id') === id);
        if (!el) return null;
        const role = el.getAttribute('role') || '';
        const value =
          role === 'textbox'
            ? el.textContent || ''
            : el.getAttribute('aria-valuetext') ||
              el.getAttribute('data-y901-value') ||
              '';
        return {
          domId: el.id || '',
          role,
          label: el.getAttribute('aria-label') || '',
          value,
          orientation: el.getAttribute('aria-orientation') || '',
          valueNow: el.getAttribute('aria-valuenow') || '',
          valueText: el.getAttribute('aria-valuetext') || '',
          valueMin: el.getAttribute('aria-valuemin') || '',
          valueMax: el.getAttribute('aria-valuemax') || '',
          expanded: el.getAttribute('aria-expanded') || '',
          hasPopup: el.getAttribute('aria-haspopup') || '',
          controls: el.getAttribute('aria-controls') || '',
          actions: el.getAttribute('data-y901-actions') || '',
          focused: el.getAttribute('data-y901-focused') === 'true',
          sensitive: el.getAttribute('data-y901-sensitive') === 'true',
          required: el.getAttribute('aria-required') || '',
          invalid: el.getAttribute('aria-invalid') || '',
          checked: el.getAttribute('aria-checked') || '',
          disabled: el.getAttribute('aria-disabled') || '',
        };
      };
      const activeDescendantFor = (id) => {
        const el = nodes.find((node) => node.getAttribute('data-y901-id') === id);
        const targetId = el?.getAttribute('aria-activedescendant') || '';
        const target = targetId ? document.getElementById(targetId) : null;
        return {
          targetId,
          valid: Boolean(target && container.contains(target)),
          role: target?.getAttribute('role') || '',
          label: target?.getAttribute('aria-label') || target?.textContent || '',
          dataId: target?.getAttribute('data-y901-id') || '',
          expanded: target?.getAttribute('aria-expanded') || '',
          hasPopup: target?.getAttribute('aria-haspopup') || '',
          controls: target?.getAttribute('aria-controls') || '',
        };
      };
      const focusedIds = nodes
        .filter((node) => node.getAttribute('data-y901-focused') === 'true')
        .map((node) => node.getAttribute('data-y901-id') || '')
        .filter(Boolean);
      const details = nodes.map((node) => {
        const role = node.getAttribute('role') || '';
        return {
          id: node.getAttribute('data-y901-id') || '',
          domId: node.id || '',
          role,
          label: node.getAttribute('aria-label') || '',
          description: node.getAttribute('aria-description') || '',
          value:
            role === 'textbox'
              ? node.textContent || ''
              : node.getAttribute('aria-valuetext') ||
                node.getAttribute('data-y901-value') ||
                '',
          expanded: node.getAttribute('aria-expanded') || '',
          hasPopup: node.getAttribute('aria-haspopup') || '',
          controls: node.getAttribute('aria-controls') || '',
          actions: node.getAttribute('data-y901-actions') || '',
          selected: node.getAttribute('aria-selected') || '',
          sort: node.getAttribute('aria-sort') || '',
          modal: node.getAttribute('aria-modal') || '',
          activeDescendant: node.getAttribute('aria-activedescendant') || '',
          activeDescendantDataId: (() => {
            const targetId = node.getAttribute('aria-activedescendant') || '';
            const target = targetId ? document.getElementById(targetId) : null;
            return target?.getAttribute('data-y901-id') || '';
          })(),
          activeDescendantRole: (() => {
            const targetId = node.getAttribute('aria-activedescendant') || '';
            const target = targetId ? document.getElementById(targetId) : null;
            return target?.getAttribute('role') || '';
          })(),
          activeDescendantLabel: (() => {
            const targetId = node.getAttribute('aria-activedescendant') || '';
            const target = targetId ? document.getElementById(targetId) : null;
            return (
              target?.getAttribute('aria-label') || target?.textContent || ''
            );
          })(),
          focused: node.getAttribute('data-y901-focused') === 'true',
          sensitive: node.getAttribute('data-y901-sensitive') === 'true',
          required: node.getAttribute('aria-required') || '',
          invalid: node.getAttribute('aria-invalid') || '',
          checked: node.getAttribute('aria-checked') || '',
          disabled: node.getAttribute('aria-disabled') || '',
        };
      });
      const roleCount = (role) =>
        nodes.filter((node) => node.getAttribute('role') === role).length;
      const separators = nodes
        .filter((node) => node.getAttribute('role') === 'separator')
        .map((node) => ({
          id: node.getAttribute('data-y901-id') || '',
          domId: node.id || '',
          label: node.getAttribute('aria-label') || '',
          orientation: node.getAttribute('aria-orientation') || '',
          valueNow: node.getAttribute('aria-valuenow') || '',
          valueText: node.getAttribute('aria-valuetext') || '',
          valueMin: node.getAttribute('aria-valuemin') || '',
          valueMax: node.getAttribute('aria-valuemax') || '',
          actions: node.getAttribute('data-y901-actions') || '',
        }));
      const toggleEntries = (role) =>
        nodes
          .filter((node) => node.getAttribute('role') === role)
          .map((node) => ({
            id: node.getAttribute('data-y901-id') || '',
            role,
            label: node.getAttribute('aria-label') || '',
            checked: node.getAttribute('aria-checked') || '',
            actions: node.getAttribute('data-y901-actions') || '',
            focused: node.getAttribute('data-y901-focused') === 'true',
          }));
      const treeItems = nodes
        .filter((node) => node.getAttribute('role') === 'treeitem')
        .map((node) => ({
          id: node.getAttribute('data-y901-id') || '',
          label: node.getAttribute('aria-label') || '',
          expanded: node.getAttribute('aria-expanded') || '',
          actions: node.getAttribute('data-y901-actions') || '',
        }));
      const menuPopupElement = nodes.find(
        (node) => node.getAttribute('role') === 'menu'
      );
      const menuPopupId =
        menuPopupElement?.getAttribute('data-y901-id') || '';
      // 验收页同时放入单行 TextInput 与多行 TextArea 的已知明文。
      // 这里检查整个隐藏 DOM 的文本与常用可访问属性，确保映射层没有把任一处原文透传出去。
      const probeSecrets = ['hunter2', 'multiline-secret-42', 'second-line-9'];
      const pageSecret = window.y901A11yFormConfig?.sensitiveSecret;
      if (pageSecret && !probeSecrets.includes(pageSecret)) {
        probeSecrets.push(pageSecret);
      }
      const pageSensitiveError = window.y901A11yFormConfig?.sensitiveError;
      if (pageSensitiveError && !probeSecrets.includes(pageSensitiveError)) {
        probeSecrets.push(pageSensitiveError);
      }
      const leakedText = probeSecrets.some((secret) =>
        String(container.textContent || '').includes(secret)
      );
      const leakedAttributes = nodes.some((node) =>
        [
          'aria-label',
          'aria-description',
          'aria-roledescription',
          'aria-valuetext',
          'aria-valuenow',
          'data-y901-action-args',
          'data-y901-value'
        ].some(
          (name) =>
            probeSecrets.some((secret) =>
              String(node.getAttribute(name) || '').includes(secret)
            )
        )
      );
      const imeElement = document.getElementById(${JSON.stringify(imeId)});
      const imeLeakedText =
        Boolean(imeElement) &&
        probeSecrets.some((secret) =>
          [String(imeElement.textContent || ''), String(imeElement.value || '')].some(
            (value) => value.includes(secret)
          )
        );
      const imeLeakedAttributes =
        Boolean(imeElement) &&
        [
          'aria-label',
          'aria-description',
          'aria-roledescription',
          'data-y901-action-args',
          'data-y901-value',
          'value'
        ].some(
          (name) =>
            probeSecrets.some((secret) =>
              String(imeElement.getAttribute(name) || '').includes(secret)
            )
        );
      const hiddenByStyle = (style) =>
        style.includes('clip:rect') &&
        !style.includes('display:none') &&
        !style.includes('visibility:hidden');
      return {
        role: container.getAttribute('role') || '',
        style: container.getAttribute('style') || '',
        count: nodes.length,
        mirror: {
          contentWrapperCount: contentWrappers.length,
          wrappedNodeCount: wrappedNodes.length,
          nodesOutsideWrapper: nodes.filter(
            (node) => !contentWrapper || !contentWrapper.contains(node)
          ).length,
          allNodesWrapped:
            Boolean(contentWrapper) &&
            wrappedNodes.length === nodes.length &&
            nodes.every((node) => contentWrapper.contains(node)),
        },
        liveRegion: liveRegion
          ? {
              count: liveRegions.length,
              id: liveRegion.id || '',
              role: liveRegion.getAttribute('role') || '',
              live: liveRegion.getAttribute('aria-live') || '',
              atomic: liveRegion.getAttribute('aria-atomic') || '',
              text: liveRegion.textContent || '',
              style: liveRegion.getAttribute('style') || '',
              visuallyHidden: hiddenByStyle(liveRegion.getAttribute('style') || ''),
              directChild: liveRegion.parentElement === container,
              insideContentWrapper: Boolean(
                contentWrapper && contentWrapper.contains(liveRegion)
              ),
            }
          : {
              count: liveRegions.length,
              id: '',
              role: '',
              live: '',
              atomic: '',
              text: '',
              style: '',
              visuallyHidden: false,
              directChild: false,
              insideContentWrapper: false,
            },
        htmlIdCount: htmlIds.length,
        uniqueHtmlIdCount: new Set(htmlIds).size,
        activeDescendantCount: activeDescendants.length,
        activeDescendantValid: activeDescendants.every((entry) => entry.valid),
        activeDescendants: activeDescendants.slice(0, 5),
        focusedIds,
        focusedCount: focusedIds.length,
        details,
        roles: {
          dialog: roleCount('dialog'),
          button: roleCount('button'),
          menu: roleCount('menu'),
          menuitem: roleCount('menuitem'),
          textbox: roleCount('textbox'),
          group: roleCount('group'),
          table: roleCount('table'),
          cell: roleCount('cell'),
        },
        activeId: document.activeElement?.id || '',
        documentHasFocus: document.hasFocus(),
        visibilityState: document.visibilityState,
        ime: imeElement
          ? {
              type: imeElement.type || '',
              role: imeElement.getAttribute('role') || '',
              label: imeElement.getAttribute('aria-label') || '',
              description: imeElement.getAttribute('aria-description') || '',
              roleDescription: imeElement.getAttribute('aria-roledescription') || '',
              activeDescendant:
                imeElement.getAttribute('aria-activedescendant') || '',
              proxyId: imeElement.getAttribute('data-y901-focus-proxy') || '',
              required: imeElement.getAttribute('aria-required') || '',
              invalid: imeElement.getAttribute('aria-invalid') || '',
              value: imeElement.value || '',
            }
          : null,
        user: byId('user-in'),
        password: byId('pass-in'),
        secretNote: byId('secret-note'),
        save: byId('save'),
        history: byId('history'),
        historyActive: activeDescendantFor('history'),
        separators,
        separatorCount: separators.length,
        checkboxes: toggleEntries('checkbox'),
        switches: toggleEntries('switch'),
        radios: toggleEntries('radio'),
        radioGroup: byId('update-channel'),
        radioGroupActive: activeDescendantFor('update-channel'),
         dateDue: byId('due'),
         dateLocked: byId('locked-date'),
         dateCalendar: byId('due-calendar'),
         dateCalendarActive: activeDescendantFor('due-calendar'),
         datePrev: byId('due-calendar#nav-prev'),
         dateNext: byId('due-calendar#nav-next'),
        dock: byId('dock-demo'),
        dockActive: activeDescendantFor('dock-demo'),
        slider: byId('slider-demo'),
        files: byId('files'),
        filesActive: activeDescendantFor('files'),
        tasks: byId('tasks'),
        tasksActive: activeDescendantFor('tasks'),
        views: byId('views'),
        viewsActive: activeDescendantFor('views'),
        priority: byId('priority'),
        priorityList: byId('priority-list'),
        priorityListActive: activeDescendantFor('priority-list'),
        priorityStatus: byId('priority-status'),
        menuBar: byId('app-menu'),
        menuBarActive: activeDescendantFor('app-menu'),
        menuPopup: menuPopupId ? byId(menuPopupId) : null,
        menuPopupActive: menuPopupId
          ? activeDescendantFor(menuPopupId)
          : { targetId: '', valid: false, role: '', label: '' },
        menuStatus: byId('menu-status'),
        treeItemCount: roleCount('treeitem'),
        treeItems,
        listItemCount: roleCount('listitem'),
        tabCount: roleCount('tab'),
         gridCount: roleCount('grid'),
         columnHeaderCount: roleCount('columnheader'),
        listboxCount: roleCount('listbox'),
        optionCount: roleCount('option'),
        menuCount: roleCount('menu'),
        menubarCount: roleCount('menubar'),
        menuitemCount: roleCount('menuitem'),
        status: byId('status'),
        secretLeakCount: Number(leakedText) + Number(leakedAttributes),
        imeSecretLeakCount: Number(imeLeakedText) + Number(imeLeakedAttributes),
        probeSecrets,
      };
    })()`
  );
  if (!dom) return null;

  await send('Accessibility.enable');
  const ax = await send('Accessibility.getFullAXTree');
  const rawAxNodes = ax.nodes ?? [];
  const nodes = rawAxNodes.map((node) => {
    const props = new Map(
      (node.properties ?? []).map((entry) => [entry.name, entry.value?.value])
    );
    return {
      nodeId: node.nodeId ?? '',
      parentId: node.parentId ?? '',
      childIds: node.childIds ?? [],
      backendDOMNodeId: node.backendDOMNodeId ?? 0,
      role: node.role?.value ?? '',
      name: node.name?.value ?? '',
      value: node.value?.value ?? '',
      description: node.description?.value ?? '',
      focused: props.get('focused') === true,
      disabled: props.get('disabled') === true,
      properties: Object.fromEntries(
        (node.properties ?? []).map((entry) => [
          entry.name,
          entry.value?.value ?? null,
        ])
      ),
    };
  });
  const rawAxById = new Map(rawAxNodes.map((node) => [node.nodeId, node]));
  const collectAxText = (rawNode, depth = 0, seen = new Set()) => {
    if (!rawNode || depth > 8 || seen.has(rawNode.nodeId)) return '';
    seen.add(rawNode.nodeId);
    const parts = [
      rawNode.name?.value,
      rawNode.description?.value,
      rawNode.value?.value,
    ].filter((value) => typeof value === 'string' && value.length > 0);
    for (const childId of rawNode.childIds ?? []) {
      const child = rawAxById.get(childId);
      const text = collectAxText(child, depth + 1, seen);
      if (text) parts.push(text);
    }
    return [...new Set(parts)].join(' ').trim();
  };
  const liveRegionRaw =
    liveRegionBackendId > 0
      ? rawAxNodes.find(
          (node) => node.backendDOMNodeId === liveRegionBackendId
        ) ?? null
      : null;
  const liveRegionProperties = Object.fromEntries(
    (liveRegionRaw?.properties ?? []).map((entry) => [
      entry.name,
      entry.value?.value ?? null,
    ])
  );
  const axPropertyIsTrue = (value) => value === true || value === 'true';
  const axLiveRegion = {
    count: liveRegionRaw ? 1 : 0,
    matched: Boolean(liveRegionRaw),
    expectedBackendDOMNodeId: liveRegionBackendId || 0,
    backendDOMNodeId: liveRegionRaw?.backendDOMNodeId ?? 0,
    role: liveRegionRaw?.role?.value ?? '',
    name: liveRegionRaw?.name?.value ?? '',
    description: liveRegionRaw?.description?.value ?? '',
    value: liveRegionRaw?.value?.value ?? '',
    text: liveRegionRaw ? collectAxText(liveRegionRaw) : '',
    live: liveRegionProperties.live ?? '',
    atomic: axPropertyIsTrue(liveRegionProperties.atomic),
    properties: liveRegionProperties,
  };
  const axProbeSecrets = dom.probeSecrets ?? [];
  delete dom.probeSecrets;
  const axSecretLeakCount = axProbeSecrets.filter((secret) =>
    JSON.stringify(rawAxNodes).includes(secret)
  ).length;
  const activeDescendantOf = (rawNode) => {
    const activeDescRaw =
      (rawNode?.properties ?? []).find((entry) => entry.name === 'activedescendant') ??
      null;
    return activeDescRaw
      ? {
          property: activeDescRaw.name,
          type: activeDescRaw.value?.type ?? '',
          relatedNodes: (activeDescRaw.value?.relatedNodes ?? []).map((related) => {
            const target = rawAxNodes.find(
              (node) => node.backendDOMNodeId === related.backendDOMNodeId
            );
            return {
              backendDOMNodeId: related.backendDOMNodeId ?? 0,
              idref: related.idref ?? '',
              role: target?.role?.value ?? '',
              name: target?.name?.value ?? '',
            };
          }),
        }
      : null;
  };
  const axActiveDescendantEntries = rawAxNodes
    .map((node) => ({
      role: node.role?.value ?? '',
      name: node.name?.value ?? '',
      activeDescendant: activeDescendantOf(node),
    }))
    .filter((entry) => entry.activeDescendant);
  const tableRaw = rawAxNodes.find((node) => node.role?.value === 'table') ?? null;
  const filesRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'tree' && node.name?.value === '项目文件'
    ) ?? null;
  const tasksRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'list' && node.name?.value === '最近任务'
    ) ?? null;
  const viewsRaw =
    rawAxNodes.find(
      (node) =>
        node.name?.value === '工作区视图' &&
        (node.properties ?? []).some(
          (entry) => entry.name === 'activedescendant'
        )
    ) ?? null;
  const priorityRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'combobox' && node.name?.value === '优先级'
    ) ?? null;
  const priorityListRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'listbox' && node.name?.value === '优先级'
    ) ?? null;
  const menuBarRaw =
    rawAxNodes.find(
      (node) => node.role?.value === 'menubar' && node.name?.value === '应用菜单'
    ) ?? null;
  const menuPopupRaw =
    rawAxNodes.find(
      (node) =>
        node.role?.value === 'menu' &&
        ['文件', '编辑', '视图'].includes(node.name?.value)
    ) ?? null;
  const dockRaw =
    rawAxNodes.find(
      (node) =>
        node.name?.value === '停靠区' &&
        (node.properties ?? []).some(
          (entry) => entry.name === 'activedescendant'
        )
    ) ?? null;
  const rawProperty = (node, name) =>
    (node?.properties ?? []).find((entry) => entry.name === name)?.value?.value ??
    null;
  const normalizeAxBoolean = (value) => {
    if (value === true || value === 'true') return 'true';
    if (value === false || value === 'false') return 'false';
    if (value === null || value === undefined) return '';
    return String(value);
  };
  const axSeparators = rawAxNodes
    .filter((node) => ['separator', 'splitter'].includes(node.role?.value))
    .map((node) => ({
      nodeId: node.nodeId ?? '',
      backendDOMNodeId: node.backendDOMNodeId ?? 0,
      role: node.role?.value ?? '',
      name: node.name?.value ?? '',
      value: node.value?.value ?? '',
      orientation: rawProperty(node, 'orientation'),
      valuemin: rawProperty(node, 'valuemin'),
      valuemax: rawProperty(node, 'valuemax'),
      valuetext: rawProperty(node, 'valuetext'),
      properties: Object.fromEntries(
        (node.properties ?? []).map((entry) => [
          entry.name,
          entry.value?.value ?? null,
        ])
      ),
    }));
  const axSliders = rawAxNodes
    .filter((node) => node.role?.value === 'slider')
    .map((node) => ({
      nodeId: node.nodeId ?? '',
      backendDOMNodeId: node.backendDOMNodeId ?? 0,
      role: node.role?.value ?? '',
      name: node.name?.value ?? '',
      value: node.value?.value ?? '',
      orientation: rawProperty(node, 'orientation'),
      valuemin: rawProperty(node, 'valuemin'),
      valuemax: rawProperty(node, 'valuemax'),
      valuetext: rawProperty(node, 'valuetext'),
    }));
  const axToggles = rawAxNodes
    .filter((node) =>
      ['checkbox', 'switch', 'radio'].includes(node.role?.value)
    )
    .map((node) => ({
      nodeId: node.nodeId ?? '',
      backendDOMNodeId: node.backendDOMNodeId ?? 0,
      role: node.role?.value ?? '',
      name: node.name?.value ?? '',
      checked: normalizeAxBoolean(rawProperty(node, 'checked')),
      disabled: normalizeAxBoolean(rawProperty(node, 'disabled')),
    }));
  const summarizeAxNode = (node) =>
    node
      ? {
          role: node.role?.value ?? '',
          name: node.name?.value ?? '',
          value: node.value?.value ?? '',
          description: node.description?.value ?? '',
          disabled: normalizeAxBoolean(rawProperty(node, 'disabled')),
          expanded: normalizeAxBoolean(rawProperty(node, 'expanded')),
          hasPopup: String(rawProperty(node, 'hasPopup') ?? ''),
        }
      : null;
  const dateDueRaw =
    rawAxNodes.find(
      (node) =>
        node.role?.value === 'combobox' && node.name?.value === '截止日期'
    ) ?? null;
  const dateLockedRaw =
    rawAxNodes.find(
      (node) =>
        node.role?.value === 'combobox' && node.name?.value === '锁定日期'
    ) ?? null;
  const dateGridRaw =
    rawAxNodes.find(
      (node) =>
        node.role?.value === 'grid' &&
        String(node.name?.value ?? '').startsWith('截止日期')
    ) ?? null;
  const datePrevRaw =
    rawAxNodes.find(
      (node) =>
        node.role?.value === 'button' && node.name?.value === '上个月'
    ) ?? null;
  const dateNextRaw =
    rawAxNodes.find(
      (node) =>
        node.role?.value === 'button' && node.name?.value === '下个月'
    ) ?? null;
  return {
    dom,
    ax: nodes,
    axActiveDescendant: activeDescendantOf(tableRaw),
    axFilesActiveDescendant: activeDescendantOf(filesRaw),
    axTasksActiveDescendant: activeDescendantOf(tasksRaw),
    axViewsActiveDescendant: activeDescendantOf(viewsRaw),
    axPriorityActiveDescendant: activeDescendantOf(priorityListRaw),
    axMenuBarActiveDescendant: activeDescendantOf(menuBarRaw),
    axMenuActiveDescendant: activeDescendantOf(menuPopupRaw),
    axDockActiveDescendant: activeDescendantOf(dockRaw),
    axSeparators,
    axSliders,
    axToggles,
    axDateDue: summarizeAxNode(dateDueRaw),
    axDateLocked: summarizeAxNode(dateLockedRaw),
    axDateGrid: summarizeAxNode(dateGridRaw),
    axDatePrev: summarizeAxNode(datePrevRaw),
    axDateNext: summarizeAxNode(dateNextRaw),
    axDateGridActiveDescendant: activeDescendantOf(dateGridRaw),
    axActiveDescendantEntries,
    axLiveRegion,
    axSecretLeakCount,
    axRoleCounts: {
      application: nodes.filter((node) => node.role === 'application').length,
      textbox: nodes.filter((node) => node.role === 'textbox').length,
      group: nodes.filter((node) => node.role === 'group').length,
      table: nodes.filter((node) => node.role === 'table').length,
      cell: nodes.filter((node) => node.role === 'cell').length,
      alert: nodes.filter((node) => node.role === 'alert').length,
      separator: nodes.filter((node) => node.role === 'separator').length,
      splitter: nodes.filter((node) => node.role === 'splitter').length,
      slider: nodes.filter((node) => node.role === 'slider').length,
      checkbox: nodes.filter((node) => node.role === 'checkbox').length,
      switch: nodes.filter((node) => node.role === 'switch').length,
      radio: nodes.filter((node) => node.role === 'radio').length,
      radiogroup: nodes.filter((node) => node.role === 'radiogroup').length,
      grid: nodes.filter((node) => node.role === 'grid').length,
      gridcell: nodes.filter((node) => node.role === 'gridcell').length,
      columnheader: nodes.filter((node) => node.role === 'columnheader').length,
    },
  };
}

async function waitForA11ySurface(
  send,
  predicate,
  description,
  containerId = 'y901-a11y',
  imeId = 'y901-ime',
  liveRegionBackendId = 0
) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readA11ySurface(
        send,
        containerId,
        imeId,
        liveRegionBackendId
      );
      if (last?.dom && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(100);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次无障碍表面=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function runA11yMode(send) {
  const ready = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.count > 0 &&
      surface.dom.user &&
      surface.dom.password &&
      surface.dom.secretNote,
    '等待隐藏 ARIA 镜像发布'
  );
  const initialUserValue = String(ready.dom.user.value ?? '');

  const { input } = await focusTextInput(send, 'user-in');
  const focused = await waitForA11ySurface(
    send,
    (surface) => surface.dom.user?.focused === true,
    '等待 ARIA 镜像标记 TextInput 焦点'
  );

  await dispatchKey(send, {
    key: 'Z',
    code: 'KeyZ',
    virtualKeyCode: 90,
    text: 'Z',
  });
  const typed = await waitForA11ySurface(
    send,
    (surface) => String(surface.dom.user?.value ?? '') === `${initialUserValue}Z`,
    '等待 ARIA 镜像更新 TextInput 值'
  );

  await focusTextInput(send, 'pass-in');
  const passwordFocused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.password?.focused === true &&
      String(surface.dom.ime?.description ?? '').includes('敏感内容已隐藏'),
    '等待敏感密码框的焦点代理'
  );

  await send('Input.imeSetComposition', {
    text: 'ni',
    selectionStart: 2,
    selectionEnd: 2,
    replacementStart: 0,
    replacementEnd: 0,
  });
  const passwordComposing = await waitForA11ySurface(
    send,
    (surface) => surface.dom.ime?.type === 'password',
    '等待密码框把 IME 桥切换为 type=password'
  );
  const passwordCompositionFocused = passwordComposing.ax
    .filter((node) => node.focused)
    .map((node) => ({
      role: node.role,
      name: node.name,
      value: node.value,
      description: node.description,
      properties: node.properties,
    }));
  await send('Input.imeSetComposition', {
    text: '',
    selectionStart: 0,
    selectionEnd: 0,
    replacementStart: 0,
    replacementEnd: 0,
  });

  const staleImeSecret = 'STALE_IME_SECRET_901';
  await send('Input.imeSetComposition', {
    text: staleImeSecret,
    selectionStart: staleImeSecret.length,
    selectionEnd: staleImeSecret.length,
    replacementStart: 0,
    replacementEnd: 0,
  });
  const passwordStaleComposition = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.password?.focused === true &&
      surface.dom.ime?.type === 'password' &&
      String(surface.dom.ime?.value ?? '').includes(staleImeSecret),
    '等待密码框残留 IME 预编辑串'
  );

  // 敏感 A -> 敏感 B：type 仍为 password，只有节点身份变化。
  // 隐藏 input 的旧 value/preedit 必须被清空，且浏览器焦点仍留在 IME 桥。
  await focusTextInput(send, 'secret-note');
  const secretNoteFocused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.secretNote?.focused === true &&
      surface.dom.ime?.proxyId === 'secret-note' &&
      surface.dom.ime?.type === 'password',
    '等待第二个敏感字段接管 IME 桥'
  );
  const sensitiveSwitch = {
    staleValueLengthBefore: String(
      passwordStaleComposition.dom.ime?.value ?? ''
    ).length,
    imeValueLengthAfter: String(secretNoteFocused.dom.ime?.value ?? '').length,
    imeTypeAfter: String(secretNoteFocused.dom.ime?.type ?? ''),
    proxyIdAfter: String(secretNoteFocused.dom.ime?.proxyId ?? ''),
    activeIdAfter: String(secretNoteFocused.dom.activeId ?? ''),
    staleLeakedInFocusedAx: secretNoteFocused.ax
      .filter((node) => node.focused)
      .some((node) =>
        JSON.stringify({
          role: node.role,
          name: node.name,
          value: node.value,
          description: node.description,
          properties: node.properties,
        }).includes(staleImeSecret)
      ),
  };

  await focusTextInput(send, 'save');
  const saveFocused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.save?.focused === true &&
      String(surface.dom.ime?.label ?? '') === '保存' &&
      String(surface.dom.ime?.description ?? '').includes('按钮'),
    '等待保存按钮的焦点代理'
  );

  // **ARIA 节点可激活**：这里不是冒充 NVDA / 真实 AT，而是验证浏览器把
  // AX 节点默认动作映射成 DOM `click` 后，容器上的委托监听器能把
  // `data-y901-id` 穿过框架事件层送达真实按钮。页面脚本对隐藏节点调用
  // `.click()`，与 Chrome AX 默认动作走同一条 click 路径。
  const beforeAriaClick = await waitForEventProbe(
    send,
    (probe) => probe.commandCount >= 1 && probe.lastCommand === 'save',
    '等待画布点击保存按钮的命令落账'
  );
  const ariaClickTarget = await evaluate(
    send,
    `(() => {
      const root = document.getElementById('y901-a11y');
      const node = root?.querySelector('[data-y901-id="save"]');
      if (!node) return { found: false };
      const target = {
        found: true,
        id: node.getAttribute('data-y901-id') || '',
        domId: node.id || '',
        role: node.getAttribute('role') || '',
        label: node.getAttribute('aria-label') || '',
        activeIdBefore: document.activeElement?.id || ''
      };
      node.click();
      return target;
    })()`
  );
  if (!ariaClickTarget?.found) {
    throw new Error('隐藏 ARIA 镜像里找不到保存按钮节点');
  }
  await waitForEventProbe(
    send,
    (probe) =>
      probe.commandCount > (beforeAriaClick?.commandCount ?? 0) &&
      probe.lastCommand === 'save',
    '等待 ARIA 委托 click 激活保存按钮'
  );
  await sleep(120);
  const afterAriaClickProbe = await readEventProbe(send);
  const afterAriaClickFocus = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.save?.focused === true && surface.dom.focusedCount === 1,
    '等待 ARIA 激活后焦点镜像保持稳定'
  );
  const ariaActivation = {
    id: ariaClickTarget.id,
    domId: ariaClickTarget.domId,
    role: ariaClickTarget.role,
    label: ariaClickTarget.label,
    beforeCommandCount: beforeAriaClick?.commandCount ?? 0,
    afterCommandCount: afterAriaClickProbe?.commandCount ?? 0,
    commandDelta:
      (afterAriaClickProbe?.commandCount ?? 0) -
      (beforeAriaClick?.commandCount ?? 0),
    lastCommand: String(afterAriaClickProbe?.lastCommand ?? ''),
    activeIdBefore: String(ariaClickTarget.activeIdBefore ?? ''),
    activeIdAfter: String(afterAriaClickFocus.dom.activeId ?? ''),
    focusedAfter: afterAriaClickFocus.dom.focusedIds,
  };

  const findAx = (surface, role, name) =>
    surface.ax.find((node) => node.role === role && node.name === name) ?? null;
  const application = ready.ax.find(
    (node) => node.role === 'application' && node.name === 'Y901 application'
  );
  const textboxes = typed.ax.filter(
    (node) => node.role === 'textbox' && node.name === '用户名'
  );
  const userAx =
    textboxes.find((node) => !node.focused && node.value === `${initialUserValue}Z`) ??
    textboxes.find((node) => !node.focused) ??
    null;
  const focusAx =
    textboxes.find((node) => node.focused) ??
    typed.ax.find((node) => node.focused && node.role === 'textbox') ??
    null;
  const saveAx = findAx(ready, 'button', '保存');
  const passwordAxMirror =
    passwordFocused.ax.find(
      (node) =>
        node.role === 'textbox' &&
        node.name === '密码' &&
        node.focused === false
    ) ?? null;
  const passwordAxFocus =
    passwordFocused.ax.find(
      (node) => node.role === 'textbox' && node.focused === true
    ) ?? null;
  const secretNoteAx =
    ready.ax.find(
      (node) =>
        node.role === 'textbox' &&
        node.name === '敏感备注' &&
        node.focused === false
    ) ?? null;
  const saveAxFocus =
    saveFocused.ax.find(
      (node) => node.role === 'textbox' && node.focused === true
    ) ?? null;

  return {
    dom: {
      role: ready.dom.role,
      count: ready.dom.count,
      htmlIdCount: ready.dom.htmlIdCount,
      uniqueHtmlIdCount: ready.dom.uniqueHtmlIdCount,
      activeDescendantCount: ready.dom.activeDescendantCount,
      activeDescendantValid: ready.dom.activeDescendantValid,
      activeDescendants: ready.dom.activeDescendants,
      activeId: typed.dom.activeId,
      userRole: ready.dom.user.role,
      userLabel: ready.dom.user.label,
      userValue: initialUserValue,
      focused: focused.dom.user.focused,
      typedValue: typed.dom.user.value,
      saveRole: ready.dom.save?.role ?? '',
      saveLabel: ready.dom.save?.label ?? '',
      imeLabel: typed.dom.ime?.label ?? '',
      imeDescription: typed.dom.ime?.description ?? '',
      imeRole: typed.dom.ime?.role ?? '',
      imeRoleDescription: typed.dom.ime?.roleDescription ?? '',
      imeActiveDescendant: typed.dom.ime?.activeDescendant ?? '',
      imeValue: typed.dom.ime?.value ?? '',
      visuallyHidden:
        ready.dom.style.includes('clip:rect') &&
        !ready.dom.style.includes('display:none') &&
        !ready.dom.style.includes('visibility:hidden'),
      activeDescendant: ready.axActiveDescendant,
      saveFocus: {
        focused: saveFocused.dom.save?.focused ?? false,
        imeLabel: saveFocused.dom.ime?.label ?? '',
        imeDescription: saveFocused.dom.ime?.description ?? '',
        imeValue: saveFocused.dom.ime?.value ?? '',
        axName: saveAxFocus?.name ?? '',
        axValue: saveAxFocus?.value ?? '',
        axDescription: saveAxFocus?.description ?? '',
      },
      ariaActivation,
      password: {
        role: ready.dom.password.role,
        label: ready.dom.password.label,
        sensitive: ready.dom.password.sensitive,
        value: passwordFocused.dom.password?.value ?? '',
        focused: passwordFocused.dom.password?.focused ?? false,
        secretLeakCount: passwordFocused.dom.secretLeakCount,
        imeLabel: passwordFocused.dom.ime?.label ?? '',
        imeDescription: passwordFocused.dom.ime?.description ?? '',
        imeValue: passwordFocused.dom.ime?.value ?? '',
        imeType: passwordComposing.dom.ime?.type ?? '',
        compositionFocused: passwordCompositionFocused,
      },
      sensitiveSwitch,
      secretNote: {
        role: ready.dom.secretNote.role,
        label: ready.dom.secretNote.label,
        sensitive: ready.dom.secretNote.sensitive,
        value: ready.dom.secretNote.value,
        secretLeakCount: ready.dom.secretLeakCount,
      },
    },
    ax: {
      application: Boolean(application),
      textbox: Boolean(userAx),
      textboxValue: userAx?.value ?? '',
      textboxCount: textboxes.length,
      button: Boolean(saveAx),
      mirrorFocused: userAx?.focused ?? false,
      nodeCount: typed.ax.length,
      focusRole: focusAx?.role ?? '',
      focusName: focusAx?.name ?? '',
      focusValue: focusAx?.value ?? '',
      focusDescription: focusAx?.description ?? '',
      passwordMirrorValue: passwordAxMirror?.value ?? '',
      passwordFocusName: passwordAxFocus?.name ?? '',
      passwordFocusValue: passwordAxFocus?.value ?? '',
      passwordFocusDescription: passwordAxFocus?.description ?? '',
      secretNoteValue: secretNoteAx?.value ?? '',
      focusRoleDescription: focusAx?.properties?.roledescription ?? '',
      focused: typed.ax
        .filter((node) => node.focused)
        .map((node) => ({
          role: node.role,
          name: node.name,
          value: node.value,
          description: node.description,
          properties: node.properties,
        })),
    },
    inputRect: input.rect,
  };
}

function a11yFormAxTrue(value) {
  return value === true || value === 'true';
}

function a11yFormDetail(surface, id) {
  return surface.dom.details.find((node) => node.id === id) ?? null;
}

// 镜像节点现在会稳定复用，但 AX 快照仍按角色 + 可访问名字定位；这样测试
// 关注“当前可访问语义”，不会被无关节点的 backendDOMNodeId 变化掩盖。
function a11yFormAxGroup(surface, name) {
  return (
    surface.ax.find(
      (node) => node.role === 'group' && node.name === name
    ) ?? null
  );
}

function a11yFormAxTextbox(surface, name, focused) {
  return (
    surface.ax.find(
      (node) =>
        node.role === 'textbox' &&
        node.name === name &&
        node.focused === focused
    ) ?? null
  );
}

function summarizeA11yFormAxNode(node) {
  if (!node) return null;
  return {
    role: node.role,
    name: node.name,
    value: node.value,
    description: node.description,
    focused: node.focused,
    required: a11yFormAxTrue(node.properties?.required),
    invalid: a11yFormAxTrue(node.properties?.invalid),
    backendDOMNodeId: node.backendDOMNodeId,
    properties: node.properties,
  };
}

function summarizeA11yFormPhase(
  surface,
  fieldId,
  axName,
  backendIds,
  sensitiveGroupId = 'form.password',
  sensitiveGroupLabel = '敏感密码'
) {
  const focusedTextboxes = surface.ax.filter(
    (node) => node.role === 'textbox' && node.focused
  );
  const focusedBackendIds = focusedTextboxes.map(
    (node) => node.backendDOMNodeId
  );
  const mirrorBackendIds = [
    backendIds.email,
    backendIds.phone,
    backendIds.sensitive,
  ].filter((id) => id > 0);
  return {
    fieldId,
    activeId: surface.dom.activeId,
    focusedIds: surface.dom.focusedIds,
    focusedCount: surface.dom.focusedCount,
    documentHasFocus: surface.dom.documentHasFocus,
    visibilityState: surface.dom.visibilityState,
    ime: surface.dom.ime,
    mirror: a11yFormDetail(surface, fieldId),
    sensitiveGroup: a11yFormDetail(surface, sensitiveGroupId),
    axSensitiveGroup: summarizeA11yFormAxNode(
      a11yFormAxGroup(surface, sensitiveGroupLabel)
    ),
    liveRegion: surface.dom.liveRegion,
    axMirror: summarizeA11yFormAxNode(
      a11yFormAxTextbox(surface, axName, false)
    ),
    axFocus: summarizeA11yFormAxNode(
      a11yFormAxTextbox(surface, axName, true)
    ),
    axFocusedTextboxNames: focusedTextboxes.map((node) => node.name),
    axFocusedBackendIds: focusedBackendIds,
    axFocusedIsIme:
      backendIds.ime > 0 && focusedBackendIds.includes(backendIds.ime),
    axMirrorFocused: mirrorBackendIds.some((id) =>
      focusedBackendIds.includes(id)
    ),
    axLiveRegion: surface.axLiveRegion,
    axRoleCounts: surface.axRoleCounts,
    axSecretLeakCount: surface.axSecretLeakCount,
    domSecretLeakCount: surface.dom.secretLeakCount,
    imeSecretLeakCount: surface.dom.imeSecretLeakCount,
  };
}

async function installA11yFormObserver(send, containerId = 'y901-a11y') {
  const installed = await evaluate(
    send,
    `(() => {
      const container = document.getElementById(${JSON.stringify(containerId)});
      const liveRegions = container
        ? Array.from(
            container.querySelectorAll('[data-y901-live-region="true"]')
          )
        : [];
      if (liveRegions.length !== 1) {
        return {
          ok: false,
          reason: 'expected exactly one marked live region',
          count: liveRegions.length
        };
      }
      const live = liveRegions[0];
      window.__y901A11yFormObserver?.observer?.disconnect();
      const state = {
        mutations: 0,
        textMutations: 0,
        records: [],
        observer: null,
        live
      };
      const observer = new MutationObserver((entries) => {
        for (const entry of entries) {
          state.mutations += 1;
          if (entry.type === 'childList' || entry.type === 'characterData') {
            state.textMutations += 1;
          }
          state.records.push({
            type: entry.type,
            text: live.textContent || '',
            activeId: document.activeElement?.id || '',
            atMs: Math.round(performance.now())
          });
          if (state.records.length > 120) {
            state.records.splice(0, state.records.length - 120);
          }
        }
      });
      observer.observe(live, {
        childList: true,
        subtree: true,
        characterData: true
      });
      state.observer = observer;
      window.__y901A11yFormObserver = state;
      return {
        ok: true,
        mutations: 0,
        textMutations: 0,
        targetSameNode: Boolean(state.live && live && state.live === live),
        targetConnected: Boolean(state.live?.isConnected),
        targetId: state.live?.id || '',
        targetText: state.live?.textContent || '',
        liveRegionId: live.id || '',
        liveRegionRole: live.getAttribute('role') || '',
        text: live.textContent || '',
        activeId: document.activeElement?.id || ''
      };
    })()`
  );
  if (!installed?.ok) {
    throw new Error(`a11y-form live region 观察器安装失败：${JSON.stringify(installed)}`);
  }
  return installed;
}

async function readA11yFormObserver(send, containerId = 'y901-a11y') {
  return evaluate(
    send,
    `(() => {
      const state = window.__y901A11yFormObserver;
      if (!state) return null;
      const container = document.getElementById(${JSON.stringify(containerId)});
      const liveRegions = container
        ? Array.from(
            container.querySelectorAll('[data-y901-live-region="true"]')
          )
        : [];
      const live = liveRegions.length === 1 ? liveRegions[0] : null;
      return {
        mutations: state.mutations,
        textMutations: state.textMutations,
        targetSameNode: Boolean(state.live && live && state.live === live),
        targetConnected: Boolean(state.live?.isConnected),
        targetId: state.live?.id || '',
        targetText: state.live?.textContent || '',
        liveRegionCount: liveRegions.length,
        liveRegionId: live?.id || '',
        liveRegionRole: live?.getAttribute('role') || '',
        text: live?.textContent || '',
        activeId: document.activeElement?.id || '',
        records: state.records.slice(-16)
      };
    })()`
  );
}

async function readA11yFormBackendIds(
  send,
  ids,
  containerId = 'y901-a11y',
  imeId = 'y901-ime'
) {
  await send('DOM.enable');
  const documentNode = await send('DOM.getDocument', { depth: 1 });
  const containerSelector = `#${containerId}`;
  const selectors = {
    ime: `#${imeId}`,
    liveRegion: `${containerSelector} [data-y901-live-region="true"]`,
    sensitiveGroup: `${containerSelector} [data-y901-id="${ids.sensitiveGroupId}"]`,
    email: `${containerSelector} [data-y901-id="${ids.emailId}"]`,
    phone: `${containerSelector} [data-y901-id="${ids.phoneId}"]`,
    sensitive: `${containerSelector} [data-y901-id="${ids.sensitiveId}"]`,
  };
  const result = {};
  for (const [name, selector] of Object.entries(selectors)) {
    const found = await send('DOM.querySelector', {
      nodeId: documentNode.root.nodeId,
      selector,
    });
    if (!found?.nodeId) {
      result[name] = 0;
      continue;
    }
    const described = await send('DOM.describeNode', { nodeId: found.nodeId });
    result[name] = described?.node?.backendNodeId ?? 0;
  }
  return result;
}

function summarizeA11yFormReady(
  surface,
  backendIds,
  sensitiveGroupId = 'form.password',
  sensitiveGroupLabel = '敏感密码'
) {
  const findAx = (role, name) =>
    surface.ax.find(
      (node) => node.role === role && (!name || node.name === name)
    ) ?? null;
  const keyId = (id) => {
    const node = a11yFormDetail(surface, id);
    return node
      ? {
          domId: node.domId,
          role: node.role,
          label: node.label,
          description: node.description,
          required: node.required,
          invalid: node.invalid,
          sensitive: node.sensitive,
        }
      : null;
  };
  const tableAx = findAx('table', '校验结果');
  return {
    role: surface.dom.role,
    count: surface.dom.count,
    htmlIdCount: surface.dom.htmlIdCount,
    uniqueHtmlIdCount: surface.dom.uniqueHtmlIdCount,
    mirror: surface.dom.mirror,
    liveRegion: surface.dom.liveRegion,
    roles: surface.dom.roles,
    activeId: surface.dom.activeId,
    focusedIds: surface.dom.focusedIds,
    focusedCount: surface.dom.focusedCount,
    activeDescendantCount: surface.dom.activeDescendantCount,
    activeDescendantValid: surface.dom.activeDescendantValid,
    activeDescendants: surface.dom.activeDescendants,
    nodes: {
      email: keyId('form.email'),
      emailInput: keyId('form.email.input'),
      phoneInput: keyId('form.phone.input'),
      sensitiveInput: keyId('form.password.input'),
      sensitiveGroup: keyId(sensitiveGroupId),
      table: keyId('form-summary'),
      activeCell: keyId('form-summary#r0c0'),
    },
    axApplication: Boolean(findAx('application', 'Y901 application')),
    axApplicationName: findAx('application', 'Y901 application')?.name ?? '',
    axRoleCounts: surface.axRoleCounts,
    axTextboxNames: surface.ax
      .filter((node) => node.role === 'textbox')
      .map((node) => node.name),
    axGroupNames: surface.ax
      .filter((node) => node.role === 'group')
      .map((node) => node.name),
    axTable: tableAx
      ? {
          name: tableAx.name,
          backendDOMNodeId: tableAx.backendDOMNodeId,
        }
      : null,
    axCellCount: surface.ax.filter((node) => node.role === 'cell').length,
    axSensitiveGroup: summarizeA11yFormAxNode(
      a11yFormAxGroup(surface, sensitiveGroupLabel)
    ),
    axActiveDescendant: surface.axActiveDescendant,
    axLiveRegion: surface.axLiveRegion,
    axSecretLeakCount: surface.axSecretLeakCount,
    domSecretLeakCount: surface.dom.secretLeakCount,
    imeSecretLeakCount: surface.dom.imeSecretLeakCount,
  };
}

async function runA11yFormMode(send) {
  const configDeadline = Date.now() + timeoutMs;
  let config = null;
  while (Date.now() < configDeadline) {
    config = await evaluate(
      send,
      `(typeof window.y901A11yFormConfig === 'object'
        ? window.y901A11yFormConfig
        : null)`
    );
    if (config) break;
    await sleep(100);
  }
  if (!config) {
    const page = await evaluate(
      send,
      `(() => ({
        title: document.title,
        readyState: document.readyState,
        scripts: Array.from(document.scripts).map((script) => script.src)
      }))()`
    );
    throw new Error(
      `a11y-form 页面没有发布 window.y901A11yFormConfig：${JSON.stringify(page)}`
    );
  }
  const emailId = String(config.emailId ?? 'form.email.input');
  const phoneId = String(config.phoneId ?? 'form.phone.input');
  const sensitiveId = String(config.sensitiveId ?? 'form.password.input');
  const emailLabel = String(config.emailLabel ?? '邮箱');
  const phoneLabel = String(config.phoneLabel ?? '电话');
  const sensitiveLabel = String(config.sensitiveLabel ?? '敏感密码');
  const emailAnnouncement = String(
    config.errorAnnouncement ?? '输入无效：请输入邮箱'
  );
  const sensitiveAnnouncement = String(
    config.sensitiveAnnouncement ?? '输入无效，请检查该字段'
  );
  const phoneValue = String(config.phoneValue ?? '13800138000');
  const sensitiveError = String(config.sensitiveError ?? '');
  const sensitiveGroupId = String(config.sensitiveGroupId ?? 'form.password');
  const sensitivePlaceholder = '敏感内容已隐藏';
  const tableId = String(config.tableId ?? 'form-summary');
  const tableLabel = String(config.tableLabel ?? '校验结果');
  const activeCellDomId = String(
    config.activeCellDomId ?? 'y901-a11y-form-summary_u23_r0c0'
  );

  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.count > 0 &&
      surface.dom.liveRegion.count === 1 &&
      surface.dom.roles.textbox >= 3 &&
      surface.dom.roles.group >= 3 &&
      surface.dom.roles.table >= 1 &&
      surface.dom.roles.cell >= 6 &&
      surface.dom.activeDescendantValid &&
      surface.axRoleCounts.application > 0,
    '等待 a11y-form 的隐藏 ARIA 镜像、live region 与表格发布'
  );
  const backendIds = await readA11yFormBackendIds(
    send,
    { emailId, phoneId, sensitiveId, sensitiveGroupId },
    'y901-a11y',
    'y901-ime'
  );
  if (
    backendIds.ime <= 0 ||
    backendIds.liveRegion <= 0 ||
    backendIds.sensitiveGroup <= 0 ||
    backendIds.email <= 0 ||
    backendIds.phone <= 0 ||
    backendIds.sensitive <= 0
  ) {
    throw new Error(`a11y-form 关键 DOM 节点 backendNodeId 缺失：${JSON.stringify(backendIds)}`);
  }
  const readFormSurface = () =>
    readA11ySurface(
      send,
      'y901-a11y',
      'y901-ime',
      backendIds.liveRegion
    );
  const waitFormSurface = (predicate, description) =>
    waitForA11ySurface(
      send,
      predicate,
      description,
      'y901-a11y',
      'y901-ime',
      backendIds.liveRegion
    );
  // Chrome 的 AXTree 在页面/节点刚创建时可能比 DOM 晚一拍。这里先等
  // group 的脱敏描述真正出现在 AX 节点上，再快照 initial，避免把
  // “DOM 已正确、AX 尚未刷新”误判为无障碍失败。
  const sensitiveGroupAxDescriptionMatches = (surface) =>
    a11yFormAxGroup(surface, sensitiveLabel)?.description ===
    sensitivePlaceholder;
  await waitFormSurface(
    sensitiveGroupAxDescriptionMatches,
    '等待 Chrome AXTree 暴露敏感 FormField group 的脱敏描述'
  );
  const initialSurface = await readFormSurface();
  const observerInstall = await installA11yFormObserver(send);
  // 稳定节点验收：先保存真实 DOM 对象引用，后续只比较对象身份。不能只比
  // id/role/文本——整树重建也能让这些字段“看起来一样”，却会打断读屏导航。
  const reconcileSeed = await evaluate(
    send,
    `(() => {
      const container = document.getElementById('y901-a11y');
      const find = (id) =>
        Array.from(container?.querySelectorAll('[data-y901-id]') || [])
          .find((node) => node.getAttribute('data-y901-id') === id) || null;
      const email = find(${JSON.stringify(emailId)});
      const table = find(${JSON.stringify(tableId)});
      const row0 = find('form-summary#r0');
      const row1 = find('form-summary#r1');
      const row2 = find('form-summary#r2');
      if (!container || !email || !table || !row0 || !row1 || !row2) {
        return {
          ok: false,
          hasContainer: Boolean(container),
          hasEmail: Boolean(email),
          hasTable: Boolean(table),
          hasRow0: Boolean(row0),
          hasRow1: Boolean(row1),
          hasRow2: Boolean(row2)
        };
      }
      const tableOrder = Array.from(table.children)
        .map((node) => node.getAttribute('data-y901-id') || '')
        .filter(Boolean);
      window.__y901AriaReconcile = {
        container,
        email,
        emailParent: email.parentElement,
        table,
        tableOrder,
        row0,
        row1,
        row2
      };
      return {
        ok: true,
        emailId: email.id || '',
        tableId: table.id || '',
        row0Id: row0.id || '',
        row1Id: row1.id || '',
        row2Id: row2.id || '',
        tableOrder,
        emailFocused: email.getAttribute('data-y901-focused') || '',
        row0Selected: row0.getAttribute('aria-selected') || ''
      };
    })()`
  );
  if (!reconcileSeed?.ok) {
    throw new Error(`a11y-form 稳定节点基线准备失败：${JSON.stringify(reconcileSeed)}`);
  }

  await focusTextInput(send, emailId);
  const emailSurface = await waitFormSurface(
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.ime?.proxyId === emailId &&
      surface.dom.ime?.required === 'true' &&
      surface.dom.ime?.invalid === 'true' &&
      surface.axLiveRegion.matched === true &&
      surface.dom.liveRegion.text === emailAnnouncement &&
      a11yFormDetail(surface, emailId)?.focused === true,
    '等待邮箱 required+invalid 焦点代理与首次公告'
  );
  await sleep(80);
  const emailObserver = await readA11yFormObserver(send);
  await sleep(650);
  const emailIdleSurface = await readFormSurface();
  const emailIdleObserver = await readA11yFormObserver(send);
  const emailReconcile = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaReconcile;
      if (!state) return null;
      const container = document.getElementById('y901-a11y');
      const find = (id) =>
        Array.from(container?.querySelectorAll('[data-y901-id]') || [])
          .find((node) => node.getAttribute('data-y901-id') === id) || null;
      return {
        emailSameNode: state.email === find(${JSON.stringify(emailId)}),
        emailConnected: Boolean(state.email?.isConnected),
        emailParentSame: Boolean(
          state.emailParent &&
          state.email.parentElement === state.emailParent
        ),
        emailFocused:
          state.email?.getAttribute('data-y901-focused') || '',
        tableSameNode: state.table === find(${JSON.stringify(tableId)}),
        row0SameNode: state.row0 === find('form-summary#r0'),
        emailRole: state.email?.getAttribute('role') || '',
        emailId: state.email?.getAttribute('data-y901-id') || ''
      };
    })()`
  );
  const childTamper = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaReconcile;
      if (!state) return null;
      const container = document.getElementById('y901-a11y');
      state.table.insertBefore(state.row1, state.row0);
      state.row2.remove();
      window.__y901AriaChildTamper = {
        container,
        table: state.table,
        row2: state.row2,
        expectedOrder: state.tableOrder
      };
      return {
        ok: true,
        row2ConnectedAfterRemove: Boolean(state.row2?.isConnected),
        nodeCountAfter:
          container?.querySelectorAll('[data-y901-id]').length || 0,
        orderAfter: Array.from(state.table.children)
          .map((node) => node.getAttribute('data-y901-id') || '')
          .filter(Boolean)
      };
    })()`
  );
  if (
    !childTamper?.ok ||
    childTamper.row2ConnectedAfterRemove ||
    childTamper.nodeCountAfter >= initialSurface.dom.count
  ) {
    throw new Error(
      `a11y-form 单节点删除/重排篡改准备失败：${JSON.stringify(childTamper)}`
    );
  }
  const childRecoveredSurface = await waitFormSurface(
    (surface) =>
      surface.dom.count === initialSurface.dom.count &&
      surface.dom.details.some((node) => node.id === 'form-summary#r2') &&
      surface.dom.activeId === 'y901-ime',
    '等待同指纹帧恢复被删除的单个镜像节点并修正行顺序'
  );
  const childReconcile = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaChildTamper;
      if (!state) return null;
      const order = Array.from(state.table.children)
        .map((node) => node.getAttribute('data-y901-id') || '')
        .filter(Boolean);
      return {
        row2SameNode: state.row2 ===
          Array.from(
            state.container?.querySelectorAll('[data-y901-id]') || []
          ).find(
            (node) =>
              node.getAttribute('data-y901-id') === 'form-summary#r2'
          ),
        row2Connected: Boolean(state.row2?.isConnected),
        row2ParentSame: state.row2?.parentElement === state.table,
        tableSameNode: Boolean(state.table?.isConnected),
        order,
        expectedOrder: state.expectedOrder,
        orderRestored:
          JSON.stringify(order) === JSON.stringify(state.expectedOrder)
      };
    })()`
  );

  const freshnessTamper = await evaluate(
    send,
    `(() => {
      const ime = document.getElementById('y901-ime');
      const container = document.getElementById('y901-a11y');
      const live = container?.querySelector(
        '[data-y901-live-region="true"]'
      );
      if (!ime || !container || !live) {
        return {
          ok: false,
          hasIme: Boolean(ime),
          hasContainer: Boolean(container),
          hasLiveRegion: Boolean(live)
        };
      }
      const attrs = [
        'aria-label',
        'aria-description',
        'aria-roledescription',
        'aria-required',
        'aria-invalid',
        'data-y901-focus-proxy'
      ];
      const before = Object.fromEntries(
        attrs.map((name) => [name, ime.getAttribute(name) || ''])
      );
      live.textContent = '';
      window.__y901AriaFreshnessRecovery?.observer?.disconnect();
      const recovery = {
        live,
        textMutations: 0,
        records: [],
        observer: null
      };
      const recoveryObserver = new MutationObserver((entries) => {
        for (const entry of entries) {
          if (entry.type === 'childList' || entry.type === 'characterData') {
            recovery.textMutations += 1;
            recovery.records.push({
              type: entry.type,
              text: live.textContent || '',
              atMs: Math.round(performance.now())
            });
          }
        }
        if (recovery.records.length > 20) {
          recovery.records.splice(0, recovery.records.length - 20);
        }
      });
      recoveryObserver.observe(live, {
        childList: true,
        subtree: true,
        characterData: true
      });
      recovery.observer = recoveryObserver;
      window.__y901AriaFreshnessRecovery = recovery;
      for (const name of attrs) ime.removeAttribute(name);
      ime.remove();
      window.__y901AriaFreshness = { ime, live, attrs, before };
      return {
        ok: true,
        imeConnectedAfterRemove: ime.isConnected,
        liveTextAfterClear: live.textContent || '',
        removedProxyAttrs: attrs.filter(
          (name) => !ime.hasAttribute(name)
        ).length,
        savedProxyId: before['data-y901-focus-proxy'] || ''
      };
    })()`
  );
  if (!freshnessTamper?.ok) {
    throw new Error(
      `a11y-form freshness 篡改准备失败：${JSON.stringify(freshnessTamper)}`
    );
  }
  const freshnessTamperObserver = await readA11yFormObserver(send);
  const freshnessRecoveredSurface = await waitFormSurface(
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.ime?.proxyId === emailId &&
      surface.dom.ime?.required === 'true' &&
      surface.dom.ime?.invalid === 'true' &&
      surface.dom.liveRegion.count === 1 &&
      surface.dom.liveRegion.text === emailAnnouncement,
    '等待 runtime 自行恢复被删除 IME 焦点代理的 activeElement 与 live region 文本'
  );
  await sleep(80);
  const freshnessNode = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaFreshness;
      const ime = document.getElementById('y901-ime');
      const live = document.querySelector(
        '#y901-a11y [data-y901-live-region="true"]'
      );
      return {
        sameNode: Boolean(state && ime && ime === state.ime),
        activeSameNode: Boolean(
          state?.ime && document.activeElement?.isSameNode(state.ime)
        ),
        activeId: document.activeElement?.id || '',
        connected: Boolean(ime?.isConnected),
        parentTag: ime?.parentElement?.tagName || '',
        proxyId: ime?.getAttribute('data-y901-focus-proxy') || '',
        label: ime?.getAttribute('aria-label') || '',
        required: ime?.getAttribute('aria-required') || '',
        invalid: ime?.getAttribute('aria-invalid') || '',
        roleDescription: ime?.getAttribute('aria-roledescription') || '',
        liveId: live?.id || '',
        liveRole: live?.getAttribute('role') || '',
        live: live?.getAttribute('aria-live') || '',
        liveAtomic: live?.getAttribute('aria-atomic') || '',
        liveText: live?.textContent || '',
        liveParentId: live?.parentElement?.id || '',
        liveParentTag: live?.parentElement?.tagName || '',
        liveDirectChild:
          Boolean(live) &&
          live.parentElement === document.getElementById('y901-a11y')
      };
    })()`
  );
  const freshnessRecoveredObserver = await readA11yFormObserver(send);
  const freshnessRecovery = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaFreshnessRecovery;
      const live = document.querySelector(
        '#y901-a11y [data-y901-live-region="true"]'
      );
      if (!state) return null;
      return {
        sameNode: Boolean(state.live && live && state.live === live),
        observerTargetSameNode: Boolean(state.live && live && state.live === live),
        targetConnected: Boolean(state.live?.isConnected),
        targetId: state.live?.id || '',
        targetText: state.live?.textContent || '',
        liveText: live?.textContent || '',
        textMutations: state.textMutations,
        records: state.records.slice(-8)
      };
    })()`
  );
  const liveMoveTamper = await evaluate(
    send,
    `(() => {
      const container = document.getElementById('y901-a11y');
      const live = container?.querySelector(
        '[data-y901-live-region="true"]'
      );
      if (!live) {
        return { ok: false, hasContainer: Boolean(container), hasLiveRegion: Boolean(live) };
      }
      const beforeParentId = live.parentElement?.id || '';
      const beforeParentTag = live.parentElement?.tagName || '';
      document.body.appendChild(live);
      window.__y901AriaLiveMove = { live };
      return {
        ok: true,
        beforeParentId,
        beforeParentTag,
        movedParentTag: live.parentElement?.tagName || '',
        movedDirectChild:
          live.parentElement === document.getElementById('y901-a11y')
      };
    })()`
  );
  if (!liveMoveTamper?.ok) {
    throw new Error(
      `a11y-form live region 移动篡改准备失败：${JSON.stringify(liveMoveTamper)}`
    );
  }
  const liveMoveRecoveredSurface = await waitFormSurface(
    (surface) =>
      surface.dom.liveRegion.count === 1 &&
      surface.dom.liveRegion.id === 'y901-live' &&
      surface.dom.liveRegion.directChild === true &&
      surface.dom.liveRegion.text === emailAnnouncement,
    '等待被移到 body 的 live region 回到本实例 container 下'
  );
  const liveMoveNode = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaLiveMove;
      const container = document.getElementById('y901-a11y');
      const live = container?.querySelector(
        '[data-y901-live-region="true"]'
      );
      return {
        sameNode: Boolean(state && live && live === state.live),
        connected: Boolean(live?.isConnected),
        parentId: live?.parentElement?.id || '',
        parentTag: live?.parentElement?.tagName || '',
        directChild:
          Boolean(live) &&
          live.parentElement === container,
        id: live?.id || '',
        role: live?.getAttribute('role') || '',
        live: live?.getAttribute('aria-live') || '',
        atomic: live?.getAttribute('aria-atomic') || '',
        text: live?.textContent || ''
      };
    })()`
  );
  // 前面的 waitFormSurface 已要求 runtime 自己把缓存 IME 恢复为 activeElement；
  // 这里只等待空闲帧，不能再手工 focus，否则会掩盖恢复失败。
  await sleep(650);
  const freshnessIdleSurface = await readFormSurface();
  const freshnessIdleObserver = await readA11yFormObserver(send);
  const freshnessIdleRecovery = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaFreshnessRecovery;
      const live = document.querySelector(
        '#y901-a11y [data-y901-live-region="true"]'
      );
      if (!state) return null;
      return {
        sameNode: Boolean(state.live && live && state.live === live),
        observerTargetSameNode: Boolean(state.live && live && state.live === live),
        targetConnected: Boolean(state.live?.isConnected),
        targetId: state.live?.id || '',
        targetText: state.live?.textContent || '',
        liveText: live?.textContent || '',
        textMutations: state.textMutations,
        records: state.records.slice(-8)
      };
    })()`
  );
  const freshness = {
    tamper: freshnessTamper,
    tamperWrites: freshnessTamperObserver.textMutations,
    node: freshnessNode,
    recovered: {
      proxyId: freshnessRecoveredSurface.dom.ime?.proxyId || '',
      required: freshnessRecoveredSurface.dom.ime?.required || '',
      invalid: freshnessRecoveredSurface.dom.ime?.invalid || '',
      roleDescription:
        freshnessRecoveredSurface.dom.ime?.roleDescription || '',
      liveId: freshnessRecoveredSurface.dom.liveRegion.id || '',
      liveRole: freshnessRecoveredSurface.dom.liveRegion.role || '',
      live: freshnessRecoveredSurface.dom.liveRegion.live || '',
      liveAtomic: freshnessRecoveredSurface.dom.liveRegion.atomic || '',
      liveText: freshnessRecoveredSurface.dom.liveRegion.text,
      liveDirectChild: freshnessRecoveredSurface.dom.liveRegion.directChild,
      activeId: freshnessRecoveredSurface.dom.activeId
    },
    liveMove: {
      tamper: liveMoveTamper,
      node: liveMoveNode,
      recoveredText: liveMoveRecoveredSurface.dom.liveRegion.text,
      recoveredId: liveMoveRecoveredSurface.dom.liveRegion.id,
      recoveredDirectChild: liveMoveRecoveredSurface.dom.liveRegion.directChild
    },
    recoveredObserver: freshnessRecoveredObserver,
    recovery: freshnessRecovery,
    recoveredWrites: freshnessRecovery?.textMutations ?? -1,
    idleObserver: freshnessIdleObserver,
    idleRecovery: freshnessIdleRecovery,
    idleWrites: freshnessIdleRecovery?.textMutations ?? -1,
    idleLiveText: freshnessIdleSurface.dom.liveRegion.text,
    idleProxyId: freshnessIdleSurface.dom.ime?.proxyId || ''
  };
  if (
    !freshnessTamper.ok ||
    freshnessTamper.imeConnectedAfterRemove ||
    freshnessTamper.liveTextAfterClear !== '' ||
    freshnessTamper.removedProxyAttrs !== 6 ||
    freshnessTamper.savedProxyId !== emailId ||
    !freshnessNode.sameNode ||
    !freshnessNode.activeSameNode ||
    freshnessNode.activeId !== 'y901-ime' ||
    !freshnessNode.connected ||
    freshnessNode.parentTag !== 'BODY' ||
    freshnessNode.proxyId !== emailId ||
    freshnessNode.label !== emailLabel ||
    freshnessNode.required !== 'true' ||
    freshnessNode.invalid !== 'true' ||
    freshnessNode.roleDescription !== '' ||
    freshnessNode.liveId !== 'y901-live' ||
    freshnessNode.liveRole !== 'alert' ||
    freshnessNode.live !== 'assertive' ||
    freshnessNode.liveAtomic !== 'true' ||
    freshnessNode.liveText !== emailAnnouncement ||
    freshnessNode.liveParentId !== 'y901-a11y' ||
    freshnessNode.liveParentTag !== 'DIV' ||
    !freshnessNode.liveDirectChild ||
    freshnessRecoveredSurface.dom.activeId !== 'y901-ime' ||
    freshnessRecoveredSurface.dom.ime?.proxyId !== emailId ||
    freshnessRecoveredSurface.dom.ime?.roleDescription !== '' ||
    freshnessRecoveredSurface.dom.liveRegion.id !== 'y901-live' ||
    freshnessRecoveredSurface.dom.liveRegion.role !== 'alert' ||
    freshnessRecoveredSurface.dom.liveRegion.live !== 'assertive' ||
    freshnessRecoveredSurface.dom.liveRegion.atomic !== 'true' ||
    !freshnessRecoveredSurface.dom.liveRegion.directChild ||
    freshnessRecoveredSurface.dom.liveRegion.text !== emailAnnouncement ||
    !freshnessRecoveredObserver.targetSameNode ||
    !freshnessRecoveredObserver.targetConnected ||
    !freshnessRecovery ||
    !freshnessRecovery.sameNode ||
    !freshnessRecovery.observerTargetSameNode ||
    !freshnessRecovery.targetConnected ||
    freshnessRecovery.targetId !== 'y901-live' ||
    freshnessRecovery.targetText !== emailAnnouncement ||
    freshnessRecovery.liveText !== emailAnnouncement ||
    freshnessRecovery.textMutations !== 1 ||
    !freshnessIdleObserver.targetSameNode ||
    !freshnessIdleObserver.targetConnected ||
    !freshnessIdleRecovery ||
    !freshnessIdleRecovery.sameNode ||
    !freshnessIdleRecovery.observerTargetSameNode ||
    !freshnessIdleRecovery.targetConnected ||
    freshnessIdleRecovery.textMutations !== 1 ||
    freshnessIdleSurface.dom.liveRegion.text !== emailAnnouncement ||
    freshnessIdleSurface.dom.ime?.proxyId !== emailId ||
    !liveMoveTamper.ok ||
    liveMoveTamper.beforeParentId !== 'y901-a11y' ||
    liveMoveTamper.movedDirectChild ||
    liveMoveNode.sameNode !== true ||
    liveMoveNode.connected !== true ||
    liveMoveNode.parentId !== 'y901-a11y' ||
    liveMoveNode.parentTag !== 'DIV' ||
    liveMoveNode.directChild !== true ||
    liveMoveNode.id !== 'y901-live' ||
    liveMoveNode.role !== 'alert' ||
    liveMoveNode.live !== 'assertive' ||
    liveMoveNode.atomic !== 'true' ||
    liveMoveNode.text !== emailAnnouncement
  ) {
    throw new Error(
      `a11y-form 同指纹 freshness 恢复、同节点观察或单次公告失败：${JSON.stringify(freshness)}`
    );
  }

  // ---- ARIA 拓扑恢复：整容器/内容层被删除或替换后仍复用同一批节点 ----
  const topologyTamper = await evaluate(
    send,
    `(() => {
      const oldContainer = document.getElementById('y901-a11y');
      const oldContent = Array.from(oldContainer?.children || []).find(
        (node) => node.getAttribute('role') === 'none'
      );
      if (!oldContainer || !oldContent) {
        return { ok: false, hasContainer: Boolean(oldContainer), hasContent: Boolean(oldContent) };
      }
      oldContainer.remove();
      const intruder = document.createElement('div');
      intruder.id = 'y901-a11y';
      intruder.setAttribute('role', 'application');
      intruder.setAttribute('data-y901-aria-impostor', 'true');
      document.body.appendChild(intruder);
      window.__y901AriaTopology = { oldContainer, oldContent, intruder };
      return {
        ok: true,
        containerConnectedAfterRemove: oldContainer.isConnected,
        contentConnectedAfterRemove: oldContent.isConnected,
        intruderId: intruder.id
      };
    })()`
  );
  if (!topologyTamper?.ok) {
    throw new Error(`a11y-form ARIA 容器替换准备失败：${JSON.stringify(topologyTamper)}`);
  }
  const topologyRecoveredSurface = await waitFormSurface(
    (surface) =>
      surface.dom.role === 'application' &&
      surface.dom.count > 0 &&
      surface.dom.mirror.allNodesWrapped === true &&
      surface.dom.liveRegion.directChild === true,
    '等待被替换的 ARIA 容器恢复缓存节点与语义内容'
  );
  const topologyRecovered = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaTopology;
      const container = document.getElementById('y901-a11y');
      const content = Array.from(container?.children || []).find(
        (node) => node.getAttribute('role') === 'none'
      );
      return {
        sameContainer: Boolean(state && container && state.oldContainer === container),
        containerConnected: Boolean(state?.oldContainer?.isConnected),
        containerParentTag: container?.parentElement?.tagName || '',
        sameContent: Boolean(state && content && state.oldContent === content),
        contentDirectChild: Boolean(content && content.parentElement === container),
        contentNodeCount: content?.querySelectorAll('[data-y901-id]').length || 0,
        intruderConnected: Boolean(state?.intruder?.isConnected),
        intruderId: state?.intruder?.id || ''
      };
    })()`
  );

  const contentTamper = await evaluate(
    send,
    `(() => {
      const container = document.getElementById('y901-a11y');
      const content = Array.from(container?.children || []).find(
        (node) => node.getAttribute('role') === 'none'
      );
      if (!container || !content) {
        return { ok: false, hasContainer: Boolean(container), hasContent: Boolean(content) };
      }
      content.remove();
      window.__y901AriaContent = { container, content };
      return {
        ok: true,
        contentConnectedAfterRemove: content.isConnected,
        nodeCountBefore: content.querySelectorAll('[data-y901-id]').length
      };
    })()`
  );
  if (!contentTamper?.ok) {
    throw new Error(`a11y-form ARIA 内容层删除准备失败：${JSON.stringify(contentTamper)}`);
  }
  const contentRecoveredSurface = await waitFormSurface(
    (surface) =>
      surface.dom.count > 0 &&
      surface.dom.mirror.contentWrapperCount === 1 &&
      surface.dom.mirror.allNodesWrapped === true &&
      surface.dom.liveRegion.directChild === true,
    '等待被删除的 ARIA 内容层恢复同一 wrapper 与语义节点'
  );
  const contentRecovered = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaContent;
      const container = document.getElementById('y901-a11y');
      const content = Array.from(container?.children || []).find(
        (node) => node.getAttribute('role') === 'none'
      );
      return {
        sameContainer: Boolean(state && container && state.container === container),
        sameContent: Boolean(state && content && state.content === content),
        contentConnected: Boolean(state?.content?.isConnected),
        contentDirectChild: Boolean(content && content.parentElement === container),
        contentNodeCount: content?.querySelectorAll('[data-y901-id]').length || 0
      };
    })()`
  );

  await evaluate(
    send,
    `document.querySelector('#y901-a11y [data-y901-id="form-summary#r1c0"]')?.click()`
  );
  const topologyClickSurface = await waitFormSurface(
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.activeDescendants.some(
        (entry) => entry.target === 'y901-a11y-form-summary_u23_r1c0'
      ) &&
      a11yFormDetail(surface, 'form-summary#r1')?.selected === 'true',
    '等待 ARIA 拓扑恢复后的委托 click 仍能选中表格单元格'
  );
  const topologyClickReconcile = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaReconcile;
      if (!state) return null;
      const container = document.getElementById('y901-a11y');
      const find = (id) =>
        Array.from(container?.querySelectorAll('[data-y901-id]') || [])
          .find((node) => node.getAttribute('data-y901-id') === id) || null;
      return {
        tableSameNode: state.table === find(${JSON.stringify(tableId)}),
        row0SameNode: state.row0 === find('form-summary#r0'),
        row1SameNode: state.row1 === find('form-summary#r1'),
        row0Connected: Boolean(state.row0?.isConnected),
        row1Connected: Boolean(state.row1?.isConnected),
        row0Selected:
          state.row0?.getAttribute('aria-selected') || '',
        row1Selected:
          state.row1?.getAttribute('aria-selected') || '',
        row0Role: state.row0?.getAttribute('role') || '',
        row1Role: state.row1?.getAttribute('role') || ''
      };
    })()`
  );

  await focusTextInput(send, phoneId);
  const phoneSurface = await waitFormSurface(
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.ime?.proxyId === phoneId &&
      surface.dom.ime?.required === 'true' &&
      surface.dom.ime?.invalid === '' &&
      surface.axLiveRegion.matched === true &&
      surface.dom.liveRegion.text === '' &&
      a11yFormDetail(surface, phoneId)?.focused === true,
    '等待切到有效电话字段后清除 invalid 与 live region'
  );
  await sleep(80);
  const phoneObserver = await readA11yFormObserver(send);
  await sleep(350);
  const phoneIdleSurface = await readFormSurface();
  const phoneIdleObserver = await readA11yFormObserver(send);
  const phoneReconcile = await evaluate(
    send,
    `(() => {
      const state = window.__y901AriaReconcile;
      if (!state) return null;
      const container = document.getElementById('y901-a11y');
      const find = (id) =>
        Array.from(container?.querySelectorAll('[data-y901-id]') || [])
          .find((node) => node.getAttribute('data-y901-id') === id) || null;
      return {
        emailSameNode: state.email === find(${JSON.stringify(emailId)}),
        emailConnected: Boolean(state.email?.isConnected),
        emailParentSame: Boolean(
          state.emailParent &&
          state.email.parentElement === state.emailParent
        ),
        emailFocused:
          state.email?.getAttribute('data-y901-focused') || '',
        tableSameNode: state.table === find(${JSON.stringify(tableId)}),
        row0SameNode: state.row0 === find('form-summary#r0'),
        phoneFocused:
          find(${JSON.stringify(phoneId)})?.getAttribute(
            'data-y901-focused'
          ) || ''
      };
    })()`
  );

  await focusTextInput(send, emailId);
  const emailAgainSurface = await waitFormSurface(
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.ime?.proxyId === emailId &&
      surface.dom.ime?.invalid === 'true' &&
      surface.axLiveRegion.matched === true &&
      surface.dom.liveRegion.text === emailAnnouncement &&
      a11yFormDetail(surface, emailId)?.focused === true,
    '等待再次聚焦邮箱后重新公告同一错误'
  );
  await sleep(120);
  const emailAgainObserver = await readA11yFormObserver(send);

  await focusTextInput(send, sensitiveId);
  const sensitiveSurface = await waitFormSurface(
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.ime?.proxyId === sensitiveId &&
      surface.dom.ime?.required === 'true' &&
      surface.dom.ime?.invalid === 'true' &&
      surface.axLiveRegion.matched === true &&
      surface.dom.liveRegion.text === sensitiveAnnouncement &&
      sensitiveGroupAxDescriptionMatches(surface) &&
      a11yFormDetail(surface, sensitiveId)?.focused === true,
    '等待敏感字段只播报固定通用文案'
  );
  await sleep(120);
  const sensitiveObserver = await readA11yFormObserver(send);

  // ---- 同 id IME 替换：缓存节点优先，新节点不能偷走旧监听器 ----
  await focusTextInput(send, phoneId);
  const imeReplacementBefore = await waitForTextInput(
    send,
    phoneId,
    (input) => input.focused === true,
    '等待电话字段获得焦点以验证同 id IME 替换'
  );
  const imeReplacementTamper = await evaluate(
    send,
    `(() => {
      const oldIme = document.getElementById('y901-ime');
      if (!oldIme) {
        return { ok: false, hasOldIme: false };
      }
      const oldWasFocused = document.activeElement === oldIme;
      oldIme.remove();
      const impostor = document.createElement('input');
      impostor.id = 'y901-ime';
      impostor.type = 'text';
      impostor.setAttribute('data-y901-ime-impostor', 'true');
      impostor.style.cssText =
        'position:absolute;width:1px;height:1px;opacity:0;pointer-events:none';
      document.body.appendChild(impostor);
      window.__y901ImeReplacement = { oldIme, impostor };
      return {
        ok: true,
        oldWasFocused,
        oldConnectedAfterRemove: oldIme.isConnected,
        impostorId: impostor.id,
        oldTag: oldIme.tagName,
        impostorTag: impostor.tagName
      };
    })()`
  );
  if (!imeReplacementTamper?.ok) {
    throw new Error(
      `a11y-form 同 id IME 替换准备失败：${JSON.stringify(imeReplacementTamper)}`
    );
  }
  const imeReplacementSurface = await waitFormSurface(
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.ime?.proxyId === phoneId &&
      surface.dom.ime?.required === 'true' &&
      surface.dom.ime?.invalid === '' &&
      surface.dom.liveRegion.text === '',
    '等待同 id 新 input 被拒绝并恢复缓存 IME 节点'
  );
  const imeReplacementNode = await evaluate(
    send,
    `(() => {
      const state = window.__y901ImeReplacement;
      const current = document.getElementById('y901-ime');
      return {
        sameOldNode: Boolean(state && current && current === state.oldIme),
        oldConnected: Boolean(state?.oldIme?.isConnected),
        currentParentTag: current?.parentElement?.tagName || '',
        currentProxyId:
          current?.getAttribute('data-y901-focus-proxy') || '',
        currentOwner: current?.getAttribute('data-y901-ime-owner') || '',
        activeIsOldNode: Boolean(state?.oldIme && document.activeElement === state.oldIme),
        activeId: document.activeElement?.id || '',
        impostorConnected: Boolean(state?.impostor?.isConnected),
        impostorId: state?.impostor?.id || '',
        impostorHasReservedId:
          Boolean(state?.impostor) &&
          state.impostor.id === 'y901-ime'
      };
    })()`
  );
  await send('Input.insertText', { text: '9' });
  const imeReplacementTyped = await waitForTextInput(
    send,
    phoneId,
    (input) =>
      input.focused === true &&
      input.text === `${imeReplacementBefore.text}9`,
    '等待恢复后的缓存 IME 节点把真实输入送进 TextInput'
  );

  return {
    config: {
      emailId,
      phoneId,
      sensitiveId,
      emailLabel,
      phoneLabel,
      sensitiveLabel,
      emailAnnouncement,
      sensitiveAnnouncement,
      phoneValue,
      sensitiveErrorConfigured: sensitiveError !== '',
      sensitiveGroupId,
      tableId,
      tableLabel,
      activeCellDomId,
      sensitiveSecretConfigured: String(config.sensitiveSecret ?? '') !== '',
    },
    backendNodeIds: backendIds,
    initial: summarizeA11yFormReady(
      initialSurface,
      backendIds,
      sensitiveGroupId,
      sensitiveLabel
    ),
    reconcile: {
      seed: reconcileSeed,
      afterEmailFocus: emailReconcile,
      afterRowClick: topologyClickReconcile,
      afterPhoneFocus: phoneReconcile,
      childTamper,
      childRecovered: {
        node: childReconcile,
        surface: {
          count: childRecoveredSurface.dom.count,
          activeId: childRecoveredSurface.dom.activeId,
        },
      },
    },
    observers: {
      install: observerInstall,
      email: emailObserver,
      emailIdle: emailIdleObserver,
      phone: phoneObserver,
      phoneIdle: phoneIdleObserver,
      emailAgain: emailAgainObserver,
      sensitive: sensitiveObserver,
    },
    freshness,
    topologyRecovery: {
      tamper: topologyTamper,
      node: topologyRecovered,
      surface: {
        count: topologyRecoveredSurface.dom.count,
        wrapperCount: topologyRecoveredSurface.dom.mirror.contentWrapperCount,
        allNodesWrapped: topologyRecoveredSurface.dom.mirror.allNodesWrapped,
        liveText: topologyRecoveredSurface.dom.liveRegion.text
      }
    },
    contentRecovery: {
      tamper: contentTamper,
      node: contentRecovered,
      surface: {
        count: contentRecoveredSurface.dom.count,
        wrapperCount: contentRecoveredSurface.dom.mirror.contentWrapperCount,
        allNodesWrapped: contentRecoveredSurface.dom.mirror.allNodesWrapped,
        liveText: contentRecoveredSurface.dom.liveRegion.text
      },
      click: {
        activeId: topologyClickSurface.dom.activeId,
        proxyId: topologyClickSurface.dom.ime?.proxyId || '',
        target:
          topologyClickSurface.dom.activeDescendants.find(
            (entry) => entry.target === 'y901-a11y-form-summary_u23_r1c0'
          )?.target || '',
        rowSelected:
          a11yFormDetail(topologyClickSurface, 'form-summary#r1')?.selected ===
          'true'
      }
    },
    imeReplacement: {
      beforeText: imeReplacementBefore.text,
      tamper: imeReplacementTamper,
      node: imeReplacementNode,
      surface: {
        proxyId: imeReplacementSurface.dom.ime?.proxyId || '',
        required: imeReplacementSurface.dom.ime?.required || '',
        invalid: imeReplacementSurface.dom.ime?.invalid || '',
        liveText: imeReplacementSurface.dom.liveRegion.text || ''
      },
      typedText: imeReplacementTyped.text,
      typedFocused: imeReplacementTyped.focused
    },
    email: {
      ...summarizeA11yFormPhase(
        emailSurface,
        emailId,
        emailLabel,
        backendIds,
        sensitiveGroupId,
        sensitiveLabel
      ),
      observer: emailObserver,
    },
    emailIdle: {
      ...summarizeA11yFormPhase(
        emailIdleSurface,
        emailId,
        emailLabel,
        backendIds,
        sensitiveGroupId,
        sensitiveLabel
      ),
      observer: emailIdleObserver,
    },
    phone: {
      ...summarizeA11yFormPhase(
        phoneSurface,
        phoneId,
        phoneLabel,
        backendIds,
        sensitiveGroupId,
        sensitiveLabel
      ),
      observer: phoneObserver,
    },
    phoneIdle: {
      ...summarizeA11yFormPhase(
        phoneIdleSurface,
        phoneId,
        phoneLabel,
        backendIds,
        sensitiveGroupId,
        sensitiveLabel
      ),
      observer: phoneIdleObserver,
    },
    emailAgain: {
      ...summarizeA11yFormPhase(
        emailAgainSurface,
        emailId,
        emailLabel,
        backendIds,
        sensitiveGroupId,
        sensitiveLabel
      ),
      observer: emailAgainObserver,
    },
    sensitive: {
      ...summarizeA11yFormPhase(
        sensitiveSurface,
        sensitiveId,
        sensitiveLabel,
        backendIds,
        sensitiveGroupId,
        sensitiveLabel
      ),
      observer: sensitiveObserver,
    },
  };
}

async function waitForImeImpostorReady(send) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await evaluate(
      send,
      `(() => {
        const api = window.y901ImeImpostor;
        return {
          present: Boolean(api),
          ready: api?.ready === true,
          title: document.title,
          hasCanvas: Boolean(document.getElementById('y901-canvas')),
          hasPageIme: Boolean(document.getElementById('y901-ime'))
        };
      })()`
    );
    if (last?.ready) return last;
    await sleep(100);
  }
  throw new Error(
    `等待 ime-impostor 夹具就绪超时；最后状态=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readImeImpostorState(send) {
  return evaluate(
    send,
    `(() => {
      const api = window.y901ImeImpostor;
      if (!api) return { apiPresent: false };
      const original = window.__y901ImeImpostorOriginal || null;
      const current = document.getElementById('y901-ime');
      const container = document.getElementById('y901-a11y');
      let tree = null;
      let treeError = '';
      try {
        tree = typeof window.y901TreeProbe === 'function'
          ? JSON.parse(window.y901TreeProbe())
          : null;
      } catch (error) {
        treeError = String(error && (error.message || error));
      }
      return {
        apiPresent: true,
        apiReady: api.ready === true,
        title: document.title,
        originalPresent: Boolean(original),
        originalConnected: Boolean(original?.isConnected),
        originalId: original?.id || '',
        originalOwner:
          original?.getAttribute('data-y901-ime-owner') || '',
        originalValue: original?.value || '',
        currentPresent: Boolean(current),
        currentConnected: Boolean(current?.isConnected),
        currentId: current?.id || '',
        currentOwner: current?.getAttribute('data-y901-ime-owner') || '',
        currentPageOwned: current?.getAttribute('data-page-owned') || '',
        currentValue: current?.value || '',
        currentSameOriginal: Boolean(original && current === original),
        activeId: document.activeElement?.id || '',
        activeSameOriginal: Boolean(original && document.activeElement === original),
        activeSameCurrent: Boolean(current && document.activeElement === current),
        imeIdCount: document.querySelectorAll('#y901-ime').length,
        ariaPresent: Boolean(container),
        ariaNodeCount:
          container?.querySelectorAll('[data-y901-id]').length || 0,
        clipboard: api.clipboardProbe() ?? null,
        runtimes: api.debugRuntimes(),
        treeAvailable: Boolean(tree),
        treeError
      };
    })()`
  );
}

async function waitForImeImpostorState(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readImeImpostorState(send);
    if (last?.apiPresent && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；最后状态=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function startImeImpostor(send) {
  return evaluate(
    send,
    `(() => {
      const api = window.y901ImeImpostor;
      if (!api || !api.ready) {
        return {
          phase: 'waiting',
          ok: false,
          error: 'ime-impostor 夹具尚未就绪',
          value: null
        };
      }
      return { phase: 'ready', ...api.start() };
    })()`
  );
}

async function runImeImpostorMode(send) {
  const ready = await waitForImeImpostorReady(send);
  const initial = await evaluate(
    send,
    `(() => {
      const api = window.y901ImeImpostor;
      const pageInput = document.getElementById('y901-ime');
      if (!api || !pageInput) {
        return {
          ok: false,
          hasApi: Boolean(api),
          hasPageInput: Boolean(pageInput)
        };
      }
      pageInput.focus();
      window.__y901ImeImpostorOriginal = pageInput;
      return {
        ok: true,
        pageId: pageInput.id || '',
        pageOwner: pageInput.getAttribute('data-y901-ime-owner') || '',
        pageOwned: pageInput.getAttribute('data-page-owned') || '',
        pageFocused: document.activeElement === pageInput,
        clipboard: api.clipboardProbe() ?? null,
        runtimeCount: api.debugRuntimes().length
      };
    })()`
  );
  if (!initial?.ok || !initial.pageFocused) {
    throw new Error(`ime-impostor 初始夹具准备失败：${JSON.stringify(initial)}`);
  }

  const firstStart = await startImeImpostor(send);
  if (firstStart?.phase !== 'ready' || firstStart.ok) {
    throw new Error(
      `页面预置同 id IME 时安装必须失败：${JSON.stringify(firstStart)}`
    );
  }
  if (!/IME|承接|占用/.test(String(firstStart.error ?? ''))) {
    throw new Error(
      `同 id IME 安装失败错误不明确：${JSON.stringify(firstStart.error)}`
    );
  }

  const failedState = await waitForImeImpostorState(
    send,
    (state) =>
      state.currentSameOriginal &&
      state.originalConnected &&
      state.activeSameOriginal &&
      state.runtimes.length === 0 &&
      !state.ariaPresent &&
      state.imeIdCount === 1,
    '等待失败安装释放 runtime/ARIA 槽位并保留页面 IME'
  );
  if (
    failedState.currentId !== initial.pageId ||
    failedState.currentOwner !== initial.pageOwner ||
    failedState.currentPageOwned !== initial.pageOwned ||
    failedState.clipboard !== initial.clipboard
  ) {
    throw new Error(
      `失败安装改写了页面 IME 所有权或剪贴板：${JSON.stringify({
        initial,
        failedState,
      })}`
    );
  }
  if (failedState.treeAvailable || !/尚未启动|runtime/i.test(failedState.treeError)) {
    throw new Error(
      `失败安装仍暴露语义树或没有明确拒绝：${JSON.stringify(failedState)}`
    );
  }

  const removal = await evaluate(
    send,
    `(() => {
      const original = window.__y901ImeImpostorOriginal;
      if (!original) {
        return { ok: false, error: 'original missing' };
      }
      original.remove();
      return {
        ok: true,
        connectedAfterRemove: original.isConnected,
        idAfterRemove: original.id || '',
        ownerAfterRemove:
          original.getAttribute('data-y901-ime-owner') || '',
        activeId: document.activeElement?.id || ''
      };
    })()`
  );
  if (!removal?.ok || removal.connectedAfterRemove) {
    throw new Error(`删除页面 IME 抢占节点失败：${JSON.stringify(removal)}`);
  }

  const retry = await startImeImpostor(send);
  if (retry?.phase !== 'ready' || !retry.ok) {
    throw new Error(
      `删除抢占节点后同一实例重试失败：${JSON.stringify(retry)}`
    );
  }
  const recovered = await waitForImeImpostorState(
    send,
    (state) =>
      !state.currentSameOriginal &&
      state.currentPresent &&
      state.currentConnected &&
      state.currentId === 'y901-ime' &&
      state.currentOwner !== '' &&
      state.currentOwner !== initial.pageOwner &&
      state.runtimes.length === 1 &&
      state.ariaPresent &&
      state.ariaNodeCount > 0 &&
      state.treeAvailable,
    '等待同一实例重试成功并发布新 IME/ARIA'
  );
  if (
    recovered.runtimes[0]?.runtimeId !== 'default' ||
    recovered.runtimes[0]?.canvasId !== 'y901-canvas' ||
    recovered.originalConnected ||
    recovered.originalId !== initial.pageId ||
    recovered.originalOwner !== initial.pageOwner ||
    recovered.clipboard !== initial.clipboard
  ) {
    throw new Error(
      `重试后的 runtime/旧节点/剪贴板状态不对：${JSON.stringify({
        initial,
        recovered,
      })}`
    );
  }

  const phoneId = 'form.phone.input';
  await waitForTree(
    send,
    (tree) => {
      const node = findNode(tree, phoneId);
      return node && node.rect && node.rect.w > 0 && node.rect.h > 0;
    },
    '等待重试后的表单电话输入完成布局'
  );
  const phoneBefore = await waitForTextInput(
    send,
    phoneId,
    () => true,
    '读取重试后的电话初始文本'
  );
  await focusTextInput(send, phoneId);
  const active = await waitForImeImpostorState(
    send,
    (state) =>
      state.activeSameCurrent &&
      !state.activeSameOriginal &&
      state.currentOwner !== initial.pageOwner,
    '等待真实焦点进入重试后的新 IME'
  );
  await dispatchKey(send, {
    key: '7',
    code: 'Digit7',
    virtualKeyCode: 55,
    text: '7',
  });
  const phoneTyped = await waitForTextInput(
    send,
    phoneId,
    (input) => input.text === `${phoneBefore.text}7`,
    '等待真实键盘输入进入重试后的 TextInput'
  );
  const surface = await waitForA11ySurface(
    send,
    (candidate) =>
      candidate.dom.count > 0 &&
      candidate.dom.activeId === 'y901-ime' &&
      candidate.dom.ime?.proxyId === phoneId,
    '等待重试后的 ARIA 焦点代理同步'
  );
  const finalState = await readImeImpostorState(send);

  return {
    fixture: ready,
    initial,
    firstStart,
    failedState: {
      ...failedState,
      oldNodePreserved: failedState.currentSameOriginal,
      runtimeCount: failedState.runtimes.length,
      ariaPresent: failedState.ariaPresent,
      treeAvailable: failedState.treeAvailable,
      treeError: failedState.treeError,
    },
    removal,
    retry,
    recovered: {
      ...recovered,
      runtimeCount: recovered.runtimes.length,
      oldNodeConnected: recovered.originalConnected,
      oldNodeId: recovered.originalId,
      oldNodeOwner: recovered.originalOwner,
    },
    typing: {
      before: phoneBefore.text,
      after: phoneTyped.text,
      activeId: active.activeId,
      activeSameCurrent: active.activeSameCurrent,
      owner: active.currentOwner,
    },
    final: {
      ...finalState,
      runtimeCount: finalState.runtimes.length,
      ariaProxyId: surface.dom.ime?.proxyId || '',
      ariaNodeCount: surface.dom.count,
    },
  };
}

async function runTabMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.count > 0 &&
      surface.dom.user &&
      surface.dom.password &&
      surface.dom.secretNote,
    '等待隐藏 ARIA 镜像发布'
  );

  const { click } = await focusTextInput(send, 'user-in');
  const initial = await waitForA11ySurface(
    send,
    (surface) => surface.dom.user?.focused === true,
    '等待 Tab 遍历起点 user-in 获得镜像焦点'
  );
  await evaluate(
    send,
    `(() => {
      window.__y901TabDiagnostics = [];
      const record = (phase) => (event) => {
        window.__y901TabDiagnostics.push({
          phase,
          type: event.type,
          key: event.key,
          code: event.code,
          shift: event.shiftKey,
          repeat: event.repeat,
          composing: event.isComposing,
          defaultPrevented: event.defaultPrevented,
          activeId: document.activeElement?.id || '',
          hasFocus: document.hasFocus(),
        });
      };
      window.__y901TabCapture = record('capture');
      window.__y901TabBubble = record('bubble');
      window.addEventListener('keydown', window.__y901TabCapture, true);
      window.addEventListener('keydown', window.__y901TabBubble, false);
      window.addEventListener('keyup', window.__y901TabBubble, false);
    })()`
  );

  async function readTabDiagnostics() {
    const events = await evaluate(
      send,
      `Array.isArray(window.__y901TabDiagnostics) ? window.__y901TabDiagnostics.slice() : []`
    );
    return {
      events,
      eventProbe: await readEventProbe(send).catch(() => null),
      activeId: await evaluate(
        send,
        `document.activeElement?.id || ''`
      ),
      hasFocus: await evaluate(send, `document.hasFocus()`),
    };
  }

  async function pressAndWait(shift, id, label, descriptionNeedle = '') {
    await dispatchTab(send, shift);
    let surface;
    try {
      surface = await waitForA11ySurface(
        send,
        (state) =>
          state.dom.focusedCount === 1 &&
          state.dom.focusedIds[0] === id &&
          String(state.dom.ime?.label ?? '') === label &&
          String(state.dom.ime?.description ?? '').includes(descriptionNeedle),
        `等待 ${shift ? 'Shift+Tab' : 'Tab'} 把焦点移到 ${id}`
      );
    } catch (error) {
      const diagnostics = await readTabDiagnostics();
      throw new Error(
        `${error.message}；Tab 诊断=${JSON.stringify(diagnostics)}`
      );
    }
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      id,
      shift,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      imeValue: surface.dom.ime?.value ?? '',
      secretLeakCount: surface.dom.secretLeakCount,
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  const password = await pressAndWait(
    false,
    'pass-in',
    '密码',
    '敏感内容已隐藏'
  );
  const port = await pressAndWait(false, 'port-in', '端口', '8080');
  const secret = await pressAndWait(
    false,
    'secret-note',
    '敏感备注',
    '敏感内容已隐藏'
  );
  const backToPort = await pressAndWait(true, 'port-in', '端口', '8080');

  return {
    click,
    initialFocus: initial.dom.focusedIds,
    initialActiveId: initial.dom.activeId,
    steps: [password, port, secret, backToPort],
  };
}

const TAB_EXIT_KNOWN_FOCUSABLE_IDS = new Set([
  'user-in',
  'pass-in',
  'port-in',
  'secret-note',
  'cancel',
  'save',
  'history',
]);

const TAB_EXIT_FOCUSABLE_ROLES = new Set([
  'text_input',
  'textarea',
  'button',
  'checkbox',
  'radio',
  'switch',
  'slider',
  'combobox',
  'listbox',
  'list_view',
  'tree',
  'tree_view',
  'table',
  'tab_list',
  'menu_bar',
  'date_picker',
  'number_input',
  'splitter',
  'scroll',
  'accordion',
]);

function walkTreeNodes(node, visit) {
  if (!node || typeof node !== 'object') return;
  visit(node);
  for (const child of Array.isArray(node.children) ? node.children : []) {
    walkTreeNodes(child, visit);
  }
  for (const popup of Array.isArray(node.popups) ? node.popups : []) {
    walkTreeNodes(popup, visit);
  }
}

function collectFocusedNodeIds(tree) {
  const ids = [];
  walkTreeNodes(tree, (node) => {
    if (node.focused === true) ids.push(String(node.id || ''));
  });
  return ids;
}

function collectFocusableTreeNodes(tree) {
  const nodes = [];
  walkTreeNodes(tree, (node) => {
    if (node.disabled === true) return;
    const id = String(node.id || '');
    const role = String(node.role || '');
    if (TAB_EXIT_KNOWN_FOCUSABLE_IDS.has(id) ||
        TAB_EXIT_FOCUSABLE_ROLES.has(role)) {
      nodes.push(node);
    }
  });
  return nodes;
}

async function readTabExitFocusState(send) {
  return evaluate(
    send,
    `(() => {
      const active = document.activeElement;
      const canvasId = window.__y901ProbeCanvasId || 'dev-canvas';
      const canvas = document.getElementById(canvasId);
      let tree = null;
      let treeError = '';
      try {
        tree = window.y901Dev && typeof window.y901Dev.tree === 'function'
          ? window.y901Dev.tree()
          : null;
      } catch (error) {
        treeError = String(error && (error.message || error));
      }
      const focusedIds = [];
      const walk = (node) => {
        if (!node || typeof node !== 'object') return;
        if (node.focused === true) focusedIds.push(String(node.id || ''));
        for (const child of Array.isArray(node.children) ? node.children : []) {
          walk(child);
        }
        for (const popup of Array.isArray(node.popups) ? node.popups : []) {
          walk(popup);
        }
      };
      walk(tree);
      return {
        activeId: String(active?.id || ''),
        activeTag: String(active?.tagName || ''),
        activeIsCanvas: Boolean(canvas && active === canvas),
        activeIsIme: Boolean(active && String(active.id || '').startsWith('y901-ime')),
        treeAvailable: Boolean(tree),
        treeError,
        // y901Dev.tree() 是 UiTree::snapshot_json()，没有顶层 focus 字段；
        // 焦点事实只在节点 focused 标志上。
        treeFocus: focusedIds.length === 1 ? focusedIds[0] : '',
        focusedIds,
        focusedCount: focusedIds.length
      };
    })()`
  );
}

async function waitForTabExitFocus(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readTabExitFocusState(send);
    if (last && predicate(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；最后一次焦点状态=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

function isCanvasExternalButton(state, expectedImeId) {
  return Boolean(
    state &&
    state.activeIsCanvas === false &&
    state.activeTag === 'BUTTON' &&
    state.activeId !== '' &&
    state.activeId !== expectedImeId &&
    state.activeId !== 'dev-canvas'
  );
}

async function waitForTabExitStep(
  send,
  previousId,
  expectedImeId,
  description
) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await readTabExitFocusState(send);
    const treeReady = last?.treeAvailable === true;
    const exited = Boolean(
      treeReady &&
      isCanvasExternalButton(last, expectedImeId) &&
      last.treeFocus === '' &&
      last.focusedCount === 0
    );
    const inside = Boolean(
      treeReady &&
      last.activeId === expectedImeId &&
      last.treeFocus !== '' &&
      last.treeFocus !== previousId &&
      last.focusedCount === 1 &&
      last.focusedIds.length === 1
    );
    if (inside || exited) return { ...last, inside, exited };
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；previousId=${previousId}；` +
      `最后一次焦点状态=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function dispatchNavigationKey(
  send,
  type,
  { key, code, virtualKeyCode, modifiers }
) {
  const common = {
    key,
    code,
    modifiers,
    windowsVirtualKeyCode: virtualKeyCode,
    nativeVirtualKeyCode: virtualKeyCode,
  };
  await send('Input.dispatchKeyEvent', { type, ...common });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...common });
}

async function readTabExitNavRecorder(send) {
  return evaluate(
    send,
    `(() => ({
      events: Array.isArray(window.__y901TabExitNav)
        ? window.__y901TabExitNav.slice()
        : [],
      popstateCount: Number(window.__y901TabExitPopstate || 0)
    }))()`
  );
}

async function sendTabExitNavWithFallback(send, spec, expectPopstate) {
  const before = await readTabExitNavRecorder(send);
  const injections = [];
  const matches = (entry) =>
    entry.key === spec.key &&
    (spec.key === 'ArrowLeft' ? entry.altKey === true : entry.ctrlKey === true);
  const readDelta = async () => {
    const current = await readTabExitNavRecorder(send);
    return {
      current,
      events: current.events.slice(before.events.length).filter(matches),
      popstateDelta: current.popstateCount - before.popstateCount,
    };
  };

  await dispatchNavigationKey(send, 'rawKeyDown', spec);
  injections.push('rawKeyDown');
  await sleep(100);
  let observed = await readDelta();
  const needsFallback = observed.events.length === 0
    ? (expectPopstate ? observed.popstateDelta < 1 : true)
    : (expectPopstate && observed.popstateDelta < 1);
  if (needsFallback) {
    // rawKeyDown 在部分 Chrome/平台组合下不会触发浏览器默认动作；改用
    // keyDown 重发同一物理键，仍由真实 CDP 输入路径完成验收。
    await dispatchNavigationKey(send, 'keyDown', spec);
    injections.push('keyDown');
    await sleep(100);
    observed = await readDelta();
  }

  return {
    injections,
    events: observed.events,
    popstateDelta: observed.popstateDelta,
    recorder: observed.current,
  };
}

async function runTabExitMode(send) {
  const deadline = Date.now() + timeoutMs;
  let state = null;
  let lastIssue = '';
  while (Date.now() < deadline) {
    state = await readDebugState(send);
    if (state?.ready && state?.snapshot?.tree?.nodeCount > 0) break;
    lastIssue = state?.error || state?.snapshot?.debug?.lastFrame?.error || '';
    await sleep(100);
  }
  if (!state?.ready || !state.snapshot) {
    throw new Error(
      `tab-exit 页面未就绪：${lastIssue || state?.title || 'unknown'}`
    );
  }
  const expectedImeId = String(state.snapshot.instance?.imeId || 'y901-ime');
  await evaluate(
    send,
    `(async () => {
      window.y901TreeProbe = () => JSON.stringify(window.y901Dev.tree());
      window.__y901ProbeCanvasId = 'dev-canvas';
      await window.y901Dev.refresh({ announce: false });
      return true;
    })()`
  );

  const initialTree = await waitForTree(
    send,
    (tree) => collectFocusableTreeNodes(tree).length >= 2,
    '等待 debug.html 语义树发布可聚焦控件'
  );
  const initialFocusables = collectFocusableTreeNodes(initialTree);
  const textInputs = initialFocusables.filter(
    (node) =>
      String(node.role || '') === 'text_input' &&
      node.disabled !== true &&
      node.rect &&
      Number(node.rect.w) > 0 &&
      Number(node.rect.h) > 0
  );
  const startNode =
    textInputs.find((node) => String(node.id || '') === 'user-in') ??
    textInputs[0] ??
    null;
  const startId = String(startNode?.id || '');
  if (!startId) {
    throw new Error(
      `找不到可点击的已知 TextInput 起点：${JSON.stringify(
        initialFocusables.map((node) => `${node.id}:${node.role}`)
      )}`
    );
  }

  await focusNode(send, startId);
  const clicked = await waitForTabExitFocus(
    send,
    (candidate) =>
      candidate.treeAvailable === true &&
      candidate.activeId === expectedImeId &&
      candidate.treeFocus === startId &&
      candidate.focusedCount === 1,
    `点击 ${startId} 后等待 IME 代理与树焦点同步`
  );

  const loopTree = await readTree(send);
  const focusables = collectFocusableTreeNodes(loopTree);
  const focusableOrder = focusables.map((node) => String(node.id || ''));
  const lastFocusableId = String(focusableOrder.at(-1) || '');
  if (focusables.length < 1 || !lastFocusableId) {
    throw new Error(
      `点击 ${startId} 后找不到可聚焦顺序：${JSON.stringify(focusableOrder)}`
    );
  }

  const maxTabs = focusables.length + 4;
  const tabPath = [];
  let lastInsideId = startId;
  let currentId = startId;
  let exitState = null;
  for (let index = 0; index < maxTabs; index++) {
    await dispatchTab(send, false);
    const step = await waitForTabExitStep(
      send,
      currentId,
      expectedImeId,
      `第 ${index + 1} 次 Tab 后等待树焦点前进或浏览器离开 Y901`
    );
    if (step.exited) {
      exitState = step;
      break;
    }
    const nextId = String(step.focusedIds[0] || step.treeFocus || '');
    if (!nextId || nextId === currentId) {
      throw new Error(
        `Tab 焦点没有前进：current=${currentId} next=${nextId}`
      );
    }
    tabPath.push(nextId);
    lastInsideId = nextId;
    currentId = nextId;
  }
  if (!exitState) {
    throw new Error(
      `Tab 在边界回绕，未离开 canvas；` +
        `start=${startId} path=${JSON.stringify(tabPath)} ` +
        `focusables=${JSON.stringify(focusableOrder)}`
    );
  }
  if (!isCanvasExternalButton(exitState, expectedImeId) ||
      exitState.focusedCount !== 0 ||
      exitState.treeFocus !== '') {
    throw new Error(
      `Tab 离开后焦点不在 canvas 外按钮：${JSON.stringify(exitState)}`
    );
  }
  if (tabPath.length < 1 ||
      tabPath.at(-1) !== lastInsideId ||
      lastInsideId !== lastFocusableId) {
    throw new Error(
      `Tab 退出前最后一项不匹配：path=${JSON.stringify(tabPath)} ` +
        `lastInside=${lastInsideId} lastFocusable=${lastFocusableId}`
    );
  }

  await dispatchTab(send, true);
  const reenterState = await waitForTabExitFocus(
    send,
    (candidate) =>
      candidate.treeAvailable === true &&
      candidate.activeId === expectedImeId &&
      candidate.treeFocus === '' &&
      candidate.focusedCount === 0,
    'Shift+Tab 应回到 IME 代理，且不恢复旧树焦点'
  );

  const treeAtReenter = await readTree(send);
  const reenterCandidates = collectFocusableTreeNodes(treeAtReenter);
  if (reenterCandidates.length < 2) {
    throw new Error(
      `重新进入后可聚焦控件不足：${JSON.stringify(
        reenterCandidates.map((node) => node.id)
      )}`
    );
  }
  const expectedFirst = String(reenterCandidates[0].id || '');
  const expectedSecond = String(reenterCandidates[1].id || '');
  if (!expectedFirst || !expectedSecond || expectedFirst === expectedSecond) {
    throw new Error(
      `重新进入后的 Tab 顺序无效：${expectedFirst}/${expectedSecond}`
    );
  }

  await dispatchTab(send, false);
  const firstState = await waitForTabExitFocus(
    send,
    (candidate) =>
      candidate.treeAvailable === true &&
      candidate.activeId === expectedImeId &&
      candidate.treeFocus === expectedFirst &&
      candidate.focusedCount === 1 &&
      candidate.focusedIds.length === 1 &&
      candidate.focusedIds[0] === expectedFirst,
    `Tab 应进入树顺序首项 ${expectedFirst}`
  );

  await dispatchTab(send, false);
  const secondState = await waitForTabExitFocus(
    send,
    (candidate) =>
      candidate.treeAvailable === true &&
      candidate.activeId === expectedImeId &&
      candidate.treeFocus === expectedSecond &&
      candidate.focusedCount === 1 &&
      candidate.focusedIds.length === 1 &&
      candidate.focusedIds[0] === expectedSecond,
    `第二次 Tab 应进入树顺序第二项 ${expectedSecond}`
  );
  if (firstState.activeId !== expectedImeId ||
      secondState.activeId !== expectedImeId) {
    throw new Error(
      `树内 Tab 时浏览器焦点离开了 IME 代理：` +
        `first=${firstState.activeId} second=${secondState.activeId}`
    );
  }

  const treeBeforeNav = await readTree(send);
  const focusedBeforeNav = collectFocusedNodeIds(treeBeforeNav);
  if (focusedBeforeNav.length !== 1 ||
      focusedBeforeNav[0] !== expectedSecond) {
    throw new Error(
      `导航键前树焦点不是 ${expectedSecond}：${JSON.stringify(
        focusedBeforeNav
      )}`
    );
  }
  const valueBeforeNav = String(
    findNode(treeBeforeNav, expectedSecond)?.value ?? ''
  );
  const beforeFocusState = await readTabExitFocusState(send);
  if (beforeFocusState.activeId !== expectedImeId) {
    throw new Error(
      `导航键前浏览器焦点不在 IME 代理：${beforeFocusState.activeId}`
    );
  }

  const setup = await evaluate(
    send,
    `(() => {
      if (typeof window.__y901TabExitCleanup === 'function') {
        window.__y901TabExitCleanup();
      }
      history.pushState({}, '', location.href);
      window.__y901TabExitNav = [];
      window.__y901TabExitPopstate = 0;
      const onKeyDown = (event) => {
        window.__y901TabExitNav.push({
          key: event.key,
          altKey: event.altKey,
          ctrlKey: event.ctrlKey,
          defaultPrevented: event.defaultPrevented,
          activeId: document.activeElement?.id || ''
        });
      };
      const onPopState = () => {
        window.__y901TabExitPopstate += 1;
      };
      window.addEventListener('keydown', onKeyDown, false);
      window.addEventListener('popstate', onPopState, false);
      window.__y901TabExitCleanup = () => {
        window.removeEventListener('keydown', onKeyDown, false);
        window.removeEventListener('popstate', onPopState, false);
      };
      return { href: location.href, popstate: window.__y901TabExitPopstate };
    })()`
  );
  await sleep(100);
  const hostKeyDownBefore = Number(
    await evaluate(send, `window.y901Dev.snapshot().hostEvents.keyDown`)
  );

  const altNav = await sendTabExitNavWithFallback(
    send,
    {
      key: 'ArrowLeft',
      code: 'ArrowLeft',
      virtualKeyCode: 37,
      modifiers: 1,
    },
    true
  );
  const ctrlNav = await sendTabExitNavWithFallback(
    send,
    {
      key: 'PageUp',
      code: 'PageUp',
      virtualKeyCode: 33,
      modifiers: 2,
    },
    false
  );
  await sleep(150);

  const recorder = await readTabExitNavRecorder(send);
  const altEvents = recorder.events.filter(
    (entry) => entry.key === 'ArrowLeft' && entry.altKey === true
  );
  const ctrlEvents = recorder.events.filter(
    (entry) => entry.key === 'PageUp' && entry.ctrlKey === true
  );
  const altEvent = altEvents.at(-1) ?? null;
  const ctrlEvent = ctrlEvents.at(-1) ?? null;
  if (!altEvent || !ctrlEvent) {
    throw new Error(
      `修饰导航键没有到达真实 DOM keydown：${JSON.stringify({
        events: recorder.events,
        alt: altNav,
        ctrl: ctrlNav,
      })}`
    );
  }
  if (altEvents.some((entry) => entry.defaultPrevented !== false) ||
      ctrlEvents.some((entry) => entry.defaultPrevented !== false)) {
    throw new Error(
      `修饰导航键被框架 preventDefault：${JSON.stringify({
        altEvents,
        ctrlEvents,
        altEvent,
        ctrlEvent,
      })}`
    );
  }
  if (recorder.popstateCount < 1) {
    throw new Error(
      `Alt+Left 没有触发浏览器 popstate：${JSON.stringify({
        popstateCount: recorder.popstateCount,
        alt: altNav,
        ctrl: ctrlNav,
      })}`
    );
  }

  const hostKeyDownAfter = Number(
    await evaluate(send, `window.y901Dev.snapshot().hostEvents.keyDown`)
  );
  const hostKeyDownDelta = hostKeyDownAfter - hostKeyDownBefore;

  const treeAfterNav = await readTree(send);
  const focusedAfterNav = collectFocusedNodeIds(treeAfterNav);
  const valueAfterNav = String(
    findNode(treeAfterNav, expectedSecond)?.value ?? ''
  );
  if (hostKeyDownDelta !== 0) {
    throw new Error(
      `修饰导航键进入了 UiTree：hostEvents.keyDown +${hostKeyDownDelta}`
    );
  }
  if (focusedAfterNav.length !== 1 ||
      focusedAfterNav[0] !== expectedSecond) {
    throw new Error(
      `修饰导航键改变了树焦点：before=${JSON.stringify(
        focusedBeforeNav
      )} after=${JSON.stringify(focusedAfterNav)}`
    );
  }
  if (valueAfterNav !== valueBeforeNav) {
    throw new Error(
      `修饰导航键改变了焦点值：before=${JSON.stringify(
        valueBeforeNav
      )} after=${JSON.stringify(valueAfterNav)}`
    );
  }

  // 同一次物理按住产生的 Tab KeyRepeat 必须持续推进 UiTree 焦点。
  const autoRepeatStartId = expectedSecond;
  const autoRepeatTargetId = 'save';
  const autoRepeatStartIndex = focusableOrder.indexOf(autoRepeatStartId);
  const autoRepeatTargetIndex = focusableOrder.indexOf(autoRepeatTargetId);
  if (autoRepeatTargetIndex < 0 ||
      autoRepeatTargetIndex !== focusableOrder.length - 2) {
    throw new Error(
      `autoRepeat Tab 目标 ${autoRepeatTargetId} 不是倒数第二项：` +
        `order=${JSON.stringify(focusableOrder)}`
    );
  }
  if (autoRepeatStartIndex < 0 ||
      autoRepeatTargetIndex <= autoRepeatStartIndex) {
    throw new Error(
      `autoRepeat Tab 起点 ${autoRepeatStartId} 不在目标之前：` +
        `order=${JSON.stringify(focusableOrder)}`
    );
  }
  const autoRepeatExpectedPath = focusableOrder.slice(
    autoRepeatStartIndex + 1,
    autoRepeatTargetIndex + 1
  );
  if (autoRepeatExpectedPath.length < 3) {
    throw new Error(
      `autoRepeat Tab 路径不足以验证连续重复：` +
        `path=${JSON.stringify(autoRepeatExpectedPath)}`
    );
  }
  const autoRepeatHostBefore = await evaluate(
    send,
    `(() => {
      const events = window.y901Dev.snapshot().hostEvents;
      return {
        keyDown: Number(events.keyDown),
        keyRepeat: Number(events.keyRepeat)
      };
    })()`
  );

  await dispatchTabEvent(send, 'rawKeyDown', false, false);
  const autoRepeatPath = [];
  const autoRepeatActiveIds = [];
  let autoRepeatPreviousId = autoRepeatStartId;
  for (let index = 0; index < autoRepeatExpectedPath.length; index++) {
    if (index > 0) {
      await dispatchTabEvent(send, 'rawKeyDown', false, true);
    }
    const step = await waitForTabExitStep(
      send,
      autoRepeatPreviousId,
      expectedImeId,
      `autoRepeat Tab 第 ${index + 1} 步应移动焦点`
    );
    if (step.exited) {
      throw new Error(
        `autoRepeat Tab 提前离开 canvas：` +
          `path=${JSON.stringify(autoRepeatPath)} state=${JSON.stringify(step)}`
      );
    }
    const nextId = String(step.focusedIds[0] || step.treeFocus || '');
    if (nextId !== autoRepeatExpectedPath[index]) {
      throw new Error(
        `autoRepeat Tab 焦点顺序不对：` +
          `expected=${autoRepeatExpectedPath[index]} actual=${nextId} ` +
          `path=${JSON.stringify(autoRepeatPath)}`
      );
    }
    if (step.activeId !== expectedImeId) {
      throw new Error(
        `autoRepeat Tab 时浏览器焦点离开 IME 代理：` +
          `${step.activeId} != ${expectedImeId}`
      );
    }
    autoRepeatPath.push(nextId);
    autoRepeatActiveIds.push(step.activeId);
    autoRepeatPreviousId = nextId;
  }
  await dispatchTabEvent(send, 'keyUp', false, false);

  const autoRepeatHostAfter = await evaluate(
    send,
    `(() => {
      const events = window.y901Dev.snapshot().hostEvents;
      return {
        keyDown: Number(events.keyDown),
        keyRepeat: Number(events.keyRepeat)
      };
    })()`
  );
  const autoRepeatHostKeyDownDelta =
    Number(autoRepeatHostAfter.keyDown) - Number(autoRepeatHostBefore.keyDown);
  const autoRepeatHostKeyRepeatDelta =
    Number(autoRepeatHostAfter.keyRepeat) -
    Number(autoRepeatHostBefore.keyRepeat);
  if (autoRepeatHostKeyDownDelta !== 1) {
    throw new Error(
      `autoRepeat Tab 首按未进入 Host：keyDown +${autoRepeatHostKeyDownDelta}`
    );
  }
  if (autoRepeatHostKeyRepeatDelta !== autoRepeatExpectedPath.length - 1) {
    throw new Error(
      `autoRepeat Tab 重复次数与焦点步进不一致：` +
        `keyRepeat +${autoRepeatHostKeyRepeatDelta} ` +
        `path=${JSON.stringify(autoRepeatExpectedPath)}`
    );
  }
  if (autoRepeatPreviousId !== autoRepeatTargetId) {
    throw new Error(
      `autoRepeat Tab 未到达 ${autoRepeatTargetId}：${autoRepeatPreviousId}`
    );
  }

  // 从倒数第二项连续快速发两次 Tab：第一下到末项，第二下必须直接离开，
  // 不能让已排队的第二次事件在下一帧把焦点回绕到首项。
  const rapidStartId = autoRepeatPreviousId;
  const rapidBefore = await readTabExitFocusState(send);
  if (rapidBefore.activeId !== expectedImeId ||
      rapidBefore.treeFocus !== rapidStartId ||
      rapidBefore.focusedCount !== 1) {
    throw new Error(
      `快速双 Tab 起点状态不对：${JSON.stringify(rapidBefore)}`
    );
  }
  const rapidDispatchStarted = Date.now();
  await dispatchTab(send, false);
  await dispatchTab(send, false);
  const rapidDispatchMs = Date.now() - rapidDispatchStarted;
  await waitForAnimationFrames(send, 2);
  const rapidAfter = await readTabExitFocusState(send);

  if (rapidAfter.activeId === expectedImeId && rapidAfter.treeFocus !== '') {
    throw new Error(
      `从 ${rapidStartId} 快速双击 Tab 回绕到 ${rapidAfter.treeFocus}：` +
        `${JSON.stringify(rapidAfter)} dispatchMs=${rapidDispatchMs}`
    );
  }
  if (!isCanvasExternalButton(rapidAfter, expectedImeId) ||
      rapidAfter.focusedCount !== 0 ||
      rapidAfter.treeFocus !== '') {
    throw new Error(
      `从 ${rapidStartId} 快速双击 Tab 未离开 canvas：` +
        `${JSON.stringify(rapidAfter)} dispatchMs=${rapidDispatchMs}`
    );
  }
  if (rapidAfter.activeId !== exitState.activeId) {
    throw new Error(
      `快速双击 Tab 退出目标错误：` +
        `${rapidAfter.activeId} != ${exitState.activeId}`
    );
  }

  return {
    mode: 'tab-exit',
    expectedImeId,
    targetId: startId,
    startId,
    clickActiveId: clicked.activeId,
    exitActiveId: exitState.activeId,
    exitActiveTag: exitState.activeTag,
    treeFocusAfterExit: exitState.treeFocus,
    treeFocusedCountAfterExit: exitState.focusedCount,
    treeFocusedIdsAfterExit: exitState.focusedIds,
    focusableOrder,
    lastFocusableId,
    tabPath,
    lastInsideId,
    reenterActiveId: reenterState.activeId,
    treeFocusAfterReenter: reenterState.treeFocus,
    treeFocusedCountAfterReenter: reenterState.focusedCount,
    firstId: firstState.focusedIds[0],
    secondId: secondState.focusedIds[0],
    treeFocusAfterFirst: firstState.treeFocus,
    treeFocusAfterSecond: secondState.treeFocus,
    navEvents: [altEvent, ctrlEvent],
    navInjection: {
      alt: altNav.injections,
      ctrl: ctrlNav.injections,
    },
    hostKeyDownBefore,
    hostKeyDownAfter,
    hostKeyDownDelta,
    popstateCount: recorder.popstateCount,
    treeFocusBeforeNav: focusedBeforeNav[0],
    treeFocusAfterNav: focusedAfterNav[0],
    valueBeforeNav,
    valueAfterNav,
    setupHref: setup.href,
    autoRepeatStartId,
    autoRepeatTargetId,
    autoRepeatPath,
    autoRepeatRepeatPath: autoRepeatPath.slice(1),
    autoRepeatActiveIds,
    autoRepeatHostKeyDownDelta,
    autoRepeatHostKeyRepeatDelta,
    rapidStartId,
    rapidDispatchMs,
    rapidExpectedExitActiveId: exitState.activeId,
    rapidExitActiveId: rapidAfter.activeId,
    rapidExitActiveTag: rapidAfter.activeTag,
    rapidTreeFocusAfterExit: rapidAfter.treeFocus,
    rapidTreeFocusedCountAfterExit: rapidAfter.focusedCount,
    rapidPass: true,
    pass: true,
  };
}

async function runTableMode(send) {
  await waitForA11ySurface(
    send,
    (surface) => surface.dom.history && surface.dom.historyActive,
    '等待表格进入隐藏 ARIA 镜像'
  );

  await focusTextInput(send, 'user-in');
  await waitForA11ySurface(
    send,
    (surface) => surface.dom.user?.focused === true,
    '等待表格键盘导航起点 user-in 获得焦点'
  );

  const expectedTabPath = [
    'pass-in',
    'port-in',
    'secret-note',
    'cancel',
    'save',
    'history',
  ];
  const tabPath = [];
  let current = 'user-in';
  for (let i = 0; i < expectedTabPath.length + 2 && current !== 'history'; i++) {
    const before = current;
    await dispatchTab(send, false);
    const next = await waitForA11ySurface(
      send,
      (surface) =>
        surface.dom.focusedCount === 1 &&
        surface.dom.focusedIds[0] !== before,
      `等待 Tab 从 ${before} 向前移动`
    );
    if (next.dom.activeId !== 'y901-ime') {
      throw new Error(
        `Tab 到 ${next.dom.focusedIds[0]} 时浏览器焦点离开了 IME 桥：` +
          `active=${next.dom.activeId}`
      );
    }
    current = next.dom.focusedIds[0];
    tabPath.push(current);
  }
  if ((tabPath.join(',')) !== expectedTabPath.join(',')) {
    throw new Error(
      `表格前焦点顺序不对：期望 ${expectedTabPath.join(',')}，实际 ${tabPath.join(',')}`
    );
  }

  async function waitForCell(targetId, cellLabel, description) {
    return waitForA11ySurface(
      send,
      (surface) =>
        surface.dom.history?.focused === true &&
        surface.dom.historyActive?.targetId === targetId &&
        surface.dom.historyActive?.valid === true &&
        surface.dom.historyActive?.label === cellLabel &&
        surface.dom.focusedCount === 1 &&
        surface.dom.focusedIds[0] === 'history' &&
        String(surface.dom.ime?.label ?? '') === '连接历史' &&
        String(surface.dom.ime?.description ?? '').includes(
          `当前单元格：${cellLabel}`
        ) &&
        surface.axActiveDescendant?.relatedNodes?.[0]?.idref === targetId,
      description
    );
  }

  async function snapshot(surface, key = '') {
    const tree = await readTree(send);
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      targetId: surface.dom.historyActive.targetId,
      cellLabel: surface.dom.historyActive.label,
      role: surface.dom.historyActive.role,
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      proxyId: surface.dom.ime?.proxyId ?? '',
      historyValue: String(findNode(tree, 'history')?.value ?? ''),
      axTargetId:
        surface.axActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axTargetRole:
        surface.axActiveDescendant?.relatedNodes?.[0]?.role ?? '',
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  const initial = await waitForCell(
    'y901-a11y-history_u23_r0c0',
    '2026-11-14 10:32',
    '等待表格初始活动单元格 r0c0'
  );
  const steps = [await snapshot(initial, 'initial')];

  async function pressAndWait(
    key,
    code,
    virtualKeyCode,
    targetId,
    cellLabel,
    description
  ) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const surface = await waitForCell(targetId, cellLabel, description);
    steps.push(await snapshot(surface, key));
  }

  await pressAndWait(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-history_u23_r0c1',
    '成功',
    '等待 ArrowRight 把活动单元格移到第 2 列'
  );
  await pressAndWait(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-history_u23_r1c1',
    '失败',
    '等待 ArrowDown 把活动行移到第 2 行'
  );
  await pressAndWait(
    'Home',
    'Home',
    36,
    'y901-a11y-history_u23_r0c1',
    '成功',
    '等待 Home 回到第一行'
  );
  await pressAndWait(
    'End',
    'End',
    35,
    'y901-a11y-history_u23_r2c1',
    '成功',
    '等待 End 移到最后一行的第 2 列'
  );

  return {
    tabPath,
    steps,
  };
}

async function runCollectionsMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.files &&
      surface.dom.tasks &&
      surface.dom.ime &&
      surface.dom.treeItemCount === 4 &&
      surface.dom.listItemCount === 4,
    '等待 TreeView / ListView 进入隐藏 ARIA 镜像'
  );

  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  await dispatchClick(
    send,
    canvas.left + 4 / canvas.dpr,
    canvas.top + 4 / canvas.dpr
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  async function snapshot(surface, key, area) {
    const tree = await readTree(send);
    const active = area === 'files' ? surface.dom.filesActive : surface.dom.tasksActive;
    const axActive =
      area === 'files'
        ? surface.axFilesActiveDescendant
        : surface.axTasksActiveDescendant;
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      area,
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      targetId: active.targetId,
      label: active.label,
      role: active.role,
      proxyId: surface.dom.ime?.proxyId ?? '',
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      value: String(findNode(tree, area)?.value ?? ''),
      treeItemCount: surface.dom.treeItemCount,
      listItemCount: surface.dom.listItemCount,
      axTargetId: axActive?.relatedNodes?.[0]?.idref ?? '',
      axTargetRole: axActive?.relatedNodes?.[0]?.role ?? '',
      axTargetName: axActive?.relatedNodes?.[0]?.name ?? '',
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  const transitions = [];

  await dispatchTab(send, false);
  const treeFocused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.focusedCount === 1 &&
      surface.dom.focusedIds[0] === 'files' &&
      surface.dom.files?.label === '项目文件' &&
      surface.dom.filesActive?.targetId === '' &&
      String(surface.dom.ime?.label ?? '') === '项目文件' &&
      String(surface.dom.ime?.description ?? '').includes('树'),
    '等待 Tab 把焦点移到 TreeView'
  );
  transitions.push('Tab -> files');
  const treeSteps = [await snapshot(treeFocused, 'Tab', 'files')];

  async function pressTree(
    key,
    code,
    virtualKeyCode,
    targetId,
    label,
    description,
    itemCount = 4
  ) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const surface = await waitForA11ySurface(
      send,
      (state) =>
        state.dom.activeId === 'y901-ime' &&
        state.dom.focusedCount === 1 &&
        state.dom.focusedIds[0] === 'files' &&
        state.dom.filesActive?.targetId === targetId &&
        state.dom.filesActive?.valid === true &&
        state.dom.filesActive?.label === label &&
        state.dom.filesActive?.role === 'treeitem' &&
        state.dom.treeItemCount === itemCount &&
        String(state.dom.ime?.label ?? '') === '项目文件' &&
        String(state.dom.ime?.description ?? '').includes(
          `当前树节点：${label}`
        ) &&
        state.axFilesActiveDescendant?.relatedNodes?.[0]?.idref === targetId,
      description
    );
    treeSteps.push(await snapshot(surface, key, 'files'));
  }

  await pressTree(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 ArrowDown 选中第一个树节点'
  );
  await pressTree(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-files_u23_i1',
    'main.rs',
    '等待 ArrowDown 进入第一个子节点'
  );
  await pressTree(
    'ArrowUp',
    'ArrowUp',
    38,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 ArrowUp 回到父节点'
  );
  await pressTree(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-files_u23_i1',
    'main.rs',
    '等待 ArrowRight 进入展开节点的首个子项'
  );
  await pressTree(
    'ArrowLeft',
    'ArrowLeft',
    37,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 ArrowLeft 从子项回到父节点'
  );
  await pressTree(
    'ArrowLeft',
    'ArrowLeft',
    37,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 ArrowLeft 折叠父节点并只导出 2 个可见树项',
    2
  );
  await pressTree(
    'End',
    'End',
    35,
    'y901-a11y-files_u23_i1',
    'README.md',
    '等待 End 选中折叠后最后一个可见树项',
    2
  );
  await pressTree(
    'Home',
    'Home',
    36,
    'y901-a11y-files_u23_i0',
    'src',
    '等待 Home 回到第一个可见树项',
    2
  );

  // **ARIA 默认激活扩展**：浏览器没有独立 expand/collapse 事件，读屏器对
  // treeitem 的默认动作仍会落到 DOM click。隐藏镜像必须把这一次 click 同时
  // 翻译成"选择 + 当前展开状态的反向切换"，且焦点不能离开 IME 桥。
  const collapsedTree = await waitForA11ySurface(
    send,
    (surface) => {
      const src = surface.dom.treeItems.find((item) => item.id === 'files#i0');
      return (
        surface.dom.treeItemCount === 2 &&
        src?.expanded === 'false' &&
        String(src?.actions ?? '').split(/\s+/).includes('expand')
      );
    },
    '等待 ARIA treeitem 暴露折叠状态与 expand 动作'
  );
  const ariaTreeTarget = await evaluate(
    send,
    `(() => {
      const root = document.getElementById('y901-a11y');
      const node = root?.querySelector('[data-y901-id="files#i0"]');
      if (!node) return { found: false };
      const out = {
        found: true,
        id: node.getAttribute('data-y901-id') || '',
        domId: node.id || '',
        role: node.getAttribute('role') || '',
        expanded: node.getAttribute('aria-expanded') || '',
        actions: node.getAttribute('data-y901-actions') || '',
        activeIdBefore: document.activeElement?.id || '',
      };
      node.click();
      return out;
    })()`
  );
  if (!ariaTreeTarget?.found) {
    throw new Error('隐藏 ARIA 镜像里找不到折叠的 src treeitem');
  }
  const expandedTree = await waitForA11ySurface(
    send,
    (surface) => {
      const src = surface.dom.treeItems.find((item) => item.id === 'files#i0');
      return (
        surface.dom.activeId === 'y901-ime' &&
        surface.dom.focusedCount === 1 &&
        surface.dom.focusedIds[0] === 'files' &&
        surface.dom.treeItemCount === 4 &&
        surface.dom.filesActive?.targetId === 'y901-a11y-files_u23_i0' &&
        src?.expanded === 'true' &&
        String(src?.actions ?? '').split(/\s+/).includes('collapse')
      );
    },
    '等待 ARIA treeitem 激活后展开并保持 IME 焦点'
  );
  await evaluate(
    send,
    `(() => {
      const node = document
        .getElementById('y901-a11y')
        ?.querySelector('[data-y901-id="files#i0"]');
      node?.click();
    })()`
  );
  const collapsedAgain = await waitForA11ySurface(
    send,
    (surface) => {
      const src = surface.dom.treeItems.find((item) => item.id === 'files#i0');
      return (
        surface.dom.activeId === 'y901-ime' &&
        surface.dom.focusedCount === 1 &&
        surface.dom.focusedIds[0] === 'files' &&
        surface.dom.treeItemCount === 2 &&
        src?.expanded === 'false'
      );
    },
    '等待 ARIA treeitem 再次激活后折叠并保持 IME 焦点'
  );
  const treeAriaToggle = {
    id: ariaTreeTarget.id,
    domId: ariaTreeTarget.domId,
    role: ariaTreeTarget.role,
    actionsBefore: ariaTreeTarget.actions,
    expandedBefore: ariaTreeTarget.expanded,
    activeIdBefore: ariaTreeTarget.activeIdBefore,
    expandedAfterExpand: expandedTree.dom.treeItems.find(
      (item) => item.id === 'files#i0'
    )?.expanded,
    actionsAfterExpand: expandedTree.dom.treeItems.find(
      (item) => item.id === 'files#i0'
    )?.actions,
    itemsAfterExpand: expandedTree.dom.treeItemCount,
    activeIdAfterExpand: expandedTree.dom.activeId,
    focusedIdsAfterExpand: expandedTree.dom.focusedIds,
    expandedAfterCollapse: collapsedAgain.dom.treeItems.find(
      (item) => item.id === 'files#i0'
    )?.expanded,
    itemsAfterCollapse: collapsedAgain.dom.treeItemCount,
    activeIdAfterCollapse: collapsedAgain.dom.activeId,
    focusedIdsAfterCollapse: collapsedAgain.dom.focusedIds,
  };

  await dispatchTab(send, false);
  const listFocused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.focusedCount === 1 &&
      surface.dom.focusedIds[0] === 'tasks' &&
      surface.dom.tasks?.label === '最近任务' &&
      surface.dom.tasksActive?.targetId === '' &&
      String(surface.dom.ime?.label ?? '') === '最近任务' &&
      String(surface.dom.ime?.description ?? '').includes('列表'),
    '等待 Tab 把焦点从 TreeView 移到 ListView'
  );
  transitions.push('Tab -> tasks');
  const listSteps = [await snapshot(listFocused, 'Tab', 'tasks')];

  async function pressList(
    key,
    code,
    virtualKeyCode,
    targetId,
    label,
    description
  ) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const surface = await waitForA11ySurface(
      send,
      (state) =>
        state.dom.activeId === 'y901-ime' &&
        state.dom.focusedCount === 1 &&
        state.dom.focusedIds[0] === 'tasks' &&
        state.dom.tasksActive?.targetId === targetId &&
        state.dom.tasksActive?.valid === true &&
        state.dom.tasksActive?.label === label &&
        state.dom.tasksActive?.role === 'listitem' &&
        String(state.dom.ime?.label ?? '') === '最近任务' &&
        String(state.dom.ime?.description ?? '').includes(
          `当前列表项：${label}`
        ) &&
        state.axTasksActiveDescendant?.relatedNodes?.[0]?.idref === targetId,
      description
    );
    listSteps.push(await snapshot(surface, key, 'tasks'));
  }

  await pressList(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-tasks_u23_item0',
    '构建成功',
    '等待 ArrowDown 选中列表第 1 项'
  );
  await pressList(
    'ArrowDown',
    'ArrowDown',
    40,
    'y901-a11y-tasks_u23_item1',
    '运行测试',
    '等待 ArrowDown 移到列表第 2 项'
  );
  await pressList(
    'End',
    'End',
    35,
    'y901-a11y-tasks_u23_item3',
    '清理缓存',
    '等待 End 移到列表最后一项'
  );
  await pressList(
    'Home',
    'Home',
    36,
    'y901-a11y-tasks_u23_item0',
    '构建成功',
    '等待 Home 回到列表第一项'
  );

  return {
    transitions,
    treeAriaToggle,
    treeSteps,
    listSteps,
  };
}

async function runTabsMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.views &&
      surface.dom.ime &&
      surface.dom.tabCount === 3 &&
      surface.dom.viewsActive?.targetId === 'y901-a11y-views_u23_tab0' &&
      surface.dom.viewsActive?.role === 'tab',
    '等待 Tabs 进入隐藏 ARIA 镜像'
  );

  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  await dispatchClick(
    send,
    canvas.left + 4 / canvas.dpr,
    canvas.top + 4 / canvas.dpr
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  async function snapshot(surface, key) {
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      targetId: surface.dom.viewsActive?.targetId ?? '',
      label: surface.dom.viewsActive?.label ?? '',
      role: surface.dom.viewsActive?.role ?? '',
      tabCount: surface.dom.tabCount,
      proxyId: surface.dom.ime?.proxyId ?? '',
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      axTargetId: surface.axViewsActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axTargetRole:
        surface.axViewsActiveDescendant?.relatedNodes?.[0]?.role ?? '',
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  await dispatchTab(send, false);
  const initial = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.focusedCount === 1 &&
      surface.dom.focusedIds[0] === 'views' &&
      surface.dom.views?.label === '工作区视图' &&
      surface.dom.viewsActive?.targetId === 'y901-a11y-views_u23_tab0' &&
      surface.dom.viewsActive?.role === 'tab' &&
      surface.dom.viewsActive?.label === '概览' &&
      String(surface.dom.ime?.label ?? '') === '工作区视图' &&
      String(surface.dom.ime?.description ?? '').includes(
        '标签栏；当前标签页：概览'
      ) &&
      surface.axViewsActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-views_u23_tab0',
    '等待 Tab 把焦点移到 Tabs'
  );
  const steps = [await snapshot(initial, 'Tab')];

  async function pressTabs(
    key,
    code,
    virtualKeyCode,
    targetId,
    label,
    description
  ) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const surface = await waitForA11ySurface(
      send,
      (state) =>
        state.dom.activeId === 'y901-ime' &&
        state.dom.focusedCount === 1 &&
        state.dom.focusedIds[0] === 'views' &&
        state.dom.viewsActive?.targetId === targetId &&
        state.dom.viewsActive?.valid === true &&
        state.dom.viewsActive?.label === label &&
        state.dom.viewsActive?.role === 'tab' &&
        String(state.dom.ime?.label ?? '') === '工作区视图' &&
        String(state.dom.ime?.description ?? '').includes(
          `当前标签页：${label}`
        ) &&
        state.axViewsActiveDescendant?.relatedNodes?.[0]?.idref === targetId,
      description
    );
    steps.push(await snapshot(surface, key));
  }

  await pressTabs(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-views_u23_tab1',
    '活动',
    '等待 ArrowRight 选中第二个标签'
  );
  await pressTabs(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-views_u23_tab2',
    '设置',
    '等待 ArrowRight 选中第三个标签'
  );
  await pressTabs(
    'End',
    'End',
    35,
    'y901-a11y-views_u23_tab2',
    '设置',
    '等待 End 停在最后一个标签'
  );
  await pressTabs(
    'Home',
    'Home',
    36,
    'y901-a11y-views_u23_tab0',
    '概览',
    '等待 Home 回到第一个标签'
  );
  await pressTabs(
    'ArrowLeft',
    'ArrowLeft',
    37,
    'y901-a11y-views_u23_tab2',
    '设置',
    '等待 ArrowLeft 从第一个标签回绕到最后一个'
  );
  await pressTabs(
    'ArrowRight',
    'ArrowRight',
    39,
    'y901-a11y-views_u23_tab0',
    '概览',
    '等待 ArrowRight 从最后一个标签回绕到第一个'
  );

  const treeAction = await evaluate(
    send,
    `(() => {
      const report = (args) =>
        JSON.parse(window.y901TreeAction('views', 'select', args));
      const read = () => {
        const tree = JSON.parse(window.y901TreeProbe());
        const find = (node, id) => {
          if (!node || typeof node !== 'object') return null;
          if (node.id === id) return node;
          for (const child of Array.isArray(node.children) ? node.children : []) {
            const hit = find(child, id);
            if (hit) return hit;
          }
          return null;
        };
        const node = find(tree, 'views');
        return {
          selected: String(node?.props?.selected ?? ''),
          value: String(node?.value ?? ''),
          hasIndex: Array.isArray(node?.actions) &&
            node.actions.some(
              (action) => action.name === 'select' && action.arg === 'index'
            ),
        };
      };
      const before = read();
      const missing = report('null');
      const afterMissing = read();
      const invalid = report('{"index":"1"}');
      const afterInvalid = read();
      const valid = report('{"index":1}');
      const afterValid = read();
      return {
        before,
        missing,
        afterMissing,
        invalid,
        afterInvalid,
        valid,
        afterValid,
      };
    })()`
  );
  const selectedSurface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.activeId === 'y901-ime' &&
      state.dom.focusedIds[0] === 'views' &&
      state.dom.viewsActive?.targetId === 'y901-a11y-views_u23_tab1' &&
      state.dom.viewsActive?.label === '活动' &&
      String(state.dom.ime?.description ?? '').includes(
        '标签栏；当前标签页：活动'
      ) &&
      state.axViewsActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-views_u23_tab1',
    '等待树动作 select(index=1) 切换页签并同步 ARIA'
  );
  treeAction.targetId = selectedSurface.dom.viewsActive?.targetId ?? '';
  treeAction.label = selectedSurface.dom.viewsActive?.label ?? '';
  treeAction.imeDescription = selectedSurface.dom.ime?.description ?? '';
  treeAction.axTargetId =
    selectedSurface.axViewsActiveDescendant?.relatedNodes?.[0]?.idref ?? '';

  return { steps, treeAction };
}

async function runA11yCompositeFocusMode(send) {
  const expectedIds = [
    'views',
    'views#tab1',
    'files',
    'files#i2',
    'tasks',
    'tasks#item2',
    'data-table',
    'data-table#r1c1',
    'data-table#hc0',
    'sections',
    'sections#header1',
    'sections#header2',
  ];
  const initial = await waitForA11ySurface(
    send,
    (surface) => {
      const known = new Set(surface.dom.details.map((node) => node.id));
      return (
        expectedIds.every((id) => known.has(id)) &&
        surface.dom.tabCount === 3 &&
        surface.dom.treeItemCount === 4 &&
        surface.dom.listItemCount === 4 &&
        surface.axRoleCounts.table === 1
      );
    },
    '等待 Tabs / TreeView / ListView / Table / Accordion 进入隐藏 ARIA 镜像'
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  const byId = (surface, id) =>
    surface.dom.details.find((node) => node.id === id) ?? null;
  const control = (surface, id) => {
    const node = byId(surface, id);
    return {
      focused: node?.focused === true,
      activeTargetId: node?.activeDescendantDataId ?? '',
      activeTargetRole: node?.activeDescendantRole ?? '',
      activeTargetLabel: node?.activeDescendantLabel ?? '',
      selected: node?.selected ?? '',
      expanded: node?.expanded ?? '',
      disabled: node?.disabled ?? '',
      sort: node?.sort ?? '',
    };
  };
  const item = (surface, id) => {
    const node = byId(surface, id);
    return node
      ? {
          role: node.role,
          label: node.label,
          selected: node.selected,
          expanded: node.expanded,
          disabled: node.disabled,
          sort: node.sort,
          actions: node.actions,
        }
      : null;
  };
  const axActiveFor = (surface, name) =>
    surface.axActiveDescendantEntries.find((entry) => entry.name === name)
      ?.activeDescendant ?? null;
  const axFocus = (surface) => {
    const node =
      surface.ax.find(
        (entry) => entry.focused === true && entry.role !== 'RootWebArea'
      ) ?? null;
    return node
      ? {
          role: node.role,
          name: node.name,
          value: node.value,
          description: node.description,
        }
      : null;
  };
  const snapshot = (surface, key) => ({
    key,
    activeId: surface.dom.activeId,
    focusedIds: surface.dom.focusedIds,
    focusedCount: surface.dom.focusedCount,
    proxy: surface.dom.ime
      ? {
          proxyId: surface.dom.ime.proxyId,
          label: surface.dom.ime.label,
          description: surface.dom.ime.description,
        }
      : null,
    tabs: control(surface, 'views'),
    tree: control(surface, 'files'),
    list: control(surface, 'tasks'),
    table: control(surface, 'data-table'),
    accordion: control(surface, 'sections'),
    tab1: item(surface, 'views#tab1'),
    treeItem2: item(surface, 'files#i2'),
    listItem2: item(surface, 'tasks#item2'),
    tableCell: item(surface, 'data-table#r1c1'),
    tableHeader: item(surface, 'data-table#hc0'),
    accordionHeader0: item(surface, 'sections#header0'),
    accordionHeader1: item(surface, 'sections#header1'),
    accordionHeader2: item(surface, 'sections#header2'),
    ax: {
      tabs: surface.axViewsActiveDescendant,
      tree: surface.axFilesActiveDescendant,
      list: surface.axTasksActiveDescendant,
      table: surface.axActiveDescendant,
      accordion: axActiveFor(surface, '帮助分组'),
      focus: axFocus(surface),
    },
  });
  async function clickVirtual(id) {
    const clicked = await evaluate(
      send,
      `(() => {
        const id = ${JSON.stringify(id)};
        const node = Array.from(
          document.querySelectorAll('#y901-a11y [data-y901-id]')
        ).find((entry) => entry.getAttribute('data-y901-id') === id);
        if (!node) throw new Error('缺少虚拟节点 ' + id);
        const out = {
          id,
          role: node.getAttribute('role') || '',
          label: node.getAttribute('aria-label') || '',
          disabled: node.getAttribute('aria-disabled') || '',
        };
        node.click();
        return out;
      })()`
    );
    return clicked;
  }
  function singleFocus(surface, id) {
    return (
      surface.dom.activeId === 'y901-ime' &&
      surface.dom.focusedCount === 1 &&
      surface.dom.focusedIds[0] === id
    );
  }

  const steps = [snapshot(initial, 'initial')];
  const clicked = {};

  clicked.tab = await clickVirtual('views#tab1');
  const tabs = await waitForA11ySurface(
    send,
    (surface) =>
      singleFocus(surface, 'views') &&
      control(surface, 'views').activeTargetId === 'views#tab1' &&
      item(surface, 'views#tab1')?.selected === 'true' &&
      surface.dom.ime?.proxyId === 'views' &&
      surface.dom.ime?.label === '工作区视图' &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前标签页：活动'
      ) &&
      surface.axViewsActiveDescendant?.relatedNodes?.[0]?.name === '活动' &&
      surface.axViewsActiveDescendant?.relatedNodes?.[0]?.role === 'tab',
    '等待 Tabs 虚拟页签激活后父标签栏持焦'
  );
  steps.push(snapshot(tabs, 'tab -> 活动'));

  clicked.tree = await clickVirtual('files#i2');
  const tree = await waitForA11ySurface(
    send,
    (surface) =>
      singleFocus(surface, 'files') &&
      control(surface, 'files').activeTargetId === 'files#i2' &&
      item(surface, 'files#i2')?.selected === 'true' &&
      surface.dom.ime?.proxyId === 'files' &&
      surface.dom.ime?.label === '项目文件' &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前树节点：lib.rs'
      ) &&
      surface.axFilesActiveDescendant?.relatedNodes?.[0]?.name === 'lib.rs',
    '等待 TreeView 虚拟项激活后父树持焦'
  );
  steps.push(snapshot(tree, 'tree -> lib.rs'));

  clicked.list = await clickVirtual('tasks#item2');
  const list = await waitForA11ySurface(
    send,
    (surface) =>
      singleFocus(surface, 'tasks') &&
      control(surface, 'tasks').activeTargetId === 'tasks#item2' &&
      item(surface, 'tasks#item2')?.selected === 'true' &&
      surface.dom.ime?.proxyId === 'tasks' &&
      surface.dom.ime?.label === '最近任务' &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前列表项：生成报告'
      ) &&
      surface.axTasksActiveDescendant?.relatedNodes?.[0]?.name === '生成报告',
    '等待 ListView 虚拟行激活后父列表持焦'
  );
  steps.push(snapshot(list, 'list -> 生成报告'));

  clicked.cell = await clickVirtual('data-table#r1c1');
  const cell = await waitForA11ySurface(
    send,
    (surface) =>
      singleFocus(surface, 'data-table') &&
      control(surface, 'data-table').activeTargetId ===
        'data-table#r1c1' &&
      control(surface, 'data-table').activeTargetRole === 'cell' &&
      control(surface, 'data-table').activeTargetLabel === '成功' &&
      surface.dom.ime?.proxyId === 'data-table' &&
      surface.dom.ime?.label === '任务表格' &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前单元格：成功'
      ) &&
      surface.axActiveDescendant?.relatedNodes?.[0]?.name === '成功',
    '等待 Table 虚拟单元格激活后表格持焦'
  );
  steps.push(snapshot(cell, 'table cell -> 成功'));

  // 先把焦点移到另一个控件，确保下一步表头断言真的覆盖“虚拟列头请求表格归焦”，
  // 而不是表格本来就已经持焦。
  await clickVirtual('views#tab0');
  await waitForA11ySurface(
    send,
    (surface) =>
      singleFocus(surface, 'views') &&
      control(surface, 'views').activeTargetId === 'views#tab0',
    '等待焦点从 Table 移到 Tabs 后再点击可排序列头'
  );
  clicked.header = await clickVirtual('data-table#hc0');
  const header = await waitForA11ySurface(
    send,
    (surface) =>
      singleFocus(surface, 'data-table') &&
      item(surface, 'data-table#hc0')?.sort === 'ascending' &&
      control(surface, 'data-table').activeTargetId ===
        'data-table#r1c0' &&
      control(surface, 'data-table').activeTargetLabel === '构建' &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前单元格：构建'
      ) &&
      surface.axActiveDescendant?.relatedNodes?.[0]?.name === '构建',
    '等待 Table 虚拟列标题排序后表格继续持焦'
  );
  steps.push(snapshot(header, 'table header -> ascending'));

  clicked.accordion = await clickVirtual('sections#header1');
  const accordion = await waitForA11ySurface(
    send,
    (surface) =>
      singleFocus(surface, 'sections') &&
      control(surface, 'sections').activeTargetId ===
        'sections#header1' &&
      item(surface, 'sections#header0')?.expanded === 'false' &&
      item(surface, 'sections#header1')?.expanded === 'true' &&
      surface.dom.ime?.proxyId === 'sections' &&
      surface.dom.ime?.label === '帮助分组' &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前按钮：高级'
      ) &&
      String(surface.dom.ime?.description ?? '').includes('已展开') &&
      axActiveFor(surface, '帮助分组')?.relatedNodes?.[0]?.name === '高级',
    '等待 Accordion 虚拟头部激活后手风琴持焦'
  );
  steps.push(snapshot(accordion, 'accordion -> 高级'));

  // 同样先把焦点移走，禁用手风琴节若错误地请求归焦，下面会直接失败。
  await clickVirtual('views#tab0');
  await waitForA11ySurface(
    send,
    (surface) =>
      singleFocus(surface, 'views') &&
      control(surface, 'views').activeTargetId === 'views#tab0',
    '等待焦点从 Accordion 移到 Tabs 后再点击禁用节'
  );
  clicked.disabled = await clickVirtual('sections#header2');
  if (clicked.disabled.disabled !== 'true') {
    throw new Error(
      `禁用手风琴头部未暴露 aria-disabled：${JSON.stringify(clicked.disabled)}`
    );
  }
  await sleep(300);
  const disabled = await readA11ySurface(send);
  if (
    !singleFocus(disabled, 'views') ||
    control(disabled, 'sections').activeTargetId !== 'sections#header1' ||
    item(disabled, 'sections#header2')?.expanded === 'true' ||
    control(disabled, 'sections').focused
  ) {
    throw new Error(
      `禁用手风琴头部抢走了焦点或改变了展开态：${JSON.stringify(
        snapshot(disabled, 'disabled no-op')
      )}`
    );
  }
  steps.push(snapshot(disabled, 'disabled no-op'));

  return {
    clicked,
    steps,
    axRoleCounts: initial.axRoleCounts,
  };
}

async function runA11yDatePickerMode(send) {
  const dueId = 'due';
  const lockedId = 'locked-date';
  const gridId = 'due-calendar';
  const dayId = (date) => `${gridId}#day-${date}`;
  const initial = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.dateDue?.role === 'combobox' &&
      surface.dom.dateDue?.label === '截止日期' &&
      surface.dom.dateDue?.value === '2026-12-13' &&
      surface.dom.dateDue?.expanded === 'false' &&
      surface.dom.dateDue?.hasPopup === 'grid' &&
      surface.dom.dateDue?.controls === '' &&
      String(surface.dom.dateDue?.actions ?? '').includes('select') &&
      String(surface.dom.dateDue?.actions ?? '').includes('expand') &&
      String(surface.dom.dateDue?.actions ?? '').includes('collapse') &&
      surface.dom.dateLocked?.role === 'combobox' &&
      surface.dom.dateLocked?.label === '锁定日期' &&
      surface.dom.dateLocked?.disabled === 'true' &&
      surface.dom.dateLocked?.hasPopup === 'grid' &&
      surface.dom.dateLocked?.controls === '' &&
      surface.dom.gridCount === 0 &&
      surface.axDateDue?.role === 'combobox' &&
      surface.axDateDue?.name === '截止日期' &&
      surface.axDateDue?.expanded === 'false' &&
      surface.axDateDue?.hasPopup === 'grid' &&
      surface.axDateLocked?.disabled === 'true' &&
      surface.axRoleCounts.grid === 0,
    '等待 DatePicker 折叠态进入隐藏 ARIA 镜像与 Chrome AXTree'
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  function snapshot(surface, key) {
    const control = (node) =>
      node
        ? {
            domId: node.domId,
            role: node.role,
            label: node.label,
            value: node.value,
            expanded: node.expanded,
            hasPopup: node.hasPopup,
            controls: node.controls,
            actions: node.actions,
            focused: node.focused,
            disabled: node.disabled,
          }
        : null;
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      focusedCount: surface.dom.focusedCount,
      due: control(surface.dom.dateDue),
      locked: control(surface.dom.dateLocked),
      calendar: control(surface.dom.dateCalendar),
      calendarActive: surface.dom.dateCalendarActive,
      prev: control(surface.dom.datePrev),
      next: control(surface.dom.dateNext),
      gridCount: surface.dom.gridCount,
      columnHeaderCount: surface.dom.columnHeaderCount,
      proxy: surface.dom.ime
        ? {
            proxyId: surface.dom.ime.proxyId,
            label: surface.dom.ime.label,
            description: surface.dom.ime.description,
          }
        : null,
      axDue: surface.axDateDue,
      axLocked: surface.axDateLocked,
      axGrid: surface.axDateGrid,
      axPrev: surface.axDatePrev,
      axNext: surface.axDateNext,
      axGridActive:
        surface.axDateGridActiveDescendant?.relatedNodes?.[0] ?? null,
    };
  }

  async function clickVirtual(id) {
    return evaluate(
      send,
      `(() => {
        const id = ${JSON.stringify(id)};
        const node = Array.from(
          document.querySelectorAll('#y901-a11y [data-y901-id]')
        ).find((entry) => entry.getAttribute('data-y901-id') === id);
        if (!node) throw new Error('缺少 DatePicker 虚拟节点 ' + id);
        const out = {
          id,
          role: node.getAttribute('role') || '',
          label: node.getAttribute('aria-label') || '',
          disabled: node.getAttribute('aria-disabled') || '',
        };
        node.click();
        return out;
      })()`
    );
  }

  const steps = [snapshot(initial, 'initial')];
  const clicked = {};

  clicked.due = await clickVirtual(dueId);
  const opened = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.dateDue?.expanded === 'true' &&
      surface.dom.dateDue?.hasPopup === 'grid' &&
      surface.dom.dateDue?.controls === surface.dom.dateCalendar?.domId &&
      surface.dom.gridCount === 1 &&
      surface.dom.dateCalendar?.role === 'grid' &&
      String(surface.dom.dateCalendar?.label ?? '').startsWith('截止日期') &&
      surface.dom.dateCalendarActive?.valid === true &&
      surface.dom.dateCalendarActive?.dataId === dayId('2026-12-13') &&
      surface.dom.dateCalendarActive?.role === 'gridcell' &&
      surface.dom.focusedIds.length === 1 &&
      surface.dom.focusedIds[0] === gridId &&
      surface.dom.ime?.proxyId === gridId &&
      String(surface.dom.ime?.description ?? '').includes('网格') &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前单元格：2026-12-13'
      ) &&
      surface.axDateGrid?.role === 'grid' &&
      surface.axDateDue?.hasPopup === 'grid' &&
      surface.axDateGridActiveDescendant?.relatedNodes?.[0]?.role ===
        'gridcell' &&
      surface.axDateGridActiveDescendant?.relatedNodes?.[0]?.name ===
        '2026-12-13',
    '等待 DatePicker 打开日历并聚焦活动日期格'
  );
  steps.push(snapshot(opened, 'open'));

  clicked.nextMonth = await clickVirtual(`${gridId}#nav-next`);
  const nextMonthButton = await waitForA11ySurface(
    send,
    (surface) =>
      String(surface.dom.dateCalendar?.label ?? '').includes('2027年01月') &&
      surface.dom.dateCalendarActive?.dataId === dayId('2027-01-13') &&
      surface.dom.dateDue?.value === '2026-12-13' &&
      surface.dom.dateDue?.expanded === 'true' &&
      surface.dom.focusedIds.length === 1 &&
      surface.dom.focusedIds[0] === gridId &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前单元格：2027-01-13'
      ) &&
      surface.axDateGridActiveDescendant?.relatedNodes?.[0]?.name ===
        '2027-01-13' &&
      surface.axDateNext?.role === 'button' &&
      surface.axDateNext?.name === '下个月',
    '等待下个月按钮切到 2027 年 1 月且不提交日期'
  );
  steps.push(snapshot(nextMonthButton, 'next month button -> 2027-01-13'));

  clicked.prevMonth = await clickVirtual(`${gridId}#nav-prev`);
  const previousMonthButton = await waitForA11ySurface(
    send,
    (surface) =>
      String(surface.dom.dateCalendar?.label ?? '').includes('2026年12月') &&
      surface.dom.dateCalendarActive?.dataId === dayId('2026-12-13') &&
      surface.dom.dateDue?.value === '2026-12-13' &&
      surface.dom.dateDue?.expanded === 'true' &&
      surface.dom.focusedIds.length === 1 &&
      surface.dom.focusedIds[0] === gridId &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前单元格：2026-12-13'
      ) &&
      surface.axDateGridActiveDescendant?.relatedNodes?.[0]?.name ===
        '2026-12-13' &&
      surface.axDatePrev?.role === 'button' &&
      surface.axDatePrev?.name === '上个月',
    '等待上个月按钮回到 2026 年 12 月且不提交日期'
  );
  steps.push(
    snapshot(previousMonthButton, 'previous month button -> 2026-12-13')
  );

  await dispatchKey(send, {
    key: 'ArrowRight',
    code: 'ArrowRight',
    virtualKeyCode: 39,
  });
  const right = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.dateCalendarActive?.dataId === dayId('2026-12-14') &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前单元格：2026-12-14'
      ) &&
      surface.axDateGridActiveDescendant?.relatedNodes?.[0]?.name ===
        '2026-12-14',
    '等待 ArrowRight 把活动日期从 13 日移到 14 日'
  );
  steps.push(snapshot(right, 'right -> 14'));

  await dispatchKey(send, {
    key: 'PageDown',
    code: 'PageDown',
    virtualKeyCode: 34,
  });
  const nextMonth = await waitForA11ySurface(
    send,
    (surface) =>
      String(surface.dom.dateCalendar?.label ?? '').includes('2027年01月') &&
      surface.dom.dateCalendarActive?.dataId === dayId('2027-01-14') &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前单元格：2027-01-14'
      ),
    '等待 PageDown 切到下个月并保留 14 日'
  );
  steps.push(snapshot(nextMonth, 'page down -> 2027-01-14'));

  clicked.disabledDay = await clickVirtual(dayId('2027-01-16'));
  if (clicked.disabledDay.disabled !== 'true') {
    throw new Error(
      `越界日期格未暴露 aria-disabled：${JSON.stringify(clicked.disabledDay)}`
    );
  }
  await sleep(300);
  const disabledDay = await readA11ySurface(send);
  if (
    disabledDay.dom.gridCount !== 1 ||
    disabledDay.dom.dateDue?.expanded !== 'true' ||
    disabledDay.dom.dateDue?.value !== '2026-12-13' ||
    disabledDay.dom.dateCalendarActive?.dataId !== dayId('2027-01-14') ||
    disabledDay.dom.focusedIds.length !== 1 ||
    disabledDay.dom.focusedIds[0] !== gridId
  ) {
    throw new Error(
      `越界日期格破坏了弹层/焦点/当前值：${JSON.stringify(
        snapshot(disabledDay, 'disabled day no-op')
      )}`
    );
  }
  steps.push(snapshot(disabledDay, 'disabled day no-op'));

  await dispatchKey(send, {
    key: 'PageUp',
    code: 'PageUp',
    virtualKeyCode: 33,
  });
  const previousMonth = await waitForA11ySurface(
    send,
    (surface) =>
      String(surface.dom.dateCalendar?.label ?? '').includes('2026年12月') &&
      surface.dom.dateCalendarActive?.dataId === dayId('2026-12-14'),
    '等待 PageUp 回到 2026 年 12 月'
  );
  steps.push(snapshot(previousMonth, 'page up -> 2026-12-14'));

  clicked.select = await clickVirtual(dayId('2026-12-20'));
  const selected = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.gridCount === 0 &&
      surface.dom.dateCalendar === null &&
      surface.dom.dateDue?.expanded === 'false' &&
      surface.dom.dateDue?.value === '2026-12-20' &&
      surface.dom.dateDue?.controls === '' &&
      surface.dom.focusedIds.length === 1 &&
      surface.dom.focusedIds[0] === dueId &&
      surface.dom.ime?.proxyId === dueId &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前值：2026-12-20'
      ) &&
      surface.axDateDue?.expanded === 'false' &&
      surface.axRoleCounts.grid === 0,
    '等待选择 2026-12-20 后关闭弹层并把焦点归还 DatePicker'
  );
  steps.push(snapshot(selected, 'select -> 2026-12-20'));

  clicked.reopen = await clickVirtual(dueId);
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.gridCount === 1 &&
      surface.dom.dateDue?.expanded === 'true' &&
      surface.dom.focusedIds[0] === gridId,
    '等待 DatePicker 再次打开日历'
  );
  clicked.collapse = await clickVirtual(dueId);
  const collapsed = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.gridCount === 0 &&
      surface.dom.dateDue?.expanded === 'false' &&
      surface.dom.dateDue?.value === '2026-12-20' &&
      surface.dom.dateDue?.controls === '' &&
      surface.dom.focusedIds.length === 1 &&
      surface.dom.focusedIds[0] === dueId &&
      surface.dom.ime?.proxyId === dueId,
    '等待展开态默认激活收起日历并把焦点归还 DatePicker'
  );
  steps.push(snapshot(collapsed, 'collapse -> DatePicker'));

  clicked.locked = await clickVirtual(lockedId);
  if (clicked.locked.disabled !== 'true') {
    throw new Error(
      `禁用 DatePicker 未暴露 aria-disabled：${JSON.stringify(clicked.locked)}`
    );
  }
  await sleep(300);
  const locked = await readA11ySurface(send);
  if (
    locked.dom.gridCount !== 0 ||
    locked.dom.dateLocked?.expanded !== 'false' ||
    locked.dom.focusedIds.length !== 1 ||
    locked.dom.focusedIds[0] !== dueId ||
    locked.dom.dateDue?.value !== '2026-12-20'
  ) {
    throw new Error(
      `禁用 DatePicker 打开了弹层或抢走了焦点：${JSON.stringify(
        snapshot(locked, 'locked no-op')
      )}`
    );
  }
  steps.push(snapshot(locked, 'locked no-op'));

  return {
    clicked,
    steps,
    axRoleCounts: initial.axRoleCounts,
  };
}

async function runA11yDockMode(send) {
  const initial = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.separatorCount === 3 &&
      surface.dom.dock?.role === 'group' &&
      surface.axSeparators.length === 3,
    '等待 Dock 的三条分隔条进入隐藏 ARIA 镜像'
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  function snapshot(surface, key) {
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      dockFocused: surface.dom.dock?.focused === true,
      dockActive: surface.dom.dockActive,
      separators: Array.isArray(surface.dom.separators)
        ? surface.dom.separators.map((separator) => ({
            id: separator.id,
            label: separator.label,
            orientation: separator.orientation,
            valueNow: separator.valueNow,
            valueText: separator.valueText,
            valueMin: separator.valueMin,
            valueMax: separator.valueMax,
            actions: separator.actions,
          }))
        : [],
      proxy: surface.dom.ime
        ? {
            proxyId: surface.dom.ime.proxyId,
            label: surface.dom.ime.label,
            description: surface.dom.ime.description,
            activeDescendant: surface.dom.ime.activeDescendant,
          }
        : null,
      axDockActive: surface.axDockActiveDescendant,
      axSeparators: surface.axSeparators,
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  async function clickSeparator(id) {
    await evaluate(
      send,
      `(() => {
        const id = ${JSON.stringify(id)};
        const el = Array.from(
          document.querySelectorAll('#y901-a11y [data-y901-id]')
        ).find((node) => node.getAttribute('data-y901-id') === id);
        if (!el) throw new Error('缺少分隔条 ' + id);
        el.click();
        return true;
      })()`
    );
  }

  const steps = [snapshot(initial, 'initial')];

  await clickSeparator('dock-demo#split-left');
  const left = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.dock?.focused === true &&
      surface.dom.dockActive?.targetId.endsWith('split-left') &&
      surface.dom.dockActive?.role === 'separator' &&
      surface.dom.ime?.proxyId === 'dock-demo' &&
      String(surface.dom.ime?.label ?? '') === '停靠区' &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前分隔条：左侧分隔条'
      ) &&
      String(surface.dom.ime?.description ?? '').includes('垂直') &&
      String(surface.dom.ime?.description ?? '').includes('当前值：200') &&
      surface.axDockActiveDescendant?.relatedNodes?.[0]?.name === '左侧分隔条',
    '等待左侧分隔条默认激活并聚焦 Dock'
  );
  steps.push(snapshot(left, 'click-left'));

  await dispatchKey(send, {
    key: 'ArrowRight',
    code: 'ArrowRight',
    virtualKeyCode: 39,
  });
  const leftStepped = await waitForA11ySurface(
    send,
    (surface) => {
      const separator = surface.dom.separators.find(
        (entry) => entry.id === 'dock-demo#split-left'
      );
      return (
        separator?.valueNow === '216' &&
        separator?.valueText === '216' &&
        String(surface.dom.ime?.description ?? '').includes('当前值：216')
      );
    },
    '等待 ArrowRight 把左侧分隔条从 200 调到 216'
  );
  steps.push(snapshot(leftStepped, 'left +16'));

  await clickSeparator('dock-demo#split-bottom');
  const bottom = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.dockActive?.targetId.endsWith('split-bottom') &&
      surface.dom.dockActive?.role === 'separator' &&
      String(surface.dom.ime?.description ?? '').includes(
        '当前分隔条：底部分隔条'
      ) &&
      String(surface.dom.ime?.description ?? '').includes('水平') &&
      String(surface.dom.ime?.description ?? '').includes('当前值：120') &&
      surface.axDockActiveDescendant?.relatedNodes?.[0]?.name === '底部分隔条',
    '等待底部分隔条成为活动后代'
  );
  steps.push(snapshot(bottom, 'click-bottom'));

  await dispatchKey(send, {
    key: 'ArrowUp',
    code: 'ArrowUp',
    virtualKeyCode: 38,
  });
  const bottomStepped = await waitForA11ySurface(
    send,
    (surface) => {
      const separator = surface.dom.separators.find(
        (entry) => entry.id === 'dock-demo#split-bottom'
      );
      return (
        separator?.valueNow === '136' &&
        separator?.valueText === '136' &&
        String(surface.dom.ime?.description ?? '').includes('当前值：136')
      );
    },
    '等待 ArrowUp 把底部分隔条从 120 调到 136'
  );
  steps.push(snapshot(bottomStepped, 'bottom +16'));

  return {
    steps,
    axSeparators: initial.axSeparators,
    axRoleCounts: initial.axRoleCounts,
  };
}

async function runA11ySplitMode(send) {
  const splitId = 'split-demo';
  const splitLabel = '编辑分栏';
  const initial = await waitForA11ySurface(
    send,
    (surface) => {
      const separator = surface.dom.separators.find(
        (entry) => entry.id === splitId
      );
      return (
        separator?.label === splitLabel &&
        separator?.orientation === 'vertical' &&
        separator?.valueNow === '0.28' &&
        separator?.valueText === '0.28' &&
        surface.axSeparators.some(
          (node) =>
            node.name === splitLabel &&
            ['separator', 'splitter'].includes(node.role) &&
            node.orientation === 'vertical'
        )
      );
    },
    '等待 SplitView 分隔条进入隐藏 ARIA 镜像与 Chrome AXTree'
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  function snapshot(surface, key) {
    const separator = surface.dom.separators.find(
      (entry) => entry.id === splitId
    );
    const axSeparator = surface.axSeparators.find(
      (node) => node.name === splitLabel
    );
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      separator: separator
        ? {
            id: separator.id,
            label: separator.label,
            orientation: separator.orientation,
            valueNow: separator.valueNow,
            valueText: separator.valueText,
            valueMin: separator.valueMin,
            valueMax: separator.valueMax,
            actions: separator.actions,
          }
        : null,
      proxy: surface.dom.ime
        ? {
            proxyId: surface.dom.ime.proxyId,
            label: surface.dom.ime.label,
            description: surface.dom.ime.description,
          }
        : null,
      axSeparator: axSeparator
        ? {
            role: axSeparator.role,
            name: axSeparator.name,
            value: axSeparator.value,
            orientation: axSeparator.orientation,
            valuetext: axSeparator.valuetext,
          }
        : null,
    };
  }

  const steps = [snapshot(initial, 'initial')];

  await evaluate(
    send,
    `(() => {
      const el = Array.from(
        document.querySelectorAll('#y901-a11y [data-y901-id]')
      ).find((node) => node.getAttribute('data-y901-id') === ${JSON.stringify(splitId)});
      if (!el) throw new Error('缺少 SplitView 分隔条 ${splitId}');
      el.click();
      return true;
    })()`
  );
  const focused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.focusedIds.length === 1 &&
      surface.dom.focusedIds[0] === splitId &&
      surface.dom.ime?.proxyId === splitId &&
      surface.dom.ime?.label === splitLabel &&
      String(surface.dom.ime?.description ?? '').includes('分隔条') &&
      String(surface.dom.ime?.description ?? '').includes('垂直') &&
      String(surface.dom.ime?.description ?? '').includes('当前值：0.28'),
    '等待 SplitView 默认激活并同步焦点代理'
  );
  steps.push(snapshot(focused, 'click'));

  await dispatchKey(send, {
    key: 'ArrowRight',
    code: 'ArrowRight',
    virtualKeyCode: 39,
  });
  const stepped = await waitForA11ySurface(
    send,
    (surface) => {
      const separator = surface.dom.separators.find(
        (entry) => entry.id === splitId
      );
      return (
        separator?.valueNow === '0.30' &&
        separator?.valueText === '0.30' &&
        String(surface.dom.ime?.description ?? '').includes('当前值：0.30')
      );
    },
    '等待 ArrowRight 把 SplitView 比例从 0.28 调到 0.30'
  );
  steps.push(snapshot(stepped, 'right +2%'));

  return {
    steps,
    axSeparators: initial.axSeparators,
    axRoleCounts: initial.axRoleCounts,
  };
}

async function runA11ySliderMode(send) {
  const sliderId = 'slider-demo';
  const sliderLabel = '音量';
  const initial = await waitForA11ySurface(
    send,
    (surface) => {
      const slider = surface.dom.slider;
      return (
        slider?.role === 'slider' &&
        slider?.label === sliderLabel &&
        slider?.orientation === 'horizontal' &&
        slider?.valueNow === '0.40' &&
        slider?.valueText === '0.40' &&
        surface.axSliders.some(
          (node) =>
            node.name === sliderLabel &&
            node.role === 'slider' &&
            node.orientation === 'horizontal'
        )
      );
    },
    '等待 Slider 进入隐藏 ARIA 镜像与 Chrome AXTree'
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  function snapshot(surface, key) {
    const slider = surface.dom.slider;
    const axSlider = surface.axSliders.find(
      (node) => node.name === sliderLabel
    );
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      slider: slider
        ? {
            id: sliderId,
            role: slider.role,
            label: slider.label,
            orientation: slider.orientation,
            value: slider.value,
            valueNow: slider.valueNow,
            valueText: slider.valueText,
            valueMin: slider.valueMin,
            valueMax: slider.valueMax,
            actions: slider.actions,
          }
        : null,
      proxy: surface.dom.ime
        ? {
            proxyId: surface.dom.ime.proxyId,
            label: surface.dom.ime.label,
            description: surface.dom.ime.description,
          }
        : null,
      axSlider: axSlider
        ? {
            role: axSlider.role,
            name: axSlider.name,
            value: axSlider.value,
            orientation: axSlider.orientation,
            valuetext: axSlider.valuetext,
          }
        : null,
    };
  }

  const steps = [snapshot(initial, 'initial')];

  await evaluate(
    send,
    `(() => {
      const el = Array.from(
        document.querySelectorAll('#y901-a11y [data-y901-id]')
      ).find((node) => node.getAttribute('data-y901-id') === ${JSON.stringify(sliderId)});
      if (!el) throw new Error('缺少 Slider ${sliderId}');
      el.click();
      return true;
    })()`
  );
  const focused = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.focusedIds.length === 1 &&
      surface.dom.focusedIds[0] === sliderId &&
      surface.dom.ime?.proxyId === sliderId &&
      surface.dom.ime?.label === sliderLabel &&
      String(surface.dom.ime?.description ?? '').includes('滑块') &&
      String(surface.dom.ime?.description ?? '').includes('水平') &&
      String(surface.dom.ime?.description ?? '').includes('当前值：0.40'),
    '等待 Slider 默认激活并同步焦点代理'
  );
  steps.push(snapshot(focused, 'click'));

  await dispatchKey(send, {
    key: 'ArrowRight',
    code: 'ArrowRight',
    virtualKeyCode: 39,
  });
  const stepped = await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.slider?.valueNow === '0.45' &&
      surface.dom.slider?.valueText === '0.45' &&
      String(surface.dom.ime?.description ?? '').includes('当前值：0.45'),
    '等待 ArrowRight 把 Slider 从 0.40 调到 0.45'
  );
  steps.push(snapshot(stepped, 'right +5%'));

  return {
    steps,
    axSliders: initial.axSliders,
    axRoleCounts: initial.axRoleCounts,
  };
}

async function runA11yTogglesMode(send) {
  const checkboxId = 'sync-check';
  const checkboxLabel = '启用同步';
  const switchId = 'auto-save-switch';
  const switchLabel = '自动保存';
  const groupId = 'update-channel';
  const groupLabel = '更新通道';
  const radioLabels = ['稳定版', '测试版', '每日构建'];

  const initial = await waitForA11ySurface(
    send,
    (surface) => {
      const checkbox = surface.dom.checkboxes.find(
        (entry) => entry.id === checkboxId
      );
      const toggle = surface.dom.switches.find(
        (entry) => entry.id === switchId
      );
      const radios = surface.dom.radios;
      const radioGroup = surface.dom.radioGroup;
      const axCheckbox = surface.axToggles.find(
        (node) => node.role === 'checkbox' && node.name === checkboxLabel
      );
      const axSwitch = surface.axToggles.find(
        (node) => node.role === 'switch' && node.name === switchLabel
      );
      const axRadios = surface.axToggles.filter(
        (node) => node.role === 'radio'
      );
      return (
        checkbox?.label === checkboxLabel &&
        checkbox?.checked === 'false' &&
        toggle?.label === switchLabel &&
        toggle?.checked === 'false' &&
        radioGroup?.role === 'radiogroup' &&
        radioGroup?.label === groupLabel &&
        surface.dom.radioGroupActive?.valid === true &&
        surface.dom.radioGroupActive?.targetId ===
          'y901-a11y-update-channel_u23_opt0' &&
        radios.length === radioLabels.length &&
        radioLabels.every((label, index) => radios[index]?.label === label) &&
        radios[0]?.checked === 'true' &&
        radios.slice(1).every((entry) => entry.checked === 'false') &&
        axCheckbox?.checked === 'false' &&
        axSwitch?.checked === 'false' &&
        axRadios.length === radioLabels.length &&
        radioLabels.every(
          (label, index) =>
            axRadios.find((node) => node.name === label)?.checked ===
            (index === 0 ? 'true' : 'false')
        )
      );
    },
    '等待 Checkbox / Switch / RadioGroup 进入隐藏 ARIA 镜像与 Chrome AXTree'
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  function snapshot(surface, key) {
    const checkbox = surface.dom.checkboxes.find(
      (entry) => entry.id === checkboxId
    );
    const toggle = surface.dom.switches.find(
      (entry) => entry.id === switchId
    );
    const radioGroup = surface.dom.radioGroup;
    const axNames = new Set([checkboxLabel, switchLabel, ...radioLabels]);
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      checkbox: checkbox
        ? {
            id: checkbox.id,
            role: checkbox.role,
            label: checkbox.label,
            checked: checkbox.checked,
            actions: checkbox.actions,
          }
        : null,
      switch: toggle
        ? {
            id: toggle.id,
            role: toggle.role,
            label: toggle.label,
            checked: toggle.checked,
            actions: toggle.actions,
          }
        : null,
      radioGroup: radioGroup
        ? {
            id: radioGroup.id,
            role: radioGroup.role,
            label: radioGroup.label,
          }
        : null,
      radioGroupActive: surface.dom.radioGroupActive,
      radios: surface.dom.radios.map((entry) => ({
        id: entry.id,
        label: entry.label,
        checked: entry.checked,
        actions: entry.actions,
      })),
      proxy: surface.dom.ime
        ? {
            proxyId: surface.dom.ime.proxyId,
            label: surface.dom.ime.label,
            description: surface.dom.ime.description,
          }
        : null,
      axToggles: surface.axToggles
        .filter((node) => axNames.has(node.name))
        .map((node) => ({
          role: node.role,
          name: node.name,
          checked: node.checked,
        })),
    };
  }

  const clickHidden = async (id) => {
    await evaluate(
      send,
      `(() => {
        const el = Array.from(
          document.querySelectorAll('#y901-a11y [data-y901-id]')
        ).find((node) => node.getAttribute('data-y901-id') === ${JSON.stringify(id)});
        if (!el) throw new Error('缺少无障碍节点 ${id}');
        el.click();
        return true;
      })()`
    );
  };

  const steps = [snapshot(initial, 'initial')];

  await clickHidden(checkboxId);
  const checkboxOn = await waitForA11ySurface(
    send,
    (surface) => {
      const checkbox = surface.dom.checkboxes.find(
        (entry) => entry.id === checkboxId
      );
      const axCheckbox = surface.axToggles.find(
        (node) => node.role === 'checkbox' && node.name === checkboxLabel
      );
      return (
        checkbox?.checked === 'true' &&
        axCheckbox?.checked === 'true' &&
        surface.dom.focusedIds.length === 1 &&
        surface.dom.focusedIds[0] === checkboxId &&
        surface.dom.ime?.proxyId === checkboxId &&
        surface.dom.ime?.label === checkboxLabel &&
        String(surface.dom.ime?.description ?? '').includes('复选框') &&
        String(surface.dom.ime?.description ?? '').includes('已勾选') &&
        !String(surface.dom.ime?.description ?? '').includes('当前值') &&
        !String(surface.dom.ime?.description ?? '').includes('true')
      );
    },
    '等待 Checkbox 默认激活后勾选并同步焦点代理'
  );
  steps.push(snapshot(checkboxOn, 'checkbox on'));

  await clickHidden(switchId);
  const switchOn = await waitForA11ySurface(
    send,
    (surface) => {
      const toggle = surface.dom.switches.find(
        (entry) => entry.id === switchId
      );
      const axSwitch = surface.axToggles.find(
        (node) => node.role === 'switch' && node.name === switchLabel
      );
      return (
        toggle?.checked === 'true' &&
        axSwitch?.checked === 'true' &&
        surface.dom.focusedIds.length === 1 &&
        surface.dom.focusedIds[0] === switchId &&
        surface.dom.ime?.proxyId === switchId &&
        surface.dom.ime?.label === switchLabel &&
        String(surface.dom.ime?.description ?? '').includes('开关') &&
        String(surface.dom.ime?.description ?? '').includes('已打开') &&
        !String(surface.dom.ime?.description ?? '').includes('当前值') &&
        !String(surface.dom.ime?.description ?? '').includes('on')
      );
    },
    '等待 Switch 默认激活后打开并同步焦点代理'
  );
  steps.push(snapshot(switchOn, 'switch on'));

  await clickHidden(`${groupId}#opt2`);
  const radioPicked = await waitForA11ySurface(
    send,
    (surface) => {
      const radios = surface.dom.radios;
      const axRadios = surface.axToggles.filter(
        (node) => node.role === 'radio'
      );
      return (
        radios[2]?.checked === 'true' &&
        radios[0]?.checked === 'false' &&
        surface.dom.radioGroupActive?.valid === true &&
        surface.dom.radioGroupActive?.targetId ===
          'y901-a11y-update-channel_u23_opt2' &&
        surface.dom.radioGroupActive?.label === '每日构建' &&
        surface.dom.focusedIds.length === 1 &&
        surface.dom.focusedIds[0] === groupId &&
        surface.dom.ime?.proxyId === groupId &&
        surface.dom.ime?.label === groupLabel &&
        String(surface.dom.ime?.description ?? '').includes('单选按钮组') &&
        String(surface.dom.ime?.description ?? '').includes(
          '当前单选按钮：每日构建'
        ) &&
        axRadios.find((node) => node.name === '每日构建')?.checked === 'true' &&
        axRadios.find((node) => node.name === '稳定版')?.checked === 'false'
      );
    },
    '等待 RadioGroup 虚拟单选项 click 映射为 select(2) 并同步活动后代'
  );
  steps.push(snapshot(radioPicked, 'radio -> daily'));

  return {
    steps,
    axToggles: initial.axToggles,
    axRoleCounts: initial.axRoleCounts,
  };
}

async function runCompositesMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.priority?.role === 'combobox' &&
      surface.dom.menuBar?.role === 'menubar' &&
      surface.dom.listboxCount === 0 &&
      surface.dom.menuCount === 0,
    '等待 ComboBox / MenuBar 进入隐藏 ARIA 镜像'
  );

  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  await dispatchClick(
    send,
    canvas.left + 4 / canvas.dpr,
    canvas.top + 4 / canvas.dpr
  );
  await evaluate(send, `document.getElementById('y901-ime')?.focus()`);

  function snapshot(surface, key) {
    const axFocus =
      surface.ax.find(
        (node) => node.focused === true && node.role !== 'RootWebArea'
      ) ?? null;
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      priorityRole: surface.dom.priority?.role ?? '',
      priorityLabel: surface.dom.priority?.label ?? '',
      priorityValue: surface.dom.priority?.value ?? '',
      priorityExpanded: surface.dom.priority?.expanded ?? '',
      priorityHasPopup: surface.dom.priority?.hasPopup ?? '',
      priorityControls: surface.dom.priority?.controls ?? '',
      priorityStatus: surface.dom.priorityStatus?.label ?? '',
      listDomId: surface.dom.priorityList?.domId ?? '',
      listRole: surface.dom.priorityList?.role ?? '',
      listLabel: surface.dom.priorityList?.label ?? '',
      listTargetId: surface.dom.priorityListActive?.targetId ?? '',
      listTargetLabel: surface.dom.priorityListActive?.label ?? '',
      listTargetRole: surface.dom.priorityListActive?.role ?? '',
      menuBarRole: surface.dom.menuBar?.role ?? '',
      menuBarLabel: surface.dom.menuBar?.label ?? '',
      menuBarTargetId: surface.dom.menuBarActive?.targetId ?? '',
      menuBarTargetLabel: surface.dom.menuBarActive?.label ?? '',
      menuBarTargetRole: surface.dom.menuBarActive?.role ?? '',
      menuBarTargetHasPopup: surface.dom.menuBarActive?.hasPopup ?? '',
      menuBarTargetControls: surface.dom.menuBarActive?.controls ?? '',
      menuPopupRole: surface.dom.menuPopup?.role ?? '',
      menuPopupDomId: surface.dom.menuPopup?.domId ?? '',
      menuPopupLabel: surface.dom.menuPopup?.label ?? '',
      menuTargetId: surface.dom.menuPopupActive?.targetId ?? '',
      menuTargetLabel: surface.dom.menuPopupActive?.label ?? '',
      menuTargetRole: surface.dom.menuPopupActive?.role ?? '',
      menuStatus: surface.dom.menuStatus?.label ?? '',
      listboxCount: surface.dom.listboxCount,
      optionCount: surface.dom.optionCount,
      menuCount: surface.dom.menuCount,
      menuitemCount: surface.dom.menuitemCount,
      proxyId: surface.dom.ime?.proxyId ?? '',
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      axPriorityTarget:
        surface.axPriorityActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axMenuBarTarget:
        surface.axMenuBarActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axMenuTarget:
        surface.axMenuActiveDescendant?.relatedNodes?.[0]?.idref ?? '',
      axFocus: axFocus
        ? {
            role: axFocus.role,
            name: axFocus.name,
            value: axFocus.value,
            description: axFocus.description,
          }
        : null,
    };
  }

  const steps = [];

  await dispatchTab(send, false);
  let surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.activeId === 'y901-ime' &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'priority' &&
      state.dom.priority?.role === 'combobox' &&
      state.dom.priority?.label === '优先级' &&
      state.dom.priority?.expanded === 'false' &&
      state.dom.priority?.hasPopup === 'listbox' &&
      state.dom.priority?.controls === '' &&
      String(state.dom.ime?.label ?? '') === '优先级' &&
      String(state.dom.ime?.description ?? '').includes('已折叠') &&
      String(state.dom.ime?.description ?? '').includes('当前值：请选择'),
    '等待 Tab 聚焦 ComboBox'
  );
  steps.push(snapshot(surface, 'Tab -> combo'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.activeId === 'y901-ime' &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'priority-list' &&
      state.dom.priority?.expanded === 'true' &&
      state.dom.priority?.hasPopup === 'listbox' &&
      state.dom.priority?.controls === state.dom.priorityList?.domId &&
      state.dom.priorityList?.role === 'listbox' &&
      state.dom.priorityList?.label === '优先级' &&
      state.dom.priorityListActive?.targetId ===
        'y901-a11y-priority-list_u23_opt0' &&
      state.dom.priorityListActive?.role === 'option' &&
      state.dom.priorityListActive?.label === '低' &&
      state.dom.optionCount === 3 &&
      String(state.dom.ime?.description ?? '').includes('当前选项：低') &&
      state.axPriorityActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-priority-list_u23_opt0',
    '等待 Enter 打开 listbox 并聚焦'
  );
  steps.push(snapshot(surface, 'Enter -> combo list'));

  async function pressList(key, code, virtualKeyCode, index, label) {
    await dispatchKey(send, { key, code, virtualKeyCode });
    const state = await waitForA11ySurface(
      send,
      (next) =>
        next.dom.focusedCount === 1 &&
        next.dom.focusedIds[0] === 'priority-list' &&
        next.dom.priorityListActive?.targetId ===
          `y901-a11y-priority-list_u23_opt${index}` &&
        next.dom.priorityListActive?.role === 'option' &&
        next.dom.priorityListActive?.label === label &&
        String(next.dom.ime?.description ?? '').includes(
          `当前选项：${label}`
        ) &&
        next.axPriorityActiveDescendant?.relatedNodes?.[0]?.idref ===
          `y901-a11y-priority-list_u23_opt${index}`,
      `等待弹层高亮移动到 ${label}`
    );
    steps.push(snapshot(state, `${key} -> ${label}`));
  }

  await pressList('ArrowDown', 'ArrowDown', 40, 1, '中');
  await pressList('ArrowDown', 'ArrowDown', 40, 2, '高');

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.listboxCount === 0 &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'priority' &&
      state.dom.priority?.expanded === 'false' &&
      state.dom.priority?.value === '高' &&
      state.dom.priority?.hasPopup === 'listbox' &&
      state.dom.priority?.controls === '' &&
      state.dom.priorityStatus?.label === '优先级：高' &&
      String(state.dom.ime?.description ?? '').includes('已折叠') &&
      String(state.dom.ime?.description ?? '').includes('当前值：高'),
    '等待 Enter 提交 ComboBox 选中项'
  );
  steps.push(snapshot(surface, 'Enter -> 高'));

  const ariaComboClicked = await evaluate(
    send,
    `(() => {
      const node = document
        .getElementById('y901-a11y')
        ?.querySelector('[data-y901-id="priority"]');
      if (!node) return false;
      node.click();
      return true;
    })()`
  );
  if (!ariaComboClicked) {
    throw new Error('隐藏 ARIA 镜像里找不到 priority combobox');
  }
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.activeId === 'y901-ime' &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'priority-list' &&
      state.dom.priority?.expanded === 'true' &&
      state.dom.priority?.hasPopup === 'listbox' &&
      state.dom.priority?.controls === state.dom.priorityList?.domId &&
      state.dom.priorityList?.role === 'listbox' &&
      state.dom.priorityListActive?.targetId ===
        'y901-a11y-priority-list_u23_opt2' &&
      state.dom.priorityListActive?.label === '高' &&
      state.dom.optionCount === 3,
    '等待 ARIA combobox 默认激活打开列表'
  );
  steps.push(snapshot(surface, 'ARIA click -> combo open'));

  await evaluate(
    send,
    `(() => {
      const node = document
        .getElementById('y901-a11y')
        ?.querySelector('[data-y901-id="priority"]');
      node?.click();
    })()`
  );
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.activeId === 'y901-ime' &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'priority' &&
      state.dom.priority?.expanded === 'false' &&
      state.dom.priority?.value === '高' &&
      state.dom.priority?.hasPopup === 'listbox' &&
      state.dom.priority?.controls === '' &&
      state.dom.listboxCount === 0 &&
      String(state.dom.ime?.description ?? '').includes('已折叠') &&
      String(state.dom.ime?.description ?? '').includes('当前值：高'),
    '等待已展开 combobox 的 ARIA 默认激活收起列表'
  );
  steps.push(snapshot(surface, 'ARIA click -> combo closed'));

  await dispatchTab(send, false);
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'app-menu' &&
      state.dom.menuBar?.role === 'menubar' &&
      state.dom.menuBar?.label === '应用菜单' &&
      state.dom.menuBarActive?.targetId === 'y901-a11y-app-menu_u23_item0' &&
      state.dom.menuBarActive?.role === 'menuitem' &&
      state.dom.menuBarActive?.label === '文件' &&
      state.dom.menuBarActive?.hasPopup === 'menu' &&
      state.dom.menuBarActive?.controls === '' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：文件') &&
      state.axMenuBarActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-app-menu_u23_item0',
    '等待 Tab 聚焦 MenuBar'
  );
  steps.push(snapshot(surface, 'Tab -> menubar'));

  await dispatchKey(send, {
    key: 'ArrowRight',
    code: 'ArrowRight',
    virtualKeyCode: 39,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.focusedIds[0] === 'app-menu' &&
      state.dom.menuBarActive?.targetId === 'y901-a11y-app-menu_u23_item1' &&
      state.dom.menuBarActive?.label === '编辑' &&
      state.dom.menuBarActive?.role === 'menuitem' &&
      state.dom.menuBarActive?.hasPopup === 'menu' &&
      state.dom.menuBarActive?.controls === '' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：编辑') &&
      state.axMenuBarActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-app-menu_u23_item1',
    '等待 ArrowRight 切到“编辑”菜单'
  );
  steps.push(snapshot(surface, 'ArrowRight -> 编辑'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'app-menu.menu1' &&
      state.dom.menuPopup?.role === 'menu' &&
      state.dom.menuPopup?.label === '编辑' &&
      state.dom.menuBarActive?.hasPopup === 'menu' &&
      state.dom.menuBarActive?.controls === state.dom.menuPopup?.domId &&
      state.dom.menuPopupActive?.targetId ===
        'y901-a11y-app-menu_u2e_menu1_u23_item0' &&
      state.dom.menuPopupActive?.role === 'menuitem' &&
      state.dom.menuPopupActive?.label === '撤销' &&
      String(state.dom.ime?.label ?? '') === '编辑' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：撤销') &&
      state.axMenuActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-app-menu_u2e_menu1_u23_item0',
    '等待 Enter 打开菜单并聚焦'
  );
  steps.push(snapshot(surface, 'Enter -> menu'));

  await dispatchKey(send, {
    key: 'ArrowDown',
    code: 'ArrowDown',
    virtualKeyCode: 40,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.focusedIds[0] === 'app-menu.menu1' &&
      state.dom.menuPopupActive?.targetId ===
        'y901-a11y-app-menu_u2e_menu1_u23_item1' &&
      state.dom.menuPopupActive?.label === '重做' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：重做') &&
      state.axMenuActiveDescendant?.relatedNodes?.[0]?.idref ===
        'y901-a11y-app-menu_u2e_menu1_u23_item1',
    '等待菜单高亮移动到“重做”'
  );
  steps.push(snapshot(surface, 'ArrowDown -> 重做'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.menuCount === 0 &&
      state.dom.focusedCount === 1 &&
      state.dom.focusedIds[0] === 'app-menu' &&
      state.dom.menuBarActive?.targetId === 'y901-a11y-app-menu_u23_item1' &&
      state.dom.menuBarActive?.label === '编辑' &&
      state.dom.menuStatus?.label === '菜单：编辑 / 重做' &&
      state.dom.priority?.value === '高' &&
      state.dom.menuBarActive?.hasPopup === 'menu' &&
      state.dom.menuBarActive?.controls === '' &&
      String(state.dom.ime?.description ?? '').includes('当前菜单项：编辑'),
    '等待 Enter 提交菜单项并关闭浮层'
  );
  steps.push(snapshot(surface, 'Enter -> 重做'));

  return { steps };
}

async function runOverlaysMode(send) {
  await waitForA11ySurface(
    send,
    (surface) =>
      surface.dom.details.some(
        (node) => node.id === 'open-dialog' && node.role === 'button'
      ) &&
      surface.dom.details.some(
        (node) =>
          node.id === 'overlay-context' &&
          node.hasPopup === 'menu' &&
          node.controls === ''
      ) &&
      surface.dom.roles.dialog === 0 &&
      surface.dom.roles.menu === 1,
    '等待浮层验收页进入隐藏 ARIA 镜像'
  );

  const readyTree = await waitForTree(
    send,
    (tree) => {
      const target = findNode(tree, 'ctx-target');
      const trigger = findNode(tree, 'open-dialog');
      return (
        target &&
        target.rect &&
        target.rect.w > 0 &&
        target.rect.h > 0 &&
        trigger &&
        trigger.rect &&
        trigger.rect.w > 0
      );
    },
    '等待右键区域和对话框触发器完成布局'
  );
  const targetRect = findNode(readyTree, 'ctx-target').rect;
  const triggerRect = findNode(readyTree, 'open-dialog').rect;
  const canvas = await evaluate(
    send,
    `(() => {
      const r = document.getElementById('y901-canvas').getBoundingClientRect();
      return { left: r.left, top: r.top, dpr: window.devicePixelRatio };
    })()`
  );
  const contextPoint = {
    x: canvas.left + (targetRect.x + targetRect.w / 2) / canvas.dpr,
    y: canvas.top + (targetRect.y + targetRect.h / 2) / canvas.dpr,
  };
  const dialogPoint = {
    x: canvas.left + (triggerRect.x + triggerRect.w / 2) / canvas.dpr,
    y: canvas.top + (triggerRect.y + triggerRect.h / 2) / canvas.dpr,
  };

  function overlayDetails(surface) {
    const details = surface.dom.details ?? [];
    const context = details.find((node) => node.id === 'overlay-context');
    const dialog = details.find(
      (node) => node.id === 'confirm-dialog' && node.role === 'dialog'
    );
    const dialogTarget = dialog
      ? details.find((node) => node.domId === dialog.activeDescendant)
      : null;
    const menu = details.find(
      (node) =>
        node.role === 'menu' &&
        node.label === '编辑操作' &&
        Boolean(node.activeDescendant)
    );
    const menuTarget = menu
      ? details.find((node) => node.domId === menu.activeDescendant)
      : null;
    const status = details.find((node) => node.id === 'overlay-status');
    const axDialog =
      surface.ax.find(
        (node) => node.role === 'dialog' && node.name === '确认操作'
      ) ?? null;
    const axDialogActive =
      surface.axActiveDescendantEntries?.find(
        (entry) => entry.role === 'dialog' && entry.name === '确认操作'
      ) ?? null;
    const axMenuActive =
      surface.axActiveDescendantEntries?.find(
        (entry) => entry.role === 'menu' && entry.name === '编辑操作'
      ) ?? null;
    return {
      context,
      dialog,
      dialogTarget,
      menu,
      menuTarget,
      status,
      axDialog,
      axDialogActive,
      axMenuActive,
    };
  }

  function snapshot(surface, key) {
    const view = overlayDetails(surface);
    return {
      key,
      activeId: surface.dom.activeId,
      focusedIds: surface.dom.focusedIds,
      contextHasPopup: view.context?.hasPopup ?? '',
      contextControls: view.context?.controls ?? '',
      menuRole: view.menu?.role ?? '',
      menuLabel: view.menu?.label ?? '',
      menuDomId: view.menu?.domId ?? '',
      menuTargetId: view.menuTarget?.domId ?? '',
      menuTargetRole: view.menuTarget?.role ?? '',
      menuTargetLabel: view.menuTarget?.label ?? '',
      menuCount: surface.dom.details.filter((node) => node.role === 'menu')
        .length,
      menuitemCount: surface.dom.details.filter(
        (node) => node.role === 'menuitem'
      ).length,
      axMenuTargetRole:
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.role ?? '',
      axMenuTargetName:
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.name ?? '',
      dialogRole: view.dialog?.role ?? '',
      dialogLabel: view.dialog?.label ?? '',
      dialogModal: view.dialog?.modal ?? '',
      dialogTargetId: view.dialogTarget?.domId ?? '',
      dialogTargetRole: view.dialogTarget?.role ?? '',
      dialogTargetLabel: view.dialogTarget?.label ?? '',
      dialogCount: surface.dom.roles.dialog,
      buttonCount: surface.dom.details.filter((node) => node.role === 'button')
        .length,
      status: view.status?.label ?? '',
      imeLabel: surface.dom.ime?.label ?? '',
      imeDescription: surface.dom.ime?.description ?? '',
      axFocusRole:
        surface.ax.find(
          (node) => node.focused === true && node.role !== 'RootWebArea'
        )?.role ?? '',
      axDialogModal: Boolean(view.axDialog?.properties?.modal),
      axDialogTargetRole:
        view.axDialogActive?.activeDescendant?.relatedNodes?.[0]?.role ?? '',
      axDialogTargetName:
        view.axDialogActive?.activeDescendant?.relatedNodes?.[0]?.name ?? '',
    };
  }

  const steps = [];

  await dispatchRightClick(send, contextPoint.x, contextPoint.y);
  let surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.menu?.role === 'menu' &&
        view.menuTarget?.role === 'menuitem' &&
        view.menuTarget?.label === '复制' &&
        view.context?.controls === view.menu?.domId &&
        state.dom.focusedIds.length === 1 &&
        state.dom.focusedIds[0] === view.menu?.id &&
        String(state.dom.ime?.description ?? '').includes('当前菜单项：复制') &&
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.role ===
          'menuitem' &&
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.name === '复制'
      );
    },
    '等待右键打开菜单并聚焦第一项'
  );
  steps.push(snapshot(surface, 'RightClick -> menu'));

  await dispatchKey(send, {
    key: 'ArrowDown',
    code: 'ArrowDown',
    virtualKeyCode: 40,
  });
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.menuTarget?.role === 'menuitem' &&
        view.menuTarget?.label === '粘贴' &&
        String(state.dom.ime?.description ?? '').includes('当前菜单项：粘贴') &&
        view.axMenuActive?.activeDescendant?.relatedNodes?.[0]?.name === '粘贴'
      );
    },
    '等待右键菜单高亮移动到“粘贴”'
  );
  steps.push(snapshot(surface, 'ArrowDown -> 粘贴'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        !view.menu &&
        view.context?.hasPopup === 'menu' &&
        view.context?.controls === '' &&
        view.status?.label === '右键：粘贴' &&
        state.dom.focusedIds.length === 0 &&
        state.dom.roles.dialog === 0
      );
    },
    '等待右键菜单提交并清空焦点'
  );
  steps.push(snapshot(surface, 'Enter -> 粘贴'));

  await dispatchRightClick(send, contextPoint.x, contextPoint.y);
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.menuTarget?.label === '复制' &&
        view.context?.controls === view.menu?.domId &&
        state.dom.focusedIds[0] === view.menu?.id
      );
    },
    '等待再次右键打开菜单'
  );
  steps.push(snapshot(surface, 'RightClick -> reopen'));

  await dispatchKey(send, {
    key: 'Escape',
    code: 'Escape',
    virtualKeyCode: 27,
  });
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        !view.menu &&
        view.context?.hasPopup === 'menu' &&
        view.context?.controls === '' &&
        view.status?.label === '右键：粘贴' &&
        state.dom.focusedIds.length === 0
      );
    },
    '等待 Escape 关闭右键菜单且不产生选择'
  );
  steps.push(snapshot(surface, 'Escape -> menu closed'));

  await dispatchClick(send, dialogPoint.x, dialogPoint.y);
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.dialog?.role === 'dialog' &&
        view.dialog?.label === '确认操作' &&
        view.dialog?.modal === 'true' &&
        state.dom.focusedIds.length === 1 &&
        state.dom.focusedIds[0] === 'confirm-dialog' &&
        view.dialogTarget?.role === 'button' &&
        view.dialogTarget?.label === '确定' &&
        state.dom.roles.button >= 3 &&
        String(state.dom.ime?.description ?? '').includes(
          '对话框；当前按钮：确定'
        ) &&
        Boolean(view.axDialog?.properties?.modal) &&
        view.axDialogActive?.activeDescendant?.relatedNodes?.[0]?.name === '确定'
      );
    },
    '等待模态对话框打开、聚焦并暴露当前按钮'
  );
  steps.push(snapshot(surface, 'Click -> dialog'));

  await dispatchKey(send, {
    key: 'ArrowLeft',
    code: 'ArrowLeft',
    virtualKeyCode: 37,
  });
  surface = await waitForA11ySurface(
    send,
    (state) => {
      const view = overlayDetails(state);
      return (
        view.dialogTarget?.role === 'button' &&
        view.dialogTarget?.label === '取消' &&
        String(state.dom.ime?.description ?? '').includes(
          '对话框；当前按钮：取消'
        ) &&
        view.axDialogActive?.activeDescendant?.relatedNodes?.[0]?.name === '取消'
      );
    },
    '等待方向键切换到“取消”'
  );
  steps.push(snapshot(surface, 'ArrowLeft -> 取消'));

  await dispatchTab(send, false);
  await sleep(100);
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.roles.dialog === 1 &&
      state.dom.focusedIds.length === 1 &&
      state.dom.focusedIds[0] === 'confirm-dialog',
    '等待 Tab 后焦点仍被限制在对话框中'
  );
  steps.push(snapshot(surface, 'Tab -> still dialog'));

  await dispatchClick(send, canvas.left + 2, canvas.top + 2);
  await sleep(100);
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.roles.dialog === 1 &&
      state.dom.focusedIds.length === 1 &&
      state.dom.focusedIds[0] === 'confirm-dialog' &&
      state.dom.activeId === 'y901-ime',
    '等待模态框吞掉外部点击且保持打开'
  );
  steps.push(snapshot(surface, 'Outside -> still dialog'));

  await dispatchKey(send, {
    key: 'Escape',
    code: 'Escape',
    virtualKeyCode: 27,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.roles.dialog === 0 &&
      state.dom.focusedIds.length === 1 &&
      state.dom.focusedIds[0] === 'open-dialog' &&
      overlayDetails(state).status?.label === '状态：等待操作',
    '等待 Escape 关闭对话框并恢复背景焦点'
  );
  steps.push(snapshot(surface, 'Escape -> dialog closed'));

  await dispatchClick(send, dialogPoint.x, dialogPoint.y);
  surface = await waitForA11ySurface(
    send,
    (state) =>
      overlayDetails(state).dialog?.role === 'dialog' &&
      state.dom.focusedIds[0] === 'confirm-dialog',
    '等待再次打开对话框'
  );
  steps.push(snapshot(surface, 'Click -> dialog again'));

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  surface = await waitForA11ySurface(
    send,
    (state) =>
      state.dom.roles.dialog === 0 &&
      state.dom.focusedIds.length === 1 &&
      state.dom.focusedIds[0] === 'open-dialog' &&
      overlayDetails(state).status?.label === '对话框：确定',
    '等待 Enter 提交默认按钮并恢复背景焦点'
  );
  steps.push(snapshot(surface, 'Enter -> 确定'));

  const treeAction = await evaluate(
    send,
    `(() => {
      const find = (node, id) => {
        if (!node || typeof node !== 'object') return null;
        if (node.id === id) return node;
        for (const child of Array.isArray(node.children) ? node.children : []) {
          const hit = find(child, id);
          if (hit) return hit;
        }
        for (const popup of Array.isArray(node.popups) ? node.popups : []) {
          const hit = find(popup, id);
          if (hit) return hit;
        }
        return null;
      };
      const probe = () => JSON.parse(window.y901EventProbe());
      const tree = () => JSON.parse(window.y901TreeProbe());
      const beforeOpen = probe().commandCount;
      const open = JSON.parse(window.y901TreeAction('open-dialog', 'click', 'null'));
      const openedProbe = probe();
      const openedTree = tree();
      const beforeInvalid = openedProbe.commandCount;
      const invalid = JSON.parse(
        window.y901TreeAction('confirm-dialog', 'select', '{"index":"1"}')
      );
      const invalidProbe = probe();
      const invalidStillOpen = Boolean(find(tree(), 'confirm-dialog'));
      const select = JSON.parse(
        window.y901TreeAction('confirm-dialog', 'select', '{"index":1}')
      );
      const closedProbe = probe();
      const closedTree = tree();
      const status = find(closedTree, 'overlay-status');
      return {
        beforeOpen,
        open,
        openedCommandCount: openedProbe.commandCount,
        openedLastCommand: openedProbe.lastCommand,
        openedPopup: Boolean(find(openedTree, 'confirm-dialog')),
        beforeInvalid,
        invalid,
        invalidCommandCount: invalidProbe.commandCount,
        invalidStillOpen,
        select,
        closedCommandCount: closedProbe.commandCount,
        closedLastCommand: closedProbe.lastCommand,
        closedPopup: Boolean(find(closedTree, 'confirm-dialog')),
        status: String(status?.label ?? ''),
      };
    })()`
  );

  return { steps, treeAction };
}

async function runFullscreenMode(send) {
  const initial = await waitForFullscreenProbe(
    send,
    () => true,
    '等待 Fullscreen 探针就绪'
  );
  if (!initial.supported) {
    return {
      supported: false,
      idleError: '',
      entered: false,
      exited: false,
      enterError: '',
      exitError: '',
    };
  }

  // Runtime.evaluate 没有 userGesture，必须被框架/浏览器以明确错误拒绝；
  // 旧版空实现会在这里返回 Ok，页面却没有任何全屏变化。
  const idle = await evaluate(
    send,
    `(() => {
      try {
        window.y901SetFullscreen(true);
        return { ok: true, error: '' };
      } catch (error) {
        return { ok: false, error: String(error) };
      }
    })()`
  );

  // 按钮 click 是真实的用户手势，requestFullscreen 只允许从这里发起。
  await clickElement(send, 'fs-enter');
  const afterEnter = await waitForFullscreenProbe(
    send,
    (status) => status.active || status.error,
    '等待 Fullscreen 进入结果',
    5000
  );

  let afterExit = afterEnter;
  if (afterEnter.active) {
    const exit = await evaluate(
      send,
      `(() => {
        try {
          window.y901SetFullscreen(false);
          return { ok: true, error: '' };
        } catch (error) {
          return { ok: false, error: String(error) };
        }
      })()`
    );
    afterExit = await waitForFullscreenProbe(
      send,
      (status) => !status.active || Boolean(status.error),
      '等待 Fullscreen 退出结果',
      5000
    );
    if (exit && !exit.ok) {
      afterExit = { ...afterExit, error: exit.error };
    }
  }

  return {
    supported: initial.supported,
    idleError: idle?.error ?? '',
    entered: Boolean(afterEnter.active),
    exited: Boolean(afterEnter.active) && !Boolean(afterExit.active),
    enterError: afterEnter.error ?? '',
    exitError: afterExit.error ?? '',
  };
}

async function runEditableMirrorMultiMode(send) {
  await Promise.all([
    waitForMultiTree(
      send,
      'left',
      (tree) => Boolean(findNode(tree, 'user-in')),
      '等待 left 实例安装可编辑镜像演示树'
    ),
    waitForMultiTree(
      send,
      'right',
      (tree) => Boolean(findNode(tree, 'user-in')),
      '等待 right 实例安装可编辑镜像演示树'
    ),
  ]);

  const leftInitial = await waitForMultiTextInput(
    send,
    'left',
    'user-in',
    () => true,
    '读取 left 可编辑镜像初始文本'
  );
  const rightInitial = await waitForMultiTextInput(
    send,
    'right',
    'user-in',
    () => true,
    '读取 right 可编辑镜像初始文本'
  );

  await focusMultiMirrorNode(send, 'left', 'canvas-left', 'user-in');
  const leftMirror = await waitForMultiEditable(
    send,
    'left',
    (state) =>
      state.containerExists &&
      state.activeInsideContainer &&
      state.activeY901Id === 'user-in' &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeOwner.includes('left') &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1 &&
      state.ime.active === false &&
      state.ime.ariaHidden === 'true' &&
      state.textarea.active === false &&
      state.textarea.ariaHidden === 'true',
    '等待 left 单行输入进入可编辑镜像'
  );
  if (leftMirror.activeText !== leftInitial.text) {
    throw new Error(
      `left 镜像初始文本不一致：mirror=${JSON.stringify(
        leftMirror.activeText
      )} widget=${JSON.stringify(leftInitial.text)}`
    );
  }

  const rightIdle = await waitForMultiEditable(
    send,
    'right',
    (state) =>
      state.containerExists &&
      state.owned.length === 0 &&
      state.contenteditable.length === 0,
    '等待 right 在 left 聚焦时保持无可编辑镜像'
  );

  await dispatchKey(send, {
    key: 'L',
    code: 'KeyL',
    virtualKeyCode: 76,
    text: 'L',
  });
  const leftTyped = await waitForMultiTextInput(
    send,
    'left',
    'user-in',
    (state) => state.text === `${leftInitial.text}L`,
    '等待 left 可编辑镜像接收 ASCII 输入'
  );
  await waitForMultiEditable(
    send,
    'left',
    (state) =>
      state.activeY901Id === 'user-in' &&
      state.activeText === leftTyped.text &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待 left 镜像文本回写'
  );
  const rightUntouched = await waitForMultiTextInput(
    send,
    'right',
    'user-in',
    (state) => state.text === rightInitial.text,
    '等待 right 文本不受 left 输入影响'
  );

  await focusMultiMirrorNode(send, 'right', 'canvas-right', 'user-in');
  const rightMirror = await waitForMultiEditable(
    send,
    'right',
    (state) =>
      state.containerExists &&
      state.activeInsideContainer &&
      state.activeY901Id === 'user-in' &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeOwner.includes('right') &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待 right 单行输入进入可编辑镜像'
  );
  if (rightMirror.activeText !== rightInitial.text) {
    throw new Error(
      `right 镜像初始文本不一致：mirror=${JSON.stringify(
        rightMirror.activeText
      )} widget=${JSON.stringify(rightInitial.text)}`
    );
  }
  if (leftMirror.activeOwner === rightMirror.activeOwner) {
    throw new Error(
      `左右镜像所有权标记相同：${leftMirror.activeOwner}`
    );
  }
  const leftIdle = await waitForMultiEditable(
    send,
    'left',
    (state) =>
      state.owned.length === 0 &&
      state.contenteditable.length === 0 &&
      state.activeInsideContainer === false,
    '等待 left 镜像在 right 聚焦后退出唯一焦点面'
  );

  await dispatchKey(send, {
    key: 'R',
    code: 'KeyR',
    virtualKeyCode: 82,
    text: 'R',
  });
  const rightTyped = await waitForMultiTextInput(
    send,
    'right',
    'user-in',
    (state) => state.text === `${rightInitial.text}R`,
    '等待 right 可编辑镜像接收 ASCII 输入'
  );
  await waitForMultiEditable(
    send,
    'right',
    (state) =>
      state.activeY901Id === 'user-in' &&
      state.activeText === rightTyped.text &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待 right 镜像文本回写'
  );
  const leftStill = await waitForMultiTextInput(
    send,
    'left',
    'user-in',
    (state) => state.text === leftTyped.text,
    '等待 left 文本不受 right 输入影响'
  );

  const disposed = await evaluate(
    send,
    `window.y901Multi.disposeInstance('right')`
  );
  if (!disposed?.ok) {
    throw new Error(`销毁 right 实例失败：${JSON.stringify(disposed)}`);
  }
  const rightGone = await waitForMultiEditable(
    send,
    'right',
    (state) =>
      !state.containerExists &&
      !state.ime.exists &&
      !state.textarea.exists,
    '等待 right 镜像、ARIA 容器与 IME 代理销毁'
  );

  // 第二次点击左实例刻意换一个横向落点：TextInput 的 400ms/4px
  // 双击检测会选中整词，测试“重新进入镜像”时不应误触该交互。
  await focusMultiMirrorNode(send, 'left', 'canvas-left', 'user-in', 12);
  const leftAgain = await waitForMultiEditable(
    send,
    'left',
    (state) =>
      state.activeInsideContainer &&
      state.activeY901Id === 'user-in' &&
      state.activeContenteditable === 'plaintext-only' &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待 right 销毁后 left 可重新进入镜像焦点'
  );
  if (leftAgain.activeText !== leftTyped.text) {
    throw new Error(
      `left 重新进入镜像后文本不一致：mirror=${JSON.stringify(
        leftAgain.activeText
      )} widget=${JSON.stringify(leftTyped.text)} active=${JSON.stringify(
        leftAgain.active.tag
      )}#${JSON.stringify(leftAgain.active.id)} owned=${leftAgain.owned.length}`
    );
  }
  await dispatchKey(send, {
    key: 'K',
    code: 'KeyK',
    virtualKeyCode: 75,
    text: 'K',
  });
  const leftFinal = await waitForMultiTextInput(
    send,
    'left',
    'user-in',
    (state) => state.text === `${leftTyped.text}K`,
    '等待销毁 right 后 left 继续接收输入'
  );
  await waitForMultiEditable(
    send,
    'left',
    (state) =>
      state.activeText === leftFinal.text &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待 right 销毁后 left 镜像继续同步'
  );

  return {
    initial: {
      left: leftInitial.text,
      right: rightInitial.text
    },
    left: {
      owner: leftMirror.activeOwner,
      typed: leftTyped.text,
      mirror: leftMirror.activeText,
      idleOwned: leftIdle.owned.length,
      idleContenteditable: leftIdle.contenteditable.length
    },
    right: {
      typed: rightTyped.text,
      mirror: rightMirror.activeText,
      untouchedByLeft: rightUntouched.text,
      idleOwned: rightIdle.owned.length,
      idleContenteditable: rightIdle.contenteditable.length,
      disposed: rightGone.containerExists === false
    },
    owners: {
      left: leftMirror.activeOwner,
      right: rightMirror.activeOwner,
      distinct: leftMirror.activeOwner !== rightMirror.activeOwner
    },
    isolation: {
      leftStill: leftStill.text,
      leftAgain: leftAgain.activeText,
      leftFinal: leftFinal.text
    }
  };
}

async function runMultiMode(send) {
  await Promise.all([
    waitForMultiTree(
      send,
      'left',
      (tree) => Boolean(findNode(tree, 'user-in')),
      '等待 left 实例安装演示树'
    ),
    waitForMultiTree(
      send,
      'right',
      (tree) => Boolean(findNode(tree, 'user-in')),
      '等待 right 实例安装演示树'
    ),
  ]);

  const initialLeft = await waitForMultiTextInput(
    send,
    'left',
    'user-in',
    () => true,
    '读取 left 初始文本'
  );
  const initialRight = await waitForMultiTextInput(
    send,
    'right',
    'user-in',
    () => true,
    '读取 right 初始文本'
  );
  await waitForMultiDomState(
    send,
    [
      'y901-ime-left',
      'y901-ime-left-multiline',
      'y901-ime-right',
      'y901-ime-right-multiline',
    ],
    (state) => Object.values(state.elements).every(Boolean),
    '等待左右实例各创建单行与多行 IME 代理'
  );

  // 同一个 canvas / runtime id 不能注册两次；错误必须可观察，而不是静默复用旧实例。
  const duplicateRuntimeProbe = await probeMultiValue(
    send,
    `api.startOn('canvas-spare', 'left')`
  );
  const duplicateCanvasProbe = await probeMultiValue(
    send,
    `api.startOn('canvas-left', 'spare')`
  );
  if (!duplicateRuntimeProbe.ok || !duplicateCanvasProbe.ok) {
    throw new Error(
      `重复挂载探针失败：runtime=${JSON.stringify(duplicateRuntimeProbe)} ` +
        `canvas=${JSON.stringify(duplicateCanvasProbe)}`
    );
  }

  const leftA11yBefore = await waitForMultiA11y(
    send,
    'left',
    (surface) =>
      surface.dom.count > 0 &&
      Boolean(surface.dom.user) &&
      Boolean(surface.dom.historyActive),
    '等待 left ARIA 镜像发布'
  );
  const rightA11yBefore = await waitForMultiA11y(
    send,
    'right',
    (surface) =>
      surface.dom.count > 0 &&
      Boolean(surface.dom.user) &&
      Boolean(surface.dom.historyActive),
    '等待 right ARIA 镜像发布'
  );
  const liveIsolationTamper = await evaluate(
    send,
    `(() => {
      const leftContainer = document.getElementById('y901-a11y-left');
      const rightContainer = document.getElementById('y901-a11y-right');
      const leftLive = leftContainer?.querySelector(
        '[data-y901-live-region="true"]'
      );
      const rightLive = rightContainer?.querySelector(
        '[data-y901-live-region="true"]'
      );
      if (!leftLive || !rightLive) {
        return {
          ok: false,
          hasLeft: Boolean(leftLive),
          hasRight: Boolean(rightLive)
        };
      }
      leftLive.textContent = 'LEFT_LIVE_SENTINEL';
      rightLive.textContent = 'RIGHT_LIVE_SENTINEL';
      return {
        ok: true,
        leftId: leftLive.id || '',
        rightId: rightLive.id || '',
        leftParentId: leftLive.parentElement?.id || '',
        rightParentId: rightLive.parentElement?.id || '',
        leftDirectChild: leftLive.parentElement === leftContainer,
        rightDirectChild: rightLive.parentElement === rightContainer
      };
    })()`
  );
  if (!liveIsolationTamper?.ok) {
    throw new Error(
      `multi live region 隔离准备失败：${JSON.stringify(liveIsolationTamper)}`
    );
  }
  const leftLiveRecovered = await waitForMultiA11y(
    send,
    'left',
    (surface) =>
      surface.dom.liveRegion.count === 1 &&
      surface.dom.liveRegion.id === 'y901-live-left' &&
      surface.dom.liveRegion.directChild === true &&
      surface.dom.liveRegion.text === '',
    '等待 left 只清理本实例 live region'
  );
  const rightLiveRecovered = await waitForMultiA11y(
    send,
    'right',
    (surface) =>
      surface.dom.liveRegion.count === 1 &&
      surface.dom.liveRegion.id === 'y901-live-right' &&
      surface.dom.liveRegion.directChild === true &&
      surface.dom.liveRegion.text === '',
    '等待 right 只清理本实例 live region'
  );
  const liveIsolation = {
    tamper: liveIsolationTamper,
    left: {
      id: leftLiveRecovered.dom.liveRegion.id,
      text: leftLiveRecovered.dom.liveRegion.text,
      directChild: leftLiveRecovered.dom.liveRegion.directChild
    },
    right: {
      id: rightLiveRecovered.dom.liveRegion.id,
      text: rightLiveRecovered.dom.liveRegion.text,
      directChild: rightLiveRecovered.dom.liveRegion.directChild
    },
    distinctIds: liveIsolationTamper.leftId !== liveIsolationTamper.rightId
  };

  await focusMultiNode(send, 'left', 'canvas-left', 'user-in');
  const activeAfterLeftFocus = await waitForActiveElement(
    send,
    'y901-ime-left',
    'left 点击后焦点应属于 left IME 桥'
  );
  const leftEventsBeforeZ = await probeMultiEvents(send, 'left');
  if (!leftEventsBeforeZ.ok) {
    throw new Error('读取 left Z 输入前事件探针失败');
  }
  await dispatchKey(send, {
    key: 'Z',
    code: 'KeyZ',
    virtualKeyCode: 90,
    text: 'Z',
  });
  const leftTyped = await waitForMultiTextInput(
    send,
    'left',
    'user-in',
    (input) => input.text === `${initialLeft.text}Z`,
    '等待 left 文本更新'
  );
  // 可打印字符只产生 Char，不产生 KeyDown；char 事件可能先更新文本，
  // keyup 仍在下一次宿主轮询中。先等 Z 的 keyup 落账，避免迟到的
  // keyup 被计入 ArrowDown 增量。
  await waitForMultiEvents(
    send,
    'left',
    (events) => events.keyUp > leftEventsBeforeZ.events.keyUp,
    '等待 left Z 的 keyup 进入 Host'
  );
  const rightWhileLeftFocused = await probeMultiTextInput(
    send,
    'right',
    'user-in'
  );
  if (!rightWhileLeftFocused.ok) {
    throw new Error(
      `left 输入时读取 right 文本失败：${rightWhileLeftFocused.error}`
    );
  }

  const leftEventsBeforeArrow = await probeMultiEvents(send, 'left');
  const rightEventsBeforeLeftArrow = await probeMultiEvents(send, 'right');
  if (!leftEventsBeforeArrow.ok || !rightEventsBeforeLeftArrow.ok) {
    throw new Error('读取输入前事件探针失败');
  }
  await dispatchKey(send, {
    key: 'ArrowDown',
    code: 'ArrowDown',
    virtualKeyCode: 40,
    text: '',
  });
  const leftEventsAfterArrow = await waitForMultiEvents(
    send,
    'left',
    (events) =>
      events.keyDown > leftEventsBeforeArrow.events.keyDown &&
      events.keyUp > leftEventsBeforeArrow.events.keyUp,
    '等待 left ArrowDown 进入 Host'
  );
  const rightEventsAfterLeftArrow = await probeMultiEvents(send, 'right');
  if (!rightEventsAfterLeftArrow.ok) {
    throw new Error('left 输入后读取 right 事件探针失败');
  }

  const leftA11yFocused = await waitForMultiA11y(
    send,
    'left',
    (surface) =>
      surface.dom.user?.focused === true &&
      String(surface.dom.user?.value ?? '') === leftTyped.text &&
      surface.dom.focusedCount === 1,
    '等待 left ARIA 焦点与文本同步'
  );
  const rightA11yIdle = await waitForMultiA11y(
    send,
    'right',
    (surface) => surface.dom.focusedCount === 0,
    '等待 right ARIA 保持未聚焦'
  );

  await focusMultiNode(send, 'right', 'canvas-right', 'user-in');
  const activeAfterRightFocus = await waitForActiveElement(
    send,
    'y901-ime-right',
    'right 点击后焦点应属于 right IME 桥'
  );
  const rightEventsBeforeY = await probeMultiEvents(send, 'right');
  if (!rightEventsBeforeY.ok) {
    throw new Error('读取 right Y 输入前事件探针失败');
  }
  await dispatchKey(send, {
    key: 'Y',
    code: 'KeyY',
    virtualKeyCode: 89,
    text: 'Y',
  });
  const rightTyped = await waitForMultiTextInput(
    send,
    'right',
    'user-in',
    (input) => input.text === `${initialRight.text}Y`,
    '等待 right 文本更新'
  );
  await waitForMultiEvents(
    send,
    'right',
    (events) => events.keyUp > rightEventsBeforeY.events.keyUp,
    '等待 right Y 的 keyup 进入 Host'
  );
  const leftWhileRightFocused = await probeMultiTextInput(
    send,
    'left',
    'user-in'
  );
  if (!leftWhileRightFocused.ok) {
    throw new Error(
      `right 输入时读取 left 文本失败：${leftWhileRightFocused.error}`
    );
  }
  const rightEventsBeforeArrow = await probeMultiEvents(send, 'right');
  const leftEventsBeforeRightArrow = await probeMultiEvents(send, 'left');
  if (!rightEventsBeforeArrow.ok || !leftEventsBeforeRightArrow.ok) {
    throw new Error('读取 right ArrowUp 前事件探针失败');
  }
  await dispatchKey(send, {
    key: 'ArrowUp',
    code: 'ArrowUp',
    virtualKeyCode: 38,
    text: '',
  });
  const rightEventsAfterArrow = await waitForMultiEvents(
    send,
    'right',
    (events) =>
      events.keyDown > rightEventsBeforeArrow.events.keyDown &&
      events.keyUp > rightEventsBeforeArrow.events.keyUp,
    '等待 right ArrowUp 进入 Host'
  );
  const leftEventsAfterRightArrow = await probeMultiEvents(send, 'left');
  if (!leftEventsAfterRightArrow.ok) {
    throw new Error('right 输入后读取 left 事件探针失败');
  }

  const rightA11yFocused = await waitForMultiA11y(
    send,
    'right',
    (surface) =>
      surface.dom.user?.focused === true &&
      String(surface.dom.user?.value ?? '') === rightTyped.text &&
      surface.dom.focusedCount === 1,
    '等待 right ARIA 焦点与文本同步'
  );
  const leftA11yAfterRightFocus = await waitForMultiA11y(
    send,
    'left',
    (surface) =>
      surface.dom.focusedCount === 1 &&
      String(surface.dom.user?.value ?? '') === leftTyped.text,
    '等待 left ARIA 保持本实例焦点与文本'
  );

  const summarizeA11y = (surface) => ({
    count: surface.dom.count,
    htmlIdCount: surface.dom.htmlIdCount,
    uniqueHtmlIdCount: surface.dom.uniqueHtmlIdCount,
    activeDescendantCount: surface.dom.activeDescendantCount,
    activeDescendantValid: surface.dom.activeDescendantValid,
    focusedCount: surface.dom.focusedCount,
    userDomId: surface.dom.user?.domId ?? '',
    userValue: surface.dom.user?.value ?? '',
    userFocused: surface.dom.user?.focused ?? false,
    historyTarget: surface.dom.historyActive?.targetId ?? '',
    historyValid: surface.dom.historyActive?.valid ?? false,
    imeLabel: surface.dom.ime?.label ?? '',
    imeDescription: surface.dom.ime?.description ?? '',
    imeActiveDescendant: surface.dom.ime?.activeDescendant ?? '',
  });

  const disposeProbe = await probeMultiValue(
    send,
    `api.disposeInstance('left')`
  );
  if (!disposeProbe.ok) {
    throw new Error(`销毁 left 实例失败：${disposeProbe.error}`);
  }
  const disposeResult = disposeProbe.value;
  const domAfterDispose = await waitForMultiDomState(
    send,
    [
      'canvas-left',
      'y901-ime-left',
      'y901-ime-left-multiline',
      'y901-a11y-left',
      'y901-ime-right-multiline',
    ],
    (state) =>
      state.elements['canvas-left'] === true &&
      state.elements['y901-ime-left'] === false &&
      state.elements['y901-ime-left-multiline'] === false &&
      state.elements['y901-ime-right-multiline'] === true &&
      state.elements['y901-a11y-left'] === false,
    '等待 left 的 IME / ARIA 从 DOM 移除'
  );
  const leftAfterDispose = await probeMultiTree(send, 'left');

  await waitForActiveElement(
    send,
    'y901-ime-right',
    '销毁 left 后 right 仍应保持焦点'
  );
  await dispatchKey(send, {
    key: 'Q',
    code: 'KeyQ',
    virtualKeyCode: 81,
    text: 'Q',
  });
  const rightAfterDispose = await waitForMultiTextInput(
    send,
    'right',
    'user-in',
    (input) => input.text === `${rightTyped.text}Q`,
    '销毁 left 后 right 仍可独立输入'
  );

  const remountProbe = await probeMultiValue(
    send,
    `api.startOn('canvas-left', 'left2')`
  );
  if (!remountProbe.ok) {
    throw new Error(`重挂 left canvas 失败：${remountProbe.error}`);
  }
  const remountResult = remountProbe.value;
  await waitForMultiTree(
    send,
    'left2',
    (tree) => Boolean(findNode(tree, 'user-in')),
    '等待 left2 实例安装演示树'
  );
  const initialLeft2 = await waitForMultiTextInput(
    send,
    'left2',
    'user-in',
    () => true,
    '读取 left2 初始文本'
  );
  await focusMultiNode(send, 'left2', 'canvas-left', 'user-in');
  await dispatchKey(send, {
    key: 'X',
    code: 'KeyX',
    virtualKeyCode: 88,
    text: 'X',
  });
  const left2Typed = await waitForMultiTextInput(
    send,
    'left2',
    'user-in',
    (input) => input.text === `${initialLeft2.text}X`,
    '等待 left2 文本更新'
  );
  const rightAfterRemount = await probeMultiTextInput(
    send,
    'right',
    'user-in'
  );
  if (!rightAfterRemount.ok) {
    throw new Error(
      `left2 输入时读取 right 文本失败：${rightAfterRemount.error}`
    );
  }
  const left2A11y = await waitForMultiA11y(
    send,
    'left2',
    (surface) =>
      surface.dom.count > 0 &&
      surface.dom.user?.focused === true &&
      String(surface.dom.user?.value ?? '') === left2Typed.text,
    '等待 left2 ARIA 镜像发布'
  );
  const domAfterRemount = await readMultiDomState(send, [
    'y901-ime-left',
    'y901-ime-left-multiline',
    'y901-a11y-left',
    'y901-ime-left2',
    'y901-ime-left2-multiline',
    'y901-a11y-left2',
  ]);

  return {
    duplicateRuntime: duplicateRuntimeProbe.value,
    duplicateCanvas: duplicateCanvasProbe.value,
    leftInput: {
      initial: initialLeft.text,
      typed: leftTyped.text,
      rightUnchanged: rightWhileLeftFocused.input.text,
      activeId: activeAfterLeftFocus,
      eventDelta: {
        keyDown:
          leftEventsAfterArrow.keyDown - leftEventsBeforeArrow.events.keyDown,
        keyUp: leftEventsAfterArrow.keyUp - leftEventsBeforeArrow.events.keyUp,
        rightKeyDown:
          rightEventsAfterLeftArrow.events.keyDown -
          rightEventsBeforeLeftArrow.events.keyDown,
        rightKeyUp:
          rightEventsAfterLeftArrow.events.keyUp -
          rightEventsBeforeLeftArrow.events.keyUp,
      },
    },
    rightInput: {
      initial: initialRight.text,
      typed: rightTyped.text,
      leftUnchanged: leftWhileRightFocused.input.text,
      activeId: activeAfterRightFocus,
      eventDelta: {
        keyDown:
          rightEventsAfterArrow.keyDown - rightEventsBeforeArrow.events.keyDown,
        keyUp: rightEventsAfterArrow.keyUp - rightEventsBeforeArrow.events.keyUp,
        leftKeyDown:
          leftEventsAfterRightArrow.events.keyDown -
          leftEventsBeforeRightArrow.events.keyDown,
        leftKeyUp:
          leftEventsAfterRightArrow.events.keyUp -
          leftEventsBeforeRightArrow.events.keyUp,
      },
    },
    aria: {
      leftBefore: summarizeA11y(leftA11yBefore),
      rightBefore: summarizeA11y(rightA11yBefore),
      leftFocused: summarizeA11y(leftA11yFocused),
      rightIdle: summarizeA11y(rightA11yIdle),
      rightFocused: summarizeA11y(rightA11yFocused),
      leftAfterRightFocus: summarizeA11y(leftA11yAfterRightFocus),
      left2: summarizeA11y(left2A11y),
    },
    liveIsolation,
    dispose: {
      ok: Boolean(disposeResult?.ok && disposeResult?.value === true),
      error: disposeResult?.error ?? '',
      leftProbeGone: !leftAfterDispose.ok,
      leftProbeError: leftAfterDispose.error ?? '',
      canvasStayed: domAfterDispose.elements['canvas-left'] === true,
      imeGone: domAfterDispose.elements['y901-ime-left'] === false,
      imeMultilineGone:
        domAfterDispose.elements['y901-ime-left-multiline'] === false,
      rightImeMultilineStayed:
        domAfterDispose.elements['y901-ime-right-multiline'] === true,
      ariaGone: domAfterDispose.elements['y901-a11y-left'] === false,
      rightValue: rightAfterDispose.text,
    },
    remount: {
      ok: remountResult?.ok === true,
      error: remountResult?.error ?? '',
      initial: initialLeft2.text,
      typed: left2Typed.text,
      rightUnchanged: rightAfterRemount.input.text,
      ime2: domAfterRemount.elements['y901-ime-left2'] === true,
      ime2Multiline:
        domAfterRemount.elements['y901-ime-left2-multiline'] === true,
      aria2: domAfterRemount.elements['y901-a11y-left2'] === true,
      oldImeGone: domAfterRemount.elements['y901-ime-left'] === false,
      oldMultilineGone:
        domAfterRemount.elements['y901-ime-left-multiline'] === false,
      oldAriaGone: domAfterRemount.elements['y901-a11y-left'] === false,
    },
  };
}

async function readDebugState(send) {
  return evaluate(
    send,
    `(() => {
      const api = window.y901Dev;
      if (!api) {
        return { ready: false, error: 'window.y901Dev 不存在', title: document.title };
      }
      let snapshot = null;
      let runtimes = null;
      let error = '';
      try {
        snapshot = api.snapshot();
        runtimes = api.runtimes();
      } catch (caught) {
        error = String(caught && (caught.message || caught));
      }
      return {
        ready: Boolean(api.ready),
        title: document.title,
        snapshot,
        runtimes,
        error,
      };
    })()`
  );
}

async function waitForUiActionTrace(send, predicate, description) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await evaluate(
        send,
        `window.y901Dev?.snapshot?.().tree?.actionTrace ?? null`
      );
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次 actionTrace=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function readUiTraceRows(send) {
  return evaluate(
    send,
    `(async () => {
      await window.y901Dev.refresh({ announce: false });
      const list = document.getElementById('ui-trace');
      const rows = list ? Array.from(list.querySelectorAll('.trace-row')) : [];
      return {
        listExists: Boolean(list),
        rows: rows.map((row) => ({
          text: row.textContent || '',
          tags: Array.from(row.children).map((child) => child.tagName)
        })),
        injectedElements: list
          ? list.querySelectorAll('script,img,iframe,object,embed').length
          : -1
      };
    })()`
  );
}

function jsonHasKey(value, key) {
  if (!value || typeof value !== 'object') return false;
  if (Array.isArray(value)) return value.some((item) => jsonHasKey(item, key));
  if (Object.prototype.hasOwnProperty.call(value, key)) return true;
  return Object.values(value).some((item) => jsonHasKey(item, key));
}

async function runDebugMode(send) {
  const deadline = Date.now() + timeoutMs;
  let state = null;
  let lastIssue = '';
  while (Date.now() < deadline) {
    state = await readDebugState(send);
    if (state?.ready && state?.snapshot?.debug?.statsAvailable) break;
    lastIssue = state?.error || state?.snapshot?.debug?.lastFrame?.error || '';
    await sleep(100);
  }
  if (!state?.ready) {
    throw new Error(
      `debug 页面未就绪：${lastIssue || state?.title || 'unknown'}`
    );
  }
  const snapshot = state.snapshot;
  if (!snapshot) {
    throw new Error(`无法读取统一调试快照：${state.error || lastIssue}`);
  }
  if (snapshot.schemaVersion !== 1) {
    throw new Error(`调试快照 schema 错误：${snapshot.schemaVersion}`);
  }
  if (snapshot.instance?.runtimeId !== 'dev') {
    throw new Error(
      `实例信息错误：${JSON.stringify(snapshot.instance ?? null)}`
    );
  }
  if (snapshot.instance?.canvasId !== 'dev-canvas') {
    throw new Error(`canvas 映射错误：${snapshot.instance?.canvasId}`);
  }
  if (!(Number(snapshot.tree?.nodeCount) > 0)) {
    throw new Error(`语义树节点数无效：${snapshot.tree?.nodeCount}`);
  }
  if (snapshot.renderer?.renderer !== '2d') {
    throw new Error(`默认 pkg 的渲染器应为 2d，实际 ${snapshot.renderer?.renderer}`);
  }
  if (!(Number(snapshot.renderer?.canvasWidth) > 0)) {
    throw new Error(`canvas 宽度无效：${snapshot.renderer?.canvasWidth}`);
  }
  if (snapshot.debug?.statsEnabled !== true) {
    throw new Error('调试页没有开启帧统计');
  }
  if (snapshot.debug?.statsAvailable !== true) {
    throw new Error('帧统计尚未交付');
  }
  const stages = snapshot.debug?.renderStats?.stages ?? {};
  if (typeof stages.total_frame !== 'number') {
    throw new Error(`缺少 total_frame 阶段：${JSON.stringify(stages)}`);
  }
  const counters = snapshot.debug?.renderStats?.counters;
  if (!counters || typeof counters.dirty_rects !== 'number') {
    throw new Error(`缺少渲染计数器：${JSON.stringify(counters ?? null)}`);
  }
  if (!Array.isArray(snapshot.runtimes)) {
    throw new Error('快照里缺少 runtime 列表');
  }
  if (!snapshot.runtimes.some((entry) => entry.runtimeId === 'dev')) {
    throw new Error(`runtime 列表缺少 dev：${JSON.stringify(snapshot.runtimes)}`);
  }
  const trace = snapshot.hostEvents?.trace;
  const traceCapacity = Number(snapshot.hostEvents?.traceCapacity ?? 0);
  if (!Array.isArray(trace)) {
    throw new Error('快照里缺少 hostEvents.trace 数组');
  }
  if (!(traceCapacity > 0)) {
    throw new Error(`traceCapacity 无效：${snapshot.hostEvents?.traceCapacity}`);
  }
  if (trace.length > traceCapacity) {
    throw new Error(
      `trace 超过容量：${trace.length}/${traceCapacity}`
    );
  }

  const treeInspector = await evaluate(
    send,
    `(() => {
      const button = document.getElementById('btn-tree');
      const filter = document.getElementById('tree-filter');
      const details = document.getElementById('tree-details');
      if (!button || !filter || !details) return { error: '节点树控件缺失' };
      button.click();
      const rows = () => document.querySelectorAll('#tree-nodes .node-row').length;
      const tree = window.y901Dev.tree();
      const treeTags = window.y901Dev.treeTags();
      const roleQuery = window.y901Dev.queryTree('role:' + (tree?.role || ''));
      const objectQuery = window.y901Dev.queryTree({ id: tree?.id || '' });
      const predicateQuery = window.y901Dev.queryTree((node) => node.id === tree?.id);
      const apiFilterHits = window.y901Dev.filterTree('#' + (tree?.id || ''));
      const apiFilterRows = rows();
      window.y901Dev.filterTree('');
      const before = rows();
      const scopedQuery = 'role:' + (tree?.role || '');
      filter.value = scopedQuery;
      filter.dispatchEvent(new Event('input', { bubbles: true }));
      const scoped = rows();
      filter.value = 'role:__y901_no_such_role__';
      filter.dispatchEvent(new Event('input', { bubbles: true }));
      const hidden = rows();
      filter.value = '';
      filter.dispatchEvent(new Event('input', { bubbles: true }));
      const restored = rows();
      const saveRow = document.querySelector('#tree-nodes .node-row[data-node-id="save"]');
      if (saveRow) saveRow.click();
      const selectedId = document.querySelector('#tree-selection .selection-title')?.textContent ?? '';
      const actionButtons = Array.from(
        document.querySelectorAll('#tree-selection .node-action')
      );
      let flat = 0;
      const walk = (node) => {
        if (!node || typeof node !== 'object') return;
        flat += 1;
        for (const child of Array.isArray(node.children) ? node.children : []) walk(child);
      };
      walk(tree);
      for (const popup of Array.isArray(tree?.popups) ? tree.popups : []) walk(popup);
      return {
        rootId: tree?.id || '',
        rootRole: tree?.role || '',
        treeTagCount: treeTags.length,
        treeRoleHits: roleQuery.length,
        treeObjectHits: objectQuery.length,
        treePredicateHits: predicateQuery.length,
        treeApiFilterHits: apiFilterHits,
        treeApiFilterRows: apiFilterRows,
        scopedQuery,
        scopedRows: scoped,
        treeHelp: window.y901Dev.treeHelp(),
        treeNodes: flat,
        uiRows: before,
        hiddenRows: hidden,
        restoredRows: restored,
        detailsOpen: details.open,
        selectedId,
        actionLabels: actionButtons.map((node) => node.dataset.action || node.textContent),
        hasActionArgs: Boolean(document.getElementById('tree-action-args')),
      };
    })()`
  );
  if (treeInspector?.error) throw new Error(treeInspector.error);
  if (!treeInspector.rootId || !treeInspector.rootRole) {
    throw new Error(`节点树根信息无效：${JSON.stringify(treeInspector)}`);
  }
  if (!(Number(treeInspector.treeTagCount) > 0)) {
    throw new Error(`节点树没有生成标签：${JSON.stringify(treeInspector)}`);
  }
  if (!(Number(treeInspector.treeRoleHits) > 0)) {
    throw new Error(`role: 查询没有命中：${JSON.stringify(treeInspector)}`);
  }
  if (treeInspector.treeObjectHits !== 1) {
    throw new Error(`对象查询没有精确命中根节点：${JSON.stringify(treeInspector)}`);
  }
  if (treeInspector.treePredicateHits !== 1) {
    throw new Error(`谓词查询没有精确命中根节点：${JSON.stringify(treeInspector)}`);
  }
  if (treeInspector.treeApiFilterHits !== 1 || treeInspector.treeApiFilterRows !== 1) {
    throw new Error(`filterTree 没有过滤到根节点：${JSON.stringify(treeInspector)}`);
  }
  if (!(Number(treeInspector.scopedRows) > 0)) {
    throw new Error(`role: 面板过滤没有命中：${JSON.stringify(treeInspector)}`);
  }
  if (!treeInspector.treeHelp) {
    throw new Error('treeHelp() 为空');
  }
  if (!(Number(treeInspector.treeNodes) > 0)) {
    throw new Error(`节点树 API 为空：${JSON.stringify(treeInspector)}`);
  }
  if (!(Number(treeInspector.uiRows) > 0)) {
    throw new Error(`节点树面板没有渲染节点：${JSON.stringify(treeInspector)}`);
  }
  if (treeInspector.hiddenRows !== 0) {
    throw new Error(`节点树过滤没有隐藏不匹配项：${JSON.stringify(treeInspector)}`);
  }
  if (treeInspector.restoredRows !== treeInspector.uiRows) {
    throw new Error(`节点树过滤恢复后行数不一致：${JSON.stringify(treeInspector)}`);
  }
  if (treeInspector.detailsOpen !== true) {
    throw new Error('节点树按钮没有展开检查器');
  }
  if (treeInspector.selectedId !== 'save') {
    throw new Error(`节点树没有选中 save：${JSON.stringify(treeInspector)}`);
  }
  if (!treeInspector.actionLabels.includes('click')) {
    throw new Error(`选中节点没有列出 click action：${JSON.stringify(treeInspector)}`);
  }
  if (treeInspector.hasActionArgs !== true) {
    throw new Error('选中节点没有 action 参数输入框');
  }

  const beforeWheel = Number(snapshot.debug?.input?.wheel ?? 0);
  const injected = await evaluate(
    send,
    `(() => {
      const canvas = document.getElementById('dev-canvas');
      if (!canvas) return false;
      const rect = canvas.getBoundingClientRect();
      canvas.dispatchEvent(new WheelEvent('wheel', {
        deltaY: 24,
        deltaMode: 0,
        clientX: rect.left + rect.width * 0.25,
        clientY: rect.top + rect.height * 0.25,
        bubbles: true,
        cancelable: true
      }));
      return true;
    })()`
  );
  if (!injected) throw new Error('无法向 debug canvas 注入滚轮事件');

  let afterWheel = snapshot;
  const wheelDeadline = Date.now() + 5000;
  while (Date.now() < wheelDeadline) {
    afterWheel = (await readDebugState(send)).snapshot;
    if (Number(afterWheel?.debug?.input?.wheel ?? 0) > beforeWheel) break;
    await sleep(100);
  }
  const wheelDelta =
    Number(afterWheel?.debug?.input?.wheel ?? 0) - beforeWheel;
  if (wheelDelta < 1) {
    throw new Error(
      `原始输入计数没有记录滚轮：${JSON.stringify(afterWheel?.debug?.input ?? null)}`
    );
  }
  const wheelTrace = Array.isArray(afterWheel?.hostEvents?.trace) &&
    afterWheel.hostEvents.trace.some(
      (entry) => entry.category === 'event' && entry.name === 'wheel'
    );
  if (!wheelTrace) {
    throw new Error(
      `trace 没有记录滚轮事件：${JSON.stringify(afterWheel?.hostEvents?.trace ?? null)}`
    );
  }

  await evaluate(send, `window.y901Dev.setStatsEnabled(false)`);
  await sleep(100);
  const disabled = (await readDebugState(send)).snapshot;
  if (disabled?.debug?.statsEnabled !== false) {
    throw new Error('关闭帧统计后 statsEnabled 仍为 true');
  }
  if (disabled?.debug?.renderStats !== null) {
    throw new Error('关闭帧统计后仍返回旧 renderStats');
  }

  await evaluate(send, `window.y901Dev.setStatsEnabled(true)`);
  let reenabled = disabled;
  const reenableDeadline = Date.now() + 5000;
  while (Date.now() < reenableDeadline) {
    reenabled = (await readDebugState(send)).snapshot;
    if (reenabled?.debug?.statsAvailable === true) break;
    await sleep(100);
  }
  if (reenabled?.debug?.statsAvailable !== true) {
    throw new Error('重新开启帧统计后没有新样本');
  }

  const apiAction = await evaluate(
    send,
    `(() => {
      const before = window.y901Dev.snapshot().hostEvents.commandCount;
      const report = window.y901Dev.dispatchTree('save', 'click', null);
      const afterSnapshot = window.y901Dev.snapshot();
      return {
        before,
        after: afterSnapshot.hostEvents.commandCount,
        report,
        trace: afterSnapshot.hostEvents.trace
      };
    })()`
  );
  if (!apiAction?.report?.ok || !apiAction.report.handled) {
    throw new Error(`API action 派发失败：${JSON.stringify(apiAction)}`);
  }
  if (!Array.isArray(apiAction.report.commands) ||
      !apiAction.report.commands.includes('save')) {
    throw new Error(`API action 没有产生 save 命令：${JSON.stringify(apiAction)}`);
  }
  if (apiAction.report.lastCommand !== 'save' ||
      apiAction.after !== apiAction.before + 1 ||
      apiAction.report.commandCountAfter !== apiAction.report.commandCountBefore + 1) {
    throw new Error(`API action 的 Host 命令计数不对：${JSON.stringify(apiAction)}`);
  }
  if (!Array.isArray(apiAction.trace) ||
      !apiAction.trace.some(
        (entry) => entry.category === 'command' && entry.name === 'save'
      )) {
    throw new Error(`trace 没有记录 save 命令：${JSON.stringify(apiAction.trace ?? null)}`);
  }

  const uiActionStart = await evaluate(
    send,
    `(() => {
      const before = window.y901Dev.snapshot().hostEvents.commandCount;
      const button = document.querySelector(
        '#tree-selection button.node-action[data-action="click"]'
      );
      if (!button) return { before, clicked: false };
      button.click();
      return { before, clicked: true };
    })()`
  );
  if (!uiActionStart?.clicked) {
    throw new Error('无法点击节点树里的 action 按钮');
  }
  let uiActionState = reenabled;
  const uiActionDeadline = Date.now() + 5000;
  while (Date.now() < uiActionDeadline) {
    uiActionState = (await readDebugState(send)).snapshot;
    if (Number(uiActionState?.hostEvents?.commandCount ?? 0) > uiActionStart.before) break;
    await sleep(50);
  }
  const uiActionDelta =
    Number(uiActionState?.hostEvents?.commandCount ?? 0) - uiActionStart.before;
  if (uiActionDelta !== 1 || uiActionState?.hostEvents?.lastCommand !== 'save') {
    throw new Error(
      `页面 action 按钮没有只派发一次 save：${JSON.stringify(uiActionState?.hostEvents ?? null)}`
    );
  }

  const invalidAction = await evaluate(
    send,
    `(() => {
      const before = window.y901Dev.snapshot().hostEvents.commandCount;
      const missingNode = window.y901Dev.dispatchTree('__y901_missing_node__', 'click');
      const missingAction = window.y901Dev.dispatchTree('save', '__y901_missing_action__');
      const after = window.y901Dev.snapshot().hostEvents.commandCount;
      return { before, after, missingNode, missingAction };
    })()`
  );
  if (invalidAction?.missingNode?.ok !== false ||
      invalidAction?.missingAction?.ok !== false ||
      !invalidAction.missingNode.error ||
      !invalidAction.missingAction.error ||
      invalidAction.after !== invalidAction.before) {
    throw new Error(`非法 action 没有被安全拒绝：${JSON.stringify(invalidAction)}`);
  }

  const parameterizedAction = await evaluate(
    send,
    `(() => {
      const find = (node, id) => {
        if (!node || typeof node !== 'object') return null;
        if (node.id === id) return node;
        for (const child of Array.isArray(node.children) ? node.children : []) {
          const hit = find(child, id);
          if (hit) return hit;
        }
        for (const popup of Array.isArray(node.popups) ? node.popups : []) {
          const hit = find(popup, id);
          if (hit) return hit;
        }
        return null;
      };
      const beforeTree = window.y901Dev.tree();
      const beforeText = String(find(beforeTree, 'user-in')?.value ?? '');
      const text = 'admin-web-param';
      const textReport = window.y901Dev.dispatchTree('user-in', 'set_text', { text });
      const textTree = window.y901Dev.tree();
      const afterText = String(find(textTree, 'user-in')?.value ?? '');
      const tableReport = window.y901Dev.dispatchTree('history', 'select_row', { row: 2 });
      const tableTree = window.y901Dev.tree();
      const tableNode = find(tableTree, 'history');
      const beforeInvalid = window.y901Dev.snapshot().hostEvents.commandCount;
      const missingArgs = window.y901Dev.dispatchTree('user-in', 'set_text', {});
      const wrongArgs = window.y901Dev.dispatchTree('user-in', 'set_text', { text: 42 });
      const invalidJson = window.y901Dev.dispatchTree('user-in', 'set_text', '{');
      const invalidTree = window.y901Dev.tree();
      const afterInvalid = window.y901Dev.snapshot().hostEvents.commandCount;
      return {
        beforeText,
        text,
        textReport,
        afterText,
        tableReport,
        tableValue: String(tableNode?.value ?? ''),
        tableSelected: Number(tableNode?.state?.selected ?? -1),
        beforeInvalid,
        afterInvalid,
        invalidTextUnchanged: String(find(invalidTree, 'user-in')?.value ?? '') === text,
        missingArgs,
        wrongArgs,
        invalidJson
      };
    })()`
  );
  if (!parameterizedAction?.textReport?.ok ||
      !parameterizedAction.textReport.handled ||
      parameterizedAction.afterText !== parameterizedAction.text) {
    throw new Error(`文本 set_text 带参派发失败：${JSON.stringify(parameterizedAction)}`);
  }
  if (!parameterizedAction?.tableReport?.ok ||
      !parameterizedAction.tableReport.handled ||
      parameterizedAction.tableValue !== 'row 2' ||
      parameterizedAction.tableSelected !== 2) {
    throw new Error(`表格 select_row 带参派发失败：${JSON.stringify(parameterizedAction)}`);
  }
  if (parameterizedAction.missingArgs?.ok !== false ||
      parameterizedAction.wrongArgs?.ok !== false ||
      parameterizedAction.invalidJson?.ok !== false ||
      !parameterizedAction.missingArgs.error ||
      !parameterizedAction.wrongArgs.error ||
      !parameterizedAction.invalidJson.error ||
      parameterizedAction.beforeInvalid !== parameterizedAction.afterInvalid ||
      !parameterizedAction.invalidTextUnchanged) {
    throw new Error(`带参 action 的非法参数没有被拒绝：${JSON.stringify(parameterizedAction)}`);
  }

  const uiParameterized = await evaluate(
    send,
    `(() => {
      const tree = window.y901Dev.selectTree('user-in');
      const args = document.getElementById('tree-action-args');
      const button = document.querySelector(
        '#tree-selection button.node-action[data-action="set_text"]'
      );
      if (!tree || !args || !button) {
        return { selected: Boolean(tree), hasArgs: Boolean(args), hasButton: Boolean(button) };
      }
      const text = 'admin-ui-param';
      args.value = JSON.stringify({ text });
      args.dispatchEvent(new Event('input', { bubbles: true }));
      button.click();
      return { selected: true, hasArgs: true, hasButton: true, text };
    })()`
  );
  if (!uiParameterized?.selected ||
      !uiParameterized.hasArgs ||
      !uiParameterized.hasButton) {
    throw new Error(`无法准备页面带参 action：${JSON.stringify(uiParameterized)}`);
  }
  await sleep(150);
  const uiParameterizedState = await evaluate(
    send,
    `(() => {
      const find = (node, id) => {
        if (!node || typeof node !== 'object') return null;
        if (node.id === id) return node;
        for (const child of Array.isArray(node.children) ? node.children : []) {
          const hit = find(child, id);
          if (hit) return hit;
        }
        for (const popup of Array.isArray(node.popups) ? node.popups : []) {
          const hit = find(popup, id);
          if (hit) return hit;
        }
        return null;
      };
      const node = find(window.y901Dev.tree(), 'user-in');
      return {
        value: String(node?.value ?? ''),
        report: window.y901Dev.lastAction(),
        selectedRow: document.querySelector(
          '#tree-nodes .node-row.selected[data-node-id="user-in"]'
        )?.getAttribute('data-node-id') ?? ''
      };
    })()`
  );
  if (uiParameterizedState?.value !== uiParameterized.text ||
      uiParameterizedState.report?.ok !== true ||
      uiParameterizedState.report?.action !== 'set_text' ||
      uiParameterizedState.selectedRow !== 'user-in') {
    throw new Error(
      `页面带参 action 没有改写文本或同步高亮：${JSON.stringify(uiParameterizedState)}`
    );
  }

  const traceEviction = await evaluate(
    send,
    `(() => {
      const capacity = Number(window.y901Dev.snapshot().hostEvents.traceCapacity) || 0;
      const rounds = capacity + 12;
      for (let i = 0; i < rounds; i++) {
        const report = window.y901Dev.dispatchTree('save', 'click');
        if (!report?.ok) return { ok: false, index: i, capacity, report };
      }
      const host = window.y901Dev.snapshot().hostEvents;
      const entries = Array.isArray(host.trace) ? host.trace : [];
      const seqs = entries.map((entry) => Number(entry.seq));
      const monotonic = seqs.every(
        (seq, index) => Number.isFinite(seq) && (index === 0 || seq > seqs[index - 1])
      );
      return {
        ok: true,
        capacity,
        rounds,
        length: entries.length,
        total: Number(host.traceTotal) || 0,
        firstSeq: seqs[0] ?? -1,
        lastSeq: seqs[seqs.length - 1] ?? -1,
        monotonic
      };
    })()`
  );
  if (!traceEviction?.ok) {
    throw new Error(`轨迹填充失败：${JSON.stringify(traceEviction)}`);
  }
  if (traceEviction.length !== traceEviction.capacity) {
    throw new Error(
      `轨迹没有按容量淘汰：${traceEviction.length}/${traceEviction.capacity}`
    );
  }
  if (!traceEviction.monotonic ||
      traceEviction.lastSeq - traceEviction.firstSeq !== traceEviction.capacity - 1) {
    throw new Error(`轨迹序号不连续：${JSON.stringify(traceEviction)}`);
  }
  if (traceEviction.total < traceEviction.rounds) {
    throw new Error(`traceTotal 没有累计：${JSON.stringify(traceEviction)}`);
  }

  const traceCleared = await evaluate(
    send,
    `(async () => {
      const button = document.getElementById('btn-trace-clear');
      if (!button) return { hasButton: false, count: -1 };
      button.click();
      await new Promise((resolve) => setTimeout(resolve, 120));
      const after = window.y901Dev.snapshot().hostEvents.trace;
      return {
        hasButton: true,
        count: Array.isArray(after) ? after.length : -1,
        status: document.getElementById('status')?.textContent ?? ''
      };
    })()`
  );
  if (!traceCleared?.hasButton || traceCleared.count !== 0 ||
      !String(traceCleared.status ?? '').includes('已清空')) {
    throw new Error(`trace 清空失败：${JSON.stringify(traceCleared)}`);
  }

  return {
    schemaVersion: snapshot.schemaVersion,
    runtimeId: snapshot.instance.runtimeId,
    renderer: snapshot.renderer.renderer,
    nodeCount: snapshot.tree.nodeCount,
    frameSequence: snapshot.debug.lastFrame.sequence,
    statsEnabled: snapshot.debug.statsEnabled,
    statsAvailable: snapshot.debug.statsAvailable,
    totalFrameUs: stages.total_frame,
    dirtyRects: counters.dirty_rects,
    wheelDelta,
    disabledCleared: disabled.debug.renderStats === null,
    reenabled: reenabled.debug.statsAvailable === true,
    runtimeCount: snapshot.runtimes.length,
    treeRoot: `${treeInspector.rootRole}:${treeInspector.rootId}`,
    treeTagCount: treeInspector.treeTagCount,
    treeRoleHits: treeInspector.treeRoleHits,
    treeObjectHits: treeInspector.treeObjectHits,
    treePredicateHits: treeInspector.treePredicateHits,
    treeApiFilterHits: treeInspector.treeApiFilterHits,
    treeApiFilterRows: treeInspector.treeApiFilterRows,
    treeScopedRows: treeInspector.scopedRows,
    treeNodes: treeInspector.treeNodes,
    treeUiRows: treeInspector.uiRows,
    treeFilteredHidden: treeInspector.hiddenRows === 0,
    treeFilteredRestored: treeInspector.restoredRows === treeInspector.uiRows,
    treeSelectedId: treeInspector.selectedId,
    treeActionLabels: treeInspector.actionLabels,
    treeApiAction: apiAction.report.result,
    treeApiCommand: apiAction.report.lastCommand,
    treeUiActionDelta: uiActionDelta,
    treeInvalidRejected: invalidAction.missingNode.ok === false &&
      invalidAction.missingAction.ok === false &&
      invalidAction.after === invalidAction.before,
    treeTextAction: parameterizedAction.textReport.result,
    treeTextValue: parameterizedAction.afterText,
    treeTableAction: parameterizedAction.tableReport.result,
    treeTableValue: parameterizedAction.tableValue,
    treeTableSelected: parameterizedAction.tableSelected,
    treeArgsRejected: parameterizedAction.missingArgs.ok === false &&
      parameterizedAction.wrongArgs.ok === false &&
      parameterizedAction.invalidJson.ok === false,
    treeArgsNoSideEffect:
      parameterizedAction.beforeInvalid === parameterizedAction.afterInvalid &&
      parameterizedAction.invalidTextUnchanged,
    treeUiTextValue: uiParameterizedState.value,
    treeUiTextSelected: uiParameterizedState.selectedRow,
    traceCapacity,
    traceEvicted: traceEviction.length === traceEviction.capacity &&
      traceEviction.monotonic,
    traceCleared: traceCleared.count === 0,
  };
}

async function runDebugTraceMode(send) {
  const deadline = Date.now() + timeoutMs;
  let state = null;
  let lastIssue = '';
  while (Date.now() < deadline) {
    state = await readDebugState(send);
    if (state?.ready && state?.snapshot?.debug?.statsAvailable) break;
    lastIssue = state?.error || state?.snapshot?.debug?.lastFrame?.error || '';
    await sleep(100);
  }
  if (!state?.ready || !state.snapshot) {
    throw new Error(
      `debug-trace 页面未就绪：${lastIssue || state?.title || 'unknown'}`
    );
  }
  const expectedImeId = String(state.snapshot.instance?.imeId || 'y901-ime');
  const activeIsY901FocusSource = `(active, canvas) => {
    if (!active) return false;
    if (active === canvas) return true;
    const imeId = ${JSON.stringify(expectedImeId)};
    const activeId = String(active.id || '');
    if (activeId === imeId || activeId.startsWith(imeId + '-')) return true;
    const editableOwner = String(
      active.getAttribute?.('data-y901-editable-owner') || ''
    );
    if (editableOwner) {
      const ime = document.getElementById(imeId);
      const instanceOwner = String(
        ime?.getAttribute?.('data-y901-ime-owner') || ''
      );
      return instanceOwner ? editableOwner === instanceOwner : true;
    }
    const contenteditable = active.getAttribute?.('contenteditable');
    return contenteditable !== null && contenteditable !== 'false';
  }`;

  const initial = await evaluate(
    send,
    `(() => {
      const api = window.y901Dev;
      const snapshot = api?.snapshot?.();
      return {
        hasSet: typeof api?.setUiTraceEnabled === 'function',
        hasClear: typeof api?.clearUiTrace === 'function',
        hasEnableButton: Boolean(document.getElementById('btn-ui-trace-enable')),
        hasDisableButton: Boolean(document.getElementById('btn-ui-trace-disable')),
        hasClearButton: Boolean(document.getElementById('btn-ui-trace-clear')),
        trace: snapshot?.tree?.actionTrace ?? null
      };
    })()`
  );
  if (!initial?.hasSet || !initial?.hasClear ||
      !initial.hasEnableButton || !initial.hasDisableButton || !initial.hasClearButton) {
    throw new Error(`UI action trace API/控件缺失：${JSON.stringify(initial)}`);
  }
  if (!initial.trace || initial.trace.enabled !== false ||
      Number(initial.trace.capacity) !== 0 ||
      Number(initial.trace.entryCount) !== 0 ||
      (Array.isArray(initial.trace.entries) && initial.trace.entries.length !== 0)) {
    throw new Error(`UI action trace 初始状态不是 disabled/empty：${JSON.stringify(initial.trace)}`);
  }

  const enabled = await evaluate(
    send,
    `(async () => {
      window.y901Dev.setUiTraceEnabled(true);
      await new Promise((resolve) => setTimeout(resolve, 80));
      return window.y901Dev.snapshot().tree?.actionTrace ?? null;
    })()`
  );
  if (!enabled || enabled.enabled !== true ||
      Number(enabled.capacity) !== 128 ||
      Number(enabled.entryCount) !== 0 ||
      Number(enabled.dropped) !== 0) {
    throw new Error(`UI action trace 开启状态不对：${JSON.stringify(enabled)}`);
  }

  const dispatched = await evaluate(
    send,
    `(() => {
      const first = window.y901Dev.dispatchTree('save', 'click', null);
      const injected = window.y901Dev.dispatchTree('user-in', 'set_text', {
        text: 'EVENT_SECRET_901'
      });
      const rejected = window.y901Dev.dispatchTree('user-in', 'set_text', {
        text: 'must-not-dispatch',
        secret: 'COMMAND_SECRET_901'
      });
      const beforeOverflow = window.y901Dev.snapshot().hostEvents.commandCount;
      const beforeOverflowTree = JSON.stringify(window.y901Dev.tree());
      const overflow = window.y901Dev.dispatchTree(
        'history',
        'select_row',
        '{"row":1e999}'
      );
      const afterOverflow = window.y901Dev.snapshot().hostEvents.commandCount;
      const afterOverflowTree = JSON.stringify(window.y901Dev.tree());
      return {
        first,
        injected,
        rejected,
        overflow,
        beforeOverflow,
        afterOverflow,
        overflowTreeUnchanged: beforeOverflowTree === afterOverflowTree
      };
    })()`
  );
  if (!dispatched?.first?.ok || dispatched.first.handled !== true ||
      !dispatched?.injected?.ok || dispatched.injected.handled !== true) {
    throw new Error(`UI action trace 测试 action 派发失败：${JSON.stringify(dispatched)}`);
  }
  if (dispatched?.rejected?.ok !== false ||
      !String(dispatched.rejected.error ?? '').includes('只接受参数')) {
    throw new Error(`调试 action 未拒绝夹带字段：${JSON.stringify(dispatched.rejected)}`);
  }
  if (dispatched?.overflow?.ok !== false ||
      !dispatched.overflow.error ||
      dispatched.afterOverflow !== dispatched.beforeOverflow ||
      !dispatched.overflowTreeUnchanged) {
    throw new Error(`非有限数值参数未在派发前拒绝：${JSON.stringify({
      overflow: dispatched?.overflow,
      beforeOverflow: dispatched?.beforeOverflow,
      afterOverflow: dispatched?.afterOverflow,
      overflowTreeUnchanged: dispatched?.overflowTreeUnchanged
    })}`);
  }
  await sleep(120);

  const active = await evaluate(
    send,
    `(() => {
      const snapshot = window.y901Dev.snapshot();
      const trace = snapshot.tree?.actionTrace ?? null;
      const hostTrace = snapshot.hostEvents?.trace ?? null;
      return {
        trace,
        traceText: JSON.stringify(trace),
        hostTraceText: JSON.stringify(hostTrace),
        hostTrace
      };
    })()`
  );
  const trace = active?.trace;
  const entries = Array.isArray(trace?.entries) ? trace.entries : [];
  if (!trace || trace.enabled !== true ||
      Number(trace.capacity) !== 128 ||
      Number(trace.entryCount) !== entries.length ||
      Number(trace.entryCount) < 1 ||
      Number(trace.dropped) !== 0) {
    throw new Error(`UI action trace 记录状态不对：${JSON.stringify(trace)}`);
  }
  if (!entries.some((entry) => entry.actionName === 'click') ||
      !entries.some((entry) => entry.actionName === 'set_text')) {
    throw new Error(`UI action trace 没有记录真实 action：${JSON.stringify(entries)}`);
  }
  if (active.traceText.includes('EVENT_SECRET_901') ||
      active.traceText.includes('COMMAND_SECRET_901') ||
      active.hostTraceText.includes('EVENT_SECRET_901') ||
      active.hostTraceText.includes('COMMAND_SECRET_901')) {
    throw new Error(`trace 泄漏 action/command args：${active.traceText} ${active.hostTraceText}`);
  }
  if (!Array.isArray(active.hostTrace)) {
    throw new Error(`hostEvents.trace 不是数组：${JSON.stringify(active.hostTrace)}`);
  }
  const payloadLikeDetails = active.hostTrace
    .map((entry) => String(entry.detail ?? ''))
    .filter((detail) => detail.includes('secret') || detail.includes('{') ||
      detail.includes('[') || detail.includes('EVENT_SECRET_901') ||
      detail.includes('COMMAND_SECRET_901'));
  if (payloadLikeDetails.length) {
    throw new Error(`旧 host trace detail 仍像 payload：${JSON.stringify(payloadLikeDetails)}`);
  }

  const cleared = await evaluate(
    send,
    `(async () => {
      window.y901Dev.clearUiTrace();
      await new Promise((resolve) => setTimeout(resolve, 80));
      return window.y901Dev.snapshot().tree?.actionTrace ?? null;
    })()`
  );
  if (!cleared || cleared.enabled !== true ||
      Number(cleared.capacity) !== 128 ||
      Number(cleared.entryCount) !== 0 ||
      (Array.isArray(cleared.entries) && cleared.entries.length !== 0)) {
    throw new Error(`UI action trace 清空后状态不对：${JSON.stringify(cleared)}`);
  }

  const disabled = await evaluate(
    send,
    `(async () => {
      window.y901Dev.setUiTraceEnabled(false);
      await new Promise((resolve) => setTimeout(resolve, 80));
      return window.y901Dev.snapshot().tree?.actionTrace ?? null;
    })()`
  );
  if (!disabled || disabled.enabled !== false ||
      Number(disabled.capacity) !== 0 ||
      Number(disabled.entryCount) !== 0 ||
      (Array.isArray(disabled.entries) && disabled.entries.length !== 0)) {
    throw new Error(`UI action trace 关闭后状态不对：${JSON.stringify(disabled)}`);
  }

  // ---- Shortcuts 快照 / DOM 卡片 ----
  // debug.html 没有像 interaction.html 那样把 y901_tree_probe 暴露到
  // window；这里补一个只读桥，复用同一套真实点击/焦点辅助函数。
  const shortcutsState = await evaluate(
    send,
    `(async () => {
      if (typeof window.y901TreeProbe !== 'function') {
        window.y901TreeProbe = () => JSON.stringify(window.y901Dev.tree());
      }
      window.__y901ProbeCanvasId = 'dev-canvas';
      await window.y901Dev.refresh({ announce: false });
      const snapshot = window.y901Dev.snapshot();
      const tree = snapshot?.tree ?? {};
      const shortcuts = Array.isArray(tree.shortcuts) ? tree.shortcuts : null;
      const conflicts = Array.isArray(tree.shortcutConflicts)
        ? tree.shortcutConflicts
        : null;
      const list = document.getElementById('shortcut-list');
      const rows = list ? Array.from(list.querySelectorAll('.trace-row')) : [];
      return {
        hasShortcutsArray: Array.isArray(tree.shortcuts),
        hasConflictsArray: Array.isArray(tree.shortcutConflicts),
        shortcuts,
        conflicts,
        listExists: Boolean(list),
        listText: list ? list.textContent : null,
        rowCount: rows.length,
        rowTags: rows.map((row) =>
          Array.from(row.children).map((child) => child.tagName)
        ),
        countText: document.getElementById('v-shortcut-count')?.textContent ?? null,
        conflictText: document.getElementById('v-shortcut-conflicts')?.textContent ?? null,
        repeatText: document.getElementById('v-shortcut-repeat')?.textContent ?? null,
        pillText: document.getElementById('shortcut-pill')?.textContent ?? null,
        injectedElements: list
          ? list.querySelectorAll('script,img,iframe,object,embed').length
          : -1
      };
    })()`
  );
  if (!shortcutsState?.hasShortcutsArray || !shortcutsState?.hasConflictsArray) {
    throw new Error(`快捷键调试快照字段不是数组：${JSON.stringify(shortcutsState)}`);
  }
  const shortcutEntries = shortcutsState.shortcuts;
  const shortcutConflicts = shortcutsState.conflicts;
  const hasSave = shortcutEntries.some(
    (entry) => entry?.binding === 'Ctrl+S' && entry?.command?.name === 'save'
  );
  const hasSaveAs = shortcutEntries.some(
    (entry) => entry?.binding === 'Ctrl+Shift+S' &&
      entry?.command?.name === 'save-as'
  );
  if (!hasSave || !hasSaveAs) {
    throw new Error(
      `快捷键快照缺少 Ctrl+S / Ctrl+Shift+S：${JSON.stringify(shortcutEntries)}`
    );
  }
  const shortcutArgsLeaked = shortcutEntries.some((entry) =>
    Object.prototype.hasOwnProperty.call(entry?.command ?? {}, 'args')
  );
  if (shortcutArgsLeaked) {
    throw new Error(`快捷键快照泄漏命令参数：${JSON.stringify(shortcutEntries)}`);
  }
  if (!shortcutsState.listExists) {
    throw new Error('缺少 Shortcuts DOM 卡片列表');
  }
  if (shortcutsState.countText !== String(shortcutEntries.length) ||
      shortcutsState.conflictText !== String(shortcutConflicts.length)) {
    throw new Error(
      `Shortcuts 卡片计数与快照不一致：${JSON.stringify({
        countText: shortcutsState.countText,
        conflictText: shortcutsState.conflictText,
        shortcuts: shortcutEntries.length,
        conflicts: shortcutConflicts.length
      })}`
    );
  }
  const shortcutDomText = String(shortcutsState.listText ?? '');
  if (!shortcutDomText.includes('Ctrl+S') ||
      !shortcutDomText.includes('Ctrl+Shift+S') ||
      !shortcutDomText.includes('app:save') ||
      !shortcutDomText.includes('app:save-as')) {
    throw new Error(`Shortcuts 卡片未按文本呈现绑定：${shortcutDomText}`);
  }
  const shortcutRowsAreTextOnly = shortcutsState.rowTags.every(
    (tags) => tags.length === 3 && tags.every((tag) => tag === 'SPAN')
  );
  if (!shortcutRowsAreTextOnly || shortcutsState.injectedElements !== 0) {
    throw new Error(
      `Shortcuts 卡片存在非文本节点：${JSON.stringify({
        rowTags: shortcutsState.rowTags,
        injectedElements: shortcutsState.injectedElements
      })}`
    );
  }

  // ---- 真实 Chrome keydown 默认动作闸门 ----
  // 框架的 window keydown 监听器先注册；这个探针后注册在同一个 window 冒泡
  // 阶段，因此读到的是框架处理后的 defaultPrevented。
  const keyFocus = await evaluate(
    send,
    `(async () => {
      window.__y901ShortcutDiag = [];
      if (!window.__y901ShortcutProbeInstalled) {
        window.__y901ShortcutProbeInstalled = true;
        window.addEventListener('keydown', (event) => {
          window.__y901ShortcutDiag.push({
            key: event.key,
            code: event.code,
            ctrl: event.ctrlKey,
            shift: event.shiftKey,
            repeat: event.repeat,
            defaultPrevented: event.defaultPrevented,
            activeId: document.activeElement?.id || '',
            activeTag: document.activeElement?.tagName || ''
          });
        });
      }
      window.y901Dev.setUiTraceEnabled(true);
      const canvasId = window.__y901ProbeCanvasId || 'y901-canvas';
      const canvas = document.getElementById(canvasId);
      const activeIsY901Focus = ${activeIsY901FocusSource};
      canvas.focus();
      await new Promise((resolve) => setTimeout(resolve, 80));
      window.y901Dev.clearUiTrace();
      await new Promise((resolve) => setTimeout(resolve, 80));
      const trace = window.y901Dev.snapshot().tree?.actionTrace ?? null;
      const active = document.activeElement;
      return {
        focused: activeIsY901Focus(active, canvas),
        activeIsCanvas: active === canvas,
        activeId: active?.id || '',
        activeTag: active?.tagName || '',
        activeOwner: active?.getAttribute?.('data-y901-editable-owner') || '',
        activeContenteditable: active?.getAttribute?.('contenteditable') || '',
        traceEnabled: trace?.enabled === true,
        traceEntryCount: Number(trace?.entryCount ?? -1),
        traceEntries: Array.isArray(trace?.entries) ? trace.entries.length : -1
      };
    })()`
  );
  if (!keyFocus?.focused) {
    throw new Error(
      `canvas/IME 代理未获得键盘焦点：${JSON.stringify(keyFocus)}`
    );
  }
  if (!keyFocus.traceEnabled ||
      Number(keyFocus.traceEntryCount) !== 0 ||
      Number(keyFocus.traceEntries) !== 0) {
    throw new Error(
      `UI shortcut trace 重新开启/清空失败：${JSON.stringify(keyFocus)}`
    );
  }

  const saveCommon = {
    key: 's',
    code: 'KeyS',
    modifiers: 2,
    windowsVirtualKeyCode: 83,
    nativeVirtualKeyCode: 83
  };
  await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...saveCommon });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...saveCommon });
  await sleep(60);
  const saveDiag = await evaluate(
    send,
    `window.__y901ShortcutDiag.slice()`
  );
  const saveEvents = saveDiag.filter(
    (entry) => entry.code === 'KeyS' && entry.ctrl && !entry.shift
  );
  const saveFirst = saveEvents.filter((entry) => entry.repeat === false).at(-1);
  if (!saveFirst || saveFirst.defaultPrevented !== true) {
    throw new Error(
      `已注册 Ctrl+S 未阻止浏览器默认动作：${JSON.stringify(saveEvents)}`
    );
  }

  const saveKeyTrace = await waitForUiActionTrace(
    send,
    (trace) =>
      Array.isArray(trace.entries) &&
      trace.entries.some((entry) => entry.category === 'key'),
    '等待真实 Ctrl+S key 进入 UI actionTrace'
  );
  const saveShortcutEntry = (saveKeyTrace.entries ?? []).find(
    (entry) =>
      entry.category === 'key' &&
      entry.shortcut?.binding === 'Ctrl+S' &&
      entry.shortcut?.dispatched === true &&
      entry.shortcut?.suppressedReason === null &&
      entry.shortcut?.command?.kind === 'app' &&
      entry.shortcut?.command?.name === 'save'
  );
  if (!saveShortcutEntry) {
    throw new Error(
      `Ctrl+S actionTrace shortcut 字段未集成或断言不符：${JSON.stringify(saveKeyTrace)}`
    );
  }
  const saveShortcutCommandHasArgs = Object.prototype.hasOwnProperty.call(
    saveShortcutEntry.shortcut.command,
    'args'
  );
  const saveShortcutTraceText = JSON.stringify(saveKeyTrace);
  if (saveShortcutCommandHasArgs ||
      jsonHasKey(saveKeyTrace, 'args') ||
      saveShortcutTraceText.includes('"args"')) {
    throw new Error(
      `Ctrl+S actionTrace 泄漏 command args：${saveShortcutTraceText}`
    );
  }
  const saveShortcutDom = await readUiTraceRows(send);
  const saveShortcutRowsAreTextOnly =
    Array.isArray(saveShortcutDom?.rows) &&
    saveShortcutDom.rows.length > 0 &&
    saveShortcutDom.rows.every(
      (row) =>
        Array.isArray(row.tags) &&
        row.tags.length === 3 &&
        row.tags.every((tag) => tag === 'SPAN')
    );
  const saveShortcutRow = (saveShortcutDom?.rows ?? []).find(
    (row) =>
      String(row.text).includes('shortcut Ctrl+S · dispatched · app:save')
  );
  if (!saveShortcutDom?.listExists ||
      !saveShortcutRow ||
      !saveShortcutRowsAreTextOnly ||
      saveShortcutDom.injectedElements !== 0) {
    throw new Error(
      `UI actionTrace DOM 未安全展示 Ctrl+S：${JSON.stringify(saveShortcutDom)}`
    );
  }

  await evaluate(
    send,
    `(() => {
      const canvasId = window.__y901ProbeCanvasId || 'y901-canvas';
      document.getElementById(canvasId).focus();
      return document.activeElement?.id || '';
    })()`
  );
  const unregisteredCommon = {
    key: 'k',
    code: 'KeyK',
    modifiers: 2,
    windowsVirtualKeyCode: 75,
    nativeVirtualKeyCode: 75
  };
  await send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    ...unregisteredCommon
  });
  await send('Input.dispatchKeyEvent', {
    type: 'keyUp',
    ...unregisteredCommon
  });
  await sleep(60);
  const unregisteredDiag = await evaluate(
    send,
    `window.__y901ShortcutDiag.slice()`
  );
  const unregisteredEvents = unregisteredDiag.filter(
    (entry) => entry.code === 'KeyK' && entry.ctrl && !entry.shift
  );
  const unregisteredFirst = unregisteredEvents
    .filter((entry) => entry.repeat === false)
    .at(-1);
  if (!unregisteredFirst || unregisteredFirst.defaultPrevented !== false) {
    throw new Error(
      `未注册 Ctrl+K 不应阻止浏览器默认动作：${JSON.stringify(unregisteredEvents)}`
    );
  }

  const repeatTraceStart = await evaluate(
    send,
    `(async () => {
      window.y901Dev.setUiTraceEnabled(true);
      const canvasId = window.__y901ProbeCanvasId || 'y901-canvas';
      const canvas = document.getElementById(canvasId);
      const activeIsY901Focus = ${activeIsY901FocusSource};
      canvas.focus();
      await new Promise((resolve) => setTimeout(resolve, 80));
      window.y901Dev.clearUiTrace();
      await new Promise((resolve) => setTimeout(resolve, 80));
      const snapshot = window.y901Dev.snapshot();
      const trace = snapshot.tree?.actionTrace ?? null;
      const active = document.activeElement;
      return {
        focused: activeIsY901Focus(active, canvas),
        activeIsCanvas: active === canvas,
        activeId: active?.id || '',
        activeTag: active?.tagName || '',
        activeOwner: active?.getAttribute?.('data-y901-editable-owner') || '',
        activeContenteditable: active?.getAttribute?.('contenteditable') || '',
        traceEnabled: trace?.enabled === true,
        traceEntryCount: Number(trace?.entryCount ?? -1),
        traceEntries: Array.isArray(trace?.entries) ? trace.entries.length : -1,
        commandCount: Number(snapshot.hostEvents?.commandCount ?? -1)
      };
    })()`
  );
  if (!repeatTraceStart?.focused) {
    throw new Error(
      `repeat 测试 canvas/IME 代理未获得键盘焦点：${JSON.stringify(repeatTraceStart)}`
    );
  }
  if (!repeatTraceStart.traceEnabled ||
      Number(repeatTraceStart.traceEntryCount) !== 0 ||
      Number(repeatTraceStart.traceEntries) !== 0 ||
      Number(repeatTraceStart.commandCount) < 0) {
    throw new Error(
      `repeat 测试 canvas/UI trace 状态不对：${JSON.stringify(repeatTraceStart)}`
    );
  }
  const repeatDiagStart = await evaluate(
    send,
    `window.__y901ShortcutDiag.length`
  );
  await send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    autoRepeat: false,
    ...saveCommon
  });
  await send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    autoRepeat: true,
    ...saveCommon
  });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...saveCommon });
  await sleep(60);
  const repeatDiag = await evaluate(
    send,
    `window.__y901ShortcutDiag.slice(${Number(repeatDiagStart)})`
  );
  const repeatEvents = repeatDiag.filter(
    (entry) => entry.code === 'KeyS' && entry.ctrl && !entry.shift
  );
  const repeatedSave = repeatEvents.find((entry) => entry.repeat === true);
  if (!repeatedSave || repeatedSave.defaultPrevented !== true) {
    throw new Error(
      `长按 repeat 的 Ctrl+S 未阻止浏览器默认动作：${JSON.stringify(repeatEvents)}`
    );
  }

  const repeatKeyTrace = await waitForUiActionTrace(
    send,
    (trace) =>
      Array.isArray(trace.entries) &&
      trace.entries.some((entry) => entry.category === 'keyRepeat'),
    '等待真实 Ctrl+S KeyRepeat 进入 UI actionTrace'
  );
  const repeatEntries = Array.isArray(repeatKeyTrace.entries)
    ? repeatKeyTrace.entries
    : [];
  const repeatDispatchEntry = repeatEntries.find(
    (entry) =>
      entry.category === 'key' &&
      entry.shortcut?.binding === 'Ctrl+S' &&
      entry.shortcut?.dispatched === true &&
      entry.shortcut?.suppressedReason === null
  );
  const repeatShortcutEntry = repeatEntries.find(
    (entry) =>
      entry.category === 'keyRepeat' &&
      entry.shortcut?.binding === 'Ctrl+S' &&
      entry.shortcut?.dispatched === false &&
      entry.shortcut?.suppressedReason === 'repeatDisabled'
  );
  if (!repeatDispatchEntry || !repeatShortcutEntry) {
    throw new Error(
      `Ctrl+S repeat actionTrace shortcut 字段未集成或断言不符：${JSON.stringify(repeatKeyTrace)}`
    );
  }
  await sleep(80);
  const repeatCommandCountAfter = await evaluate(
    send,
    `window.y901Dev.snapshot().hostEvents?.commandCount ?? null`
  );
  if (typeof repeatCommandCountAfter !== 'number') {
    throw new Error(
      `无法读取 repeat 前后 Host 命令计数：${JSON.stringify(repeatCommandCountAfter)}`
    );
  }
  const repeatCommandDelta =
    repeatCommandCountAfter - Number(repeatTraceStart.commandCount);
  if (repeatCommandDelta !== 1) {
    throw new Error(
      `Ctrl+S repeat 未抑制重复 save 命令：${JSON.stringify({
        before: repeatTraceStart.commandCount,
        after: repeatCommandCountAfter,
        delta: repeatCommandDelta,
        trace: repeatKeyTrace
      })}`
    );
  }
  const repeatShortcutDom = await readUiTraceRows(send);
  const repeatShortcutRowsAreTextOnly =
    Array.isArray(repeatShortcutDom?.rows) &&
    repeatShortcutDom.rows.length > 0 &&
    repeatShortcutDom.rows.every(
      (row) =>
        Array.isArray(row.tags) &&
        row.tags.length === 3 &&
        row.tags.every((tag) => tag === 'SPAN')
    );
  const repeatShortcutRow = (repeatShortcutDom?.rows ?? []).find(
    (row) =>
      String(row.text).includes(
        'shortcut Ctrl+S · suppressed(repeatDisabled) · app:save'
      )
  );
  if (!repeatShortcutDom?.listExists ||
      !repeatShortcutRow ||
      !repeatShortcutRowsAreTextOnly ||
      repeatShortcutDom.injectedElements !== 0) {
    throw new Error(
      `UI actionTrace DOM 未安全展示 repeat 抑制：${JSON.stringify(repeatShortcutDom)}`
    );
  }
  const repeatShortcutTraceText = JSON.stringify(repeatKeyTrace);
  if (jsonHasKey(repeatKeyTrace, 'args') ||
      repeatShortcutTraceText.includes('"args"')) {
    throw new Error(
      `Ctrl+S repeat actionTrace 泄漏 command args：${repeatShortcutTraceText}`
    );
  }

  // 文本编辑控件中的 Ctrl+V 必须保留浏览器原生 paste 链路。
  await focusTextInput(send, 'user-in');
  const textFocus = await evaluate(
    send,
    `(() => {
      const active = document.activeElement;
      const focusId = window.y901Dev.snapshot().tree?.focus ?? null;
      return {
        activeId: active?.id || '',
        activeTag: active?.tagName || '',
        focusId
      };
    })()`
  );
  if (textFocus?.focusId !== 'user-in' ||
      !['INPUT', 'TEXTAREA'].includes(textFocus?.activeTag)) {
    throw new Error(`文本输入焦点未建立：${JSON.stringify(textFocus)}`);
  }
  const pasteDiagStart = await evaluate(
    send,
    `window.__y901ShortcutDiag.length`
  );
  const pasteCommon = {
    key: 'v',
    code: 'KeyV',
    modifiers: 2,
    windowsVirtualKeyCode: 86,
    nativeVirtualKeyCode: 86
  };
  await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...pasteCommon });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', ...pasteCommon });
  await sleep(80);
  const pasteDiag = await evaluate(
    send,
    `window.__y901ShortcutDiag.slice(${Number(pasteDiagStart)})`
  );
  let pasteEvents = pasteDiag.filter(
    (entry) => entry.code === 'KeyV' && entry.ctrl && !entry.shift
  );
  let pasteInjection = 'cdp-rawKeyDown';
  if (!pasteEvents.length) {
    // Chrome 会把可编辑焦点下的 Ctrl+V 当作编辑命令，rawKeyDown 可能
    // 只走到浏览器 paste 链路而不派发页面 keydown；改用同一 DOM keydown
    // 注入，直接验证框架的 defaultPrevented 决策。
    const synthetic = await evaluate(
      send,
      `(() => {
        const event = new KeyboardEvent('keydown', {
          key: 'v',
          code: 'KeyV',
          ctrlKey: true,
          bubbles: true,
          cancelable: true
        });
        window.dispatchEvent(event);
        const last = window.__y901ShortcutDiag.at(-1) ?? null;
        return { defaultPrevented: event.defaultPrevented, last };
      })()`
    );
    if (!synthetic?.last ||
        synthetic.last.code !== 'KeyV' ||
        synthetic.last.ctrl !== true ||
        synthetic.last.defaultPrevented !== false ||
        synthetic.defaultPrevented !== false) {
      throw new Error(
        `文本输入 Ctrl+V 合成 keydown 未被框架正确放行：${JSON.stringify(synthetic)}`
      );
    }
    pasteEvents = [synthetic.last];
    pasteInjection = 'synthetic-keydown';
  }
  const pasteFirst = pasteEvents.filter((entry) => entry.repeat === false).at(-1);
  if (!pasteFirst || pasteFirst.defaultPrevented !== false) {
    throw new Error(
      `文本输入 Ctrl+V 不应阻止浏览器 paste：${JSON.stringify(pasteEvents)}`
    );
  }

  const runtimeErrors = diagnostics.filter((entry) =>
    entry.startsWith('exception:')
  );
  if (runtimeErrors.length) {
    throw new Error(`页面出现 RuntimeError：${runtimeErrors.join(' | ')}`);
  }

  return {
    api: {
      hasSet: initial.hasSet,
      hasClear: initial.hasClear,
      hasEnableButton: initial.hasEnableButton,
      hasDisableButton: initial.hasDisableButton,
      hasClearButton: initial.hasClearButton
    },
    initial: {
      enabled: initial.trace.enabled,
      capacity: Number(initial.trace.capacity),
      entryCount: Number(initial.trace.entryCount)
    },
    enabled: {
      enabled: enabled.enabled,
      capacity: Number(enabled.capacity),
      entryCount: Number(enabled.entryCount),
      dropped: Number(enabled.dropped)
    },
    recorded: {
      enabled: trace.enabled,
      capacity: Number(trace.capacity),
      entryCount: Number(trace.entryCount),
      dropped: Number(trace.dropped),
      actionNames: entries.map((entry) => entry.actionName).filter(Boolean),
      resultFlags: entries.map((entry) => entry.result ?? null),
      hostTraceEntries: active.hostTrace.length
    },
    cleared: {
      enabled: cleared.enabled,
      capacity: Number(cleared.capacity),
      entryCount: Number(cleared.entryCount)
    },
    disabled: {
      enabled: disabled.enabled,
      capacity: Number(disabled.capacity),
      entryCount: Number(disabled.entryCount)
    },
    shortcuts: {
      registered: shortcutEntries.length,
      conflicts: shortcutConflicts.length,
      bindings: shortcutEntries.map((entry) => String(entry.binding ?? '')),
      commandArgsLeaked: shortcutArgsLeaked,
      domCountMatches:
        shortcutsState.countText === String(shortcutEntries.length) &&
        shortcutsState.conflictText === String(shortcutConflicts.length),
      domRows: shortcutsState.rowCount,
      domTextOnly:
        shortcutRowsAreTextOnly && shortcutsState.injectedElements === 0
    },
    shortcutTrace: {
      enabled: repeatKeyTrace.enabled === true,
      save: {
        sequence: saveShortcutEntry.sequence,
        category: saveShortcutEntry.category,
        binding: saveShortcutEntry.shortcut.binding,
        repeat: saveShortcutEntry.shortcut.repeat,
        dispatched: saveShortcutEntry.shortcut.dispatched,
        suppressedReason: saveShortcutEntry.shortcut.suppressedReason,
        commandKind: saveShortcutEntry.shortcut.command.kind,
        commandName: saveShortcutEntry.shortcut.command.name,
        commandHasArgs: saveShortcutCommandHasArgs,
        domText: saveShortcutRow.text
      },
      repeat: {
        dispatchSequence: repeatDispatchEntry.sequence,
        sequence: repeatShortcutEntry.sequence,
        category: repeatShortcutEntry.category,
        binding: repeatShortcutEntry.shortcut.binding,
        repeat: repeatShortcutEntry.shortcut.repeat,
        dispatched: repeatShortcutEntry.shortcut.dispatched,
        suppressedReason: repeatShortcutEntry.shortcut.suppressedReason,
        commandCountBefore: Number(repeatTraceStart.commandCount),
        commandCountAfter: repeatCommandCountAfter,
        commandDelta: repeatCommandDelta,
        domText: repeatShortcutRow.text
      },
      argsLeaked: false,
      domRowsTextOnly:
        saveShortcutRowsAreTextOnly &&
        repeatShortcutRowsAreTextOnly &&
        saveShortcutDom.injectedElements === 0 &&
        repeatShortcutDom.injectedElements === 0
    },
    defaultActionGate: {
      savePrevented: saveFirst.defaultPrevented,
      unregisteredPrevented: unregisteredFirst.defaultPrevented,
      repeatedSave: {
        seen: Boolean(repeatedSave),
        defaultPrevented: repeatedSave?.defaultPrevented ?? null,
        repeatFlags: repeatEvents.map((entry) => entry.repeat)
      },
      textPastePrevented: pasteFirst.defaultPrevented,
      textPasteInjection: pasteInjection,
      textFocus
    },
    strictArgs: {
      overflowRejected: dispatched.overflow.ok === false,
      overflowError: String(dispatched.overflow.error ?? ''),
      overflowCommandDelta:
        Number(dispatched.afterOverflow) - Number(dispatched.beforeOverflow),
      overflowTreeUnchanged: dispatched.overflowTreeUnchanged
    },
    privacy: {
      actionSentinelLeaked: false,
      commandSentinelLeaked: false,
      payloadLikeHostDetails: wirePayloadDetails(active.hostTrace)
    },
    runtimeErrors,
    pass: true
  };
}

function wirePayloadDetails(hostTrace) {
  return hostTrace
    .map((entry) => String(entry.detail ?? ''))
    .filter((detail) => detail.includes('secret') || detail.includes('{') ||
      detail.includes('[') || detail.includes('EVENT_SECRET_901') ||
      detail.includes('COMMAND_SECRET_901'));
}

async function readTicksState(send) {
  return evaluate(
    send,
    `(() => {
      const snapshot = window.y901TicksSnapshot;
      if (typeof snapshot !== 'function') {
        return {
          ready: false,
          title: document.title,
          error: window.y901TicksError || 'window.y901TicksSnapshot 不存在'
        };
      }
      try {
        return {
          ready: true,
          title: document.title,
          snapshot: snapshot(),
          digest: typeof window.y901TickDigest === 'function'
            ? window.y901TickDigest()
            : ''
        };
      } catch (caught) {
        return {
          ready: false,
          title: document.title,
          error: String(caught && (caught.message || caught))
        };
      }
    })()`
  );
}

async function runTickMode(send) {
  const deadline = Date.now() + timeoutMs;
  let state = null;
  let lastIssue = '';
  while (Date.now() < deadline) {
    state = await readTicksState(send);
    if (state?.ready && Number(state.snapshot?.debug?.ticks ?? 0) >= 3) break;
    lastIssue =
      state?.error ||
      state?.snapshot?.debug?.lastFrame?.error ||
      '';
    await sleep(50);
  }
  if (!state?.ready) {
    throw new Error(
      `ticks 页面未就绪：${lastIssue || state?.title || 'unknown'}`
    );
  }
  if (Number(state.snapshot?.debug?.ticks ?? 0) < 3) {
    throw new Error(
      `等待 Tick 心跳超时：${JSON.stringify(state.snapshot?.debug ?? null)}`
    );
  }

  const before = state.snapshot;
  const firstDigest = state.digest;
  await sleep(250);
  const afterState = await readTicksState(send);
  if (!afterState?.ready) {
    throw new Error(`读取 Tick 后状态失败：${afterState?.error || 'unknown'}`);
  }
  const after = afterState.snapshot;
  let secondDigest = afterState.digest;
  if (!secondDigest || secondDigest === firstDigest) {
    // Spinner（8 相位）与 Skeleton（12 相位）在 24 个 Tick 后会同时回到原相位；
    // 若采样恰好撞上整周期，再隔 100ms 取一次，避免把“刚好回到同一相位”误判成静止。
    await sleep(100);
    const retry = await readTicksState(send);
    if (!retry?.ready) {
      throw new Error(`读取 Tick 重试状态失败：${retry?.error || 'unknown'}`);
    }
    secondDigest = retry.digest;
  }

  if (after?.schemaVersion !== 1) {
    throw new Error(`Tick 快照 schema 错误：${after?.schemaVersion}`);
  }
  if (after?.instance?.runtimeId !== 'ticks') {
    throw new Error(`Tick 实例 id 错误：${after?.instance?.runtimeId}`);
  }
  if (after?.renderer?.renderer !== '2d') {
    throw new Error(`ticks 页面默认渲染器应为 2d：${after?.renderer?.renderer}`);
  }
  const tickSubscribers = Number(after?.tree?.tickSubscribers ?? 0);
  if (tickSubscribers < 2) {
    throw new Error(`wants_tick 订阅者不足：${tickSubscribers}`);
  }
  const tickDelta =
    Number(after?.debug?.ticks ?? 0) - Number(before?.debug?.ticks ?? 0);
  const frameDelta =
    Number(after?.debug?.frames ?? 0) - Number(before?.debug?.frames ?? 0);
  const uploadDelta =
    Number(after?.renderer?.uploadedFrames ?? 0) -
    Number(before?.renderer?.uploadedFrames ?? 0);
  if (tickDelta < 5) {
    throw new Error(
      `250ms 内 Tick 增长过少：${tickDelta}（${JSON.stringify(before?.debug)} -> ${JSON.stringify(after?.debug)}）`
    );
  }
  if (frameDelta < 5) {
    throw new Error(`250ms 内帧数增长过少：${frameDelta}`);
  }
  if (uploadDelta < 5) {
    throw new Error(
      `动画帧没有持续上屏：uploadedFrames +${uploadDelta}（tick +${tickDelta}）`
    );
  }
  if (Number(after?.debug?.tickPeriodMs ?? 0) !== 16) {
    throw new Error(
      `有订阅者时 Tick 节拍应为 16ms：${after?.debug?.tickPeriodMs}`
    );
  }
  if (!firstDigest || !secondDigest || firstDigest === secondDigest) {
    throw new Error(
      `Tick 后 canvas 像素没有变化：digest=${firstDigest}/${secondDigest}`
    );
  }

  return {
    runtimeId: after.instance.runtimeId,
    tickSubscribers,
    ticks: after.debug.ticks,
    tickDelta,
    frames: after.debug.frames,
    frameDelta,
    uploadedFrames: after.renderer.uploadedFrames,
    uploadDelta,
    tickPeriodMs: after.debug.tickPeriodMs,
    digestChanged: true,
    digests: `${firstDigest}->${secondDigest}`,
  };
}

async function runTemplateLifecycleMode(send) {
  const deadline = Date.now() + timeoutMs;
  let initial = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      initial = await evaluate(
        send,
        `(async () => {
          const module = await import('./pkg/y901_app_template.js');
          if (typeof module.y901_debug_snapshot_for !== 'function') {
            return { ready: false, error: '模板 wasm 缺少 y901_debug_snapshot_for' };
          }
          try {
            const snapshot = JSON.parse(module.y901_debug_snapshot_for('default'));
            return {
              ready: Boolean(snapshot?.instance?.treeInstalled),
              snapshot,
              runtimes: JSON.parse(module.y901_debug_runtimes())
            };
          } catch (error) {
            return { ready: false, error: String(error) };
          }
        })()`
      );
      if (initial?.ready) break;
      lastError = initial?.error ?? 'UI 树尚未安装';
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  if (!initial?.ready) {
    throw new Error(
      `模板默认 runtime 未登记或首帧未就绪：${lastError}；` +
        `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
    );
  }
  const instance = initial.snapshot?.instance ?? {};
  if (instance.runtimeId !== 'default' || instance.canvasId !== 'y901-canvas') {
    throw new Error(
      `模板 runtime 身份错误：runtime=${instance.runtimeId} canvas=${instance.canvasId}`
    );
  }
  if (!initial.snapshot?.instance?.treeInstalled || !initial.snapshot?.instance?.hostInstalled) {
    throw new Error(
      `模板运行时未安装 tree/host：${JSON.stringify(initial.snapshot?.instance)}`
    );
  }
  if (
    !Array.isArray(initial.runtimes) ||
    !initial.runtimes.some((entry) => entry.runtimeId === 'default')
  ) {
    throw new Error(`模板 runtime 不在注册表：${JSON.stringify(initial.runtimes)}`);
  }
  const imeBefore = await evaluate(
    send,
    `Boolean(document.getElementById('y901-ime'))`
  );
  if (!imeBefore) {
    throw new Error('模板启动后没有创建默认 IME 桥（install 未完成）');
  }

  // 第二次调用 create_runtime() 必须返回可处理错误，而不是 wasm trap。
  // 模板的 start() 会把 create_runtime().run(...) 的 Err 映射成 JS 异常。
  const duplicateStart = await evaluate(
    send,
    `(async () => {
      const module = await import('./pkg/y901_app_template.js');
      try {
        await module.start();
        return { rejected: false, message: '' };
      } catch (error) {
        return { rejected: true, message: String(error?.message || error) };
      }
    })()`
  );
  if (
    !duplicateStart?.rejected ||
    !/已存在|占用|runtime id|canvas 已挂载/i.test(duplicateStart.message)
  ) {
    throw new Error(
      `模板重复 create_runtime() 没有返回可处理错误：${JSON.stringify(duplicateStart)}`
    );
  }

  const outcome = await evaluate(
    send,
    `(async () => {
      const module = await import('./pkg/y901_app_template.js');
      const report = JSON.parse(
        module.y901_tree_action_for('default', 'quit', 'click', 'null')
      );
      // 让 Host::command 内请求的 microtask 在借用结束后完成清理。
      await new Promise((resolve) => setTimeout(resolve, 120));
      let probeError = '';
      let snapshotError = '';
      try {
        module.y901_tree_probe_for('default');
      } catch (error) {
        probeError = String(error);
      }
      try {
        module.y901_debug_snapshot_for('default');
      } catch (error) {
        snapshotError = String(error);
      }
      return {
        report,
        probeError,
        snapshotError,
        runtimes: JSON.parse(module.y901_debug_runtimes()),
        imeGone: !document.getElementById('y901-ime'),
        imeMultilineGone: !document.getElementById('y901-ime-multiline'),
        canvasStayed: Boolean(document.getElementById('y901-canvas')),
        title: document.title
      };
    })()`
  );
  if (!outcome?.report?.ok || outcome.report.handled !== true) {
    throw new Error(`模板 Quit action 未成功派发：${JSON.stringify(outcome?.report)}`);
  }
  if (!outcome.probeError.includes('找不到 runtime')) {
    throw new Error(
      `Quit 后默认 runtime 仍可访问：probeError=${JSON.stringify(outcome.probeError)}`
    );
  }
  if (!outcome.snapshotError.includes('找不到 runtime')) {
    throw new Error(
      `Quit 后调试快照仍可访问：snapshotError=${JSON.stringify(outcome.snapshotError)}`
    );
  }
  if (!Array.isArray(outcome.runtimes) || outcome.runtimes.length !== 0) {
    throw new Error(`Quit 后 runtime 注册表未清空：${JSON.stringify(outcome.runtimes)}`);
  }
  if (!outcome.imeGone) {
    throw new Error('Quit 后隐藏 IME 输入框没有被移除');
  }
  if (!outcome.imeMultilineGone) {
    throw new Error('Quit 后隐藏多行 IME textarea 没有被移除');
  }
  if (!outcome.canvasStayed) {
    throw new Error('Quit 不应移除 canvas 本身');
  }

  return {
    runtimeId: instance.runtimeId,
    canvasId: instance.canvasId,
    treeInstalled: true,
    imeBefore: true,
    imeGone: outcome.imeGone,
    imeMultilineGone: outcome.imeMultilineGone,
    canvasStayed: outcome.canvasStayed,
    runtimesAfter: outcome.runtimes.length,
    quitHandled: outcome.report.handled,
    duplicateStartRejected: duplicateStart.rejected,
    duplicateStartMessage: duplicateStart.message,
    title: outcome.title
  };
}

async function runA11yLazyMode(send) {
  const deadline = Date.now() + timeoutMs;
  let ready = false;
  while (Date.now() < deadline) {
    ready = await evaluate(
      send,
      `document.title === 'Y901 a11y ready' &&
       Boolean(document.getElementById('y901-a11y'))`
    );
    if (ready) break;
    await sleep(50);
  }
  if (!ready) {
    throw new Error(
      `a11y.html 未完成首轮启动：title/ARIA 未就绪（${diagnostics.slice(-4).join(' | ') || 'none'}）`
    );
  }

  const result = await evaluate(
    send,
    `(async () => {
      const module = await import('./pkg-a11y/y901_shell.js?v=gpu-scene-20261203');
      module.y901_dispose();
      await new Promise((resolve) => setTimeout(resolve, 200));

      const canvas = document.getElementById('y901-canvas');
      if (!canvas) throw new Error('缺少 y901-canvas');
      // 把 canvas 移到 documentElement，随后删掉 body：这模拟 wasm 在 body
      // 尚未解析时启动，同时保留 canvas 供 getElementById 查找。
      document.documentElement.appendChild(canvas);
      if (document.body) document.body.remove();
      const bodyGone = document.body === null;
      const ariaBefore = Boolean(document.getElementById('y901-a11y'));

      module.y901_start_a11y();
      await new Promise((resolve) => setTimeout(resolve, 0));
      const body = document.createElement('body');
      document.documentElement.appendChild(body);
      const bodyReady = document.body === body;

      const until = performance.now() + 5000;
      while (
        (!document.getElementById('y901-a11y') ||
          !document.getElementById('y901-ime') ||
          !document.getElementById('y901-ime-multiline')) &&
        performance.now() < until
      ) {
        await new Promise((resolve) => requestAnimationFrame(resolve));
      }
      const container = document.getElementById('y901-a11y');
      const ime = document.getElementById('y901-ime');
      const textarea = document.getElementById('y901-ime-multiline');
      const active = document.activeElement;
      return {
        bodyGone,
        bodyReady,
        ariaBefore,
        ariaAfter: Boolean(container),
        role: container?.getAttribute('role') || '',
        nodes: container
          ? container.querySelectorAll('[data-y901-id]').length
          : 0,
        imeInput: Boolean(ime),
        imeTextarea: Boolean(textarea),
        imeInputCount: document.querySelectorAll('#y901-ime').length,
        imeTextareaCount: document.querySelectorAll('#y901-ime-multiline').length,
        imeInputTag: ime?.tagName || '',
        imeTextareaTag: textarea?.tagName || '',
        focusStolen: active === ime || active === textarea
      };
    })()`
  );

  if (
    !result.bodyGone ||
    !result.bodyReady ||
    result.ariaBefore ||
    !result.ariaAfter ||
    result.role !== 'application' ||
    !(result.nodes > 0) ||
    !result.imeInput ||
    !result.imeTextarea ||
    result.imeInputCount !== 1 ||
    result.imeTextareaCount !== 1 ||
    result.imeInputTag !== 'INPUT' ||
    result.imeTextareaTag !== 'TEXTAREA' ||
    result.focusStolen
  ) {
    throw new Error(`ARIA 惰性重试断言失败：${JSON.stringify(result)}`);
  }
  return { mode: 'a11y-lazy', ...result };
}

async function runEditableMirrorMode(send) {
  const config = await waitForDomValue(
    send,
    `window.y901EditableConfig || null`,
    (value) => Boolean(value?.emailId && value?.phoneId && value?.sensitiveId),
    '等待 editable mirror 页面配置'
  );

  const readyTree = await waitForTree(
    send,
    (tree) => {
      const node = findNode(tree, config.emailId);
      return node && node.rect && node.rect.w > 0 && node.rect.h > 0;
    },
    '等待 editable mirror 页面布局完成'
  );
  const emailClick = await focusNode(send, config.emailId);
  const emailMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeOwner !== '' &&
      state.activeInsideContainer &&
      state.ime.active === false &&
      state.ime.ariaHidden === 'true' &&
      state.textarea.ariaHidden === 'true' &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待邮箱单行输入进入可编辑 ARIA 镜像'
  );
  const emailInitial = await waitForTextInput(
    send,
    config.emailId,
    (state) => state.focused === true,
    '等待邮箱 TextInput 获得框架焦点'
  );
  if (emailMirror.activeText !== emailInitial.text) {
    throw new Error(
      `邮箱镜像初始文本不一致：mirror=${JSON.stringify(
        emailMirror.activeText
      )} widget=${JSON.stringify(emailInitial.text)}`
    );
  }

  const emailAx = await waitForMirrorAx(
    send,
    config.emailId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      ax.role === 'textbox' &&
      ax.name === config.emailLabel,
    '等待邮箱镜像在 Chrome AXTree 中成为焦点 textbox'
  );
  const emailProxyAx = await readImeProxyAxNode(send, 'y901-ime');
  const emailTextareaAx = await readImeProxyAxNode(
    send,
    'y901-ime-multiline'
  );
  if (
    (emailProxyAx.found && emailProxyAx.focused) ||
    (emailTextareaAx.found && emailTextareaAx.focused)
  ) {
    throw new Error(
      `镜像聚焦时隐藏原生代理仍在 AX 焦点：ime=${JSON.stringify(
        emailProxyAx
      )} textarea=${JSON.stringify(emailTextareaAx)}`
    );
  }

  const typedChars = ['a', 'b', 'c'];
  let typedState = emailInitial;
  for (const ch of typedChars) {
    const expected = `${typedState.text}${ch}`;
    await dispatchKey(send, {
      key: ch,
      code: `Key${ch.toUpperCase()}`,
      virtualKeyCode: ch.toUpperCase().charCodeAt(0),
      text: ch,
    });
    typedState = await waitForTextInput(
      send,
      config.emailId,
      (state) => state.text === expected,
      `等待 ASCII ${JSON.stringify(ch)} 进入 TextInput`
    );
  }
  const typedMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === typedState.text &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(typedState.text, typedState.cursor),
    '等待镜像文本与光标回写 ASCII 输入'
  );

  const backspaceText = Array.from(typedState.text).slice(0, -1).join('');
  await dispatchKey(send, {
    key: 'Backspace',
    code: 'Backspace',
    virtualKeyCode: 8,
  });
  const backspaceState = await waitForTextInput(
    send,
    config.emailId,
    (state) => state.text === backspaceText,
    '等待 Backspace 通过框架删除镜像文本'
  );
  const backspaceMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === backspaceState.text,
    '等待镜像文本与 Backspace 同步'
  );

  await send('Input.insertText', { text: '你' });
  const unicodeState = await waitForTextInput(
    send,
    config.emailId,
    (state) => state.text === `${backspaceState.text}你`,
    '等待 Unicode 文本通过 input 事件进入 TextInput'
  );
  const unicodeMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === unicodeState.text &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(unicodeState.text, unicodeState.cursor),
    '等待镜像文本与 Unicode 光标同步'
  );

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  await sleep(250);
  const enterState = await waitForTextInput(
    send,
    config.emailId,
    (state) => state.text === unicodeState.text,
    '等待 Enter 被单行镜像拒绝'
  );
  const enterMirror = await readEditableMirrorState(send);
  if (
    enterMirror.activeText !== unicodeState.text ||
    /[\r\n\u2028\u2029]/.test(enterMirror.activeText)
  ) {
    throw new Error(
      `Enter 在单行镜像中产生了换行：${JSON.stringify({
        widget: enterState.text,
        mirror: enterMirror.activeText,
      })}`
    );
  }

  const compositionStart = utf16OffsetFromUtf8Byte(
    unicodeState.text,
    unicodeState.cursor
  );
  await send('Input.imeSetComposition', {
    text: 'ni',
    selectionStart: 2,
    selectionEnd: 2,
    replacementStart: compositionStart,
    replacementEnd: compositionStart,
  });
  const composingState = await waitForTextInput(
    send,
    config.emailId,
    (state) => state.text === unicodeState.text && state.preedit === 'ni',
    '等待真实 IME 预编辑串进入镜像 TextInput'
  );
  const composingMirror = await readEditableMirrorState(send);
  await send('Input.insertText', { text: '你' });
  const committedState = await waitForTextInput(
    send,
    config.emailId,
    (state) =>
      state.text === `${unicodeState.text}你` && state.preedit === '',
    '等待真实 IME 提交文本并清空预编辑'
  );
  const committedMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === committedState.text &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(committedState.text, committedState.cursor),
    '等待 IME 提交后的镜像文本与选区'
  );

  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  const selectedState = await waitForTextInput(
    send,
    config.emailId,
    (state) =>
      state.anchor === 0 && state.cursor === state.len && state.len > 0,
    '等待 Ctrl+A 在镜像 TextInput 中全选'
  );
  const selectedMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.selection.anchorOffset === 0 &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(selectedState.text, selectedState.len),
    '等待镜像 DOM Selection 全选'
  );
  const replacementText = '全选替换';
  await send('Input.insertText', { text: replacementText });
  const replacedState = await waitForTextInput(
    send,
    config.emailId,
    (state) => state.text === replacementText,
    '等待全选替换写入 TextInput'
  );
  const replacedMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === replacementText &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待镜像文本与全选替换同步'
  );
  const replacedAx = await waitForMirrorAx(
    send,
    config.emailId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      normalizeAxText(ax.value) === replacementText,
    '等待镜像 Chrome AX value 同步全选替换'
  );

  // 镜像拒绝浏览器原生 paste 的默认富文本路径；Ctrl+V 仍必须走 Y901
  // 剪贴板缓存，并且只插入一次。随后 Ctrl+Z / Ctrl+Y 必须由框架撤销栈处理，
  // 不能被 contenteditable 的原生 history 再执行一次。
  await sleep(850);
  const pasteMarker = uniqueMarker('PASTE');
  await copyExternalTextToClipboard(send, pasteMarker);
  await focusNode(send, config.emailId);
  await dispatchModifierKey(send, 'End', 'End', 35, 2);
  await waitForTextInput(
    send,
    config.emailId,
    (state) =>
      state.focused === true &&
      state.text === replacementText &&
      state.cursor === state.len,
    '等待粘贴前邮箱镜像光标位于文末'
  );
  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const pastedText = replacementText + pasteMarker;
  const pasteState = await waitForTextInput(
    send,
    config.emailId,
    (state) => state.text === pastedText,
    '等待 Ctrl+V 只把外部文本粘贴进单行镜像一次'
  );
  const pasteMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === pastedText &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(pastedText, pasteState.cursor),
    '等待单行镜像同步 Ctrl+V 粘贴文本与光标'
  );
  const pasteAx = await waitForMirrorAx(
    send,
    config.emailId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      normalizeAxText(ax.value) === pastedText,
    '等待单行镜像 AX value 同步 Ctrl+V 粘贴'
  );

  await dispatchCtrlKey(send, 'z', 'KeyZ', 90);
  const undoState = await waitForTextInput(
    send,
    config.emailId,
    (state) => state.text === replacementText,
    '等待 Ctrl+Z 由框架撤销单行镜像粘贴'
  );
  const undoMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === replacementText,
    '等待单行镜像同步 Ctrl+Z 撤销'
  );
  await dispatchCtrlKey(send, 'y', 'KeyY', 89);
  const redoState = await waitForTextInput(
    send,
    config.emailId,
    (state) => state.text === pastedText,
    '等待 Ctrl+Y 由框架重做单行镜像粘贴'
  );
  const redoMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.emailId &&
      state.activeText === pastedText &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(pastedText, redoState.cursor),
    '等待单行镜像同步 Ctrl+Y 重做'
  );

  const phoneClick = await focusNode(send, config.phoneId);
  const phoneMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.phoneId &&
      state.activeContenteditable === 'plaintext-only' &&
      state.owned.length === 1 &&
      state.owned[0].id === config.phoneId &&
      state.contenteditable.length === 1,
    '等待邮箱切换到电话后仍使用可编辑镜像'
  );
  const phoneState = await waitForTextInput(
    send,
    config.phoneId,
    (state) => state.focused === true,
    '等待电话 TextInput 获得焦点'
  );
  if (phoneMirror.activeText !== phoneState.text) {
    throw new Error(
      `电话镜像文本不一致：mirror=${JSON.stringify(
        phoneMirror.activeText
      )} widget=${JSON.stringify(phoneState.text)}`
    );
  }
  const phoneAx = await waitForMirrorAx(
    send,
    config.phoneId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      ax.name === config.phoneLabel &&
      normalizeAxText(ax.value) === phoneState.text,
    '等待电话镜像进入 Chrome AXTree 焦点'
  );

  const sensitiveClick = await focusNode(send, config.sensitiveId);
  const sensitiveDom = await waitForEditableMirror(
    send,
    (state) =>
      state.ime.active === true &&
      state.ime.type === 'password' &&
      state.ime.ariaHidden !== 'true' &&
      state.owned.length === 0 &&
      state.contenteditable.length === 0,
    '等待敏感密码回到隐藏 type=password 原生代理'
  );
  if (!sensitiveDom.ime.valueEmpty || sensitiveDom.secretLeak.any) {
    throw new Error(
      `敏感字段泄漏到镜像/隐藏代理：${JSON.stringify({
        proxyValueLength: sensitiveDom.ime.valueLength,
        proxyValueEmpty: sensitiveDom.ime.valueEmpty,
        secretLeak: sensitiveDom.secretLeak,
      })}`
    );
  }
  const passwordAx = await readImeProxyAxNode(send, 'y901-ime');
  if (
    !passwordAx.found ||
    passwordAx.ignored ||
    !passwordAx.focused ||
    passwordAx.value !== ''
  ) {
    throw new Error(
      `敏感密码 AX 不正确：${JSON.stringify(passwordAx)}`
    );
  }

  const phoneClickAgain = await focusNode(send, config.phoneId);
  await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.phoneId &&
      state.activeContenteditable === 'plaintext-only',
    '等待从密码返回电话镜像'
  );
  const tamperSeed = await evaluate(
    send,
    `(() => {
      const container = document.getElementById('y901-a11y');
      const content = container?.querySelector(
        '[data-y901-aria-content="true"]'
      );
      const find = (id) =>
        Array.from(container?.querySelectorAll('[data-y901-id]') || []).find(
          (node) => node.getAttribute('data-y901-id') === id
        ) || null;
      const email = find(${JSON.stringify(config.emailId)});
      const phone = find(${JSON.stringify(config.phoneId)});
      const table = find('form-summary');
      const rows = table
        ? Array.from(table.children).filter((node) =>
            String(node.getAttribute('data-y901-id') || '').startsWith(
              'form-summary#'
            )
          )
        : [];
      if (!container || !content || !email || !phone || !table || rows.length < 3) {
        return {
          ok: false,
          hasContainer: Boolean(container),
          hasContent: Boolean(content),
          hasEmail: Boolean(email),
          hasPhone: Boolean(phone),
          hasTable: Boolean(table),
          rows: rows.length
        };
      }
      window.__y901EditableTamper = {
        container,
        content,
        email,
        phone,
        table,
        rows,
        tableOrder: Array.from(table.children)
          .map((node) => node.getAttribute('data-y901-id') || '')
          .filter(Boolean)
      };
      return {
        ok: true,
        nodeCount: container.querySelectorAll('[data-y901-id]').length,
        tableOrder: Array.from(table.children)
          .map((node) => node.getAttribute('data-y901-id') || '')
          .filter(Boolean),
        directChildren: Array.from(container.children).map(
          (node) => node.id || node.getAttribute('role') || ''
        )
      };
    })()`
  );
  if (!tamperSeed?.ok) {
    throw new Error(`editable mirror 篡改基线失败：${JSON.stringify(tamperSeed)}`);
  }

  const cloneTamper = await evaluate(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      const clone = state.email.cloneNode(true);
      clone.setAttribute('data-y901-fake', 'clone');
      state.email.replaceWith(clone);
      state.clone = clone;
      return {
        originalConnected: state.email.isConnected,
        cloneConnected: clone.isConnected,
        nodeCount: state.container.querySelectorAll('[data-y901-id]').length
      };
    })()`
  );
  if (cloneTamper.originalConnected || !cloneTamper.cloneConnected) {
    throw new Error(`同数量克隆替换准备失败：${JSON.stringify(cloneTamper)}`);
  }
  const cloneRecovered = await waitForDomValue(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      const live = Array.from(
        state.container.querySelectorAll('[data-y901-id]')
      ).find(
        (node) =>
          node.getAttribute('data-y901-id') ===
          ${JSON.stringify(config.emailId)}
      );
      return {
        sameNode: live === state.email,
        originalConnected: state.email.isConnected,
        cloneConnected: state.clone.isConnected,
        nodeCount: state.container.querySelectorAll('[data-y901-id]').length
      };
    })()`,
    (value) =>
      value?.sameNode === true &&
      value.originalConnected === true &&
      value.cloneConnected === false &&
      value.nodeCount === tamperSeed.nodeCount,
    '等待同数量克隆替换恢复同一邮箱节点'
  );

  const reorderTamper = await evaluate(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      const [first, second, third] = state.rows;
      state.table.insertBefore(third, first);
      state.table.insertBefore(second, third);
      return {
        rowsSameNode: state.rows.every((row) => row.isConnected),
        order: Array.from(state.table.children)
          .map((node) => node.getAttribute('data-y901-id') || '')
          .filter(Boolean)
      };
    })()`
  );
  if (
    !reorderTamper.rowsSameNode ||
    reorderTamper.order.join('|') === tamperSeed.tableOrder.join('|')
  ) {
    throw new Error(`镜像行重排准备失败：${JSON.stringify(reorderTamper)}`);
  }
  const reorderRecovered = await waitForDomValue(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      return {
        order: Array.from(state.table.children)
          .map((node) => node.getAttribute('data-y901-id') || '')
          .filter(Boolean),
        rowsSameNode: state.rows.every((row) => row.isConnected),
        rowRefsMatch: state.rows.every(
          (row, index) => state.table.children[index] === row
        )
      };
    })()`,
    (value) =>
      value?.rowsSameNode === true &&
      value.order.join('|') === tamperSeed.tableOrder.join('|'),
    '等待纯重排恢复原行顺序'
  );

  const injectionTamper = await evaluate(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      state.content.appendChild(
        document.createTextNode('INJECTED_CONTENT_TEXT')
      );
      state.table.appendChild(
        document.createTextNode('INJECTED_TABLE_TEXT')
      );
      state.container.appendChild(
        document.createTextNode('INJECTED_CONTAINER_TEXT')
      );
      state.phone.setAttribute('aria-hidden', 'true');
      state.phone.setAttribute('aria-describedby', 'page-fake');
      state.phone.setAttribute('data-y901-fake', '1');
      const fake = document.createElement('div');
      fake.setAttribute('role', 'button');
      fake.textContent = 'page fake button';
      state.container.appendChild(fake);
      state.fake = fake;
      return {
        contentTextNodes: Array.from(state.content.childNodes).filter(
          (node) => node.nodeType === 3
        ).length,
        tableTextNodes: Array.from(state.table.childNodes).filter(
          (node) => node.nodeType === 3
        ).length,
        containerTextNodes: Array.from(state.container.childNodes).filter(
          (node) => node.nodeType === 3
        ).length,
        phoneAriaHidden: state.phone.getAttribute('aria-hidden') || ''
      };
    })()`
  );
  const injectionRecovered = await waitForDomValue(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      const containerTextNodes = Array.from(state.container.childNodes).filter(
        (node) => node.nodeType === 3
      ).length;
      const directChildren = Array.from(state.container.children);
      return {
        contentTextNodes: Array.from(state.content.childNodes).filter(
          (node) => node.nodeType === 3
        ).length,
        tableTextNodes: Array.from(state.table.childNodes).filter(
          (node) => node.nodeType === 3
        ).length,
        containerTextNodes,
        fakeConnected: state.fake.isConnected,
        directChildCount: directChildren.length,
        phoneAriaHidden: state.phone.getAttribute('aria-hidden'),
        phoneDescribedBy: state.phone.getAttribute('aria-describedby'),
        phoneFake: state.phone.getAttribute('data-y901-fake'),
        phoneOwner: state.phone.getAttribute('data-y901-editable-owner') || '',
        phoneEditable: state.phone.getAttribute('contenteditable') || ''
      };
    })()`,
    (value) =>
      value?.contentTextNodes === 0 &&
      value.tableTextNodes === 0 &&
      value.containerTextNodes === 0 &&
      value.fakeConnected === false &&
      value.directChildCount === 2 &&
      value.phoneAriaHidden === null &&
      value.phoneDescribedBy === null &&
      value.phoneFake === null &&
      value.phoneOwner !== '' &&
      value.phoneEditable === 'plaintext-only',
    '等待注入文本/伪节点/外部 ARIA 属性被清理'
  );

  const removeTamper = await evaluate(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      state.email.remove();
      return {
        connected: state.email.isConnected,
        nodeCount: state.container.querySelectorAll('[data-y901-id]').length
      };
    })()`
  );
  if (removeTamper.connected) {
    throw new Error(`单节点删除未生效：${JSON.stringify(removeTamper)}`);
  }
  const removeRecovered = await waitForDomValue(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      const live = Array.from(
        state.container.querySelectorAll('[data-y901-id]')
      ).find(
        (node) =>
          node.getAttribute('data-y901-id') ===
          ${JSON.stringify(config.emailId)}
      );
      return {
        sameNode: live === state.email,
        connected: state.email.isConnected,
        nodeCount: state.container.querySelectorAll('[data-y901-id]').length
      };
    })()`,
    (value) =>
      value?.sameNode === true &&
      value.connected === true &&
      value.nodeCount === tamperSeed.nodeCount,
    '等待被删除的单个镜像节点恢复'
  );

  const clearTamper = await evaluate(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      state.content.textContent = '';
      return {
        nodeCount: state.container.querySelectorAll('[data-y901-id]').length
      };
    })()`
  );
  if (clearTamper.nodeCount !== 0) {
    throw new Error(`清空内容层未生效：${JSON.stringify(clearTamper)}`);
  }
  const clearRecovered = await waitForDomValue(
    send,
    `(() => {
      const state = window.__y901EditableTamper;
      const live = Array.from(
        state.container.querySelectorAll('[data-y901-id]')
      );
      return {
        nodeCount: live.length,
        phoneSameNode: live.some((node) => node === state.phone),
        emailSameNode: live.some((node) => node === state.email),
        contentConnected: state.content.isConnected
      };
    })()`,
    (value) =>
      value?.nodeCount === tamperSeed.nodeCount &&
      value.phoneSameNode === true &&
      value.emailSameNode === true &&
      value.contentConnected === true,
    '等待外部清空内容层后的完整镜像恢复'
  );

  await focusNode(send, config.phoneId);
  const restoredMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === config.phoneId &&
      state.activeContenteditable === 'plaintext-only' &&
      state.owned.length === 1,
    '等待篡改恢复后重新聚焦电话镜像'
  );

  const disposeInvoked = await evaluate(
    send,
    `(() => {
      if (typeof window.y901Dispose !== 'function') return false;
      window.y901Dispose();
      return true;
    })()`
  );
  if (!disposeInvoked) {
    throw new Error('页面没有暴露 y901_dispose');
  }
  const disposed = await waitForDomValue(
    send,
    `(() => ({
      ariaContainerExists: Boolean(document.getElementById('y901-a11y')),
      imeExists: Boolean(document.getElementById('y901-ime')),
      textareaExists: Boolean(document.getElementById('y901-ime-multiline')),
      ownedNodes: Array.from(
        document.querySelectorAll('[data-y901-editable-owner]')
      ).length,
      contenteditableNodes: Array.from(
        document.querySelectorAll('[contenteditable]')
      ).length
    }))()`,
    (value) =>
      value?.ariaContainerExists === false &&
      value.imeExists === false &&
      value.textareaExists === false &&
      value.ownedNodes === 0,
    '等待 dispose 清理镜像/原生代理'
  );

  return {
    ids: {
      email: config.emailId,
      phone: config.phoneId,
      sensitive: config.sensitiveId
    },
    layout: {
      emailRect: readyTree ? findNode(readyTree, config.emailId)?.rect : null,
      emailClick,
      phoneClick,
      sensitiveClick,
      phoneClickAgain
    },
    email: {
      activeTag: emailMirror.activeTag,
      activeY901Id: emailMirror.activeY901Id,
      contenteditable: emailMirror.activeContenteditable,
      owner: emailMirror.activeOwner,
      proxiesHidden:
        emailMirror.ime.ariaHidden === 'true' &&
        emailMirror.textarea.ariaHidden === 'true',
      ax: {
        role: emailAx.role,
        name: emailAx.name,
        focused: emailAx.focused,
        value: emailAx.value
      },
      proxyAxFocused: emailProxyAx.focused,
      textareaAxFocused: emailTextareaAx.focused
    },
    ascii: {
      text: typedState.text,
      mirrorText: typedMirror.activeText,
      focusOffset: typedMirror.selection.focusOffset
    },
    backspace: {
      text: backspaceState.text,
      mirrorText: backspaceMirror.activeText
    },
    unicode: {
      text: unicodeState.text,
      mirrorText: unicodeMirror.activeText,
      enterText: enterMirror.activeText
    },
    composition: {
      composingText: composingState.text,
      preedit: composingState.preedit,
      composingMirrorText: composingMirror.activeText,
      committedText: committedState.text,
      committedMirrorText: committedMirror.activeText
    },
    selectAll: {
      anchor: selectedState.anchor,
      cursor: selectedState.cursor,
      mirrorAnchor: selectedMirror.selection.anchorOffset,
      mirrorFocus: selectedMirror.selection.focusOffset,
      text: replacedState.text,
      mirrorText: replacedMirror.activeText,
      axValue: replacedAx.value
    },
    clipboard: {
      marker: pasteMarker,
      pastedText: pasteState.text,
      mirrorText: pasteMirror.activeText,
      axValue: pasteAx.value,
      undoText: undoState.text,
      undoMirrorText: undoMirror.activeText,
      redoText: redoState.text,
      redoMirrorText: redoMirror.activeText
    },
    phone: {
      text: phoneState.text,
      mirrorText: phoneMirror.activeText,
      axName: phoneAx.name,
      axValue: phoneAx.value
    },
    sensitive: {
      activeId: sensitiveDom.ime.id,
      type: sensitiveDom.ime.type,
      ariaHidden: sensitiveDom.ime.ariaHidden,
      proxyValueLength: sensitiveDom.ime.valueLength,
      proxyValueEmpty: sensitiveDom.ime.valueEmpty,
      ownedNodes: sensitiveDom.owned.length,
      contenteditableNodes: sensitiveDom.contenteditable.length,
      secretLeak: sensitiveDom.secretLeak,
      ax: {
        found: passwordAx.found,
        ignored: passwordAx.ignored,
        focused: passwordAx.focused,
        role: passwordAx.role,
        name: passwordAx.name,
        value: passwordAx.value
      }
    },
    tamper: {
      baseline: tamperSeed,
      clone: cloneRecovered,
      reorder: reorderRecovered,
      injection: {
        before: injectionTamper,
        after: injectionRecovered
      },
      remove: removeRecovered,
      clear: clearRecovered,
      restoredMirror: {
        activeY901Id: restoredMirror.activeY901Id,
        owned: restoredMirror.owned.length
      }
    },
    disposal: disposed
  };
}

async function runEditableTextAreaMode(send) {
  const noteId = 'note-in';
  const afterId = 'after-in';
  const initialText = '第一行\n第二行';
  const replacementText = '替换\n完成';

  const readyTree = await waitForTree(
    send,
    (tree) => {
      const note = findNode(tree, noteId);
      const after = findNode(tree, afterId);
      return (
        note &&
        note.rect &&
        note.rect.w > 0 &&
        note.rect.h > 0 &&
        after &&
        after.rect &&
        after.rect.w > 0 &&
        after.rect.h > 0
      );
    },
    '等待多行 editable textarea 页面布局完成'
  );

  const noteClick = await focusNode(send, noteId);
  const initialMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeMultiline === 'true' &&
      /white-space:\s*pre-wrap/.test(state.activeStyle) &&
      state.activeTailSentinel === false &&
      state.activeOwner !== '' &&
      state.activeInsideContainer &&
      state.ime.active === false &&
      state.ime.ariaHidden === 'true' &&
      state.textarea.ariaHidden === 'true' &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待多行 TextArea 进入可编辑 ARIA 镜像'
  );
  const initialArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.focused === true,
    '等待多行 TextArea 获得框架焦点'
  );
  if (initialArea.text !== initialText) {
    throw new Error(
      `多行 TextArea 初始文本不一致：widget=${JSON.stringify(
        initialArea.text
      )} expected=${JSON.stringify(initialText)}`
    );
  }
  if (initialMirror.activeText !== initialText) {
    throw new Error(
      `多行镜像初始文本不一致：mirror=${JSON.stringify(
        initialMirror.activeText
      )} widget=${JSON.stringify(initialArea.text)}`
    );
  }

  const initialAx = await waitForMirrorAx(
    send,
    noteId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      ax.role === 'textbox' &&
      ax.name === '备注' &&
      ax.multiline === true &&
      normalizeAxText(ax.value) === normalizeAxText(initialText),
    '等待多行镜像进入 Chrome AXTree 焦点 textbox'
  );
  const proxyAx = await readImeProxyAxNode(send, 'y901-ime');
  const textareaAx = await readImeProxyAxNode(send, 'y901-ime-multiline');
  if (
    (proxyAx.found && proxyAx.focused) ||
    (textareaAx.found && textareaAx.focused)
  ) {
    throw new Error(
      `多行镜像聚焦时隐藏原生代理仍在 AX 焦点：ime=${JSON.stringify(
        proxyAx
      )} textarea=${JSON.stringify(textareaAx)}`
    );
  }

  await dispatchModifierKey(send, 'End', 'End', 35, 2);
  const endArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.cursor === state.len && state.len > 0,
    '等待 Ctrl+End 把 TextArea 光标移到文末'
  );
  await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(endArea.text, endArea.cursor),
    '等待镜像 DOM Selection 跟随 Ctrl+End'
  );

  await send('Input.insertText', { text: '\u200B' });
  const zeroWidthArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.text === `${initialText}\u200B`,
    '等待合法 U+200B 进入多行 TextArea'
  );
  const zeroWidthMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === zeroWidthArea.text &&
      state.activeTailSentinel === false,
    '等待多行镜像保留正文末尾的合法 U+200B'
  );
  await dispatchKey(send, {
    key: 'Backspace',
    code: 'Backspace',
    virtualKeyCode: 8,
  });
  const zeroWidthRemoved = await waitForTextArea(
    send,
    noteId,
    (state) => state.text === initialText,
    '等待 Backspace 删除合法的 U+200B'
  );
  await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === zeroWidthRemoved.text &&
      state.activeTailSentinel === false,
    '等待多行镜像同步删除合法 U+200B'
  );

  let typedArea = zeroWidthRemoved;
  for (const ch of ['a', 'b', 'c']) {
    const expected = `${typedArea.text}${ch}`;
    await dispatchKey(send, {
      key: ch,
      code: `Key${ch.toUpperCase()}`,
      virtualKeyCode: ch.toUpperCase().charCodeAt(0),
      text: ch,
    });
    typedArea = await waitForTextArea(
      send,
      noteId,
      (state) => state.text === expected,
      `等待 ASCII ${JSON.stringify(ch)} 进入多行 TextArea`
    );
  }
  await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === typedArea.text &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(typedArea.text, typedArea.cursor),
    '等待多行镜像同步 ASCII 文本与光标'
  );

  await dispatchKey(send, {
    key: 'Backspace',
    code: 'Backspace',
    virtualKeyCode: 8,
  });
  const backspaceText = Array.from(typedArea.text).slice(0, -1).join('');
  const backspaceArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.text === backspaceText,
    '等待 Backspace 删除多行 TextArea 文本'
  );
  await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === backspaceText,
    '等待多行镜像同步 Backspace'
  );
  await dispatchKey(send, {
    key: 'c',
    code: 'KeyC',
    virtualKeyCode: 67,
    text: 'c',
  });
  await waitForTextArea(
    send,
    noteId,
    (state) => state.text === typedArea.text,
    '等待 Backspace 后重新输入字符'
  );

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  await sleep(250);
  const enterArea = await readTextArea(send, noteId);
  const expectedEnter = `${typedArea.text}\n`;
  if (
    !enterArea ||
    enterArea.text !== expectedEnter ||
    enterArea.cursor !== enterArea.len
  ) {
    throw new Error(
      `Enter 在多行镜像中换行次数不正确：widget=${JSON.stringify(
        enterArea?.text
      )} expected=${JSON.stringify(
        expectedEnter
      )} cursor=${JSON.stringify(
        enterArea?.cursor
      )} len=${JSON.stringify(enterArea?.len)}`
    );
  }
  const enterMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === expectedEnter &&
      state.activeTailSentinel === true &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(expectedEnter, enterArea.len),
    '等待 Enter 后的多行镜像只包含一个换行且光标在文末'
  );
  await dispatchKey(send, {
    key: 'z',
    code: 'KeyZ',
    virtualKeyCode: 90,
    text: 'z',
  });
  await sleep(250);
  const afterEnterTyped = await readTextArea(send, noteId);
  if (afterEnterTyped?.text !== `${expectedEnter}z`) {
    throw new Error(
      `新行继续输入位置错误：widget=${JSON.stringify(afterEnterTyped)}`
    );
  }
  await sleep(250);
  const afterZMirror = await readEditableMirrorState(send);
  const afterZIdOk = afterZMirror.activeY901Id === noteId;
  const afterZTextOk = afterZMirror.activeText === afterEnterTyped.text;
  const afterZSentinelOk = afterZMirror.activeTailSentinel === false;
  if (!(afterZIdOk && afterZTextOk && afterZSentinelOk)) {
    throw new Error(
      `新行字符镜像同步错误：widget=${JSON.stringify(
        afterEnterTyped.text
      )} mirror=${JSON.stringify(
        afterZMirror.activeText
      )} activeId=${JSON.stringify(
        afterZMirror.activeY901Id
      )} widgetCodes=${JSON.stringify(
        Array.from(afterEnterTyped.text).map((ch) => ch.codePointAt(0))
      )} mirrorCodes=${JSON.stringify(
        Array.from(afterZMirror.activeText).map((ch) => ch.codePointAt(0))
      )} checks=${JSON.stringify({
        afterZIdOk,
        afterZTextOk,
        afterZSentinelOk
      })} noteId=${JSON.stringify(noteId)}`
    );
  }

  const compositionStart = utf16OffsetFromUtf8Byte(
    afterEnterTyped.text,
    afterEnterTyped.cursor
  );
  await send('Input.imeSetComposition', {
    text: 'ni',
    selectionStart: 2,
    selectionEnd: 2,
    replacementStart: compositionStart,
    replacementEnd: compositionStart,
  });
  const composingArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.text === afterEnterTyped.text && state.preedit === 'ni',
    '等待真实 IME 预编辑串进入多行 TextArea'
  );
  const composingMirror = await readEditableMirrorState(send);
  await send('Input.insertText', { text: '你' });
  const committedArea = await waitForTextArea(
    send,
    noteId,
    (state) =>
      state.text === `${afterEnterTyped.text}你` && state.preedit === '',
    '等待真实 IME 提交文本并清空多行 TextArea 预编辑'
  );
  const committedMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === committedArea.text &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(committedArea.text, committedArea.cursor),
    '等待 IME 提交后的多行镜像文本与选区'
  );

  await dispatchCtrlKey(send, 'a', 'KeyA', 65);
  const selectedArea = await waitForTextArea(
    send,
    noteId,
    (state) =>
      state.anchor === 0 && state.cursor === state.len && state.len > 0,
    '等待 Ctrl+A 在多行 TextArea 中全选'
  );
  await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.selection.anchorOffset === 0 &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(selectedArea.text, selectedArea.len),
    '等待多行镜像 DOM Selection 全选'
  );
  await send('Input.insertText', { text: '替换' });
  await waitForTextArea(
    send,
    noteId,
    (state) => state.text === '替换',
    '等待全选内容被首段替换'
  );
  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  await waitForTextArea(
    send,
    noteId,
    (state) => state.text === '替换\n',
    '等待全选替换后由框架插入换行'
  );
  await send('Input.insertText', { text: '完成' });
  const replacedArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.text === replacementText,
    '等待含换行的全选替换写入多行 TextArea'
  );
  const replacedMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === replacementText &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1 &&
      state.activeTailSentinel === false,
    '等待多行镜像文本与含换行的全选替换同步'
  );
  const replacedAx = await waitForMirrorAx(
    send,
    noteId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      ax.multiline === true &&
      normalizeAxText(ax.value) === normalizeAxText(replacementText),
    '等待多行镜像 Chrome AX value 同步全选替换'
  );

  // 多行镜像同样必须只接受框架剪贴板路径；换行粘贴不能被
  // contenteditable 默认动作复制成双份，撤销/重做也必须回写镜像。
  await sleep(850);
  const pasteMarker = `粘贴\n甲-${globalThis.crypto.randomUUID().slice(0, 8)}`;
  const pastedText = replacementText + pasteMarker;
  await copyExternalTextToClipboard(send, pasteMarker);
  await focusNode(send, noteId);
  await dispatchModifierKey(send, 'End', 'End', 35, 2);
  await waitForTextArea(
    send,
    noteId,
    (state) =>
      state.focused === true &&
      state.text === replacementText &&
      state.cursor === state.len,
    '等待粘贴前多行镜像光标位于文末'
  );
  await dispatchCtrlKey(send, 'v', 'KeyV', 86);
  const pasteArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.text === pastedText,
    '等待 Ctrl+V 只把含换行的外部文本粘贴进多行镜像一次'
  );
  const pasteMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === pastedText &&
      state.activeTailSentinel === false &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(pastedText, pasteArea.cursor),
    '等待多行镜像同步含换行粘贴与光标'
  );
  const pasteAx = await waitForMirrorAx(
    send,
    noteId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      ax.multiline === true &&
      normalizeAxText(ax.value) === normalizeAxText(pastedText),
    '等待多行镜像 AX value 同步含换行粘贴'
  );

  await dispatchCtrlKey(send, 'z', 'KeyZ', 90);
  const undoArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.text === replacementText,
    '等待 Ctrl+Z 由框架撤销多行镜像粘贴'
  );
  const undoMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === replacementText &&
      state.activeTailSentinel === false,
    '等待多行镜像同步 Ctrl+Z 撤销'
  );
  await dispatchCtrlKey(send, 'y', 'KeyY', 89);
  const redoArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.text === pastedText,
    '等待 Ctrl+Y 由框架重做多行镜像粘贴'
  );
  const redoMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === pastedText &&
      state.activeTailSentinel === false &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(pastedText, redoArea.cursor),
    '等待多行镜像同步 Ctrl+Y 重做'
  );

  const afterClick = await focusNode(send, afterId);
  const afterMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === afterId &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeMultiline === 'false' &&
      state.activeStyle === '' &&
      state.owned.length === 1 &&
      state.owned[0].id === afterId &&
      state.contenteditable.length === 1 &&
      state.contenteditable[0].id === afterId,
    '等待多行 TextArea 切换到单行 TextInput 镜像'
  );
  const afterState = await waitForTextInput(
    send,
    afterId,
    (state) => state.focused === true,
    '等待单行 TextInput 获得框架焦点'
  );
  if (afterMirror.activeText !== afterState.text) {
    throw new Error(
      `单行镜像文本不一致：mirror=${JSON.stringify(
        afterMirror.activeText
      )} widget=${JSON.stringify(afterState.text)}`
    );
  }
  const afterAx = await waitForMirrorAx(
    send,
    afterId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      ax.role === 'textbox' &&
      ax.name === '切换目标' &&
      ax.multiline === false &&
      normalizeAxText(ax.value) === normalizeAxText(afterState.text),
    '等待单行镜像进入 Chrome AXTree 焦点 textbox'
  );
  const noteCleaned = await evaluate(
    send,
    `(() => {
      const node = Array.from(
        document.getElementById('y901-a11y')?.querySelectorAll('[data-y901-id]') || []
      ).find(
        (candidate) =>
          candidate.getAttribute('data-y901-id') === ${JSON.stringify(noteId)}
      );
      return node
        ? {
            contenteditable: node.getAttribute('contenteditable'),
            owner: node.getAttribute('data-y901-editable-owner'),
            style: node.getAttribute('style'),
            multiline: node.getAttribute('aria-multiline')
          }
        : null;
    })()`
  );
  if (
    !noteCleaned ||
    noteCleaned.contenteditable !== null ||
    noteCleaned.owner !== null ||
    noteCleaned.style !== null
  ) {
    throw new Error(
      `离开多行镜像后 note-in 仍残留可编辑属性：${JSON.stringify(noteCleaned)}`
    );
  }

  await dispatchKey(send, {
    key: 'Enter',
    code: 'Enter',
    virtualKeyCode: 13,
  });
  await sleep(250);
  const singleEnterState = await readTextInput(send, afterId);
  const singleEnterMirror = await readEditableMirrorState(send);
  if (
    singleEnterState?.text !== afterState.text ||
    singleEnterMirror.activeText !== afterState.text ||
    /[\r\n\u2028\u2029]/.test(singleEnterMirror.activeText)
  ) {
    throw new Error(
      `切换后的单行镜像未拒绝 Enter：${JSON.stringify({
        widget: singleEnterState?.text,
        mirror: singleEnterMirror.activeText
      })}`
    );
  }

  const noteClickAgain = await focusNode(send, noteId);
  const restoredArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.focused === true && state.text === pastedText,
    '等待切回多行 TextArea 后正文保持'
  );
  const restoredMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeMultiline === 'true' &&
      /white-space:\s*pre-wrap/.test(state.activeStyle) &&
      state.activeText === pastedText &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1 &&
      state.activeTailSentinel === false,
    '等待切回多行 TextArea 镜像并保留换行'
  );
  const restoredAx = await waitForMirrorAx(
    send,
    noteId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      ax.multiline === true &&
      normalizeAxText(ax.value) === normalizeAxText(pastedText),
    '等待切回多行镜像后 Chrome AX 焦点与值恢复'
  );

  const disposeInvoked = await evaluate(
    send,
    `(() => {
      if (typeof window.y901Dispose !== 'function') return false;
      window.y901Dispose();
      return true;
    })()`
  );
  if (!disposeInvoked) {
    throw new Error('页面没有暴露 y901_dispose');
  }
  const disposed = await waitForDomValue(
    send,
    `(() => ({
      ariaContainerExists: Boolean(document.getElementById('y901-a11y')),
      imeExists: Boolean(document.getElementById('y901-ime')),
      textareaExists: Boolean(document.getElementById('y901-ime-multiline')),
      ownedNodes: Array.from(
        document.querySelectorAll('[data-y901-editable-owner]')
      ).length,
      contenteditableNodes: Array.from(
        document.querySelectorAll('[contenteditable]')
      ).length
    }))()`,
    (value) =>
      value?.ariaContainerExists === false &&
      value.imeExists === false &&
      value.textareaExists === false &&
      value.ownedNodes === 0 &&
      value.contenteditableNodes === 0,
    '等待 dispose 清理多行镜像/原生代理'
  );

  return {
    ids: { note: noteId, after: afterId },
    layout: {
      noteRect: findNode(readyTree, noteId)?.rect,
      afterRect: findNode(readyTree, afterId)?.rect,
      noteClick,
      afterClick,
      noteClickAgain
    },
    initial: {
      text: initialArea.text,
      mirrorText: initialMirror.activeText,
      style: initialMirror.activeStyle,
      tailSentinel: initialMirror.activeTailSentinel,
      ax: {
        role: initialAx.role,
        name: initialAx.name,
        focused: initialAx.focused,
        multiline: initialAx.multiline,
        value: initialAx.value
      },
      proxyAxFocused: proxyAx.focused,
      textareaAxFocused: textareaAx.focused
    },
    zeroWidth: {
      text: zeroWidthArea.text,
      mirrorText: zeroWidthMirror.activeText,
      tailSentinel: zeroWidthMirror.activeTailSentinel,
      removedText: zeroWidthRemoved.text
    },
    ascii: {
      text: typedArea.text,
      cursor: typedArea.cursor,
      backspaceText: backspaceArea.text
    },
    enter: {
      text: enterArea.text,
      mirrorText: enterMirror.activeText,
      tailSentinel: enterMirror.activeTailSentinel,
      continuedText: afterEnterTyped.text
    },
    composition: {
      preedit: composingArea.preedit,
      composingMirrorText: composingMirror.activeText,
      committedText: committedArea.text,
      committedMirrorText: committedMirror.activeText
    },
    selectAll: {
      anchor: selectedArea.anchor,
      cursor: selectedArea.cursor,
      text: replacedArea.text,
      mirrorText: replacedMirror.activeText,
      axValue: replacedAx.value,
      axMultiline: replacedAx.multiline
    },
    clipboard: {
      marker: pasteMarker,
      pastedText: pasteArea.text,
      mirrorText: pasteMirror.activeText,
      axValue: pasteAx.value,
      undoText: undoArea.text,
      undoMirrorText: undoMirror.activeText,
      redoText: redoArea.text,
      redoMirrorText: redoMirror.activeText
    },
    singleLine: {
      text: afterState.text,
      mirrorText: afterMirror.activeText,
      style: afterMirror.activeStyle,
      multiline: afterMirror.activeMultiline,
      noteCleaned,
      ax: {
        name: afterAx.name,
        multiline: afterAx.multiline,
        value: afterAx.value
      },
      enterText: singleEnterState?.text,
      enterMirrorText: singleEnterMirror.activeText
    },
    restore: {
      text: restoredArea.text,
      mirrorText: restoredMirror.activeText,
      style: restoredMirror.activeStyle,
      ax: {
        focused: restoredAx.focused,
        multiline: restoredAx.multiline,
        value: restoredAx.value
      }
    },
    disposal: disposed
  };
}

async function runNvdaEditableTextAreaMode(send) {
  const noteId = 'note-in';
  const initialText = '第一行\n第二行';
  const asciiText = 'nvda';
  const typedMarker = '镜';
  const expectedText = `${initialText}${asciiText}${typedMarker}`;

  await waitForTree(
    send,
    (tree) => {
      const note = findNode(tree, noteId);
      return note && note.rect && note.rect.w > 0 && note.rect.h > 0;
    },
    '等待 NVDA 镜像页面布局完成'
  );

  const noteClick = await focusNode(send, noteId);
  const initialMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeMultiline === 'true' &&
      /white-space:\s*pre-wrap/.test(state.activeStyle) &&
      state.activeTailSentinel === false &&
      state.activeOwner !== '' &&
      state.activeInsideContainer &&
      state.activeText === initialText &&
      state.ime.active === false &&
      state.ime.ariaHidden === 'true' &&
      state.textarea.ariaHidden === 'true' &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待多行 TextArea 进入 NVDA 可编辑镜像'
  );
  const initialArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.focused === true && state.text === initialText,
    '等待多行 TextArea 初始状态'
  );
  const initialAx = await waitForMirrorAx(
    send,
    noteId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      ax.role === 'textbox' &&
      ax.name === '备注' &&
      ax.multiline === true &&
      normalizeAxText(ax.value) === normalizeAxText(initialText),
    '等待多行镜像进入 NVDA 可见 AX 焦点'
  );
  const initialProxyAx = await readImeProxyAxNode(send, 'y901-ime');
  const initialTextareaAx = await readImeProxyAxNode(
    send,
    'y901-ime-multiline'
  );
  if (
    (initialProxyAx.found && initialProxyAx.focused) ||
    (initialTextareaAx.found && initialTextareaAx.focused)
  ) {
    throw new Error(
      `NVDA 镜像聚焦时隐藏原生代理仍在 AX 焦点：ime=${JSON.stringify(
        initialProxyAx
      )} textarea=${JSON.stringify(initialTextareaAx)}`
    );
  }

  await dispatchModifierKey(send, 'End', 'End', 35, 2);
  await waitForTextArea(
    send,
    noteId,
    (state) => state.cursor === state.len && state.len > 0,
    '等待 Ctrl+End 把 NVDA 镜像光标移到文末'
  );

  let typedArea = initialArea;
  for (const ch of asciiText) {
    const expected = `${typedArea.text}${ch}`;
    await dispatchKey(send, {
      key: ch,
      code: `Key${ch.toUpperCase()}`,
      virtualKeyCode: ch.toUpperCase().charCodeAt(0),
      text: ch,
    });
    typedArea = await waitForTextArea(
      send,
      noteId,
      (state) => state.text === expected,
      `等待 NVDA 镜像键入 ASCII ${JSON.stringify(ch)}`
    );
  }

  await send('Input.insertText', { text: typedMarker });
  const finalArea = await waitForTextArea(
    send,
    noteId,
    (state) => state.text === expectedText && state.preedit === '',
    '等待 NVDA 镜像键入中文标记'
  );
  const finalMirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeText === expectedText &&
      state.activeTailSentinel === false &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1 &&
      state.selection.focusOffset ===
        utf16OffsetFromUtf8Byte(expectedText, finalArea.len),
    '等待 NVDA 镜像 DOM 同步键入正文'
  );
  const finalAx = await waitForMirrorAx(
    send,
    noteId,
    (ax) =>
      ax.found &&
      !ax.ignored &&
      ax.focused &&
      ax.role === 'textbox' &&
      ax.name === '备注' &&
      ax.multiline === true &&
      normalizeAxText(ax.value) === normalizeAxText(expectedText),
    '等待 NVDA 镜像 AX value 同步键入正文'
  );
  const finalProxyAx = await readImeProxyAxNode(send, 'y901-ime');
  const finalTextareaAx = await readImeProxyAxNode(
    send,
    'y901-ime-multiline'
  );

  // Keep the window alive long enough for NVDA to emit its final speech event.
  await sleep(1500);

  return {
    id: noteId,
    mode: 'nvda-editable-textarea',
    click: noteClick,
    typed: {
      ascii: asciiText,
      marker: typedMarker,
      text: finalArea.text,
      mirrorText: finalMirror.activeText,
      axValue: finalAx.value,
      axDescription: finalAx.description,
      mirrorActive: finalMirror.activeY901Id === noteId,
      proxyAxFocused: finalProxyAx.found && finalProxyAx.focused,
      textareaAxFocused: finalTextareaAx.found && finalTextareaAx.focused
    },
    initial: {
      text: initialArea.text,
      mirrorText: initialMirror.activeText,
      axValue: initialAx.value
    },
    speechWindowMs: 1500
  };
}

async function runNvdaEditableReadMode(send) {
  const noteId = 'note-in';
  await waitForTree(
    send,
    (tree) => {
      const note = findNode(tree, noteId);
      return note && note.rect && note.rect.w > 0 && note.rect.h > 0;
    },
    '等待 NVDA 镜像只读页面布局完成'
  );
  const area = await waitForTextArea(
    send,
    noteId,
    (state) => state.focused === true,
    '等待 UIA 焦点返回多行 TextArea'
  );
  const mirror = await waitForEditableMirror(
    send,
    (state) =>
      state.activeY901Id === noteId &&
      state.activeContenteditable === 'plaintext-only' &&
      state.activeMultiline === 'true' &&
      state.ime.active === false &&
      state.ime.ariaHidden === 'true' &&
      state.textarea.ariaHidden === 'true' &&
      state.owned.length === 1 &&
      state.contenteditable.length === 1,
    '等待 UIA 焦点返回后的多行可编辑镜像'
  );
  const ax = await waitForMirrorAx(
    send,
    noteId,
    (node) => node.found && !node.ignored && node.focused,
    '等待 UIA 焦点返回后的镜像 AX 焦点'
  );
  const proxyAx = await readImeProxyAxNode(send, 'y901-ime');
  const textareaAx = await readImeProxyAxNode(send, 'y901-ime-multiline');

  return {
    id: noteId,
    mode: 'nvda-editable-read',
    text: area.text,
    mirrorText: mirror.activeText,
    axValue: ax.value,
    axName: ax.name,
    axMultiline: ax.multiline,
    mirrorActive: mirror.activeY901Id === noteId,
    proxyAxFocused: proxyAx.found && proxyAx.focused,
    textareaAxFocused: textareaAx.found && textareaAx.focused
  };
}

const WORKBENCH_REQUIRED_IDS = [
  'workbench.root',
  'workbench.table',
  'workbench.palette',
  'workbench.toasts',
  'workbench.dialog'
];
const WORKBENCH_DEBUG_EXPORTS = [
  'y901_clipboard_probe',
  'y901_renderer_probe',
  'y901_renderer_probe_for',
  'y901_event_probe',
  'y901_event_probe_for',
  'y901_tree_probe',
  'y901_tree_probe_for',
  'y901_tree_action_for',
  'y901_debug_snapshot',
  'y901_debug_snapshot_for',
  'y901_debug_bundle',
  'y901_debug_bundle_for',
  'y901_text_input_probe',
  'y901_text_input_probe_for',
  'y901_text_area_probe',
  'y901_text_area_probe_for'
];
const WORKBENCH_PIXEL_EXPRESSION = `(() => {
  const canvas = document.getElementById('y901-canvas');
  if (!canvas) return { error: 'missing canvas' };
  const ctx = canvas.getContext('2d');
  if (!ctx) return { error: 'missing 2d context' };
  const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
  const base = [data[0], data[1], data[2], data[3]];
  const colors = new Set();
  let nonBackground = 0;
  let sampled = 0;
  for (let i = 0; i < data.length; i += 4 * 7) {
    sampled++;
    const key = (data[i] << 16) | (data[i + 1] << 8) | data[i + 2];
    if (colors.size < 64) colors.add(key);
    if (
      Math.abs(data[i] - base[0]) > 8 ||
      Math.abs(data[i + 1] - base[1]) > 8 ||
      Math.abs(data[i + 2] - base[2]) > 8 ||
      Math.abs(data[i + 3] - base[3]) > 8
    ) {
      nonBackground++;
    }
  }
  return {
    width: canvas.width,
    height: canvas.height,
    sampled,
    colors: colors.size,
    nonBackground
  };
})()`;
const WORKBENCH_PALETTE_ARIA_EXPRESSION = `(() => {
  const byY901Id = (id) =>
    document.querySelector('[data-y901-id="' + id + '"]');
  const dialog = byY901Id('workbench.palette');
  const search = byY901Id('workbench.palette#search');
  const listbox = byY901Id('workbench.palette#listbox');
  return {
    dialogRole: dialog?.getAttribute('role') || '',
    searchRole: search?.getAttribute('role') || '',
    listboxRole: listbox?.getAttribute('role') || '',
    listboxParent: listbox?.parentElement?.getAttribute('data-y901-id') || '',
    dialogActive: dialog?.getAttribute('aria-activedescendant') || '',
    listboxActive: listbox?.getAttribute('aria-activedescendant') || '',
    directOptions: dialog
      ? dialog.querySelectorAll(':scope > [role="option"]').length
      : -1,
    listboxOptions: listbox
      ? listbox.querySelectorAll(':scope > [role="option"]').length
      : -1
  };
})()`;

function workbenchPaletteAriaOk(state) {
  return Boolean(
    state &&
      state.dialogRole === 'dialog' &&
      state.searchRole === 'textbox' &&
      state.listboxRole === 'listbox' &&
      state.listboxParent === 'workbench.palette' &&
      state.dialogActive === '' &&
      state.listboxActive !== '' &&
      state.directOptions === 0 &&
      state.listboxOptions > 0
  );
}

async function waitForWorkbenchReady(send) {
  const deadline = Date.now() + timeoutMs;
  let lastReady = false;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      lastReady = Boolean(
        await evaluate(send, 'window.y901WorkbenchReady === true')
      );
      if (lastReady) break;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  if (!lastReady) {
    throw new Error(
      `工作台 Web 入口未就绪：${lastError || 'y901WorkbenchReady 未置位'}；` +
        `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
    );
  }
}

async function waitForWorkbenchPixels(send, deadline = Date.now() + timeoutMs) {
  let pixels = null;
  while (Date.now() < deadline) {
    pixels = await evaluate(send, WORKBENCH_PIXEL_EXPRESSION);
    if (
      pixels &&
      pixels.width > 0 &&
      pixels.height > 0 &&
      pixels.colors >= 4 &&
      pixels.nonBackground >= 50
    ) {
      break;
    }
    await sleep(50);
  }
  if (pixels?.error) throw new Error(`工作台 canvas 读取失败：${pixels.error}`);
  if (!(pixels.width > 0) || !(pixels.height > 0)) {
    throw new Error(`工作台 canvas 尺寸无效：${JSON.stringify(pixels)}`);
  }
  if (pixels.colors < 4 || pixels.nonBackground < 50) {
    throw new Error(`工作台 canvas 未出现真实界面像素：${JSON.stringify(pixels)}`);
  }
  return pixels;
}

async function readWorkbenchDom(send) {
  return evaluate(
    send,
    `(() => {
      const root = document.getElementById('y901-a11y');
      const requiredIds = ${JSON.stringify(WORKBENCH_REQUIRED_IDS)};
      const byId = (id) =>
        root?.querySelector('[data-y901-id="' + id + '"]') || null;
      const nodes = {};
      const missing = [];
      for (const id of requiredIds) {
        const node = byId(id);
        if (!node) {
          missing.push(id);
          nodes[id] = { found: false };
          continue;
        }
        nodes[id] = {
          found: true,
          role: node.getAttribute('role') || '',
          focused: node.getAttribute('data-y901-focused') === 'true',
          ariaHidden: node.getAttribute('aria-hidden') || ''
        };
      }
      return {
        containerFound: Boolean(root),
        missing,
        nodes,
        windowToolbarPresent: Boolean(byId('workbench.window-toolbar')),
        activeElement: {
          id: document.activeElement?.id || '',
          tag: document.activeElement?.tagName || '',
          inA11y: Boolean(root?.contains(document.activeElement))
        },
        runtimeFocus: (() => {
          const active = document.activeElement;
          const canvas = document.getElementById('y901-canvas');
          const id = active?.id || '';
          return (
            active === canvas ||
            id === 'y901-ime' ||
            id.startsWith('y901-ime-') ||
            Boolean(active?.hasAttribute?.('data-y901-focus-proxy')) ||
            Boolean(active?.hasAttribute?.('data-y901-editable-owner'))
          );
        })(),
        focusedIds: Array.from(
          root?.querySelectorAll('[data-y901-focused="true"]') || []
        ).map((node) => node.getAttribute('data-y901-id') || '')
      };
    })()`
  );
}

async function waitForWorkbenchDom(
  send,
  predicate,
  description,
  deadline = Date.now() + timeoutMs
) {
  let last = null;
  let lastError = '';
  while (Date.now() < deadline) {
    try {
      last = await readWorkbenchDom(send);
      if (last && predicate(last)) return last;
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await sleep(50);
  }
  throw new Error(
    `${description} 超时；lastError=${lastError || 'none'}；` +
      `最后一次 ARIA DOM=${JSON.stringify(last)}；` +
      `浏览器事件=${diagnostics.slice(-4).join(' | ') || 'none'}`
  );
}

async function waitForWorkbenchPaletteAria(send, deadline = Date.now() + timeoutMs) {
  let last = null;
  while (Date.now() < deadline) {
    last = await evaluate(send, WORKBENCH_PALETTE_ARIA_EXPRESSION);
    if (workbenchPaletteAriaOk(last)) return last;
    await sleep(50);
  }
  throw new Error(
    `命令面板 Web ARIA 结构不正确：${JSON.stringify(last)}`
  );
}

async function runWorkbenchMode(send) {
  const deadline = Date.now() + timeoutMs;
  await waitForWorkbenchReady(send);

  const tree = await waitForTree(
    send,
    (root) => WORKBENCH_REQUIRED_IDS.every((id) => findNode(root, id)),
    '工作台首帧语义树'
  );
  const missing = WORKBENCH_REQUIRED_IDS.filter((id) => !findNode(tree, id));
  if (missing.length > 0) {
    throw new Error(`工作台缺少语义节点：${missing.join(', ')}`);
  }
  if (findNode(tree, 'workbench.window-toolbar')) {
    throw new Error(
      '工作台 Web 入口不应出现多窗口工具栏（show_window_controls 必须为 false）'
    );
  }

  const pixels = await waitForWorkbenchPixels(send, deadline);

  // Web 键盘闸门只接受焦点属于本 runtime（canvas 或隐藏 IME 代理）的按键；
  // 先真实点击表格，再发 Ctrl+K，避免在 body 焦点上误判为“不抢页面按键”。
  await dispatchClick(send, 600, 300);
  await sleep(100);
  await dispatchCtrlKey(send, 'k', 'KeyK', 75);
  await waitForTree(
    send,
    (root) => findNode(root, 'workbench.palette')?.focused === true,
    'Ctrl+K 打开命令面板'
  );

  const paletteAria = await waitForWorkbenchPaletteAria(send, deadline);

  await dispatchCtrlKey(send, 'k', 'KeyK', 75);
  await waitForTree(
    send,
    (root) => findNode(root, 'workbench.palette')?.focused !== true,
    'Ctrl+K 关闭命令面板并归还焦点'
  );

  const runtime = await evaluate(
    send,
    `(() => {
      const raw = window.y901RendererProbe?.();
      return raw ? JSON.parse(raw) : null;
    })()`
  );
  return {
    mode: 'workbench',
    title: await evaluate(send, 'document.title'),
    canvas: {
      width: pixels.width,
      height: pixels.height,
      sampled: pixels.sampled,
      colors: pixels.colors,
      nonBackground: pixels.nonBackground
    },
    requiredIds: WORKBENCH_REQUIRED_IDS,
    windowToolbarPresent: false,
    paletteOpenedByCtrlK: true,
    paletteClosedByCtrlK: true,
    paletteAria,
    renderer: runtime?.renderer ?? runtime ?? null
  };
}

async function runWorkbenchReleaseMode(send) {
  const deadline = Date.now() + timeoutMs;
  await waitForWorkbenchReady(send);

  const initialDom = await waitForWorkbenchDom(
    send,
    (state) => state.containerFound && state.missing.length === 0,
    '工作台首帧 ARIA DOM',
    deadline
  );
  if (initialDom.windowToolbarPresent) {
    throw new Error(
      '工作台 Web release 不应出现多窗口工具栏（show_window_controls 必须为 false）'
    );
  }

  const releaseSurface = await evaluate(
    send,
    `(() => {
      const module = window.y901Workbench;
      const names = ${JSON.stringify(WORKBENCH_DEBUG_EXPORTS)};
      const exports = {};
      for (const name of names) {
        exports[name] = typeof module?.[name];
      }
      return {
        modulePresent: Boolean(module),
        exports,
        debugNamespaceExports: Object.keys(module || {}).filter(
          (name) =>
            name.startsWith('y901_debug_') ||
            name.startsWith('y901_renderer_probe') ||
            name.startsWith('y901_event_probe') ||
            name.startsWith('y901_tree_probe') ||
            name.startsWith('y901_tree_action') ||
            name.startsWith('y901_clipboard_probe') ||
            name.startsWith('y901_text_input_probe') ||
            name.startsWith('y901_text_area_probe')
        ),
        treeBridge: typeof window.y901TreeProbe,
        snapshotBridge: typeof window.y901DebugSnapshot,
        bundleBridge: typeof window.y901DebugBundle,
        rendererBridge: typeof window.y901RendererProbe,
        eventBridge: typeof window.y901EventProbe
      };
    })()`
  );
  if (!releaseSurface?.modulePresent) {
    throw new Error('工作台 release 没有暴露 wasm 模块命名空间');
  }
  const leakedExports = Object.entries(releaseSurface.exports ?? {})
    .filter(([, type]) => type !== 'undefined')
    .map(([name, type]) => `${name}:${type}`);
  if (leakedExports.length > 0) {
    throw new Error(
      `工作台 release 泄漏 devtools 导出：${leakedExports.join(', ')}`
    );
  }
  if ((releaseSurface.debugNamespaceExports ?? []).length > 0) {
    throw new Error(
      `工作台 release 泄漏 devtools 命名空间导出：${releaseSurface.debugNamespaceExports.join(', ')}`
    );
  }
  const leakedBridges = [
    ['y901TreeProbe', releaseSurface.treeBridge],
    ['y901DebugSnapshot', releaseSurface.snapshotBridge],
    ['y901DebugBundle', releaseSurface.bundleBridge],
    ['y901RendererProbe', releaseSurface.rendererBridge],
    ['y901EventProbe', releaseSurface.eventBridge]
  ]
    .filter(([, type]) => type !== 'undefined')
    .map(([name, type]) => `${name}:${type}`);
  if (leakedBridges.length > 0) {
    throw new Error(
      `工作台 release 页面仍挂载调试桥：${leakedBridges.join(', ')}`
    );
  }

  const pixels = await waitForWorkbenchPixels(send, deadline);

  await dispatchClick(send, 600, 300);
  const focusedBeforePalette = await waitForWorkbenchDom(
    send,
    (state) => state.runtimeFocus,
    '点击任务表格后获得 runtime 键盘焦点',
    deadline
  );

  await dispatchCtrlKey(send, 'k', 'KeyK', 75);
  await waitForWorkbenchDom(
    send,
    (state) => state.nodes['workbench.palette']?.focused === true,
    'Ctrl+K 打开命令面板',
    deadline
  );
  const paletteAria = await waitForWorkbenchPaletteAria(send, deadline);

  await dispatchCtrlKey(send, 'k', 'KeyK', 75);
  const closedDom = await waitForWorkbenchDom(
    send,
    (state) =>
      state.nodes['workbench.palette']?.focused !== true &&
      state.runtimeFocus,
    'Ctrl+K 关闭命令面板并归还焦点',
    deadline
  );
  const focusReturned =
    closedDom.runtimeFocus &&
    (focusedBeforePalette.focusedIds.length === 0 ||
      focusedBeforePalette.focusedIds.every((id) =>
        closedDom.focusedIds.includes(id)
      ));
  if (!focusReturned) {
    throw new Error(
      `命令面板关闭后焦点未归还：before=${JSON.stringify(
        focusedBeforePalette.focusedIds
      )} after=${JSON.stringify(closedDom.focusedIds)}`
    );
  }

  return {
    mode: 'workbench-release',
    profile: 'release',
    title: await evaluate(send, 'document.title'),
    canvas: {
      width: pixels.width,
      height: pixels.height,
      sampled: pixels.sampled,
      colors: pixels.colors,
      nonBackground: pixels.nonBackground
    },
    requiredIds: WORKBENCH_REQUIRED_IDS,
    windowToolbarPresent: false,
    debugExportsAbsent: true,
    debugBridgesAbsent: true,
    paletteOpenedByCtrlK: true,
    paletteClosedByCtrlK: true,
    focusReturned,
    focusBeforePaletteActive: focusedBeforePalette.activeElement,
    focusAfterPaletteActive: closedDom.activeElement,
    focusBeforePalette: focusedBeforePalette.focusedIds,
    focusAfterPalette: closedDom.focusedIds,
    paletteAria
  };
}

async function main() {
  const target = await findPageTarget();
  const { ws, send } = await connect(target.webSocketDebuggerUrl);
  try {
    await send('Runtime.enable');
    await send('Page.bringToFront');

    let result;
    if (mode === 'title') result = await runTitleMode(send);
    else if (mode === 'interaction') result = await runInteractionMode(send);
    else if (mode === 'webgl') result = await runWebglMode(send);
    else if (mode === 'altgr') result = await runAltGrMode(send);
    else if (mode === 'ime') result = await runImeMode(send);
    else if (mode === 'textarea') result = await runTextAreaMode(send);
    else if (mode === 'focus') result = await runFocusMode(send);
    else if (mode === 'keys') result = await runKeysMode(send);
    else if (mode === 'touch') result = await runTouchMode(send);
    else if (mode === 'wheel') result = await runWheelMode(send);
    else if (mode === 'drop') result = await runDropMode(send);
    else if (mode === 'a11y') result = await runA11yMode(send);
    else if (mode === 'a11y-form') result = await runA11yFormMode(send);
    else if (mode === 'a11y-editable')
      result = await runEditableMirrorMode(send);
    else if (mode === 'a11y-editable-multi')
      result = await runEditableMirrorMultiMode(send);
    else if (mode === 'a11y-editable-textarea')
      result = await runEditableTextAreaMode(send);
    else if (mode === 'nvda-editable-textarea')
      result = await runNvdaEditableTextAreaMode(send);
    else if (mode === 'nvda-editable-read')
      result = await runNvdaEditableReadMode(send);
    else if (mode === 'ime-impostor') result = await runImeImpostorMode(send);
    else if (mode === 'tab') result = await runTabMode(send);
    else if (mode === 'tab-exit') result = await runTabExitMode(send);
    else if (mode === 'table') result = await runTableMode(send);
    else if (mode === 'collections') result = await runCollectionsMode(send);
    else if (mode === 'tabs') result = await runTabsMode(send);
    else if (mode === 'a11y-dock') result = await runA11yDockMode(send);
    else if (mode === 'a11y-split') result = await runA11ySplitMode(send);
    else if (mode === 'a11y-slider') result = await runA11ySliderMode(send);
    else if (mode === 'a11y-toggles') result = await runA11yTogglesMode(send);
    else if (mode === 'a11y-composite-focus')
      result = await runA11yCompositeFocusMode(send);
    else if (mode === 'a11y-date-picker')
      result = await runA11yDatePickerMode(send);
    else if (mode === 'composites') result = await runCompositesMode(send);
    else if (mode === 'overlays') result = await runOverlaysMode(send);
    else if (mode === 'fullscreen') result = await runFullscreenMode(send);
    else if (mode === 'multi') result = await runMultiMode(send);
    else if (mode === 'debug') result = await runDebugMode(send);
    else if (mode === 'debug-trace') result = await runDebugTraceMode(send);
    else if (mode === 'tick') result = await runTickMode(send);
    else if (mode === 'clipboardnonsecure')
      result = await runClipboardNonSecureMode(send);
    else if (mode === 'clipboarddenied')
      result = await runClipboardDeniedMode(send);
    else if (mode === 'template') result = await runTemplateLifecycleMode(send);
    else if (mode === 'a11y-lazy') result = await runA11yLazyMode(send);
    else if (mode === 'workbench') result = await runWorkbenchMode(send);
    else if (mode === 'workbench-release')
      result = await runWorkbenchReleaseMode(send);
    else throw new Error(`未知模式：${mode}`);

    if (fatalDiagnostics.length > 0) {
      throw new Error(
        `页面出现未处理错误：${fatalDiagnostics.slice(0, 5).join(' | ')}`
      );
    }
    console.log(`CDP_RESULT=${JSON.stringify(result)}`);
  } finally {
    ws.close();
  }
}

main().catch((error) => {
  console.error(`CDP_ERROR=${error.message}`);
  process.exit(1);
});
