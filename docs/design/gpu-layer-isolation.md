# GPU 离屏图层隔离与通用合成契约

> 状态：P7.2/P7.3 的离屏图层隔离、组透明度、遮罩（mask）、仿射变换、
> W3C 混合模式与 65-tap 可分离高斯模糊已在共享录制、`SoftBackend` oracle、
> D3D11、GLES3 与 WebGL2 源码路径实现，并带 Rust 单测与着色器契约守卫。
> `UiTree` 弹层开启动画已通过 `LayerSpec` 接入组透明度 + 仿射隔离图层（旧
> 后端保留配对回退），`Widget::ink_overflow` 已接入图层外溢/blur halo 的脏区
> 扩展与候选筛选；`Menu` / `Dialog` / `CommandPalette` / `Tooltip` /
> `ComboList` / `Calendar` 弹出面板已通过 `fill_gaussian_shadow` 间接使用图层
> 模糊并消费 `ShadowTokens`；生产控件仍不直接使用任意遮罩/模糊图层。真实 D3D11/WARP、
> EGL/GLES3、WebGL2 像素与上下文丢失验收仍为 **NOT VERIFIED**。本文不把
> 单测/源码守卫等同于真实 GPU 验收。

## 1. 范围

本文冻结 `RenderCtx::push_layer` / `push_layer_with_blend` /
`push_layer_spec` / `pop_layer` 在共享 `GpuScene` 与 GPU 后端上的执行契约，
覆盖：

- alpha blending 与 premultiplied alpha 的既有基础语义；
- 离屏图层隔离（layer isolation）与组透明度（group opacity）；
- 遮罩（Alpha/Luminance + invert）、一般仿射变换与高斯模糊；
- `Normal`、`Add` 与完整 W3C `mix-blend-mode` 集合的组合同成；
- 以图层模糊实现的 `fill_gaussian_shadow` / `fill_gaussian_shadow_with_spread`
  （`Menu` / `Dialog` / `CommandPalette` / `Tooltip` / `ComboList` / `Calendar`
  的主题投影经此间接使用）；
- 设备像素 bounds 与 viewport、裁剪链、脏区 scissor 的关系；
- WebGL2、X11 EGL/GLES3、Win32 D3D11 与 `SoftBackend` oracle 的一致性；
- 图层目标与 `backdrop`/`blur` 效果目标的创建、复用、尺寸失效、设备重建与
  销毁。

以下内容仍不在本轮范围内：

- 生产控件直接使用遮罩/模糊 `LayerSpec`（当前接入仅限 `UiTree` 弹层过渡的
  组透明度 + 仿射图层，以及主题投影内部的 `fill_gaussian_shadow`）；
- 图层/效果目标池的显式预算与降级策略；
- 真实 GPU 设备、不同驱动、WARP 与 X11 实体桌面的像素验收；
- macOS 后端（按项目决策暂缓）。

## 2. 录制契约

### 2.1 `LayerSpec` 可见语义

`push_layer(bounds, opacity)`、`push_layer_with_blend`、`push_layer_with_mask`、
`push_layer_with_affine` 都收敛到 `push_layer_spec(LayerSpec)`。`bounds` 使用
设备像素坐标，不随 `push_transform` 缩放。`LayerSpec` 字段：

| 字段 | 语义 |
|---|---|
| `bounds` | 图层局部设备像素边界 |
| `opacity` | 组透明度；非有限值按 `0.0`，有限值钳制到 `[0, 1]` |
| `blend` | 合成到父目标时的混合模式 |
| `mask` | 可选 `LayerMask { texture, mode, invert, rect }`；`rect` 为父目标设备像素坐标 |
| `transform` | 可选 `Affine2D`，把图层局部设备坐标映射到父设备坐标；必须有限且可逆 |
| `gaussian_blur` | 合成前在图层局部空间执行的 σ 高斯模糊；`0.0` 表示不模糊；负值/非有限值 fail closed |

有效边界计算顺序：

1. 拒绝非有限字段、`x + w` / `y + h` 溢出、空矩形、未知混合模式、非法
   模糊 σ、奇异/非有限仿射与 `LayerMask::is_valid()` 为假的遮罩；
