//! Wayland 剪贴板/拖放的纯函数部分。
//!
//! 真正的 `wl_data_device` 生命周期在 `window` 模块；本模块只负责
//! `text/uri-list` 解析与其他宿主机可测的转换。剪贴板同步 API
//! （`y901_shell::clipboard`）尚未接入原生 Wayland 选择所有者，属于
//! 明确记录的未完成项，不能由这里的工具函数推断为“剪贴板已完成”。

use std::path::PathBuf;

/// 把 `text/uri-list`（RFC 2483）解析成本地路径。
///
/// 规则：
/// - 忽略空行与 `#` 注释行；
/// - 只接受 `file://` URI；
/// - 支持 `file:///path` 与 `file://localhost/path`；
/// - 百分号转义按 UTF-8 解码；
/// - 不读取文件系统，也不验证路径是否存在。
pub(crate) fn uri_list_to_paths(bytes: &[u8]) -> Vec<PathBuf> {
    let text = String::from_utf8_lossy(bytes);
    let mut paths = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(path) = file_uri_to_path(line) {
            paths.push(path);
        }
    }
    paths
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // file:///path 的 host 为空；file://localhost/path 允许 localhost。
    let path = if let Some(path) = rest.strip_prefix('/') {
        format!("/{path}")
    } else if let Some(path) = rest.strip_prefix("localhost/") {
        format!("/{path}")
    } else {
        return None;
    };
    let decoded = percent_decode(&path)?;
    if decoded.is_empty() || !decoded.starts_with('/') {
        return None;
    }
    Some(PathBuf::from(decoded))
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hi = hex(bytes.get(index + 1).copied()?)?;
            let lo = hex(bytes.get(index + 2).copied()?)?;
            out.push((hi << 4) | lo);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_absolute_file_uris_and_skips_comments() {
        let paths = uri_list_to_paths(
            b"# comment\r\nfile:///tmp/a.txt\r\n\r\nfile://localhost/tmp/b%20c.txt\r\n",
        );
        assert_eq!(
            paths,
            vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b c.txt")]
        );
    }

    #[test]
    fn ignores_non_file_schemes_and_bad_escapes() {
        assert!(uri_list_to_paths(b"https://example.com/a\r\n").is_empty());
        assert!(uri_list_to_paths(b"file:///tmp/%zz\r\n").is_empty());
        assert!(uri_list_to_paths(b"file://remote/tmp/a\r\n").is_empty());
    }

    #[test]
    fn decodes_utf8_percent_escapes() {
        let paths = uri_list_to_paths("file:///tmp/%E4%B8%AD%E6%96%87.txt".as_bytes());
        assert_eq!(paths, vec![PathBuf::from("/tmp/中文.txt")]);
    }
}
