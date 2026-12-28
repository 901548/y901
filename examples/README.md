# 官方示例

当前工作树在 `crates/y901/examples/` 提供以下示例：

| 示例 | 用途 | 运行方式 |
|---|---|---|
| `hello` | 最小 retained-mode 应用：标签、按钮、`Host::command` | `cargo run --locked -p y901 --example hello` |
| `component_gallery` | 基础控件、表单（`Form` / `FormField` / `RadioGroup` / `Switch` / `NumberInput` / `ComboBox` / `DatePicker`）、数据视图（`ListView` / `Table` / `TreeView`）、`CodeEditor`、`RichTextEditor`、`MarkdownViewer`、`LineChart` / `BarChart`、`FileExplorer`、`DockLayout` | `cargo run --locked -p y901 --example component_gallery` |
| `developer_tools` | 原生 `DebugProbe`、`Inspector` overlay、分阶段统计、脱敏诊断包 sink、action trace 与主题请求 | `cargo run --locked -p y901 --example developer_tools --features devtools` |
| `a11y_smoke` | Windows UIA 自动化验收程序，不是产品 Demo | `cargo run --locked -p y901 --example a11y_smoke --features a11y`，由 `scripts/uia-smoke.ps1` 驱动 |

没有真实窗口环境时，至少执行编译检查：

```powershell
cargo check --locked -p y901 --examples
cargo check --locked -p y901 --examples --features devtools
```

`component_gallery` 的 `RichTextEditor` 已支持鼠标点击/拖拽与平台双击选词、
`Shift` 选区、IME composition/preedit 与候选锚点、按 shaped 几何绘制选区高亮、
按共享折行/Bidi 视觉几何导航（保留目标 X 与插入符亲和，未布局时回退逻辑行）
以及修订号化 TextStore 快照与受控写回。当前明确限制为：代码块只读并阻断跨代码段
操作、剪贴板仅纯文本、历史有界，且不提供语法高亮。`FileExplorer` 只消费调用方
提供的纯内存模型，不访问 `std::fs`。`MarkdownViewer` 支持受限 Markdown 子集，
不执行脚本、不抓取图片、不解析 HTML。示例只用于展示与编译/手工验收，不代表真实
GPU、读屏器或输入法已经完成平台验收。

`component_gallery` 的表单校验在 `Host::command` 中读取 `TextInput` 与
`NumberInput` 的当前值，再通过 `Form::validate_and_apply` 写回字段错误并聚焦首个
无效字段；该示例只使用内存模型，不访问文件系统或网络。

完整历史组合示例与 `workbench` 参考应用保存在 Git 标签 `v0.14.0`，不要把
其中的旧源码当作当前 API 的可编译示例。新项目请从
`templates/y901-app/README.md` 开始。
