//! **手写 DOM 绑定的 golden 断言**。
//!
//! 目的：`#[wasm_bindgen]` 的 `js_name` / `js_class` / `method` / `getter` / `setter` /
//! `constructor` 只在 **wasm32** 编译时才生成 JS 胶水；写错了 native 编译照样通过，
//! 要到浏览器里才炸（历史上 `window is not a function`、`getContext 1 argument required`
//! 都是这么来的）。
//!
//! 做法：把 `bindings.rs` 的**源码文本**当快照来断言。这不是"运行期验证"，
//! 而是"**声明表面**不能被悄悄改动"：任何人改了一个 `js_name`，这里立刻红，
//! 必须显式改测试才能继续——于是改动变成有意识的行为，而不是手滑。
//!
//! 为什么不在 native 上真的调用：这些类型只在 wasm32 存在，native 下连 `extern "C"`
//! 都不会链接 JS。源码快照是唯一能在 CI（native）里跑的形式。

const SRC: &str = include_str!("../src/bindings.rs");
const WEBGL_SRC: &str = include_str!("../src/webgl.rs");

/// 收集源码里所有 `js_name = "…"` 的值（引号形式）。
fn quoted_js_names() -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = SRC;
    loop {
        let Some(pos) = rest.find("js_name = \"") else {
            break;
        };
        let after = &rest[pos + "js_name = \"".len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        out.push(after[..end].to_string());
        rest = &after[end..];
    }
    out
}

/// 收集所有 `js_namespace = …` 的命名空间名。
fn js_namespaces() -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = SRC;
    loop {
        let Some(pos) = rest.find("js_namespace = ") else {
            break;
        };
        let after = &rest[pos + "js_namespace = ".len()..];
        let end = after
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        out.push(after[..end].to_string());
        rest = &after[end..];
    }
    out
}

/// **全部引号形式的 `js_name` 值**（排序去重）。
///
/// 改 `bindings.rs` 时若增减或重命名，这里的期望集合要**手工**跟着改——
/// 这正是本测试的意图：让改动必须被看见。
const EXPECTED_JS_NAMES: &[&str] = &[
    "CSSStyleDeclaration",
    "CanvasRenderingContext2D",
    "Clipboard",
    "ClipboardEvent",
    "CompositionEvent",
    "DataTransfer",
    "Document",
    "DragEvent",
    "Element",
    "Event",
    "EventTarget",
    "File",
    "FileList",
    "HTMLInputElement",
    "HTMLTextAreaElement",
    "HtmlCanvasElement",
    "ImageData",
    "InputEvent",
    "KeyboardEvent",
    "MouseEvent",
    "Navigator",
    "Node",
    "NodeList",
    "PointerEvent",
    "Promise",
    "Range",
    "ResizeObserver",
    "Selection",
    "Uint8ClampedArray",
    "UserActivation",
    "WheelEvent",
    "activeElement",
    "addEventListener",
    "altKey",
    "anchorNode",
    "anchorOffset",
    "appendChild",
    "cancelAnimationFrame",
    "catch",
    "clientHeight",
    "clientWidth",
    "clientX",
    "clientY",
    "clipboardData",
    "closest",
    "console.log",
    "contains",
    "createElement",
    "createImageData",
    "createRange",
    "ctrlKey",
    "dataTransfer",
    "deltaMode",
    "deltaY",
    "devicePixelRatio",
    "disconnect",
    "execCommand",
    "exitFullscreen",
    "files",
    "firstChild",
    "firstElementChild",
    "focusNode",
    "focusOffset",
    "fullscreenElement",
    "fullscreenEnabled",
    "getAttribute",
    "getContext",
    "getData",
    "getElementById",
    "getModifierState",
    "getPropertyPriority",
    "getPropertyValue",
    "getSelection",
    "hasChildNodes",
    "inputType",
    "insertBefore",
    "isActive",
    "isComposing",
    "isConnected",
    "isSameNode",
    "item",
    "keyCode",
    "metaKey",
    "name",
    "navigator",
    "nextElementSibling",
    "nextSibling",
    "nodeType",
    "observe",
    "offsetX",
    "offsetY",
    "ownerDocument",
    "parentElement",
    "pointerId",
    "preventDefault",
    "putImageData",
    "querySelectorAll",
    "releasePointerCapture",
    "remove",
    "removeAttribute",
    "removeEventListener",
    "repeat",
    "requestAnimationFrame",
    "requestFullscreen",
    "selectNodeContents",
    "selectionDirection",
    "selectionEnd",
    "selectionStart",
    "set",
    "setAttribute",
    "setBaseAndExtent",
    "setData",
    "setEnd",
    "setPointerCapture",
    "setProperty",
    "setSelectionRange",
    "setStart",
    "shiftKey",
    "size",
    "style",
    "tagName",
    "target",
    "textContent",
    "toString",
    "type",
    "userActivation",
    "window",
    "writeText",
];

