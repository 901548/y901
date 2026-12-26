//! Wayland 指针光标：Xcursor 主题解析与内置后备。
//!
//! compositor 提供 `wp_cursor_shape_v1` 时窗口直接提交枚举形状，由 compositor
//! 按用户主题与缩放绘制光标；该协议不可用时，客户端回退到
//! `wl_pointer.set_cursor` 并提交 `wl_shm` 光标表面。本模块实现的是后者的
//! 主题/内置形状来源：在不引入 C 依赖的前提下读取 Xcursor 主题文件，主题缺失
//! 时生成确定性的内置形状，并把像素归一为 `wl_shm::Format::Argb8888` 的预乘
//! 内存布局。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};

use wayrs_protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
use y901_ui::Cursor;

pub(crate) const DEFAULT_CURSOR_SIZE: u32 = 24;
pub(crate) const CURSOR_SHAPE_COUNT: usize = 6;
const BASE_CURSOR_SIZE: u32 = 24;
const MAX_CURSOR_SIZE: u32 = 256;
const MAX_CURSOR_DIMENSION: u32 = 256;
const MAX_XCURSOR_BYTES: u64 = 4 * 1024 * 1024;
const MAX_INDEX_THEME_BYTES: u64 = 64 * 1024;
const MAX_TOC_ENTRIES: u32 = 4096;
const MAX_THEME_CHAIN: usize = 8;

const XCURSOR_MAGIC: u32 = 0x7275_6358;
const XCURSOR_IMAGE_TYPE: u32 = 0xfffd_0002;

/// 解码后的 Xcursor 图像，像素为预乘 BGRA（`wl_shm` ARGB8888）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CursorImage {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) hotspot_x: u32,
    pub(crate) hotspot_y: u32,
    pub(crate) pixels: Vec<u8>,
}

/// 写入 `wl_pointer.set_cursor` 时使用的表面缩放与热点（surface-local）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CursorSurfaceParams {
    pub(crate) buffer_scale: i32,
    pub(crate) hotspot_x: i32,
    pub(crate) hotspot_y: i32,
}

/// 按 `Cursor` 变体返回固定索引，用于无 `Hash` 约束的缓存槽位。
pub(crate) fn cursor_index(cursor: Cursor) -> usize {
    match cursor {
        Cursor::Default => 0,
        Cursor::Pointer => 1,
        Cursor::Text => 2,
        Cursor::ResizeHorizontal => 3,
        Cursor::ResizeVertical => 4,
        Cursor::Grab => 5,
    }
}

/// 把窗口缩放映射为光标 buffer scale；非法值保守回退到 1。
pub(crate) fn cursor_scale(scale: f32) -> u32 {
    if scale.is_finite() {
        scale.ceil().max(1.0) as u32
    } else {
        1
    }
}

/// 把框架光标映射为 `wp_cursor_shape_device_v1::shape` v1 枚举。
///
/// 这里只使用 v1 已定义的形状值；manager 即使协商到 v2，v1 形状仍保持兼容。
pub(crate) fn protocol_cursor_shape(cursor: Cursor) -> Shape {
    match cursor {
        Cursor::Default => Shape::Default,
        Cursor::Pointer => Shape::Pointer,
        Cursor::Text => Shape::Text,
        Cursor::ResizeHorizontal => Shape::EwResize,
        Cursor::ResizeVertical => Shape::NsResize,
        Cursor::Grab => Shape::Grab,
    }
}

/// 每个形状对应的 Xcursor 主题文件名，按优先级排列。
pub(crate) fn cursor_names(cursor: Cursor) -> &'static [&'static str] {
    match cursor {
        Cursor::Default => &["default", "left_ptr"],
        Cursor::Pointer => &["pointer", "hand2", "pointing_hand"],
        Cursor::Text => &["text", "xterm", "ibeam"],
        Cursor::ResizeHorizontal => &["ew-resize", "sb_h_double_arrow", "col-resize"],
        Cursor::ResizeVertical => &["ns-resize", "sb_v_double_arrow", "row-resize"],
        Cursor::Grab => &["grab", "hand1", "openhand"],
    }
}

/// 光标主题与按请求尺寸缓存后的图像。
pub(crate) struct CursorTheme {
    logical_size: u32,
    search_dirs: Vec<PathBuf>,
    themes: Vec<String>,
    cache: HashMap<(usize, u32), CursorImage>,
}