2. 拒绝遮罩纹理不在当前场景纹理表中或尺寸为零的请求；
3. 拒绝嵌套深度达到 8 的请求；
4. 调用共享 `composite::layer_geometry(spec, viewport, clip)`：
   - **普通图层**（无 mask、无 transform、`gaussian_blur == 0`）：
     `local_bounds = bounds ∩ viewport ∩ clip`，`output_bounds = local_bounds`；
   - **扩展图层**（有 mask/transform 或 `gaussian_blur > 0`）：
     `local_bounds = bounds ∩ viewport`（**不先与 clip 求交**，让内容完整进入
     离屏目标）；`gaussian_blur > 0` 时先把 `local_bounds` 在源/局部空间按
     实际核截断半径 `ceil(3σ)`（至少 1 像素）向四周外扩为 `source_bounds`，
     否则 `source_bounds = local_bounds`；随后
     `output_bounds = transform(source_bounds)`（无 transform 时为
     `source_bounds`）`∩ viewport ∩ clip`。外扩发生在仿射变换之前，确保光晕
     进入离屏合成范围且仍被视口/外层裁剪约束；
   - 任一结果为空或非有限时 fail closed。

`LayerMask::rect` 位于父目标设备像素空间；`rect` 内按
`(p - rect.origin) / rect.size` 采样整张遮罩，边缘钳制到最后一个 texel；
`rect` 外遮罩值为 `0`，随后再应用 `invert`（`1 - m`）。

无效请求仍压入占位层并返回 `false`：其内部实例全部被丢弃，调用方仍必须配对
`pop_layer`，但不得向该层绘制内容；占位层不会误弹外层，也不会退化成逐图元
透明度。压栈时捕获 clip / transform / opacity 栈深度，弹栈时恢复到压栈前深度，
调用方遗留在层内的状态栈项全部丢弃。帧末仍未闭合的图层会截断到最早未闭合层
的实例起点，并丢弃其中已完成的子层记录。

### 2.2 逐图元透明度与组透明度

两者是独立契约：

- `push_opacity(alpha)` 在录制实例时乘入该实例的 `params.w`，属于逐图元混合；
- `push_layer_spec(spec)` 的 `opacity` **不写入**层内实例；层内图元先按各自
  的逐图元透明度与 alpha 混合写进隔离目标；
- 弹栈合成时，组透明度才一次性乘到预乘图层样本上，再参与最终合成；
- 嵌套图层的组透明度逐层相乘，例如父 `0.5`、子 `0.5`，子层进入父层后 alpha
  为 `0.25`。

### 2.3 遮罩、仿射、模糊与混合数学

**遮罩**：Alpha 模式取遮罩 `a`；Luminance 模式取
`(0.2126 R + 0.7152 G + 0.0722 B) * a`；结果钳制到 `[0, 1]` 后按 `invert`
取反。遮罩系数与组透明度作用于图层预乘样本的 alpha（等价缩放假 RGB/alpha）。

**混合模式**：`composite::blend_mode_code` 固定 ABI 编码：
`0=Normal, 1=Add, 2=Multiply, 3=Screen, 4=Overlay, 5=Darken, 6=Lighten,
7=ColorDodge, 8=ColorBurn, 9=HardLight, 10=SoftLight, 11=Difference,
12=Exclusion, 13=Hue, 14=Saturation, 15=Color, 16=Luminosity`。`Add` 是 Y901
扩展的预乘逐通道相加；其余模式按 W3C Compositing and Blending Level 1
公式在非预乘空间计算混合色，再以预乘 source-over 与目标组合。未知的
`#[non_exhaustive]` 未来变体 fail closed。

**仿射**：`transform` 只作用于最终合成，使用可逆矩阵的逆矩阵把父目标像素映射
回图层局部采样坐标；不改变调用方后续绘制坐标，也不改变布局/命中测试。

**高斯模糊**：`gaussian_blur` 是图层局部设备像素的标准差 σ。共享
`gaussian::gaussian_kernel(sigma)` 把核截断到 `3σ`，令
`radius = max(ceil(3σ), 1)`、`step = radius / 32`，在 `±radius` 间等距取
`2 × 32 + 1 = 65` 个点并按 `exp(-0.5·x²/σ²)` 归一化。模糊在图层局部空间以
可分离 H→V 两段执行后再做最终合成。这样任意 σ 的 GPU 循环上界固定，Soft 与
各 GPU 后端的离散化规则一致。