#[test]
fn every_quoted_js_name_is_accounted_for() {
    let mut actual = quoted_js_names();
    actual.sort();
    actual.dedup();
    assert_eq!(
        actual,
        EXPECTED_JS_NAMES
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        "bindings.rs 里的 js_name 集合变了。若是有意改动，请同步更新 EXPECTED_JS_NAMES（本次 diff 就是审阅点）"
    );
}

#[test]
fn namespaced_bindings_are_pinned() {
    // Date.now() 与 console.log 是两个特殊形态：前者是命名空间静态方法，
    // 后者 js_name 含点号。写错都是"静默失败到运行时"。断言它们以**原文**出现。
    assert!(
        SRC.contains("#[wasm_bindgen(js_namespace = Date, js_name = now)]"),
        "Date.now 的绑定形态变了"
    );
    assert!(
        SRC.contains("#[wasm_bindgen(js_name = \"console.log\")]"),
        "console.log 的绑定形态变了"
    );
    assert_eq!(
        js_namespaces(),
        vec!["Date".to_string()],
        "命名空间集合变了"
    );
}

/// getter / setter / constructor / indexing_setter 的数量是"表面宽度"的度量：
/// 任何一个被误删（比如把 getter 写成普通 method）都会改变这些计数。
///
/// **只统计 `#[wasm_bindgen…]` 属性行**，避免文档注释里的同名词把数字弄脏。
#[test]
fn binding_attribute_counts_are_stable() {
    fn count(pat: &str) -> usize {
        SRC.lines()
            .filter(|l| l.trim_start().starts_with("#[wasm_bindgen"))
            .filter(|l| l.contains(pat))
            .count()
    }
    assert_eq!(count("method, getter"), 72, "getter 数量变了");
    assert_eq!(count("method, setter"), 5, "setter 数量变了");
    assert_eq!(count("constructor"), 3, "constructor 数量变了");
    // 注意：`JsObject::set_prop` 与 `Uint8ClampedArray::set_index` 已删除，
    // 所以 indexing_setter 现在为 0（若未来重新引入，这里会提醒你更新）。
    assert_eq!(count("indexing_setter"), 0, "indexing_setter 数量变了");
    // 10 = appendChild / insertBefore / remove / textContent(setter) / isSameNode
    //     + 2 个 window 级监听目标
    //     + `navigator.clipboard` / `navigator.userActivation`（原型上的 getter）
    //     + `Event.target`（委托 click 先按 JsValue 取，再显式确认元素类型）。
    assert_eq!(count("structural"), 10, "structural 数量变了");
    // setProperty 有两个重载（带 priority / 不带），都要保留。
    assert_eq!(
        count("js_name = \"setProperty\""),
        2,
        "setProperty 重载少了"
    );
    // `writeText` 必须声明为 Promise：只 catch 同步抛错会漏掉权限拒绝的异步
    // reject，浏览器里表现为未处理 Promise。对应修复处还必须真的挂 `catch`。
    assert!(
        SRC.contains(
            "pub fn write_text(this: &AsyncClipboard, text: &str) -> Result<Promise, JsValue>"
        ),
        "clipboard.writeText 的返回类型必须保持 Promise"
    );
    assert!(
        include_str!("../src/web_clipboard.rs").contains("promise.catch(&on_rejected)"),
        "web_clipboard 必须接住 writeText 的异步拒绝"
    );
}

/// 关键类型名不能被改：它们与 JS 侧构造函数一一对应。
#[test]
fn dom_type_names_are_pinned() {
    for name in [
        // 注意：类型名与 JS 名不一定相同——`Window` 对应 JS 小写的 `window`。
        "window",
        "HtmlCanvasElement",
        // JS 层类名是大写的 `HTMLInputElement`，与 Rust 类型名不同。
        "HTMLInputElement",
        "CanvasRenderingContext2D",
        "ImageData",
        "Uint8ClampedArray",
        "KeyboardEvent",
        "MouseEvent",
        "WheelEvent",
        "CompositionEvent",
        "InputEvent",
        "Node",
        "Range",
        "Selection",
        "EventTarget",
        "Element",
        "Document",
        "ResizeObserver",
        "DragEvent",
        "File",
        "FileList",
        "UserActivation",
    ] {
        assert!(
            SRC.contains(&format!("js_name = \"{name}\"")),
            "类型 {name} 的 js_name 不见了或被改名"
        );
    }
}

/// `putImageData` 的脏区重载必须是 **7 个实参**：
/// `(imageData, dx, dy, dirtyX, dirtyY, dirtyW, dirtyH)`。
///
/// 历史上这里漏了 `dx/dy`，只传 6 个参数。native 编译完全看不出问题，
/// 浏览器只在第一次局部刷新时报 `Overload resolution failed`。
#[test]
fn put_image_data_region_keeps_all_seven_arguments() {
    let start = SRC
        .find("pub fn put_image_data_region(")
        .expect("putImageData 脏区绑定不见了");
    let tail = &SRC[start..];
    let end = tail.find(");").expect("putImageData 脏区签名没有结束");
    let signature = &tail[..end];
    let parameters: Vec<_> = signature
        .split_once('(')
        .expect("putImageData 脏区签名缺少参数表")
        .1
        .split(',')
        .map(str::trim)
        .filter(|parameter| !parameter.is_empty())
        .collect();
    assert_eq!(
        parameters,
        [
            "this: &CanvasRenderingContext2d",
            "data: &ImageData",
            "dx: f64",
            "dy: f64",
            "dirty_x: u32",
            "dirty_y: u32",
            "dirty_w: u32",
            "dirty_h: u32",
        ],
        "putImageData 脏区绑定必须保持七参数顺序（另含 this）：\n{signature}"
    );
}

