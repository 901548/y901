//! Wayland Compose：dead key / `Multi_key` 序列与 `Compose` 文件解析。
//!
//! 该模块是 Wayland 后端的私有实现，不构成公共 API，也不改变
//! [`y901_runtime::RawEvent`] 的公共形状。Compose 输出是已提交文本；
//! 每个 Unicode scalar 以一条 `RawEvent::Char` 交付，保持事件顺序且
//! 不借用 IBus 的世代号。多 scalar 结果会形成连续的多条 `Char`，
//! 与手输同一串字符的事件顺序一致。

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::iter::Peekable;
use std::path::{Path, PathBuf};
use std::str::CharIndices;
use std::sync::{Arc, OnceLock};

use crate::keysym::{is_modifier_keysym, keysym_from_name, keysym_to_char};

const MAX_COMPOSE_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_COMPOSE_LINES: usize = 50_000;
const MAX_COMPOSE_ENTRIES: usize = 16_384;
const MAX_INCLUDE_DEPTH: usize = 8;
const MAX_INCLUDE_FILES: usize = 32;
const MAX_SEQUENCE_LEN: usize = 8;
const MAX_RESULT_CHARS: usize = 64;
const DEFAULT_LOCALE_DIR: &str = "/usr/share/X11/locale";
const FALLBACK_LOCALE: &str = "en_US.UTF-8";

/// 一条 Compose 序列的解析结果。
#[derive(Debug, Default, PartialEq, Eq)]
struct ParseStats {
    lines: usize,
    entries: usize,
    includes: usize,
    skipped: usize,
}

/// Compose 状态机对一次按键的结论。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ComposeFeed {
    /// 当前没有 Compose 序列，且这个键不是任何序列的起点；调用方继续普通映射。
    Ignored,
    /// 键被 Compose 消费，但还没有产生文本（等待后续键或已取消）。
    Consumed,
    /// 序列完成，产生一串已提交文本。
    Commit(String),
}

#[derive(Debug, Default)]
struct ComposeNode {
    children: HashMap<u32, usize>,
    result: Option<String>,
}

/// 前缀感知的 Compose 序列表。
#[derive(Debug)]
struct ComposeTable {
    nodes: Vec<ComposeNode>,
    entries: usize,
}

impl ComposeTable {
    fn new() -> Self {
        Self {
            nodes: vec![ComposeNode::default()],
            entries: 0,
        }
    }

    fn root_child(&self, keysym: u32) -> Option<usize> {
        self.nodes.first()?.children.get(&keysym).copied()
    }

    fn child(&self, node: usize, keysym: u32) -> Option<usize> {
        self.nodes.get(node)?.children.get(&keysym).copied()
    }

    fn has_children(&self, node: usize) -> bool {
        self.nodes
            .get(node)
            .is_some_and(|node| !node.children.is_empty())
    }

    fn result(&self, node: usize) -> Option<&str> {
        self.nodes.get(node)?.result.as_deref()
    }

    fn insert(&mut self, keys: &[u32], result: String) -> bool {
        if keys.is_empty()
            || keys.len() > MAX_SEQUENCE_LEN
            || result.chars().count() > MAX_RESULT_CHARS
        {
            return false;
        }
        let mut node = 0;
        for &keysym in keys {
            let next = if let Some(&index) = self.nodes[node].children.get(&keysym) {
                index
            } else {
                let index = self.nodes.len();
                self.nodes.push(ComposeNode::default());
                self.nodes[node].children.insert(keysym, index);
                index
            };
            node = next;
        }
        self.nodes[node].result = Some(result);
        self.entries = self.entries.saturating_add(1);
        true
    }

    fn parse_text(&mut self, source: &str) -> ParseStats {
        let mut stats = ParseStats::default();
        for raw in source.lines().take(MAX_COMPOSE_LINES) {
            stats.lines = stats.lines.saturating_add(1);
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            match parse_directive(line) {
                Directive::Include(_) => stats.includes = stats.includes.saturating_add(1),
                Directive::Entry { keys, result } => {
                    if self.entries >= MAX_COMPOSE_ENTRIES || !self.insert(&keys, result) {
                        stats.skipped = stats.skipped.saturating_add(1);
                    } else {
                        stats.entries = stats.entries.saturating_add(1);
                    }
                }
                Directive::Invalid => stats.skipped = stats.skipped.saturating_add(1),
            }
        }
        stats
    }

    fn fallback() -> Self {
        let mut table = Self::new();
        table.parse_text(FALLBACK_COMPOSE);
        table
    }
}

/// 一个窗口持有的 Compose 状态。序列表的解析只做一次。
pub(crate) struct ComposeState {
    table: Arc<ComposeTable>,
    node: usize,
    pending: Vec<u32>,
}

