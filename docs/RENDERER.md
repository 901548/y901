# 渲染器指南

> 版本基线 / Version baseline: `0.16.0`
>
> 本文对应当前源码工作树（`0.16.0` 已发布基线加未提交变更）；未提交实现不属于
> 已发布包承诺，发布状态见 [STATUS.md](STATUS.md)。

本文说明 Y901 渲染层的公共契约、各后端共享的语义、允许的像素差异，以及资源生命周期。
它描述的是当前代码的真实行为，不把尚未实现的能力写成"已支持"。

## 1. 分层

| 层 | 位置 | 职责 |
|---|---|---|
| 渲染状态 | `y901-ui` / `RenderState` | 裁剪栈、变换栈、透明度栈、主题、悬停、动画快照 |
| 绘制契约 | `y901-ui` / `RenderCtx` | 控件只依赖这组方法，不感知具体后端 |
| 场景录制 | `y901-render` / `GpuScene` + `GpuCanvas` | 把 `RenderCtx` 调用录成 96 字节实例与批次 |
| 字形引擎 | `y901-render` / `FontEngine` | 轮廓光栅化、图集、字形缓存、shaping 适配 |
| CPU 参考实现 | `y901-render` / `SoftBackend` | 确定性几何/像素 oracle，也是无 GPU 时的上屏路径 |
| GPU 后端 | D3D11、EGL/GLES3、WebGL2 | 消费同一份实例流与图集增量 |
| 系统后端 | `y901-backend-win32`、`-x11`、`-web` | 窗口、事件、上屏、回退与恢复 |

控件与布局只调用 `RenderCtx`。GPU 后端不直接实现控件绘制；它们消费 `GpuScene`
产出的实例、纹理上传和图集增量。这样同一个控件在软光栅、D3D11、EGL/GLES3 与
WebGL2 上使用同一份几何输入。

## 2. 坐标、变换与裁剪

### 2.1 设备像素空间

`RenderCtx` 的坐标单位是**逻辑像素**，由调用方乘以 DPI 缩放后交给具体后端；
`GpuScene` 的实例坐标与视口是**设备像素**。

### 2.2 变换

`push_transform(origin, scale)` / `pop_transform()` 是栈式的。当前只支持以
`origin` 为原点、等比 `scale` 的仿射（即平移 + 均匀缩放），不支持旋转、错切或
非均匀缩放。变换只作用于后续几何的位置与尺寸；它不会自动缩放裁剪矩形。

### 2.3 裁剪

`push_clip(rect)` / `pop_clip()` 是 LIFO 栈，压栈时与当前裁剪求交；嵌套裁剪因此
是逐层收窄的交集链，`pop_clip` 恢复上一层交集。空交或非有限矩形（NaN、±∞、
边界溢出）会压入空矩形，后续绘制全部被丢弃（fail closed）。裁剪矩形位于**设备
像素空间**，不随 `push_transform` 缩放。CPU 与 GPU 后端都使用半开区间语义：

```text
像素 (x, y) 在矩形 [x0, x1) × [y0, y1) 内，当且仅当
x0 <= x < x1 且 y0 <= y < y1
```

### 2.4 透明度

`push_opacity(alpha)` / `pop_opacity()` 也是栈式的，每层透明度会相乘并钳制到
`[0, 1]`；`NaN` 按 `0.0`（完全透明）归一化，±∞ 按 clamp 饱和。无论输入是否
合法都会压入一层以保持 push/pop 配对。当前语义是**逐图元混合**（每个实例的
颜色乘以当前透明度），不是离屏合成。因此：

- 单个不透明图形被透明度覆盖时，结果与组透明度一致；
- 多个重叠图元在同一个透明度层内时，重叠区域会叠加两次，不等价于先合成再整体
  透明。