`fill_gaussian_shadow_with_spread(rect, color, radius, offset, sigma, spread)`
先按 `spread` 外扩/内收并调整圆角半径，再平移 `offset`；`sigma > 0` 时把形状
画进填充后的局部 layer bounds（padding 为 `ceil(step * 32) + 1`）并调用
`LayerSpec::with_gaussian_blur(sigma)`，`sigma <= 0` 退化为普通抗锯边圆角填充。
非有限输入、空矩形、`color.a <= 0`、负 σ 或收缩后形状为空时不产生绘制。

### 2.4 `GpuLayer`、`GpuLayerComposite` 与顺序指令

`GpuScene` 把有效层记录为实例流上的区间：

```text
GpuLayer { start, end, bounds, opacity, depth }
```

- `start` / `end` 为实例下标半开区间 `[start, end)`；
- `depth` 是从 0 开始的嵌套深度；
- `bounds` 是 `layer_geometry` 返回的 `local_bounds`（普通层已与 clip 求交；
  扩展层保留完整局部录制范围）；
- 空区间层不记录。

`GpuScene::layer_composites()` 与 `layers()` 按下标一一对应，记录
`GpuLayerComposite { blend, mask, transform, output_bounds, blur }`。不含
`opacity`（仍保存在 `GpuLayer::opacity`）与局部 `bounds`（保存在 `GpuLayer`）。

`plan_gpu_render_ops*` 把实例批次和嵌套层区间整理为严格嵌套的 `GpuRenderOp`：

```text
BeginLayer(layer)
Draw(batch)
EndLayer(layer)                 // 普通 Normal
EndLayerWithBlend(layer, mode)  // 普通 Add
EndLayerWithComposite(layer, composite) // 遮罩/仿射/模糊/W3C 混合
```

规划规则：

1. 批次空洞由图集批次补齐，保证实例下标 `0..instance_count` 恰好覆盖一次；
2. 批次在层边界处切开，图像纹理批次不会跨入或跨出图层；
3. 同一起点按 `depth` 从外到内开始；
4. 同一终点按 `depth` 从内到外结束；
5. 同一点先结束已有层，再开始新层，因此相邻兄弟层复用同一 depth；
6. 与前面 `Draw` 纹理类型相同且连续时合并，避免无意义拆分；
7. 没有图层时退化为原有 `Draw(batch)` 快路径；
8. 空层连同其 composite 条目一起跳过，保证下标对齐；
9. 缺少对应 composite 的层按无遮罩、无变换、无模糊的 `Normal` 处理。

后端在真正清屏或修改任何渲染目标之前，先调用共享 `validate_gpu_layer_ops`
验证完整指令流：视口尺寸有效、深度与 active 栈一致、实例区间连续且不越界、
层嵌套严格、`bounds` / `output_bounds` 有限并位于视口内、遮罩有效且资源可用、
仿射可逆、模糊非负有限且核参数合法、混合模式受支持，并确认全部实例被绘制
指令覆盖。WebGL2 在本帧纹理上传后、清屏前校验，GLES3 在清屏前校验，D3D11
在切换 RTV 前校验并额外检查遮罩 SRV。非法指令 fail closed，不产生半帧提交，
也不再静默跳过无效合成实例。

## 3. 后端执行契约

### 3.1 目标与采样

每个 GPU 图层深度对应一张与视口等大的离屏目标；通用合成还需要按需存在的
`backdrop` 与 `blur` 效果目标。三者格式与采样统一：

| 后端 | 目标格式 | 目标采样 |
|---|---|---|
| WebGL2 | `RGBA8` 纹理 + FBO | `LINEAR`、`CLAMP_TO_EDGE` |
| X11 EGL/GLES3 | `RGBA8` 纹理 + FBO | `LINEAR`、`CLAMP_TO_EDGE` |
| Win32 D3D11 | `DXGI_FORMAT_B8G8R8A8_UNORM` 纹理 + RTV + SRV | `MIN_MAG_MIP_LINEAR`、`CLAMP` |
| Soft oracle | 视口等大直线 alpha 缓冲 | 逐像素最近采样 + 双线性仿射采样 |