impl CursorTheme {
    /// 从 `XCURSOR_THEME`、`XCURSOR_SIZE`、`XCURSOR_PATH` 等环境变量构造。
    pub(crate) fn from_env() -> Self {
        let theme = cursor_theme_name(std::env::var("XCURSOR_THEME").ok().as_deref());
        let size = cursor_size(std::env::var("XCURSOR_SIZE").ok().as_deref());
        let search_dirs = cursor_search_dirs(
            std::env::var("XCURSOR_PATH").ok().as_deref(),
            std::env::var_os("HOME").as_deref().map(Path::new),
            std::env::var("XDG_DATA_DIRS").ok().as_deref(),
        );
        Self::with_config(search_dirs, &theme, size)
    }

    /// 使用显式配置构造，便于测试与规避进程级环境变量。
    pub(crate) fn with_config(search_dirs: Vec<PathBuf>, theme: &str, logical_size: u32) -> Self {
        let logical_size = logical_size.clamp(1, MAX_CURSOR_SIZE);
        let themes = theme_chain(&search_dirs, theme);
        Self {
            logical_size,
            search_dirs,
            themes,
            cache: HashMap::new(),
        }
    }

    pub(crate) fn logical_size(&self) -> u32 {
        self.logical_size
    }

    /// 取指定形状与标称像素尺寸的光标图像；主题缺失时回退到内置形状。
    pub(crate) fn image(&mut self, cursor: Cursor, requested_size: u32) -> &CursorImage {
        let requested_size = requested_size.clamp(1, MAX_CURSOR_SIZE);
        let key = (cursor_index(cursor), requested_size);
        if !self.cache.contains_key(&key) {
            let image = self
                .load_theme_image(cursor, requested_size)
                .unwrap_or_else(|| builtin_cursor(cursor, requested_size));
            self.cache.insert(key, image);
        }
        &self.cache[&key]
    }

    fn load_theme_image(&self, cursor: Cursor, requested_size: u32) -> Option<CursorImage> {
        let names = cursor_names(cursor);
        for theme in &self.themes {
            for dir in &self.search_dirs {
                let cursors = dir.join(theme).join("cursors");
                for name in names {
                    if let Some(image) = load_xcursor_file(&cursors.join(name), requested_size) {
                        return Some(image);
                    }
                }
            }
        }
        None
    }
}

/// 把图像映射为 `wl_pointer.set_cursor` 的 buffer scale 与 surface-local 热点。
pub(crate) fn cursor_surface_params(
    image: &CursorImage,
    logical_size: u32,
    requested_scale: u32,
) -> CursorSurfaceParams {
    let scale = requested_scale.max(1);
    let logical_size = logical_size.max(1);
    let min_dimension = image.width.min(image.height).max(1);
    let available_scale = (min_dimension / logical_size).max(1);
    let buffer_scale = scale.min(available_scale).max(1) as i32;
    let logical_width = (image.width / buffer_scale as u32).max(1);
    let logical_height = (image.height / buffer_scale as u32).max(1);
    let divisor = buffer_scale as u32;
    let hotspot_x = ((image.hotspot_x + divisor / 2) / divisor).min(logical_width - 1);
    let hotspot_y = ((image.hotspot_y + divisor / 2) / divisor).min(logical_height - 1);
    CursorSurfaceParams {
        buffer_scale,
        hotspot_x: hotspot_x.min(i32::MAX as u32) as i32,
        hotspot_y: hotspot_y.min(i32::MAX as u32) as i32,
    }
}

fn cursor_theme_name(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|name| valid_theme_name(name))
        .unwrap_or("default")
        .to_string()
}

fn cursor_size(raw: Option<&str>) -> u32 {
    raw.and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .map(|value| value.min(MAX_CURSOR_SIZE))
        .unwrap_or(DEFAULT_CURSOR_SIZE)
}

fn valid_theme_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\\')
}

fn cursor_search_dirs(
    path_env: Option<&str>,
    home: Option<&Path>,
    data_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(raw) = path_env.filter(|value| !value.trim().is_empty()) {
        for entry in raw.split(':') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            push_unique(&mut out, expand_tilde(entry, home));
        }
        if !out.is_empty() {
            return out;
        }
    }
    if let Some(home) = home {
        push_unique(&mut out, home.join(".icons"));
    }
    push_unique(&mut out, PathBuf::from("/usr/share/icons"));
    push_unique(&mut out, PathBuf::from("/usr/share/pixmaps"));
    if let Some(data_dirs) = data_dirs {
        for entry in data_dirs.split(':') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            push_unique(&mut out, Path::new(entry).join("icons"));
        }
    }
    out
}