需要严格组透明度时使用 `push_layer(bounds, opacity)` / `pop_layer()`：layer 内
图元先画进隔离缓冲（仍受当时 `push_opacity` 栈影响），弹栈时再按 `opacity`
一次性 source-over 到父缓冲；嵌套 layer 的组透明度逐层相乘。`bounds` 与
`push_clip` 同为设备像素坐标，不跟随变换缩放。`push_layer` 返回 `false` 表示该
后端不支持、bounds 无效、与当前裁剪交集为空或嵌套过深（上限 8 层）；调用方仍
必须配对 `pop_layer`，并跳过该层内容绘制（不得退化成逐图元透明度）。
需要指定合成模式时使用 `push_layer_with_blend(bounds, opacity, BlendMode)`：
`BlendMode::Normal` 与 `push_layer` 的 source-over 语义相同，`BlendMode::Add`
在预乘 alpha 下按 `clamp(dst + src, 0, 1)` 逐通道相加（RGB 与 alpha 都相加）。
`BlendMode` 为 `#[non_exhaustive]`，含 `Normal`、Y901 扩展 `Add`（预乘逐通道
相加）及完整 W3C `mix-blend-mode` 集合（Multiply/Screen/Overlay/Darken/
Lighten/ColorDodge/ColorBurn/HardLight/SoftLight/Difference/Exclusion/Hue/
Saturation/Color/Luminosity）。旧后端默认只把 `Normal` 委托给 `push_layer`，
其他模式返回 `false`；内置 Soft/GPU 后端遇到未知模式同样 fail closed，不得
静默退化为 `Normal`。

需要遮罩、仿射变换、高斯模糊或完整混合模式时使用
`push_layer_spec(LayerSpec)`（快捷方法 `push_layer_with_mask` /
`push_layer_with_affine` 也收敛到同一入口）。`LayerSpec` 携带：
设备像素 `bounds`、组 `opacity`、`blend`、可选 `LayerMask`（Alpha/Luminance
采样、`invert` 与父设备像素放置 `rect`）、可选 `Affine2D`（有限且可逆，只
作用于最终合成）与 `gaussian_blur`（图层局部空间 σ，截断 3σ，共享 65-tap
归一化可分离核）。普通图层的 `bounds` 与 clip 求交；扩展图层（遮罩/仿射/
模糊）录制时只与视口求交，外层 clip 只在最终合成时作用于 `output_bounds`，
避免先截断再模糊或变换造成边缘缺失。`gaussian_blur > 0` 时还先在源/局部空间
按实际核截断半径 `ceil(3σ)`（至少 1 像素）外扩边界，再应用仿射变换并与
视口/外层 clip 求交，保证原始边界外的光晕不被裁掉。任一非法字段、缺失遮罩
纹理、奇异仿射、负/非有限 σ 或超过 8 层嵌套都会 fail closed：返回 `false`、
压入占位层并丢弃层内内容，调用方仍必须配对 `pop_layer`。

`fill_gaussian_shadow` / `fill_gaussian_shadow_with_spread` 提供真正的 σ 高斯
圆角外阴影：先按 `spread` 外扩/内收并调整半径，再平移 `offset`，最后以
图层隔离 + 共享 65-tap 可分离卷积实现；`sigma <= 0` 退化为普通抗锯边圆角填充。
不实现图层模糊的旧后端仍有按高斯 CDF 分层的可移植兜底。

主题侧，`Menu` / `Dialog` / `CommandPalette` / `Tooltip` / `ComboList` /
`Calendar` 在面板背景之前经 `RenderCtx::fill_gaussian_shadow` 绘制
`ShadowTokens` 投影：`blur` 按 CSS box-shadow 习惯换算为
`sigma = blur / 2`，`offset_y` 与 `sigma` 随 DPI 缩放，高对比主题
`alpha == 0` 时不绘制；其 `Widget::ink_overflow` 返回
`|offset_y| + ceil(3σ)` 与 Typography 墨迹外扩的较大值，保证局部重绘覆盖
高斯 halo。

`SoftBackend` 是确定性参考实现（视口等大直线 alpha 缓冲、逐像素遮罩/仿射/W3C
混合/模糊、无效 layer 内容丢弃）；共享 `GpuScene`/`GpuCanvas` 与 WebGL2、
EGL-GLES3、D3D11 后端执行同一图层契约：按 depth 复用视口等大预乘离屏目标，
按需创建 `backdrop` / `blur` 效果目标，透明清屏，组透明度只在父子合成时乘一次；
`Normal` 使用 `ONE / ONE_MINUS_SRC_ALPHA`，`Add` 在合成 draw 使用 `ONE / ONE`
并立即恢复默认混合状态；通用合成在 mode 3 中按逆仿射采样图层、应用遮罩并
按 W3C 公式与背景快照混合，高斯模糊由两段 mode 4（水平→垂直）完成。
三个 GPU 后端在清屏或绑定、写入任何渲染目标前，先用共享
`validate_gpu_layer_ops` 校验完整指令流与遮罩可用性（D3D11 另检遮罩 SRV）；
非法指令直接返回错误，不会静默跳过或留下半帧。