impl ComposeState {
    pub(crate) fn new() -> Self {
        Self {
            table: system_table(),
            node: 0,
            pending: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_test_source(source: &str) -> Self {
        let mut table = ComposeTable::new();
        table.parse_text(source);
        Self {
            table: Arc::new(table),
            node: 0,
            pending: Vec::new(),
        }
    }

    pub(crate) fn is_composing(&self) -> bool {
        !self.pending.is_empty()
    }

    /// 在空闲状态下，这个 keysym 是否是某条 Compose 序列的起点。
    pub(crate) fn starts_with(&self, keysym: u32) -> bool {
        !is_modifier_keysym(keysym) && self.table.root_child(keysym).is_some()
    }

    pub(crate) fn reset(&mut self) {
        self.node = 0;
        self.pending.clear();
    }

    /// 喂入一个按键。调用方必须在 `!is_composing()` 时先检查
    /// [`Self::starts_with`] 或接受 `Ignored` 后继续普通映射。
    pub(crate) fn feed(&mut self, keysym: u32) -> ComposeFeed {
        let composing = self.is_composing();
        if is_modifier_keysym(keysym) {
            return if composing {
                ComposeFeed::Consumed
            } else {
                ComposeFeed::Ignored
            };
        }

        if !composing {
            let Some(child) = self.table.root_child(keysym) else {
                return ComposeFeed::Ignored;
            };
            self.node = child;
            self.pending.push(keysym);
            return self.finish_node();
        }

        let Some(child) = self.table.child(self.node, keysym) else {
            self.reset();
            return ComposeFeed::Consumed;
        };
        self.node = child;
        self.pending.push(keysym);
        self.finish_node()
    }

    fn finish_node(&mut self) -> ComposeFeed {
        if self.table.has_children(self.node) {
            if self.pending.len() >= MAX_SEQUENCE_LEN {
                self.reset();
            }
            return ComposeFeed::Consumed;
        }
        if let Some(result) = self.table.result(self.node) {
            let text = result.to_string();
            self.reset();
            ComposeFeed::Commit(text)
        } else {
            self.reset();
            ComposeFeed::Consumed
        }
    }
}

fn system_table() -> Arc<ComposeTable> {
    static TABLE: OnceLock<Arc<ComposeTable>> = OnceLock::new();
    TABLE.get_or_init(|| Arc::new(load_system_table())).clone()
}

fn load_system_table() -> ComposeTable {
    let mut table = ComposeTable::fallback();
    let mut budget = LoadBudget::default();

    if let Some(path) = env_nonempty("XCOMPOSEFILE") {
        if load_path(&mut table, Path::new(&path), 0, &mut budget) {
            return table;
        }
    }

    let locale = configured_locale();
    if let Some(path) = resolve_compose_path(&locale_root(), locale.as_deref()) {
        let _ = load_path(&mut table, &path, 0, &mut budget);
    }
    table
}

#[derive(Default)]
struct LoadBudget {
    visited: HashSet<PathBuf>,
}

fn load_path(table: &mut ComposeTable, path: &Path, depth: usize, budget: &mut LoadBudget) -> bool {
    if depth > MAX_INCLUDE_DEPTH || budget.visited.len() >= MAX_INCLUDE_FILES {
        return false;
    }
    let Ok(path) = fs::canonicalize(path) else {
        return false;
    };
    if !budget.visited.insert(path.clone()) {
        return true;
    }
    let Ok(metadata) = fs::metadata(&path) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() > MAX_COMPOSE_FILE_BYTES {
        return false;
    }
    let Ok(bytes) = fs::read(&path) else {
        return false;
    };
    let source = decode_source(&bytes);
    let parent = path.parent().unwrap_or_else(|| Path::new("/"));

    for raw in source.lines().take(MAX_COMPOSE_LINES) {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        match parse_directive(line) {
            Directive::Include(include) => {
                let include = if Path::new(&include).is_absolute() {
                    PathBuf::from(include)
                } else {
                    parent.join(include)
                };
                let _ = load_path(table, &include, depth + 1, budget);
            }
            Directive::Entry { keys, result } => {
                if table.entries >= MAX_COMPOSE_ENTRIES {
                    break;
                }
                let _ = table.insert(&keys, result);
            }
            Directive::Invalid => {}
        }
    }
    true
}

enum Directive {
    Include(String),
    Entry { keys: Vec<u32>, result: String },
    Invalid,
}

fn parse_directive(line: &str) -> Directive {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("include") {
        if rest.chars().next().is_some_and(char::is_whitespace) {
            return parse_include(rest.trim())
                .map(Directive::Include)
                .unwrap_or(Directive::Invalid);
        }
    }
    let Some((lhs, rhs)) = line.split_once(':') else {
        return Directive::Invalid;
    };
    let Some(keys) = parse_sequence(lhs) else {
        return Directive::Invalid;
    };
    let Some(result) = parse_result(rhs.trim_start()) else {
        return Directive::Invalid;
    };
    Directive::Entry { keys, result }
}

fn parse_include(rest: &str) -> Option<String> {
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    if rest.starts_with('"') {
        return parse_quoted(rest);
    }
    if let Some(inner) = rest.strip_prefix('<').and_then(|s| s.split_once('>')) {
        return Some(inner.0.to_string());
    }
    rest.split_whitespace().next().map(str::to_string)
}

fn parse_sequence(lhs: &str) -> Option<Vec<u32>> {
    let mut keys = Vec::new();
    for token in lhs.split_whitespace() {
        let name = token.strip_prefix('<')?.strip_suffix('>')?;
        if name.is_empty() || keys.len() >= MAX_SEQUENCE_LEN {
            return None;
        }
        keys.push(keysym_from_name(name)?);
    }
    (!keys.is_empty()).then_some(keys)
}

fn parse_result(rhs: &str) -> Option<String> {
    if rhs.starts_with('"') {
        return parse_quoted(rhs);
    }
    let name = rhs.split_whitespace().next()?;
    keysym_to_char(keysym_from_name(name)?).map(|ch| ch.to_string())
}

fn parse_quoted(input: &str) -> Option<String> {
    let mut chars = input.char_indices().peekable();
    let (_, quote) = chars.next()?;
    if quote != '"' {
        return None;
    }
    let mut out = String::new();
    let mut count = 0usize;
    while let Some((_, ch)) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                let (_, escape) = chars.next()?;
                match escape {
                    'n' => push_result_char(&mut out, '\n', &mut count)?,
                    't' => push_result_char(&mut out, '\t', &mut count)?,
                    'r' => push_result_char(&mut out, '\r', &mut count)?,
                    '\\' => push_result_char(&mut out, '\\', &mut count)?,
                    '"' => push_result_char(&mut out, '"', &mut count)?,
                    'x' => {
                        let value = take_hex(&mut chars, 2, false)?;
                        push_result_char(&mut out, char::from_u32(value)?, &mut count)?;
                    }
                    'u' => {
                        let value = take_hex(&mut chars, 4, true)?;
                        push_result_char(&mut out, char::from_u32(value)?, &mut count)?;
                    }
                    'U' => {
                        let value = take_hex(&mut chars, 8, true)?;
                        push_result_char(&mut out, char::from_u32(value)?, &mut count)?;
                    }
                    '0'..='7' => {
                        let mut value = escape.to_digit(8)?;
                        for _ in 0..2 {
                            let Some(&(_, next)) = chars.peek() else {
                                break;
                            };
                            let Some(digit) = next.to_digit(8) else {
                                break;
                            };
                            chars.next();
                            value = value.saturating_mul(8).saturating_add(digit);
                        }
                        push_result_char(&mut out, char::from_u32(value)?, &mut count)?;
                    }
                    other => push_result_char(&mut out, other, &mut count)?,
                }
            }
            other => push_result_char(&mut out, other, &mut count)?,
        }
    }
    None
}