fn expand_tilde(entry: &str, home: Option<&Path>) -> PathBuf {
    if entry == "~" {
        return home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(entry));
    }
    if let Some(rest) = entry.strip_prefix("~/") {
        if let Some(home) = home {
            return home.join(rest);
        }
    }
    PathBuf::from(entry)
}

fn push_unique(out: &mut Vec<PathBuf>, path: PathBuf) {
    if !out.contains(&path) {
        out.push(path);
    }
}

fn theme_chain(search_dirs: &[PathBuf], theme: &str) -> Vec<String> {
    let mut chain = Vec::new();
    let mut pending = VecDeque::new();
    let mut seen = HashSet::new();
    let initial = if valid_theme_name(theme) {
        theme.to_string()
    } else {
        "default".to_string()
    };
    pending.push_back(initial);
    while let Some(name) = pending.pop_front() {
        if !valid_theme_name(&name) || !seen.insert(name.clone()) {
            continue;
        }
        if chain.len() >= MAX_THEME_CHAIN {
            break;
        }
        chain.push(name.clone());
        for dir in search_dirs {
            for inherited in read_theme_inherits(&dir.join(&name).join("index.theme")) {
                if valid_theme_name(&inherited) && !seen.contains(&inherited) {
                    pending.push_back(inherited);
                }
            }
        }
    }
    if seen.insert("default".to_string()) && chain.len() < MAX_THEME_CHAIN {
        chain.push("default".to_string());
    }
    chain
}

fn read_theme_inherits(path: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(metadata) = file.metadata() else {
        return Vec::new();
    };
    if !metadata.is_file() || metadata.len() > MAX_INDEX_THEME_BYTES {
        return Vec::new();
    }
    let mut source = String::new();
    if file
        .take(MAX_INDEX_THEME_BYTES + 1)
        .read_to_string(&mut source)
        .is_err()
    {
        return Vec::new();
    }
    if source.len() as u64 > MAX_INDEX_THEME_BYTES {
        return Vec::new();
    }
    parse_inherits(&source)
}

fn parse_inherits(source: &str) -> Vec<String> {
    for line in source.lines() {
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        if key.trim() != "Inherits" {
            continue;
        }
        let names = value
            .split(',')
            .map(str::trim)
            .filter(|name| valid_theme_name(name))
            .map(str::to_string)
            .collect::<Vec<_>>();
        if !names.is_empty() {
            return names;
        }
    }
    Vec::new()
}