当前生产控件仍不直接调用 `push_layer_spec`；`UiTree` 的弹层开启动画已通过
`LayerSpec` 在隔离图层中一次完成组透明度与仿射缩放，不支持的后端在配对弹出
占位层后回退到 `push_transform` + 背景膜。局部脏区的失效扩展、节点消失/移动
清理与候选筛选统一以 `Widget::ink_overflow` 作为图层外溢（含 blur halo）的
边距契约，并有树级回归测试。Soft 端由像素 oracle 单测覆盖，共享录制/规划与
三个 GPU 后端由单测、指令校验、D3D11 HLSL 编译、着色器源码守卫与资源生命周期
测试覆盖；真实 GPU 像素与上下文丢失验收仍为 **NOT VERIFIED**。详见
[design/gpu-layer-isolation.md](design/gpu-layer-isolation.md)。

## 3. 图元

`RenderCtx` 提供、且各后端承诺实现语义的图元：

| 图元 | 契约 |
|---|---|
| `fill_rect` | 轴对齐实心矩形；半开像素覆盖 |
| `fill_round_rect` | 圆角实心矩形；半径钳制到短边一半 |
| `stroke_rect` | 矩形描边；宽度 `<= 0` 或非有限值直接拒绝 |
| `stroke_round_rect` | 圆角描边；半径钳制，宽度校验同上 |
| `fill_gradient_rect_dir` | 线性渐变；方向向量归一化，裁剪后保持原始渐变相位 |
| `fill_radial_gradient` | 径向渐变；逻辑圆心与半径，裁剪后保持原始圆心与半径 |
| `fill_conical_gradient` | 锥形渐变；`0` 指向 `+x` 且视觉顺时针，裁剪后保持原始圆心与起始角 |
| `fill_shadow` | 圆角外阴影；平移形状后按 SDF 距离做线性衰减，裁剪后保持原形状 |
| `fill_shadow_with_spread` | 带 `spread` 的圆角外阴影；投射形状先四边外扩/内收并调整半径，再做线性衰减 |
| `fill_inner_shadow` | 圆角内阴影；裁剪到原形状内部，按平移形状的 SDF 距离做线性衰减 |
| `fill_inner_shadow_with_spread` | 带 `spread` 的圆角内阴影；原形状仍为裁剪区，投射孔洞按 `spread` 收缩/扩大 |
| `fill_gaussian_shadow` / `fill_gaussian_shadow_with_spread` | 真正的 σ 高斯圆角外阴影；Soft/GPU 走图层隔离 + 65-tap 可分离卷积，旧后端按高斯 CDF 壳层兜底 |
| `draw_text` | 逐字形绘制；受主题前景色、透明度与裁剪影响 |
| 图像 (`upload_texture` / `draw_image`) | RGBA 纹理、`ImageFit` 适配与 tint；引用计数管理生命周期 |
| `push_clip` / `pop_clip` | 相交裁剪栈 |
| `push_transform` / `pop_transform` | 平移 + 均匀缩放栈 |
| `push_opacity` / `pop_opacity` | 逐图元透明度乘栈 |
| `push_layer` / `pop_layer` | 图层隔离 + 组透明度；默认返回 `false`，Soft 参考实现与 `GpuCanvas`/WebGL2/GLES3/D3D11 后端已实现（真实 GPU 像素验收未验证） |
| `push_layer_with_blend` | 图层隔离 + 组透明度 + `Normal`/`Add` 合成；旧后端仅 `Normal` 委托 `push_layer`，其余模式 fail closed |
| `push_layer_spec` | `LayerSpec` 统一入口：遮罩、可逆仿射、σ 高斯模糊与完整 W3C 混合模式；旧后端仅转发无扩展的请求，其余 fail closed 且仍压入占位层 |

不容忍的输入：

- `NaN` / 无穷的尺寸、半径或宽度在软后端与 GPU 场景中都被拒绝或钳制，不产生
  未定义绘制；裁剪矩形、图元矩形、图像 `style.clip` 与字形四边形先做有限值
  校验，非有限输入按空裁剪/丢弃图元处理，不会因 `Rect::intersect` 的 NaN
  语义退化为视口或未裁剪区域；
- 越界纹理上传返回无效句柄，不发明文句柄；
- 嵌套裁剪链在 SoftBackend、GPU 场景与 D3D11 后端都按"压栈即与当前裁剪求交"
  统一实现，测试逐后端覆盖交集结果、pop 恢复与 NaN/无穷输入的 fail-closed 行为。

### 3.1 裁剪与渐变相位