fn take_hex(chars: &mut Peekable<CharIndices<'_>>, max_digits: usize, exact: bool) -> Option<u32> {
    let mut value = 0u32;
    let mut digits = 0usize;
    while digits < max_digits {
        let Some(&(_, next)) = chars.peek() else {
            break;
        };
        let Some(digit) = next.to_digit(16) else {
            break;
        };
        chars.next();
        value = value.saturating_mul(16).saturating_add(digit);
        digits += 1;
    }
    if digits == 0 || (exact && digits != max_digits) {
        None
    } else {
        Some(value)
    }
}

fn push_result_char(out: &mut String, ch: char, count: &mut usize) -> Option<()> {
    if *count >= MAX_RESULT_CHARS {
        return None;
    }
    out.push(ch);
    *count += 1;
    Some(())
}

fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..index],
            _ => {}
        }
    }
    line
}

fn configured_locale() -> Option<String> {
    for name in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if let Some(value) = env_nonempty(name) {
            return Some(value);
        }
    }
    None
}

fn locale_root() -> PathBuf {
    env_nonempty("X11_LOCALEDIR")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| PathBuf::from(DEFAULT_LOCALE_DIR))
}

fn resolve_compose_path(root: &Path, locale: Option<&str>) -> Option<PathBuf> {
    let compose_dir = read_pairs(&root.join("compose.dir"));
    let locale_alias = read_pairs(&root.join("locale.alias"));
    let mut candidates = locale_candidates(locale);

    let mut index = 0;
    while index < candidates.len() {
        if let Some(target) = find_pair(&locale_alias, &candidates[index]) {
            push_candidate(&mut candidates, target);
        }
        index += 1;
    }
    for candidate in &candidates {
        if let Some(path) = find_pair_by_value(&compose_dir, candidate) {
            return Some(root.join(path));
        }
    }

    let fallback = root.join(FALLBACK_LOCALE).join("Compose");
    fallback.is_file().then_some(fallback)
}