目标纹理坐标方向：

| 后端 | 图层/合成 UV |
|---|---|
| WebGL2 / GLES3 | 合成与模糊 pass 使用 `v_uv = (x/w, y/h)`，最终合成在 shader 内翻转 V 采样 `1 - y/h` |
| Win32 D3D11 | 不翻转 V：`[x/w, y/h, right/w, bottom/h]` |

目标按 depth 索引并惰性创建，只分配本帧实际需要的深度；同深度兄弟层复用时
必须在开始前透明清屏。`backdrop` 与 `blur` 目标只在本帧出现通用合成 / 高斯
模糊时才创建，避免没有特效时的额外视口等大显存开销。

场景片元着色器输出预乘 RGB 与 alpha；图层内混合写进离屏目标，RGB 与 alpha 都
携带预乘结果；合成时读取目标纹理并乘组透明度一次，不再二次预乘 RGB。

### 3.2 通用合成执行路径

`EndLayerWithComposite` 的执行步骤：

1. composite 参数（遮罩存在、仿射可逆、`blur` 非负有限、混合编码有效）已由
   共享 `validate_gpu_layer_ops` 在执行前统一校验，本步骤不再接受非法参数；
2. 若 `blur > 0`：以目标视口四边形执行两段 mode 4 pass——水平方向写入
   `blur` 目标，再垂直方向写回当前图层目标；每段 65 tap、归一化权重、边界
   采样越界按透明处理；
3. 将父目标当前内容快照复制到 `backdrop` 目标（D3D11 `CopyResource`，
   GLES3 `glCopyTexSubImage2D`，WebGL2 `copyTexSubImage2D`），避免合成写入
   父目标时采样-渲染反馈环；
4. 绑定 source（layer 目标）、backdrop、mask（无遮罩时绑定空纹理并禁用 mask
   分支）与屏幕四边形，执行 mode 3 通用合成：按逆仿射采样 source、乘组透明度、
   按 `MaskMode`/`invert` 应用遮罩、读取 backdrop、按 W3C 公式输出；
5. 恢复根目标（或父层目标）、viewport、默认混合、图集与采样器绑定，再将父层
   状态提供给后续指令。

`EndLayer` / `EndLayerWithBlend` 的既有 fast path 保留：`Normal` 使用
`ONE / ONE_MINUS_SRC_ALPHA`，`Add` 在合成 draw 使用 `ONE / ONE` 并立即恢复
默认混合状态。

各后端的通用合成差异仅为坐标方向与 API：

- D3D11 通过 `ps_layer_composite` / `ps_blur` 与 SRV `t1`(source)、`t2`(backdrop)、
  `t3`(mask) 执行；
- GLES3/WebGL2 通过共享 GLSL mode 3/4 与 texture units `1/2/3` 执行；WebGL2
  在 sampler completeness 约束下始终为未使用的 sampler 绑定有效 atlas，并在
  每帧末恢复 unit 绑定；
- 三种 GPU 后端在失败、提前返回或指令流结束后都恢复根 framebuffer/目标、
  viewport、默认混合与图集着色器绑定，避免后续脏区 blit、自检重绘或下一帧继承
  图层状态。

### 3.3 SoftBackend oracle

`SoftBackend` 是确定性参考实现：

- 每个有效层使用视口等大的直线 alpha 缓冲；
- 层内图元按既有 Soft 混合规则绘制，组透明度只在 `pop_layer` 合成时缩放 alpha；
- `blur > 0` 时在图层缓冲上按共享 65-tap 核做 H→V 卷积；
- 通用合成只在 `output_bounds` 像素区域内迭代；按逆仿射双线性采样源、应用
  遮罩与 W3C 混合公式（或 `Normal`/`Add` / `composite_premultiplied`）；
- 嵌套层逐层合成，保留直线 alpha 量化口径。