线性渐变在裁剪时必须保持**原始映射矩形的相位**，不能用裁剪后的可见矩形重新
计算 `t`。`GpuScene` 把渐变基准（`basis_pos` / `basis_size`）编码进实例参数；
软后端直接按原始矩形投影。两者由同名测试固定：

- `soft::render_contract_tests::clipped_gradient_keeps_original_basis_and_round_fill_uses_sdf`
- `gpu::tests::clipped_gradient_preserves_basis_phase`
- `gpu::tests::diagonal_clipped_gradient_offsets_both_axes`
- `gpu::tests::clipped_gradient_round_rect_keeps_basis_and_radius`
- `gpu::tests::clipped_round_fill_preserves_original_sdf_geometry`
- `gpu::tests::clipped_round_stroke_preserves_original_sdf_geometry`

径向渐变与锥形渐变使用同一套相位与变换规则：

- `fill_radial_gradient(rect, from, to, center, radius)` 的逻辑坐标为
  `t = clamp(distance(pixel_center, center) / radius, 0, 1)`；`center` 与
  `radius` 和 `rect` 同属逻辑坐标系，并随 `push_transform` 的均匀缩放一起缩放。
  裁剪只限制可见四边形，不重新基准化圆心或半径。
- `fill_conical_gradient(rect, from, to, center, start_angle)` 的角度单位为弧度：
  `0` 指向 `+x`，正方向指向屏幕坐标系的 `+y`（视觉顺时针），
  `t = frac((atan2(y - center.y, x - center.x) - start_angle) / 2π)`；圆心处
  定义为 `t == 0`，旋转一周后回到 `from`。裁剪同样保持原始圆心与起始角。
- 非有限输入、空矩形、`radius <= 0`（径向）或非有限 `start_angle` 不产生绘制。
  默认 `RenderCtx` 实现使用最多 `32 × 32` 个矩形单元格采样原坐标，供自定义
  后端兜底；`SoftBackend`、`GpuCanvas` 与 D3D11 提供精确路径。

相关测试：

- `soft::render_contract_tests::radial_gradient_matches_pixel_centers_and_preserves_clipped_basis`
- `soft::render_contract_tests::conical_gradient_is_clockwise_wraps_and_preserves_clipped_basis`
- `soft::render_contract_tests::radial_and_conical_gradients_reject_invalid_inputs`
- `gpu::tests::clipped_radial_and_conical_gradients_preserve_original_center`
- `gpu::tests::radial_and_conical_gradients_scale_with_transform_and_bake_opacity`
- `gpu::tests::radial_and_conical_gradients_reject_invalid_inputs`
- `backend::gradient_backend_tests::fill_radial_gradient_records_clipped_center_and_radius`
- `backend::gradient_backend_tests::fill_conical_gradient_records_clipped_center_and_normalized_angle`
- `backend::d3d11::instance_geometry_tests::radial_and_conical_instances_encode_clipped_centers_and_modes`

### 3.2 阴影

`fill_shadow(rect, color, radius, offset, blur)` 绘制平移后圆角矩形的**外阴影**，
不是高斯模糊。`fill_shadow_with_spread(..., spread)` 在平移前先把投射形状四边
外扩 `spread`（负值内收），半径先按原形状钳制、再加 `spread` 并钳制到扩展后
短边一半；收缩后宽或高不大于 0 时不绘制。它不是完整 CSS box-shadow 实现。
对平移后的圆角矩形有向距离 `d`
（内部为负、外部为正）：

```text
softness = max(2 * blur, 1)
coverage = clamp(0.5 - d / softness, 0, 1)
```

因此形状边界处覆盖率为 `0.5`，向外 `blur` 像素降为 `0`，向内 `blur` 像素升为
`1`；`blur == 0` 时保留 1px 抗锯过渡。`offset` 与正 y 向下坐标一致，并随均匀
缩放变换缩放。非有限输入、空矩形、`blur < 0` 或 `color.a <= 0` 不产生实例。

Soft、共享 GPU 场景与 D3D11 都只把可见四边形扩到平移形状外向 `blur + 1` 像素
（带正 `spread` 时包含形状外扩并随变换缩放）并与裁剪链求交；SDF 始终使用
未裁剪的原形状，避免沿裁剪边生成虚假圆角。内阴影仍以原形状为裁剪区；正
`spread` 缩小未阴影孔洞，孔洞收缩为空时整个原形状内部按 falloff=1 处理。
默认
`RenderCtx::fill_shadow` 用嵌套圆角层近似同一衰减，供自定义后端兜底。对应测试：