fn load_xcursor_file(path: &Path, requested_size: u32) -> Option<CursorImage> {
    let file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_XCURSOR_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_XCURSOR_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_XCURSOR_BYTES {
        return None;
    }
    parse_xcursor(&bytes, requested_size)
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

fn parse_xcursor(bytes: &[u8], requested_size: u32) -> Option<CursorImage> {
    if read_u32_le(bytes, 0)? != XCURSOR_MAGIC {
        return None;
    }
    let header_size = read_u32_le(bytes, 4)? as usize;
    let ntoc = read_u32_le(bytes, 12)?;
    if header_size < 16 || header_size > bytes.len() || ntoc > MAX_TOC_ENTRIES {
        return None;
    }
    let toc_bytes = (ntoc as usize).checked_mul(12)?;
    let toc_end = header_size.checked_add(toc_bytes)?;
    if toc_end > bytes.len() {
        return None;
    }
    let requested_size = requested_size.clamp(1, MAX_CURSOR_SIZE);
    let mut best: Option<(u32, CursorImage)> = None;
    for index in 0..ntoc as usize {
        let entry = header_size + index * 12;
        let Some(chunk_type) = read_u32_le(bytes, entry) else {
            continue;
        };
        if chunk_type != XCURSOR_IMAGE_TYPE {
            continue;
        }
        let Some(nominal_size) = read_u32_le(bytes, entry + 4) else {
            continue;
        };
        let Some(position) = read_u32_le(bytes, entry + 8) else {
            continue;
        };
        let Some(image) = parse_xcursor_image(bytes, position as usize) else {
            continue;
        };
        let distance = nominal_size.abs_diff(requested_size);
        if best
            .as_ref()
            .is_none_or(|(best_distance, _)| distance < *best_distance)
        {
            best = Some((distance, image));
        }
    }
    best.map(|(_, image)| image)
}

fn parse_xcursor_image(bytes: &[u8], position: usize) -> Option<CursorImage> {
    let chunk_header = read_u32_le(bytes, position)? as usize;
    if chunk_header < 36 {
        return None;
    }
    if read_u32_le(bytes, position.checked_add(4)?)? != XCURSOR_IMAGE_TYPE {
        return None;
    }
    let width = read_u32_le(bytes, position.checked_add(16)?)?;
    let height = read_u32_le(bytes, position.checked_add(20)?)?;
    let hotspot_x = read_u32_le(bytes, position.checked_add(24)?)?;
    let hotspot_y = read_u32_le(bytes, position.checked_add(28)?)?;
    if width == 0
        || height == 0
        || width > MAX_CURSOR_DIMENSION
        || height > MAX_CURSOR_DIMENSION
        || hotspot_x >= width
        || hotspot_y >= height
    {
        return None;
    }
    let pixel_count = width.checked_mul(height)? as usize;
    let pixel_bytes = pixel_count.checked_mul(4)?;
    let pixels_start = position.checked_add(chunk_header)?;
    let pixels_end = pixels_start.checked_add(pixel_bytes)?;
    let raw = bytes.get(pixels_start..pixels_end)?;
    let mut pixels = Vec::with_capacity(pixel_bytes);
    for pixel in raw.chunks_exact(4) {
        let value = u32::from_le_bytes(pixel.try_into().ok()?);
        pixels.extend_from_slice(&value.to_ne_bytes());
    }
    Some(CursorImage {
        width,
        height,
        hotspot_x,
        hotspot_y,
        pixels,
    })
}

fn builtin_cursor(cursor: Cursor, requested_size: u32) -> CursorImage {
    let (mask, (hotspot_x, hotspot_y)) = builtin_mask(cursor);
    let outline = outline_mask(&mask);
    let size = requested_size
        .clamp(1, MAX_CURSOR_SIZE)
        .min(MAX_CURSOR_DIMENSION);
    let mut pixels = vec![0u8; size as usize * size as usize * 4];
    for y in 0..size {
        let source_y = ((y as u64 * BASE_CURSOR_SIZE as u64) / size as u64)
            .min(BASE_CURSOR_SIZE as u64 - 1) as usize;
        for x in 0..size {
            let source_x = ((x as u64 * BASE_CURSOR_SIZE as u64) / size as u64)
                .min(BASE_CURSOR_SIZE as u64 - 1) as usize;
            let index = source_y * BASE_CURSOR_SIZE as usize + source_x;
            let pixel = (y as usize * size as usize + x as usize) * 4;
            if mask[index] {
                pixels[pixel + 3] = 0xff;
            } else if outline[index] {
                pixels[pixel..pixel + 4].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
            }
        }
    }
    let scale_hotspot = |value: u32| {
        let scaled =
            (value as u64 * size as u64 + BASE_CURSOR_SIZE as u64 / 2) / BASE_CURSOR_SIZE as u64;
        scaled.min(size as u64 - 1) as u32
    };
    CursorImage {
        width: size,
        height: size,
        hotspot_x: scale_hotspot(hotspot_x),
        hotspot_y: scale_hotspot(hotspot_y),
        pixels,
    }
}

fn builtin_mask(cursor: Cursor) -> (Vec<bool>, (u32, u32)) {
    let mut mask = vec![false; (BASE_CURSOR_SIZE * BASE_CURSOR_SIZE) as usize];
    match cursor {
        Cursor::Default => {
            fill_polygon(
                &mut mask,
                &[
                    (2, 2),
                    (2, 19),
                    (6, 15),
                    (9, 22),
                    (12, 21),
                    (9, 14),
                    (15, 14),
                ],
            );
            (mask, (2, 2))
        }
        Cursor::Pointer => {
            fill_polygon(&mut mask, &[(10, 2), (13, 2), (13, 10), (10, 10)]);
            fill_polygon(
                &mut mask,
                &[
                    (10, 9),
                    (18, 9),
                    (19, 13),
                    (19, 18),
                    (17, 21),
                    (15, 22),
                    (8, 22),
                    (6, 20),
                    (5, 16),
                    (6, 12),
                    (8, 10),
                ],
            );
            fill_polygon(
                &mut mask,
                &[(6, 12), (8, 10), (8, 16), (5, 17), (3, 15), (4, 13)],
            );
            (mask, (11, 2))
        }
        Cursor::Text => {
            fill_rect(&mut mask, 7, 2, 17, 3);
            fill_rect(&mut mask, 11, 3, 13, 21);
            fill_rect(&mut mask, 7, 21, 17, 22);
            (mask, (12, 12))
        }
        Cursor::ResizeHorizontal => {
            fill_polygon(
                &mut mask,
                &[
                    (2, 12),
                    (7, 7),
                    (7, 11),
                    (17, 11),
                    (17, 7),
                    (22, 12),
                    (17, 17),
                    (17, 13),
                    (7, 13),
                    (7, 17),
                ],
            );
            (mask, (12, 12))
        }
        Cursor::ResizeVertical => {
            fill_polygon(
                &mut mask,
                &[
                    (12, 2),
                    (7, 7),
                    (11, 7),
                    (11, 17),
                    (7, 17),
                    (12, 22),
                    (17, 17),
                    (13, 17),
                    (13, 7),
                    (17, 7),
                ],
            );
            (mask, (12, 12))
        }
        Cursor::Grab => {
            fill_rect(&mut mask, 7, 5, 9, 15);
            fill_rect(&mut mask, 10, 3, 12, 15);
            fill_rect(&mut mask, 13, 4, 15, 15);
            fill_rect(&mut mask, 16, 6, 18, 15);
            fill_polygon(
                &mut mask,
                &[(7, 14), (18, 14), (19, 17), (17, 22), (9, 22), (6, 18)],
            );
            fill_polygon(&mut mask, &[(7, 14), (5, 11), (3, 13), (5, 16), (7, 17)]);
            (mask, (12, 12))
        }
    }
}

fn fill_rect(mask: &mut [bool], x0: i32, y0: i32, x1: i32, y1: i32) {
    let size = BASE_CURSOR_SIZE as i32;
    for y in y0.max(0)..y1.min(size) {
        for x in x0.max(0)..x1.min(size) {
            mask[(y * size + x) as usize] = true;
        }
    }
}

fn fill_polygon(mask: &mut [bool], polygon: &[(i32, i32)]) {
    if polygon.len() < 3 {
        return;
    }
    let size = BASE_CURSOR_SIZE as i32;
    let min_x = polygon
        .iter()
        .map(|point| point.0)
        .min()
        .unwrap_or(0)
        .max(0);
    let max_x = polygon
        .iter()
        .map(|point| point.0)
        .max()
        .unwrap_or(0)
        .min(size);
    let min_y = polygon
        .iter()
        .map(|point| point.1)
        .min()
        .unwrap_or(0)
        .max(0);
    let max_y = polygon
        .iter()
        .map(|point| point.1)
        .max()
        .unwrap_or(0)
        .min(size);
    for y in min_y..max_y {
        for x in min_x..max_x {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            let mut inside = false;
            let mut previous = polygon.len() - 1;
            for current in 0..polygon.len() {
                let (xi, yi) = (polygon[current].0 as f64, polygon[current].1 as f64);
                let (xj, yj) = (polygon[previous].0 as f64, polygon[previous].1 as f64);
                if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
                    inside = !inside;
                }
                previous = current;
            }
            if inside {
                mask[(y * size + x) as usize] = true;
            }
        }
    }
}