GPU 侧在预乘空间缩放全部四个通道，与 Soft 侧直线空间仅缩放 alpha 在数学上
等价；8 位量化舍入及图层边缘的光栅化覆盖可能存在受控差异。

### 3.4 脏区与剪裁

- 普通层的局部 bounds 与当前 clip 链求交；扩展层（mask/仿射/模糊）只在最终
  合成时把 `output_bounds` 与当前 clip 求交，录制阶段不被外层 clip 截断；
  模糊层先在源/局部空间按 `ceil(3σ)` 外扩，再应用仿射变换，因此原始 bounds
  外的 halo 不会被提前裁掉；
- D3D11 对使用通用合成的图层在录制阶段忽略脏区 scissor，按完整局部 bounds
  生成内容；最终合成仍受脏区/父层裁剪约束，避免模糊或遮罩边缘错误；
- `PerRectScissor` 多脏区提交会对每个脏区重新清空并绘制图层；`PreClippedStream`
  在实例已按脏区预裁的前提下只提交一次；
- WebGL2 / GLES3 不使用独立 scissor 路径，依赖实例几何按当前裁剪预裁以及合成
  四边形落在 `output_bounds`。

**脏区调度契约**：`UiTree` 的标脏扩展、节点消失/移动清理与局部重绘候选筛选
统一以 `Widget::ink_overflow` 作为图层外溢（blur halo / 阴影）的边距来源；
声明了外溢边距的 widget 即使 rect 未与脏区相交，也会因扩展后的脏区命中而被
重绘，且旧边距会在节点移动/消失时保留。树级回归测试见
`crates/y901-ui/src/tree.rs` 的 `dirty_clip_tests`。`Menu` / `Dialog` /
`CommandPalette` / `Tooltip` / `ComboList` / `Calendar` 仅通过
`fill_gaussian_shadow` 间接使用图层模糊，并以 `|offset_y| + ceil(3σ)` 声明
对应 `ink_overflow`；生产控件仍不直接调用任意遮罩/模糊 `LayerSpec`，未来接入
时必须声明足够的 `ink_overflow`；不能把本契约的单测通过视为真实 GPU 验收完成。

### 3.5 无效与未闭合输入

以下输入必须 fail closed：

- 非有限、空、负尺寸、溢出或越出视口的层 bounds / `output_bounds`；
- 与当前 clip 交集为空的层（普通层在录制阶段；扩展层在最终输出阶段）；
- 超过 8 层的嵌套；
- 缺失/零尺寸遮罩纹理、非法仿射、负/非有限 σ、未知混合模式；
- 深度与栈不一致、End 缺少 Begin、Begin/End 不匹配、Draw 区间缺口或越界；
- 帧末仍未闭合的层指令。

`GpuScene` 在录制/收帧阶段丢弃未闭合层内容；GPU 后端在指令验证阶段拒绝畸形
指令并恢复根状态。不得 silently re-segment、重新推导动态 bounds 或降级成逐
图元透明度。

## 4. 资源生命周期

### 4.1 创建与复用

- 图层目标池按 depth 惰性增长，最多 8 个目标；
- `backdrop` 与 `blur` 目标各最多一张，只在需要通用合成/模糊时创建；
- 视口尺寸变化时清空整个池与效果目标，并在新尺寸下重新创建；
- 同帧多个兄弟层复用相同 depth 的目标，通过透明清屏隔离内容；
- 单张目标创建失败时不发布该失败项（D3D11 使用本地 `Vec` 原子提交整批；
  WebGL/GLES 删除失败项的 FBO/纹理，保留已成功项供下一帧补齐），或整体放弃
  本帧并将图层目标保持为 `None`，下一帧按需重试。

### 4.2 销毁与设备重建

- WebGL2：资源重建与 `Drop` 时删除所有 layer FBO/纹理以及
  `backdrop_target` / `blur_target`；上下文丢失时跳过 GL 调用；
- X11 GLES3：`SceneResources::destroy` 与尺寸变化/清理路径在创建上下文仍为
  current 时释放图层、backdrop/blur 目标（先删除 FBO 再删除纹理）；
- D3D11：交换链 resize、设备丢失重建与资源重建前清空图层目标与
  `backdrop`/`blur` 目标；新设备按需重建，并沿用 `force_full` 全帧重绘语义。