- `sdf::tests::shadow_coverage_is_a_linear_outward_decay`
- `soft::render_contract_tests::shadow_falloff_matches_hand_computed_linear_profile`
- `soft::render_contract_tests::shadow_clip_preserves_original_sdf_shape_and_rejects_invalid`
- `gpu::tests::shadow_instance_encodes_clipped_sdf_shape_and_linear_falloff`
- `backend::shadow_backend_tests::fill_shadow_records_clipped_sdf_instance`

`fill_inner_shadow(rect, color, radius, offset, blur)` 绘制只出现在 `rect` 圆角形状
内部的**内阴影**，并始终裁剪到该形状。对原形状有向距离 `d0` 与同一形状平移
`offset` 后的有向距离 `d1`：

```text
softness = max(2 * blur, 1)
coverage = clamp(0.5 - d0, 0, 1) * clamp(0.5 + d1 / softness, 0, 1)
```

第一项把结果限制在原形状内部并保留 1px 抗锯边；第二项在平移形状边界处为
`0.5`，向平移形状内部 `blur` 像素线性降到 `0`，向外 `blur` 像素升到 `1`。因此
`offset` 为正（正 y 向下）时在左上侧形成更深的内侧阴影带；`offset == (0, 0)`
时沿四边向内衰减，且 `blur == 0` 时除抗锯边外不产生阴影面积。`offset`、`radius`
与 `blur` 都随正均匀缩放变换缩放，透明度仍由透明度栈在最终像素上相乘。

Soft、共享 GPU 场景（mode 5）与 D3D11 的可见四边形只取原形状与裁剪链的交集，
并用 `uv_rect` 保留未裁剪的原形状 SDF 基准与偏移后的第二形状，避免沿裁剪边
产生虚假的内阴影带。默认 `RenderCtx::fill_inner_shadow` 用最多 `32 × 32` 个
矩形单元格按上述 SDF 采样兜底。非有限输入、空矩形、`blur < 0` 或
`color.a <= 0` 不产生实例。对应测试：

- `sdf::tests::inner_shadow_coverage_clips_to_shape_and_decays_inward`
- `sdf::tests::zero_blur_inner_shadow_keeps_the_one_pixel_antialias_band`
- `soft::render_contract_tests::inner_shadow_falloff_matches_hand_computed_linear_profile`
- `soft::render_contract_tests::inner_shadow_offset_clip_and_transform_scale_geometry`
- `soft::render_contract_tests::inner_shadow_rejects_invalid_inputs`
- `gpu::tests::inner_shadow_instance_encodes_clipped_shape_shift_and_inner_falloff`
- `gpu::tests::inner_shadow_scales_offset_radius_blur_and_opacity`
- `gpu::tests::inner_shadow_rejects_invalid_or_invisible_inputs`
- `backend::shadow_backend_tests::fill_inner_shadow_records_clipped_sdf_instance`
- `backend::d3d11::instance_geometry_tests::inner_shadow_instance_keeps_full_sdf_shape_shift_and_mode`

## 4. 场景与批次

`GpuScene` 在每帧 `begin_frame()` 时清空实例列表并压入整视口裁剪。`GpuCanvas`
实现 `RenderCtx`，把绘制调用录成 `GpuInstance`：

- 普通图元与字形共用一个 `Vec<GpuInstance>`；
- 图片绑定在实例的纹理槽上，跨纹理切换时 `batches()` 按纹理切分；
- 字形图集通过 `AtlasDelta::commit(font)` 取得**一次且仅一次**；后端不得再次调用
  `FontEngine::take_dirty()`，也不得重排、合并或过滤已提交的脏矩形；
- `finish(font)` 返回 `GpuFrameMeta`：图集尺寸、是否整张重建、图集增量、图片
  上传/释放列表与实例计数。

批次是只读视图，后端可迭代 `batches_iter()` 以避免分配。

## 5. 合成能力与边界

已实现：

- 源 alpha / 直线 alpha 混合（具体像素通道格式见下一节）；
- 嵌套透明度乘栈；
- LIFO 相交裁剪链；
- 平移 + 均匀缩放；
- `SoftBackend` 离屏图层隔离与组透明度（参考实现，视口等大缓冲，最大 8 层）；
- `SoftBackend`、共享 GPU 场景与 WebGL2/EGL-GLES3/D3D11 的离屏图层隔离与组
  合成（视口等大目标池按 depth 复用、预乘合成、组透明度只乘一次；实时 GPU
  像素验收仍为 **NOT VERIFIED**）；