fn locale_candidates(locale: Option<&str>) -> Vec<String> {
    let raw = locale.unwrap_or(FALLBACK_LOCALE).trim();
    let base = raw.split('@').next().unwrap_or(raw);
    let mut out = Vec::new();

    if base.eq_ignore_ascii_case("C") || base.eq_ignore_ascii_case("POSIX") {
        push_candidate(&mut out, "C.UTF-8");
        push_candidate(&mut out, FALLBACK_LOCALE);
    }
    push_candidate(&mut out, raw);
    push_candidate(&mut out, base);
    for value in [raw, base] {
        if let Some(utf8) = utf8_locale_variant(value) {
            push_candidate(&mut out, &utf8);
        }
        if !value.contains('.') {
            push_candidate(&mut out, &format!("{value}.UTF-8"));
        } else if let Some((language, _)) = value.split_once('.') {
            push_candidate(&mut out, &format!("{language}.UTF-8"));
        }
    }
    push_candidate(&mut out, FALLBACK_LOCALE);
    out
}

fn utf8_locale_variant(locale: &str) -> Option<String> {
    let lower = locale.to_ascii_lowercase();
    if let Some(base) = lower.strip_suffix(".utf8") {
        return Some(format!("{}.UTF-8", &locale[..base.len()]));
    }
    if let Some(base) = lower.strip_suffix(".utf-8") {
        return Some(format!("{}.UTF-8", &locale[..base.len()]));
    }
    None
}

fn push_candidate(out: &mut Vec<String>, candidate: &str) {
    let candidate = candidate.trim();
    if !candidate.is_empty() && !out.iter().any(|item| item.eq_ignore_ascii_case(candidate)) {
        out.push(candidate.to_string());
    }
}

fn read_pairs(path: &Path) -> Vec<(String, String)> {
    let Some(bytes) = read_small_file(path) else {
        return Vec::new();
    };
    let source = decode_source(&bytes);
    let mut pairs = Vec::new();
    for raw in source.lines().take(MAX_COMPOSE_LINES) {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split_whitespace();
        let (Some(first), Some(second)) = (fields.next(), fields.next()) else {
            continue;
        };
        let first = first.trim_end_matches(':');
        let second = second.trim_end_matches(':');
        if !first.is_empty() && !second.is_empty() {
            pairs.push((first.to_string(), second.to_string()));
        }
    }
    pairs
}

fn find_pair<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.as_str())
}

/// `compose.dir` 的列顺序与 `locale.alias` 相反：第一列是 Compose 路径，
/// 第二列才是 locale。按 locale 查路径时必须匹配右列、返回左列。
fn find_pair_by_value<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(_, value)| value.eq_ignore_ascii_case(key))
        .map(|(candidate, _)| candidate.as_str())
}

fn read_small_file(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_COMPOSE_FILE_BYTES {
        return None;
    }
    fs::read(path).ok()
}