/// IME 单行代理依赖原生选区；`direction` 不能丢，否则反向选区写回后
/// 光标会落到错误的一端。
#[test]
fn input_selection_range_keeps_direction_argument() {
    let start = SRC
        .find("pub fn set_selection_range(")
        .expect("setSelectionRange 绑定不见了");
    let tail = &SRC[start..];
    let end = tail.find(");").expect("setSelectionRange 签名没有结束");
    let signature = &tail[..end];
    for expected in [
        "this: &HtmlInputElement",
        "start: u32",
        "end: u32",
        "direction: &str",
    ] {
        assert!(
            signature.contains(expected),
            "setSelectionRange 缺少参数 {expected:?}：\n{signature}"
        );
    }
    assert!(
        SRC.contains("pub fn selection_start(this: &HtmlInputElement) -> Option<u32>"),
        "selectionStart 必须允许 null 并映射为 Option"
    );
    assert!(
        SRC.contains("pub fn selection_end(this: &HtmlInputElement) -> Option<u32>"),
        "selectionEnd 必须允许 null 并映射为 Option"
    );
}

/// `global_window` 必须是 **thread_local_v2 静态**（不是函数）：
/// 早先写成 `fn global_window` 导致浏览器报 `window is not a function`。
#[test]
fn global_window_stays_a_thread_local_static() {
    assert!(
        SRC.contains("#[wasm_bindgen(thread_local_v2, js_name = \"window\")]"),
        "global_window 的声明形态变了（必须是 thread_local_v2 静态，否则运行时 TypeError）"
    );
    assert!(
        SRC.contains("static GLOBAL_WINDOW: Window;"),
        "GLOBAL_WINDOW 静态不见了"
    );
}

/// WebGL2 绑定同样只在 wasm32 生成胶水；`texSubImage2D` 的参数个数或顺序写错，
/// native 测试照样全绿，浏览器只在第一次脏窗口上传时报
/// `Overload resolution failed`。这里把声明表面和关键 API 名钉住。
#[test]
fn webgl2_bindings_are_pinned() {
    for name in [
        "WebGL2RenderingContext",
        "WebGLShader",
        "WebGLProgram",
        "WebGLBuffer",
        "WebGLTexture",
        "WebGLVertexArrayObject",
        "WebGLUniformLocation",
        "getContext",
        "createShader",
        "shaderSource",
        "compileShader",
        "getShaderParameter",
        "getShaderInfoLog",
        "deleteShader",
        "createProgram",
        "attachShader",
        "linkProgram",
        "getProgramParameter",
        "getProgramInfoLog",
        "useProgram",
        "getAttribLocation",
        "getUniformLocation",
        "uniform1i",
        "createBuffer",
        "bindBuffer",
        "bufferData",
        "createVertexArray",
        "bindVertexArray",
        "enableVertexAttribArray",
        "vertexAttribPointer",
        "createTexture",
        "bindTexture",
        "activeTexture",
        "texParameteri",
        "pixelStorei",
        "texImage2D",
        "texSubImage2D",
        "viewport",
        "disable",
        "drawArrays",
        "isContextLost",
    ] {
        assert!(
            WEBGL_SRC.contains(&format!("js_name = \"{name}\"")),
            "WebGL2 绑定 {name} 不见了或被改名"
        );
    }
}

/// `texSubImage2D` 必须是 WebGL2 的九实参重载（另含 this）：
/// `(target, level, xoffset, yoffset, width, height, format, type, pixels)`。
#[test]
fn tex_sub_image_2d_keeps_all_nine_arguments() {
    let start = WEBGL_SRC
        .find("fn tex_sub_image_2d_rgba8(")
        .expect("texSubImage2D 绑定不见了");
    let tail = &WEBGL_SRC[start..];
    let end = tail.find(");").expect("texSubImage2D 签名没有结束");
    let signature = &tail[..end];
    let parameters: Vec<_> = signature
        .split_once('(')
        .expect("texSubImage2D 签名缺少参数表")
        .1
        .split(',')
        .map(str::trim)
        .filter(|parameter| !parameter.is_empty())
        .collect();
    assert_eq!(
        parameters,
        [
            "this: &WebGl2RenderingContext",
            "target: u32",
            "level: i32",
            "x_offset: i32",
            "y_offset: i32",
            "width: i32",
            "height: i32",
            "format: u32",
            "kind: u32",
            "pixels: &[u8]",
        ],
        "texSubImage2D 必须保持九实参顺序（另含 this）：\n{signature}"
    );
}