- 纹理 tint、适配模式与引用计数；
- 线性、径向与锥形渐变、圆角 SDF、描边、带 `spread` 的线性衰减外/内阴影；
- 真正的 σ 高斯圆角外阴影（`fill_gaussian_shadow` /
  `fill_gaussian_shadow_with_spread`）；
- 图层 `LayerSpec`：Alpha/Luminance/invert 遮罩（放置矩形、父设备像素坐标）、
  可逆仿射变换（旋转/错切/非均匀缩放）、σ 高斯模糊（共享 65-tap 可分离核）；
- 图层组合成支持 `Normal`、预乘 `Add` 与完整 W3C 混合模式集合（见 §2.4），
  未知模式 fail closed。

仍明确未完成（不应在文档或 PR 中声称完成）：

- 生产控件尚未直接使用任意遮罩/模糊图层（`UiTree` 仅弹层开启动画使用组
  透明度 + 仿射的 `LayerSpec`，并保留旧后端回退）；
- 真实 D3D11/WARP、EGL/GLES3 与 WebGL2 上下文中的像素对拍、GLSL 实际编译和
  上下文丢失恢复验收（**NOT VERIFIED**）；
- 目标池的显式预算/降级策略与 macOS 后端。

图层合成数学、坐标方向、资源生命周期与各后端验证矩阵详见
[design/gpu-layer-isolation.md](design/gpu-layer-isolation.md)。

## 6. 后端一致性与允许差异

`SoftBackend` 是确定性参考实现（oracle）。几何、裁剪、渐变相位、文本光栅的
逐像素行为以它为基准。真实 GPU 输出允许以下受控差异：

1. **通道排列与预乘**：软后端缓冲为 `0xAARRGGBB` 直线 alpha；D3D11/WebGL/GLES
   可按各自的混合状态做预乘或直线混合。契约要求合成结果在 8 位量化误差内一致，
   不要求中间纹理格式相同。
2. **字形 gamma**：GPU 字形采样可应用 gamma（常见 1.0/2.2 或 sRGB 纹理），软
   后端按线性覆盖度直接混合；边缘覆盖度允许有限差异，字形位置、前进宽度与裁剪
   必须一致。
3. **ClearType**：Windows 参考后端可启用 RGB 子像素抗锯齿，软后端只做灰阶覆盖；
   两者都不得改变字形布局与墨迹包围盒语义。
4. **圆角与阴影抗锯齿量化**：Soft 与 GPU 都保留原始 SDF 形状，只把可见绘制
   四边形裁剪到裁剪链内；GPU 的浮点覆盖率可能因驱动与 8 位量化产生一级差异，
   但不得改变形状边界，也不得沿裁剪边重新生成圆角或阴影衰减。高斯模糊按共享
   65-tap 核离散化，GPU 线性采样与 Soft 逐像素采样允许 8 位量化级差异，但核
   权重归一化、3σ 截断、H→V 可分离顺序与图层局部坐标必须一致。
5. **WebGL2**：没有独立 scissor 状态，裁剪由 CPU 端四边形求交完成；图片纹理在
   该批次前按需上传。上下文丢失时只丢弃易失 GL 资源与句柄，不清空持久
   `GpuScene`；恢复并重建全部 GL 对象后才推进资源代次，下一帧以原 `TextureId`
   重传全部存活图片并整张重传图集，不复用旧 GL 对象。
6. **X11 GPU**：EGL/GLES3 首帧懒初始化；瞬态初始化、surface resize 或提交失败
   只丢弃易失 `X11GpuBackend`，由 CPU 路径保底，并按 250/500/1000ms 有界退避
   最多重试 3 次；第 4 次连续失败或命中永久禁用条件后固定 CPU。持久
   `GpuScene`、图片 CPU 阴影与 `TextureId` 留在窗口层，新后端恢复后整张重传
   图集、重传全部存活图片；累计帧统计保留。

任何超出上述范围的差异都应视为缺陷，并先在 `SoftBackend` 上补 oracle 测试。

## 7. 资源生命周期

完整契约、所有权与测试矩阵见
[design/gpu-resource-lifecycle.md](design/gpu-resource-lifecycle.md)。

### 7.1 字形图集

- 图集由 `FontEngine` 持有，`AtlasDelta` 描述本帧增量；字体像素与 GPU 纹理
  分离，后端不反向拥有 CPU 字形缓存；
- 字体切换、上下文重建或 `clear_atlas` 后 `reset = true`，后端必须整张重传，
  不得把旧设备纹理继续当作有效内容；
- LRU 驱逐一个字形时同时清零其 L0 与全部 mip 槽位，并为每个槽位发出精确局部
  脏矩形；这不是整张 reset；