fn outline_mask(mask: &[bool]) -> Vec<bool> {
    let size = BASE_CURSOR_SIZE as i32;
    let mut outline = mask.to_vec();
    for y in 0..size {
        for x in 0..size {
            if !mask[(y * size + x) as usize] {
                continue;
            }
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let nx = x + dx;
                    let ny = y + dy;
                    if nx < 0 || ny < 0 || nx >= size || ny >= size {
                        continue;
                    }
                    let index = (ny * size + nx) as usize;
                    if !mask[index] {
                        outline[index] = true;
                    }
                }
            }
        }
    }
    outline
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_CURSORS: [Cursor; 6] = [
        Cursor::Default,
        Cursor::Pointer,
        Cursor::Text,
        Cursor::ResizeHorizontal,
        Cursor::ResizeVertical,
        Cursor::Grab,
    ];

    struct TestImage {
        nominal: u32,
        width: u32,
        height: u32,
        hotspot_x: u32,
        hotspot_y: u32,
        argb: u32,
    }

    fn xcursor_fixture(images: &[TestImage]) -> Vec<u8> {
        let header_size = 16u32;
        let toc_size = images.len() as u32 * 12;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&XCURSOR_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&header_size.to_le_bytes());
        bytes.extend_from_slice(&0x0001_0000u32.to_le_bytes());
        bytes.extend_from_slice(&(images.len() as u32).to_le_bytes());
        let mut position = header_size + toc_size;
        for image in images {
            bytes.extend_from_slice(&XCURSOR_IMAGE_TYPE.to_le_bytes());
            bytes.extend_from_slice(&image.nominal.to_le_bytes());
            bytes.extend_from_slice(&position.to_le_bytes());
            position += 36 + image.width * image.height * 4;
        }
        for image in images {
            bytes.extend_from_slice(&36u32.to_le_bytes());
            bytes.extend_from_slice(&XCURSOR_IMAGE_TYPE.to_le_bytes());
            bytes.extend_from_slice(&image.nominal.to_le_bytes());
            bytes.extend_from_slice(&1u32.to_le_bytes());
            bytes.extend_from_slice(&image.width.to_le_bytes());
            bytes.extend_from_slice(&image.height.to_le_bytes());
            bytes.extend_from_slice(&image.hotspot_x.to_le_bytes());
            bytes.extend_from_slice(&image.hotspot_y.to_le_bytes());
            bytes.extend_from_slice(&0u32.to_le_bytes());
            for _ in 0..image.width * image.height {
                bytes.extend_from_slice(&image.argb.to_le_bytes());
            }
        }
        bytes
    }

    #[test]
    fn parses_xcursor_images_and_picks_nearest_nominal_size() {
        let bytes = xcursor_fixture(&[
            TestImage {
                nominal: 24,
                width: 24,
                height: 24,
                hotspot_x: 3,
                hotspot_y: 4,
                argb: 0xff11_2233,
            },
            TestImage {
                nominal: 48,
                width: 48,
                height: 48,
                hotspot_x: 7,
                hotspot_y: 9,
                argb: 0xff44_5566,
            },
        ]);
        let small = parse_xcursor(&bytes, 24).expect("24px 图像");
        assert_eq!((small.width, small.height), (24, 24));
        assert_eq!((small.hotspot_x, small.hotspot_y), (3, 4));
        assert_eq!(small.pixels.len(), 24 * 24 * 4);
        assert_eq!(&small.pixels[..4], &[0x33, 0x22, 0x11, 0xff]);

        let large = parse_xcursor(&bytes, 48).expect("48px 图像");
        assert_eq!((large.width, large.height), (48, 48));
        assert_eq!((large.hotspot_x, large.hotspot_y), (7, 9));
        assert_eq!(&large.pixels[..4], &[0x66, 0x55, 0x44, 0xff]);

        let nearest_large = parse_xcursor(&bytes, 40).expect("最近尺寸");
        assert_eq!(nearest_large.width, 48);
        let nearest_small = parse_xcursor(&bytes, 32).expect("最近尺寸");
        assert_eq!(nearest_small.width, 24);
    }

    #[test]
    fn rejects_malformed_xcursor_inputs_without_panicking() {
        assert!(parse_xcursor(&[], 24).is_none());
        assert!(parse_xcursor(b"not-an-xcursor", 24).is_none());

        let mut truncated = xcursor_fixture(&[TestImage {
            nominal: 24,
            width: 4,
            height: 4,
            hotspot_x: 1,
            hotspot_y: 1,
            argb: 0xff00_0000,
        }]);
        truncated.truncate(truncated.len() - 1);
        assert!(parse_xcursor(&truncated, 24).is_none());

        let bad_hotspot = xcursor_fixture(&[TestImage {
            nominal: 24,
            width: 4,
            height: 4,
            hotspot_x: 4,
            hotspot_y: 1,
            argb: 0xff00_0000,
        }]);
        assert!(parse_xcursor(&bad_hotspot, 24).is_none());

        let oversized = xcursor_fixture(&[TestImage {
            nominal: 24,
            width: MAX_CURSOR_DIMENSION + 1,
            height: 4,
            hotspot_x: 1,
            hotspot_y: 1,
            argb: 0xff00_0000,
        }]);
        assert!(parse_xcursor(&oversized, 24).is_none());

        let mut huge_toc = Vec::new();
        huge_toc.extend_from_slice(&XCURSOR_MAGIC.to_le_bytes());
        huge_toc.extend_from_slice(&16u32.to_le_bytes());
        huge_toc.extend_from_slice(&0x0001_0000u32.to_le_bytes());
        huge_toc.extend_from_slice(&(MAX_TOC_ENTRIES + 1).to_le_bytes());
        assert!(parse_xcursor(&huge_toc, 24).is_none());

        let mut wild_position = Vec::new();
        wild_position.extend_from_slice(&XCURSOR_MAGIC.to_le_bytes());
        wild_position.extend_from_slice(&16u32.to_le_bytes());
        wild_position.extend_from_slice(&0x0001_0000u32.to_le_bytes());
        wild_position.extend_from_slice(&1u32.to_le_bytes());
        wild_position.extend_from_slice(&XCURSOR_IMAGE_TYPE.to_le_bytes());
        wild_position.extend_from_slice(&24u32.to_le_bytes());
        wild_position.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_xcursor(&wild_position, 24).is_none());
    }

    #[test]
    fn builtin_cursors_are_non_empty_distinct_and_cover_all_shapes() {
        let mut rendered = Vec::new();
        for cursor in ALL_CURSORS {
            for size in [24u32, 48u32] {
                let image = builtin_cursor(cursor, size);
                assert_eq!((image.width, image.height), (size, size));
                assert_eq!(image.pixels.len(), (size * size * 4) as usize);
                assert!(image.hotspot_x < size && image.hotspot_y < size);
                assert!(
                    image.pixels.chunks_exact(4).any(|pixel| pixel[3] == 0xff),
                    "{cursor:?} {size}px 必须包含不透明像素"
                );
                assert!(
                    image
                        .pixels
                        .chunks_exact(4)
                        .any(|pixel| pixel == [0xff, 0xff, 0xff, 0xff]),
                    "{cursor:?} {size}px 必须包含白色描边"
                );
                rendered.push(image);
            }
        }
        for (index, first) in rendered.iter().enumerate() {
            for second in rendered.iter().skip(index + 1) {
                assert_ne!(first, second, "不同形状或尺寸的光标图像不得相同");
            }
        }
    }

    #[test]
    fn theme_lookup_uses_configured_search_dirs_and_falls_back_to_builtin() {
        let mut theme = CursorTheme::with_config(Vec::new(), "default", 24);
        let image = theme.image(Cursor::Text, 24).clone();
        assert_eq!(image, builtin_cursor(Cursor::Text, 24));
        assert_eq!(theme.logical_size(), 24);
    }

    #[test]
    fn cursor_scale_rounds_up_and_rejects_non_finite_values() {
        assert_eq!(cursor_scale(1.0), 1);
        assert_eq!(cursor_scale(1.01), 2);
        assert_eq!(cursor_scale(1.5), 2);
        assert_eq!(cursor_scale(2.0), 2);
        assert_eq!(cursor_scale(2.25), 3);
        assert_eq!(cursor_scale(0.0), 1);
        assert_eq!(cursor_scale(-2.0), 1);
        assert_eq!(cursor_scale(f32::NAN), 1);
        assert_eq!(cursor_scale(f32::INFINITY), 1);
    }

    #[test]
    fn cursor_search_path_and_theme_inheritance_are_deterministic() {
        let dirs = cursor_search_dirs(
            Some("/opt/cursors:~/icons:/custom"),
            Some(Path::new("/home/demo")),
            None,
        );
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/opt/cursors"),
                PathBuf::from("/home/demo/icons"),
                PathBuf::from("/custom"),
            ]
        );

        let defaults = cursor_search_dirs(
            None,
            Some(Path::new("/home/demo")),
            Some("/usr/local/share:/usr/share"),
        );
        assert_eq!(
            defaults,
            vec![
                PathBuf::from("/home/demo/.icons"),
                PathBuf::from("/usr/share/icons"),
                PathBuf::from("/usr/share/pixmaps"),
                PathBuf::from("/usr/local/share/icons"),
            ]
        );

        assert_eq!(
            parse_inherits("[Icon Theme]\nName=Demo\nInherits=Adwaita, hicolor\n"),
            vec!["Adwaita".to_string(), "hicolor".to_string()]
        );
        assert_eq!(
            theme_chain(&[], "Adwaita"),
            vec!["Adwaita".to_string(), "default".to_string()]
        );
        assert_eq!(theme_chain(&[], "default"), vec!["default".to_string()]);
    }

    #[test]
    fn cursor_names_and_env_parsing_cover_expected_aliases() {
        assert_eq!(cursor_names(Cursor::Default)[0], "default");
        assert_eq!(cursor_names(Cursor::Pointer)[0], "pointer");
        assert_eq!(cursor_names(Cursor::Text)[0], "text");
        assert_eq!(cursor_names(Cursor::ResizeHorizontal)[0], "ew-resize");
        assert_eq!(cursor_names(Cursor::ResizeVertical)[0], "ns-resize");
        assert_eq!(cursor_names(Cursor::Grab)[0], "grab");

        assert_eq!(cursor_theme_name(Some("  Adwaita ")), "Adwaita");
        assert_eq!(cursor_theme_name(Some("")), "default");
        assert_eq!(cursor_theme_name(Some("../escape")), "default");
        assert_eq!(cursor_size(Some("32")), 32);
        assert_eq!(cursor_size(Some("0")), DEFAULT_CURSOR_SIZE);
        assert_eq!(cursor_size(Some("not-a-number")), DEFAULT_CURSOR_SIZE);
        assert_eq!(cursor_size(Some("9999")), MAX_CURSOR_SIZE);
    }

    #[test]
    fn protocol_cursor_shapes_use_exact_v1_enum_values() {
        assert_eq!(u32::from(protocol_cursor_shape(Cursor::Default)), 1);
        assert_eq!(u32::from(protocol_cursor_shape(Cursor::Pointer)), 4);
        assert_eq!(u32::from(protocol_cursor_shape(Cursor::Text)), 9);
        assert_eq!(u32::from(protocol_cursor_shape(Cursor::Grab)), 16);
        assert_eq!(
            u32::from(protocol_cursor_shape(Cursor::ResizeHorizontal)),
            26
        );
        assert_eq!(u32::from(protocol_cursor_shape(Cursor::ResizeVertical)), 27);
    }

    #[test]
    fn surface_params_scale_hotspots_without_shrinking_cursor_below_logical_size() {
        let image = |width: u32, hotspot_x: u32| CursorImage {
            width,
            height: width,
            hotspot_x,
            hotspot_y: hotspot_x,
            pixels: vec![0; (width * width * 4) as usize],
        };

        let exact_2x = cursor_surface_params(&image(48, 8), 24, 2);
        assert_eq!(
            exact_2x,
            CursorSurfaceParams {
                buffer_scale: 2,
                hotspot_x: 4,
                hotspot_y: 4,
            }
        );

        let only_1x = cursor_surface_params(&image(24, 5), 24, 2);
        assert_eq!(
            only_1x,
            CursorSurfaceParams {
                buffer_scale: 1,
                hotspot_x: 5,
                hotspot_y: 5,
            }
        );

        let oversized_theme = cursor_surface_params(&image(64, 10), 24, 2);
        assert_eq!(oversized_theme.buffer_scale, 2);
        assert_eq!(
            (oversized_theme.hotspot_x, oversized_theme.hotspot_y),
            (5, 5)
        );

        let clamped = cursor_surface_params(&image(24, 23), 24, 1);
        assert_eq!(clamped.hotspot_x, 23);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn loads_xcursor_theme_from_search_path_and_honors_environment_name() {
        struct TempRoot(PathBuf);

        impl TempRoot {
            fn new(label: &str) -> Self {
                let path = std::env::temp_dir()
                    .join(format!("y901-wayland-{label}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&path);
                std::fs::create_dir_all(&path).expect("创建临时光标测试目录");
                Self(path)
            }
        }

        impl Drop for TempRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let root = TempRoot::new("cursor-theme-test");
        let cursors = root.0.join("test-theme").join("cursors");
        std::fs::create_dir_all(&cursors).expect("创建临时光标主题目录");
        let fixture = xcursor_fixture(&[TestImage {
            nominal: 24,
            width: 24,
            height: 24,
            hotspot_x: 6,
            hotspot_y: 7,
            argb: 0xffab_cdef,
        }]);
        std::fs::write(cursors.join("left_ptr"), &fixture).expect("写入临时 Xcursor 文件");

        let mut theme = CursorTheme::with_config(vec![root.0.clone()], "test-theme", 24);
        let image = theme.image(Cursor::Default, 24).clone();
        assert_eq!((image.width, image.hotspot_x, image.hotspot_y), (24, 6, 7));
        assert_eq!(&image.pixels[..4], &[0xef, 0xcd, 0xab, 0xff]);

        let parent = root.0.join("parent-theme");
        let parent_cursors = parent.join("cursors");
        std::fs::create_dir_all(&parent_cursors).expect("创建父主题目录");
        std::fs::write(parent_cursors.join("xterm"), &fixture).expect("写入父主题 Xcursor");
        let child = root.0.join("child-theme");
        std::fs::create_dir_all(&child).expect("创建子主题目录");
        std::fs::write(
            child.join("index.theme"),
            "[Icon Theme]\nName=Child\nInherits=parent-theme\n",
        )
        .expect("写入子主题 index.theme");
        let mut inherited = CursorTheme::with_config(vec![root.0.clone()], "child-theme", 24);
        let image = inherited.image(Cursor::Text, 24).clone();
        assert_eq!((image.width, image.hotspot_x, image.hotspot_y), (24, 6, 7));
        assert_eq!(&image.pixels[..4], &[0xef, 0xcd, 0xab, 0xff]);
    }
}