fn decode_source(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(source) => source
            .strip_prefix('\u{FEFF}')
            .unwrap_or(source)
            .to_string(),
        Err(_) => bytes.iter().map(|&byte| char::from(byte)).collect(),
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    env::var_os(name)
        .map(|value| value.to_string_lossy().trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 系统 Compose 表不可用时的最小后备。
///
/// 只覆盖常见西欧死键和少量 `Multi_key` 组合；系统 `Compose` 文件存在时
/// 会覆盖这些条目。后备表让精简 X11 环境仍能输入 `é`、`ñ`、`©` 等基础字符。
const FALLBACK_COMPOSE: &str = r##"
<dead_acute> <space> : "'"
<dead_acute> <dead_acute> : "´"
<dead_grave> <space> : "`"
<dead_grave> <dead_grave> : "`"
<dead_circumflex> <space> : "^"
<dead_circumflex> <dead_circumflex> : "^"
<dead_tilde> <space> : "~"
<dead_tilde> <dead_tilde> : "~"
<dead_diaeresis> <space> : "¨"
<dead_diaeresis> <dead_diaeresis> : "¨"
<dead_abovering> <space> : "°"
<dead_abovering> <dead_abovering> : "°"
<dead_macron> <space> : "¯"
<dead_macron> <dead_macron> : "¯"
<dead_breve> <space> : "˘"
<dead_breve> <dead_breve> : "˘"
<dead_caron> <space> : "ˇ"
<dead_caron> <dead_caron> : "ˇ"
<dead_cedilla> <space> : "¸"
<dead_cedilla> <dead_cedilla> : "¸"
<dead_ogonek> <space> : "˛"
<dead_ogonek> <dead_ogonek> : "˛"
<dead_abovedot> <space> : "˙"
<dead_abovedot> <dead_abovedot> : "˙"
<dead_doubleacute> <space> : "˝"
<dead_doubleacute> <dead_doubleacute> : "˝"

<dead_acute> <a> : "á"
<dead_acute> <e> : "é"
<dead_acute> <i> : "í"
<dead_acute> <o> : "ó"
<dead_acute> <u> : "ú"
<dead_acute> <y> : "ý"
<dead_acute> <c> : "ć"
<dead_acute> <n> : "ń"
<dead_acute> <s> : "ś"
<dead_acute> <z> : "ź"
<dead_acute> <l> : "ĺ"
<dead_acute> <r> : "ŕ"
<dead_acute> <g> : "ǵ"
<dead_acute> <A> : "Á"
<dead_acute> <E> : "É"
<dead_acute> <I> : "Í"
<dead_acute> <O> : "Ó"
<dead_acute> <U> : "Ú"
<dead_acute> <Y> : "Ý"
<dead_acute> <C> : "Ć"
<dead_acute> <N> : "Ń"
<dead_acute> <S> : "Ś"
<dead_acute> <Z> : "Ź"
<dead_acute> <L> : "Ĺ"
<dead_acute> <R> : "Ŕ"
<dead_acute> <G> : "Ǵ"

<dead_grave> <a> : "à"
<dead_grave> <e> : "è"
<dead_grave> <i> : "ì"
<dead_grave> <o> : "ò"
<dead_grave> <u> : "ù"
<dead_grave> <A> : "À"
<dead_grave> <E> : "È"
<dead_grave> <I> : "Ì"
<dead_grave> <O> : "Ò"
<dead_grave> <U> : "Ù"

<dead_circumflex> <a> : "â"
<dead_circumflex> <e> : "ê"
<dead_circumflex> <i> : "î"
<dead_circumflex> <o> : "ô"
<dead_circumflex> <u> : "û"
<dead_circumflex> <A> : "Â"
<dead_circumflex> <E> : "Ê"
<dead_circumflex> <I> : "Î"
<dead_circumflex> <O> : "Ô"
<dead_circumflex> <U> : "Û"

<dead_tilde> <a> : "ã"
<dead_tilde> <n> : "ñ"
<dead_tilde> <o> : "õ"
<dead_tilde> <i> : "ĩ"
<dead_tilde> <u> : "ũ"
<dead_tilde> <A> : "Ã"
<dead_tilde> <N> : "Ñ"
<dead_tilde> <O> : "Õ"
<dead_tilde> <I> : "Ĩ"
<dead_tilde> <U> : "Ũ"

<dead_diaeresis> <a> : "ä"
<dead_diaeresis> <e> : "ë"
<dead_diaeresis> <i> : "ï"
<dead_diaeresis> <o> : "ö"
<dead_diaeresis> <u> : "ü"
<dead_diaeresis> <y> : "ÿ"
<dead_diaeresis> <A> : "Ä"
<dead_diaeresis> <E> : "Ë"
<dead_diaeresis> <I> : "Ï"
<dead_diaeresis> <O> : "Ö"
<dead_diaeresis> <U> : "Ü"
<dead_diaeresis> <Y> : "Ÿ"

<dead_abovering> <a> : "å"
<dead_abovering> <A> : "Å"
<dead_abovering> <u> : "ů"
<dead_abovering> <U> : "Ů"
<dead_cedilla> <c> : "ç"
<dead_cedilla> <C> : "Ç"
<dead_cedilla> <s> : "ş"
<dead_cedilla> <S> : "Ş"
<dead_cedilla> <t> : "ţ"
<dead_cedilla> <T> : "Ţ"

<dead_caron> <c> : "č"
<dead_caron> <d> : "ď"
<dead_caron> <e> : "ě"
<dead_caron> <l> : "ľ"
<dead_caron> <n> : "ň"
<dead_caron> <r> : "ř"
<dead_caron> <s> : "š"
<dead_caron> <t> : "ť"
<dead_caron> <z> : "ž"
<dead_caron> <C> : "Č"
<dead_caron> <D> : "Ď"
<dead_caron> <E> : "Ě"
<dead_caron> <L> : "Ľ"
<dead_caron> <N> : "Ň"
<dead_caron> <R> : "Ř"
<dead_caron> <S> : "Š"
<dead_caron> <T> : "Ť"
<dead_caron> <Z> : "Ž"

<dead_breve> <a> : "ă"
<dead_breve> <g> : "ğ"
<dead_breve> <u> : "ŭ"
<dead_breve> <A> : "Ă"
<dead_breve> <G> : "Ğ"
<dead_breve> <U> : "Ŭ"
<dead_macron> <a> : "ā"
<dead_macron> <e> : "ē"
<dead_macron> <i> : "ī"
<dead_macron> <o> : "ō"
<dead_macron> <u> : "ū"
<dead_macron> <A> : "Ā"
<dead_macron> <E> : "Ē"
<dead_macron> <I> : "Ī"
<dead_macron> <O> : "Ō"
<dead_macron> <U> : "Ū"

<dead_ogonek> <a> : "ą"
<dead_ogonek> <e> : "ę"
<dead_ogonek> <i> : "į"
<dead_ogonek> <u> : "ų"
<dead_ogonek> <A> : "Ą"
<dead_ogonek> <E> : "Ę"
<dead_ogonek> <I> : "Į"
<dead_ogonek> <U> : "Ų"
<dead_abovedot> <z> : "ż"
<dead_abovedot> <Z> : "Ż"
<dead_abovedot> <e> : "ė"
<dead_abovedot> <E> : "Ė"
<dead_doubleacute> <o> : "ő"
<dead_doubleacute> <u> : "ű"
<dead_doubleacute> <O> : "Ő"
<dead_doubleacute> <U> : "Ű"
<dead_stroke> <o> : "ø"
<dead_stroke> <O> : "Ø"
<dead_stroke> <l> : "ł"
<dead_stroke> <L> : "Ł"
<dead_stroke> <d> : "đ"
<dead_stroke> <D> : "Đ"
<dead_stroke> <h> : "ħ"
<dead_stroke> <H> : "Ħ"
<dead_stroke> <t> : "ŧ"
<dead_stroke> <T> : "Ŧ"

<Multi_key> <plus> <plus> : "#"
<Multi_key> <apostrophe> <space> : "'"
<Multi_key> <space> <apostrophe> : "'"
<Multi_key> <A> <T> : "@"
<Multi_key> <parenleft> <parenleft> : "["
<Multi_key> <parenright> <parenright> : "]"
<Multi_key> <slash> <slash> : "\\"
<Multi_key> <slash> <less> : "\\"
<Multi_key> <less> <slash> : "\\"
<Multi_key> <slash> <asciicircum> : "|"
<Multi_key> <asciicircum> <slash> : "|"
<Multi_key> <parenleft> <minus> : "{"
<Multi_key> <minus> <parenleft> : "{"
<Multi_key> <parenright> <minus> : "}"
<Multi_key> <minus> <parenright> : "}"
<Multi_key> <asterisk> <0> : "°"
<Multi_key> <0> <asterisk> : "°"
<Multi_key> <o> <c> : "©"
<Multi_key> <O> <C> : "©"
<Multi_key> <o> <r> : "®"
<Multi_key> <O> <R> : "®"
<Multi_key> <a> <e> : "æ"
<Multi_key> <A> <E> : "Æ"
<Multi_key> <o> <e> : "œ"
<Multi_key> <O> <E> : "Œ"
<Multi_key> <s> <s> : "ß"
<Multi_key> <S> <S> : "ẞ"
<Multi_key> <period> <period> : "…"
<Multi_key> <minus> <minus> : "–"
<Multi_key> <minus> <greater> : "→"
<Multi_key> <less> <minus> : "←"
<Multi_key> <1> <2> : "½"
<Multi_key> <1> <4> : "¼"
<Multi_key> <3> <4> : "¾"
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keysym::MULTI_KEY;

    fn key(name: &str) -> u32 {
        keysym_from_name(name).unwrap_or_else(|| panic!("unknown test keysym {name}"))
    }

    fn state(source: &str) -> ComposeState {
        ComposeState::from_test_source(source)
    }

    #[test]
    fn quoted_escapes_decode_unicode_and_octal() {
        assert_eq!(parse_quoted(r#""a\"b""#), Some("a\"b".to_string()));
        assert_eq!(parse_quoted(r#""a\\b""#), Some("a\\b".to_string()));
        assert_eq!(parse_quoted(r#""\247""#), Some("§".to_string()));
        assert_eq!(
            parse_quoted(r#""\x41\u00E9\U0001F600""#),
            Some("Aé😀".to_string())
        );
        assert_eq!(parse_quoted(r#""\n\t\r""#), Some("\n\t\r".to_string()));
        assert_eq!(parse_quoted(r#""unterminated"#), None);
        assert_eq!(parse_quoted(r#""\u12""#), None);
    }

    #[test]
    fn parser_accepts_comments_quoted_hashes_and_unknown_keysyms() {
        let mut table = ComposeTable::new();
        let stats = table.parse_text(
            r##"
# leading comment
<Multi_key> <plus> <plus> : "#" # trailing comment
<Multi_key> <ring> : "ignored"
<Multi_key> <o> <c> : "©"
"##,
        );
        assert_eq!(stats.entries, 2);
        assert_eq!(stats.skipped, 1);
        let mut state = ComposeState {
            table: Arc::new(table),
            node: 0,
            pending: Vec::new(),
        };
        assert_eq!(state.feed(MULTI_KEY), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("o")), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("c")), ComposeFeed::Commit("©".to_string()));
    }

    #[test]
    fn prefix_sequence_waits_for_leaf_and_cancels_cleanly() {
        let source = r#"
<Multi_key> <a> : "A"
<Multi_key> <a> <b> : "AB"
<Multi_key> <c> : "C"
"#;
        let mut state = state(source);
        assert_eq!(state.feed(MULTI_KEY), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("a")), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("b")), ComposeFeed::Commit("AB".to_string()));
        assert!(!state.is_composing());

        assert_eq!(state.feed(MULTI_KEY), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("a")), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("x")), ComposeFeed::Consumed);
        assert!(!state.is_composing());
        assert_eq!(state.feed(key("x")), ComposeFeed::Ignored);

        assert_eq!(state.feed(MULTI_KEY), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("c")), ComposeFeed::Commit("C".to_string()));
    }

    #[test]
    fn modifier_does_not_cancel_or_join_sequence() {
        let mut state = state("<dead_acute> <e> : \"é\"");
        assert_eq!(state.feed(key("dead_acute")), ComposeFeed::Consumed);
        assert!(state.is_composing());
        assert_eq!(state.feed(0xFFE1), ComposeFeed::Consumed);
        assert!(state.is_composing());
        assert_eq!(state.feed(key("e")), ComposeFeed::Commit("é".to_string()));
    }

    #[test]
    fn navigation_and_escape_cancel_but_are_consumed() {
        for cancel in ["Escape", "BackSpace", "Return", "Tab", "Left", "F1"] {
            let mut state = state("<dead_acute> <e> : \"é\"");
            assert_eq!(state.feed(key("dead_acute")), ComposeFeed::Consumed);
            assert_eq!(state.feed(key(cancel)), ComposeFeed::Consumed, "{cancel}");
            assert!(!state.is_composing(), "{cancel}");
            assert_eq!(state.feed(key("e")), ComposeFeed::Ignored, "{cancel}");
        }
    }

    #[test]
    fn multi_codepoint_result_is_atomic() {
        let mut state = state(r#"<dead_acute> <dead_tilde> <a> : "a\u0303\u0301""#);
        assert_eq!(state.feed(key("dead_acute")), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("dead_tilde")), ComposeFeed::Consumed);
        assert_eq!(
            state.feed(key("a")),
            ComposeFeed::Commit("a\u{0303}\u{0301}".to_string())
        );
    }

    #[test]
    fn fallback_covers_common_dead_keys_and_multi_key() {
        let mut state = ComposeState {
            table: Arc::new(ComposeTable::fallback()),
            node: 0,
            pending: Vec::new(),
        };
        assert_eq!(state.feed(key("dead_acute")), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("e")), ComposeFeed::Commit("é".to_string()));
        assert_eq!(state.feed(MULTI_KEY), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("o")), ComposeFeed::Consumed);
        assert_eq!(state.feed(key("c")), ComposeFeed::Commit("©".to_string()));
        assert_eq!(state.feed(key("dead_acute")), ComposeFeed::Consumed);
        assert_eq!(
            state.feed(key("space")),
            ComposeFeed::Commit("'".to_string())
        );
    }

    #[test]
    fn include_directive_is_parsed_before_colon_syntax() {
        match parse_directive(r#"include "/usr/share/X11/locale/en_US.UTF-8/Compose""#) {
            Directive::Include(path) => {
                assert_eq!(path, "/usr/share/X11/locale/en_US.UTF-8/Compose")
            }
            _ => panic!("include directive not recognized"),
        }
        match parse_directive("<space> : space") {
            Directive::Entry { keys, result } => {
                assert_eq!(keys, vec![key("space")]);
                assert_eq!(result, " ");
            }
            _ => panic!("named result not recognized"),
        }
    }

    #[test]
    fn locale_candidates_include_utf8_and_fallback() {
        let candidates = locale_candidates(Some("en_US.utf8"));
        assert!(candidates.iter().any(|item| item == "en_US.UTF-8"));
        assert!(candidates.iter().any(|item| item == FALLBACK_LOCALE));

        let candidates = locale_candidates(Some("C"));
        assert_eq!(candidates.first().map(String::as_str), Some("C.UTF-8"));

        let aliases = vec![("C.UTF-8".to_string(), "en_US.UTF-8".to_string())];
        assert_eq!(
            find_pair(&aliases, "c.utf-8"),
            Some("en_US.UTF-8"),
            "locale lookup is case-insensitive"
        );

        let compose_dir = vec![
            ("en_US.UTF-8/Compose".to_string(), "C.UTF-8".to_string()),
            ("am_ET.UTF-8/Compose".to_string(), "am_ET.UTF-8".to_string()),
        ];
        assert_eq!(
            find_pair_by_value(&compose_dir, "c.utf-8"),
            Some("en_US.UTF-8/Compose")
        );
        assert_eq!(
            find_pair_by_value(&compose_dir, "am_et.utf-8"),
            Some("am_ET.UTF-8/Compose"),
            "compose.dir 的 locale 在右列，必须反向查找"
        );
        assert_eq!(find_pair_by_value(&compose_dir, "ja_JP.UTF-8"), None);
    }

    #[test]
    fn resolve_compose_path_uses_locale_specific_entry() {
        let root = std::env::temp_dir().join(format!(
            "y901-compose-locale-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let locale_dir = root.join("am_ET.UTF-8");
        std::fs::create_dir_all(&locale_dir).expect("创建测试 locale 目录");
        std::fs::write(
            root.join("compose.dir"),
            "# comment\nen_US.UTF-8/Compose\tC.UTF-8\nam_ET.UTF-8/Compose\tam_ET.UTF-8\n",
        )
        .expect("写入 compose.dir");
        std::fs::write(
            root.join("locale.alias"),
            "POSIX\tC\nC.UTF-8\ten_US.UTF-8\n",
        )
        .expect("写入 locale.alias");
        std::fs::write(locale_dir.join("Compose"), "<dead_acute> <e> : \"é\"\n")
            .expect("写入 locale Compose");
        std::fs::create_dir_all(root.join("en_US.UTF-8")).expect("创建 fallback 目录");
        std::fs::write(
            root.join("en_US.UTF-8").join("Compose"),
            "<dead_acute> <e> : \"e\"\n",
        )
        .expect("写入 fallback Compose");

        assert_eq!(
            resolve_compose_path(&root, Some("am_ET.UTF-8")),
            Some(root.join("am_ET.UTF-8").join("Compose"))
        );
        assert_eq!(
            resolve_compose_path(&root, Some("C")),
            Some(root.join("en_US.UTF-8").join("Compose"))
        );
        assert_eq!(
            resolve_compose_path(&root, Some("unknown_LOCALE")),
            Some(root.join("en_US.UTF-8").join("Compose")),
            "未知 locale 应回退到 UTF-8 fallback"
        );

        std::fs::remove_dir_all(&root).expect("清理测试 locale 目录");
    }

    #[test]
    fn parses_selected_system_compose_file_when_available() {
        let path = Path::new("/usr/share/X11/locale/en_US.UTF-8/Compose");
        if !path.is_file() {
            return;
        }
        let mut table = ComposeTable::new();
        let mut budget = LoadBudget::default();
        assert!(load_path(&mut table, path, 0, &mut budget));
        assert!(
            table.entries > 4_000,
            "真实 Compose 表应包含数千条序列，实际 {}",
            table.entries
        );
        let mut state = ComposeState {
            table: Arc::new(table),
            node: 0,
            pending: Vec::new(),
        };
        assert_eq!(
            state.feed(keysym_from_name("dead_acute").expect("dead_acute")),
            ComposeFeed::Consumed
        );
        assert_eq!(
            state.feed(keysym_from_name("e").expect("e")),
            ComposeFeed::Commit("é".to_string())
        );
        assert_eq!(
            state.feed(keysym_from_name("Multi_key").expect("Multi_key")),
            ComposeFeed::Consumed
        );
        assert_eq!(
            state.feed(keysym_from_name("o").expect("o")),
            ComposeFeed::Consumed
        );
        assert_eq!(
            state.feed(keysym_from_name("c").expect("c")),
            ComposeFeed::Commit("©".to_string())
        );
    }
}