- `clear_atlas` 会清空字形缓存、packer、像素与已累计的局部脏区，再设置一次性
  `reset_pending`；因此后端只会收到完整 reset，不会同时收到过期局部更新；
- 图集 LRU 热集由 `FontEngine::frame()` + `begin_frame()` 推进；
- 字形光栅与上传分离：CPU 覆盖度缓存归字体引擎，GPU 纹理归后端。

### 7.2 图片纹理

- `upload_texture` 返回引用计数句柄；`retain_texture` / `release_texture` 由控件树
  的绘制生命周期驱动；
- `GpuScene` 为每张存活图片保留不可变 CPU RGBA 阴影；`finish` 只把最终存活
  ID 排序、去重后加入 `image_uploads`，并输出 `released_images`；
- 同帧“上传后释放”会取消待上传项，只保留释放事件；连续 `finish` 不重复产出
  事件；`request_image_reupload_all()` 只重传当前存活集合并保持
  `TextureId` 不变；
- `TextureId` 在窗口生命周期内单调递增，上下文/设备重建后不复位；后端释放
  纹理必须幂等，重复释放不得崩。

### 7.3 D3D11

- 所有内部 `Device::create_*`、`Present`、`Map`、`ResizeBuffers` 都保留原始
  `HRESULT`，可识别 `DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET`；
  公开 API 仍返回 `String`，不泄漏 crate 私有错误类型；
- 设备创建、pipeline、RTV、图集、缓存 RT、图层目标与实例扩容失败时不发布
  半套 GPU 状态；上层 `D3dBackend` 只对设备丢失执行一次重建并重试本帧；
- 重建先清空旧设备的 atlas/pipeline/cached RT/layer targets/RTV/swapchain/
  context/queries/device，再创建新核心资源；交换链 resize 清空尺寸相关目标，
  失败时保留旧尺寸等待重试；
- 图片表与 `TextureId` 跨重建保留，仅清空 GPU 句柄并标记
  `images_pending_restore`；新设备发布前按 CPU 阴影暂存恢复，普通单张失败在
  后续帧重试，恢复期间设备丢失直接向上传播且不发布半套状态；新设备内容一律
  通过 `force_full` 整帧重绘；
- 业务层 `begin_frame` 负责清理帧级裁剪/变换/透明度栈。

### 7.4 EGL/GLES3（X11）

- 首帧按需初始化 EGL 上下文与 surface；
- 永久初始化失败或 `Y901_FORCE_SOFT` 时同帧切到 CPU 软上屏，并在该窗口内禁用
  GPU；瞬态初始化失败按 250/500/1000ms 有界退避最多重试 3 次，耗尽后固定该窗口
  的 CPU 路径；
- `X11GpuBackend` 只拥有易失 EGL/GL 资源；提交、resize 或初始化失败只丢弃该
  后端，不丢弃窗口持有的 `GpuScene` 与图片 CPU 阴影；
- 新后端恢复时整张重传图集，并让持久场景以原 `TextureId` 重传全部存活图片；
  提交前每帧重新 `make_current()`，支持同线程多窗口；
- 关闭时必须在创建它们的 context 中删除 GL 对象，再由 EGL 销毁 surface/
  context，最后才关闭 X11 协议连接，避免 `BadWindow`。

### 7.5 WebGL2

- `WebGlRenderer` 在 context lost 时不执行 GL 删除调用（避免无效上下文告警）；
- 只在 `GlResources` 的 blit/scene 资源完整发布后递增 `resources_generation`，
  失败不推进代次；重建始终创建全新 GL 对象，不复用丢失上下文中的旧对象；
- 持久 `GpuScene` 位于 `WasmState` 而非 `WebGlRenderer`；context lost 不清空
  实例或图片阴影；
- context restore 后先由 CPU 纹理上屏重建 GL 资源；代次变化被上屏路径观察到
  后设置一次性重传请求，渲染录制前消费该请求并把全部存活图片加入重传；
- `Drop` 时仅在 context 未丢失时删除 blit/scene 的纹理、缓冲、VAO、program
  以及 scene 图片纹理/图层 FBO。

### 7.6 同步与关闭顺序

- 普通渲染没有通用 GPU fence；后端只提交 CPU 已完成布局的拷贝，提交后不再
  修改这些数据。D3D11 仅在打开 GPU 统计时提交 timestamp query 并以单次
  2 秒上限轮询，失败如实标记为不可测；