视口等大目标的内存占用与嵌套深度/效果数量的乘积成正比。当前最大 8 层是
确定性上限；按需分配避免没有深层嵌套或特效时的额外开销。目标池的显式预算/
降级策略仍未实现，不在本契约内改变语义。

## 5. 验证矩阵

当前源码路径已覆盖：

- `y901-render::composite`：W3C 模式编码、遮罩、混合数学、仿射、
  `layer_geometry` 的普通/扩展层边界与 fail-closed；
- `y901-render::gaussian`：65-tap 归一化核、3σ 截断与非法输入；
- `y901-render::gpu`：图层录制、通用 composite 参数、缺失遮罩 fail closed
  且保持配对、外层 clip 只限制合成输出、扩展图层完整局部录制、W3C 编码
  实例、模糊 full-viewport 实例、无图层快路径、指令规划与资源生命周期；
- `y901-render::soft`：图层隔离、组透明度、遮罩 Alpha/Luminance/invert、
  一般仿射、W3C 混合 oracle、65-tap 高斯模糊能量/对称性、高斯阴影与图层
  模糊一致性、帧清理与未闭合层恢复；
- `y901-backend-web`：WebGL2 通用合成/模糊实例 ABI、mode 3/4 源码守卫、
  sampler unit 绑定与恢复、`backdrop_target`/`blur_target` 创建/清理/销毁、
  上下文丢失跳过 GL 删除、共享图层校验器在纹理上传后清屏前调用；
  `cargo test -p y901-backend-web --lib --features webgl`
  当前 **221 passed / 0 failed**；
- `y901-backend-x11`：GLES3 通用合成参数、mode 3/4 源码守卫、effect target
  生命周期与销毁、根状态恢复守卫；WSL Ubuntu 22.04 上
  `cargo test -p y901-backend-x11 --lib` 当前 **350 passed / 0 failed**；
  共享图层校验器与 `draw_layered` 视口派生路径均通过；
- `y901-backend-win32`：D3D11 `ps_layer_composite` / `ps_blur` HLSL 实际编译、
  通用合成实例编码、模糊 full-viewport 参数、共享 `validate_gpu_layer_ops`
  清屏前 fail-closed 校验（另检遮罩 SRV）、effect target 在设备丢失/重建/resize
  时清理、通用路径脏区录制与根状态恢复；
  `cargo test -p y901-backend-win32 --lib` 默认 **397 passed / 2 ignored**、
  shaping **419 passed / 2 ignored**。

未覆盖 / **NOT VERIFIED**：

- Windows 真实 D3D11/WARP 与 WebGL2/SwiftShader 像素对拍；
- X11 真实 EGL/GLES3 上下文中的通用合成/模糊执行与驱动差异；
- WebGL2 浏览器真实 GLSL 编译、像素结果与上下文丢失恢复；
- 生产控件对任意遮罩/模糊 `LayerSpec` 的直接接入（当前仅 `UiTree` 弹层过渡
  使用组透明度 + 仿射图层）。

## 6. 相关位置

- 共享录制、规划与 GLSL：`crates/y901-render/src/gpu.rs`
- 合成数学与模式编码：`crates/y901-render/src/composite.rs`
- 共享高斯核：`crates/y901-render/src/gaussian.rs`
- `LayerSpec` / `LayerMask` / `BlendMode` / `RenderCtx` 契约：
  `crates/y901-ui/src/widget.rs`
- Soft 参考实现：`crates/y901-render/src/soft.rs`
- WebGL2：`crates/y901-backend-web/src/webgl.rs`
- X11 GLES3：`crates/y901-backend-x11/src/gpu/gl.rs`
- Win32 D3D11：`crates/y901-backend-win32/src/backend/d3d11.rs`
- Win32 `RenderCtx` 与场景提交：`crates/y901-backend-win32/src/backend/mod.rs`

相关文档：

- [RENDERER.md](../RENDERER.md)
- [gpu-resource-lifecycle.md](gpu-resource-lifecycle.md)
- [ARCHITECTURE.md](../ARCHITECTURE.md)
- [API_STABILITY.md](../API_STABILITY.md)