- 所有 GL/D3D 调用限定在拥有窗口/context 的线程；逻辑资源释放与 GPU 完成
  不构成内存屏障，后端不得在释放后继续引用旧句柄；
- X11 先释放 GL 对象与 EGL surface/context，再关闭 X11 连接；WebGL2 在丢失
  状态跳过删除；D3D11 由 COM 包装器与重建路径按所有权释放设备资源。

### 7.7 软后端

- 纹理带引用计数与 mipmap；
- `begin_frame` 清空裁剪/变换/透明度栈，并丢弃上一帧遗留的字体脏状态；
- `frame_hash()` 提供确定性帧摘要，适合回归测试，不用于跨平台像素等价断言。

## 8. 正确性与测试体系

### 8.1 几何与像素合同

`SoftBackend` 的合同测试覆盖：

- 裁剪链相交与 LIFO 弹出；
- 变换缩放不改写设备空间裁剪；
- 描边宽度钳制与非法宽度拒绝；
- 直线 alpha、嵌套透明度的逐像素手算值；
- 裁剪后渐变相位与圆角 SDF 覆盖；
- 径向/锥形渐变的像素中心采样、顺时针环绕、裁剪相位与非法输入拒绝；
- 外/内阴影线性衰减、位移/变换缩放、裁剪后原 SDF 形状及非法输入拒绝；
- 图片纹素保真、tint 与裁剪；
- 帧开始清栈与字体脏状态回收；
- 文本光栅的确定性、裁剪与无墨迹区。

### 8.2 脏区与缓存

- `DirtyRegion` 维护全量/局部失效；`clear_rects` 只清理脏矩形，`clear` 清理全屏；
- 布局缓存按度量身份与约束判新；字体图集按 `frame()` 推进热集；
- shaping 结果按上下文身份、文本与样式分桶并设槽位上限。

### 8.3 基准

`crates/y901/benches/framework.rs` 提供不依赖第三方 harness 的微基准，覆盖：

- 布局（`layout_tree`）；
- 布局缓存命中与强制重排（视口宽度交替）；
- shaping（启用 `shaping` feature 时）；
- 字形光栅化、字形缓存命中与 shaped 文本布局缓存命中；
- 软光栅整帧与脏区重绘；
- GPU 场景录制与 D3D11 图集 patch 的 CPU 上传前打包；
- 显式帧缓冲/字形图集字节占用与缓存项数量；
- 文本缓冲区编辑与撤销/重做；
- 缓存查询。

基准不设绝对墙钟门槛，只用于同一机器、同一构建配置下的前后对比。历史机器上
的数值记录在 `PERFORMANCE.md`，并注明采集条件；设备端 GPU 上传、呈现与真实
窗口帧延迟不在微基准内，仍为 **NOT VERIFIED**。

## 9. 已知限制

- 纯 CPU 路径的非缩放/旋转能力有限，动画大面积重绘受软光栅吞吐限制；
- GPU 端没有独立的多采样抗锯齿配置，圆角与斜线依赖 SDF/覆盖度近似；
- 图层隔离、遮罩、可逆仿射、σ 高斯模糊/阴影与 W3C 混合模式已在 Soft、共享
  GPU 场景与 D3D11/GLES3/WebGL2 源码路径实现；`UiTree` 弹层开启动画已使用
  组透明度 + 仿射图层，`ink_overflow` 已接入图层外溢的脏区扩展与候选筛选，
  `Menu` / `Dialog` / `CommandPalette` / `Tooltip` / `ComboList` / `Calendar`
  已通过 `fill_gaussian_shadow` 消费 `ShadowTokens` 主题投影，但生产控件尚未
  直接使用任意遮罩/模糊图层；真实 GPU/WARP/EGL/WebGL 像素、GLSL 实际编译与
  多驱动验收仍为 **NOT VERIFIED**；
- 真实 GPU 设备、不同驱动版本与高分屏混合 DPI 的像素验收仍需在目标机器上执行；
- 图形后端不解析字体文件；字体解析、回退与 collection 支持属于字体系统文档范围。

相关文档：

- [FRAMEWORK.md](FRAMEWORK.md)
- [TEXT_PIPELINE.md](TEXT_PIPELINE.md)
- [PERFORMANCE.md](PERFORMANCE.md)
- [design/dirty-scissor-scheduling.md](design/dirty-scissor-scheduling.md)
- [design/dirty-scissor-calibration.md](design/dirty-scissor-calibration.md)
- [design/d3d-transform-stack.md](design/d3d-transform-stack.md)
- [design/gpu-layer-isolation.md](design/gpu-layer-isolation.md)
