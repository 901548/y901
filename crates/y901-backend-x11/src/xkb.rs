//! X11 XKEYBOARD（XKB）协议的最小只读子集。
//!
//! 这里只做四件事：协商 XKB 扩展、订阅并解析映射变化事件、请求完整
//! client map 中的 KeyTypes / KeySyms、把 core `state`（含 group 位）解析成
//! keysym。它不依赖 `libX11` / `xkbcommon`，也不请求 compat map、actions
//! 或 indicators。
//!
//! 解析规则与 Xlib `XkbTranslateKeyCode` 保持一致：
//! 1. 从 `state` 高 2 位取出 core group，按 key 的 `groupInfo` 处理越界；
//! 2. 用该 group 的 key type 与 type map 选择 shift level；
//! 3. 用 `group * width + level` 取出 keysym。
//!
//! 一旦 `XkbUseExtension` 被服务端接受，本客户端即被标记为 XKB 已初始化：
//! 服务器之后不会再发送 legacy core `MappingNotify`（除非 `mapNotifyMask`
//! 命中）。因此 [`encode_select_events`] 必须在 `XkbGetMap` 之前订阅
//! `XkbMapNotify` / `XkbNewKeyboardNotify`，否则布局切换会静默丢失通知。
//!
//! 任何畸形回复都 fail closed；调用方应回退 core keyboard mapping，
//! 不能把半份 XKB 表当作有效映射。

/// `X_kbUseExtension` minor opcode。
const XKB_USE_EXTENSION_MINOR: u8 = 0;
/// `X_kbSelectEvents` minor opcode。
const XKB_SELECT_EVENTS_MINOR: u8 = 1;
/// `X_kbGetMap` minor opcode。
const XKB_GET_MAP_MINOR: u8 = 8;
/// `XkbUseCoreKbd` device spec。
const XKB_USE_CORE_KBD: u16 = 0x0100;
/// `XkbKeyTypesMask`。
const XKB_KEY_TYPES_MASK: u16 = 1 << 0;
/// `XkbKeySymsMask`。
const XKB_KEY_SYMS_MASK: u16 = 1 << 1;
/// `XkbModifierMapMask`。
const XKB_MODIFIER_MAP_MASK: u16 = 1 << 2;
/// `XkbNewKeyboardNotifyMask`。
const XKB_NEW_KEYBOARD_NOTIFY_MASK: u16 = 1 << 0;
/// `XkbMapNotifyMask`。
const XKB_MAP_NOTIFY_MASK: u16 = 1 << 1;
/// `XkbAllClientInfoMask`：KeyTypes | KeySyms | ModifierMap。
const XKB_CLIENT_INFO_MASK: u16 = XKB_KEY_TYPES_MASK | XKB_KEY_SYMS_MASK | XKB_MODIFIER_MAP_MASK;
/// `XkbNKN_KeycodesMask | XkbNKN_DeviceIDMask`。
const XKB_NKN_DETAIL_MASK: u16 = (1 << 0) | (1 << 2);
/// `xkbAnyEvent.xkbType`：NewKeyboardNotify。
const XKB_NEW_KEYBOARD_NOTIFY: u8 = 0;
/// `xkbAnyEvent.xkbType`：MapNotify。
const XKB_MAP_NOTIFY: u8 = 1;
/// 本模块请求并解析的 map 组件。
const XKB_CLIENT_MAP_MASK: u16 = XKB_KEY_TYPES_MASK | XKB_KEY_SYMS_MASK;
/// `xkbGetMapReply` 比通用 32 字节 reply 头多出的固定尾部。
const XKB_GET_MAP_REPLY_TAIL_BYTES: usize = 8;
/// XKB 支持的最大 group 数（core state 只能编码 0..=3）。
const XKB_MAX_GROUPS: usize = 4;

/// 编码 `XkbUseExtension`（major opcode + minor 0）。
pub(crate) fn encode_use_extension(
    major_opcode: u8,
    wanted_major: u16,
    wanted_minor: u16,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.push(major_opcode);
    out.push(XKB_USE_EXTENSION_MINOR);
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&wanted_major.to_le_bytes());
    out.extend_from_slice(&wanted_minor.to_le_bytes());
    out
}

/// 解析 `XkbUseExtension` 回复。返回 `Some((server_major, server_minor))`
/// 表示服务端接受本客户端使用的 XKB 版本；`supported == 0` 时返回 `None`。
pub(crate) fn parse_use_extension_reply(head: &[u8; 32]) -> Option<(u16, u16)> {
    if head[0] != 1 || head[1] == 0 {
        return None;
    }
    Some((
        u16::from_le_bytes([head[8], head[9]]),
        u16::from_le_bytes([head[10], head[11]]),
    ))
}

/// 编码 `XkbGetMap`，请求完整 KeyTypes + KeySyms。
///
/// 线格式固定 28 字节（7 个 4 字节单位），字段顺序见
/// `XKBproto.h` 的 `xkbGetMapReq`。只请求两项 client map 组件，
/// 因而回复负载只含 key types 与 key syms，不需要解析 actions / behaviors。
pub(crate) fn encode_get_map(major_opcode: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(28);
    out.push(major_opcode);
    out.push(XKB_GET_MAP_MINOR);
    out.extend_from_slice(&7u16.to_le_bytes());
    out.extend_from_slice(&XKB_USE_CORE_KBD.to_le_bytes());
    out.extend_from_slice(&XKB_CLIENT_MAP_MASK.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&[
        0, // firstType
        0, // nTypes
        0, // firstKeySym
        0, // nKeySyms
        0, // firstKeyAct
        0, // nKeyActs
        0, // firstKeyBehavior
        0, // nKeyBehaviors
    ]);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&[
        0, // firstKeyExplicit
        0, // nKeyExplicit
        0, // firstModMapKey
        0, // nModMapKeys
        0, // firstVModMapKey
        0, // nVModMapKeys
    ]);
    out.extend_from_slice(&0u16.to_le_bytes());
    debug_assert_eq!(out.len(), 28);
    out
}

/// 编码 `XkbSelectEvents`，订阅 `XkbMapNotify` 与 `XkbNewKeyboardNotify`。
///
/// 线格式（`XKBproto.h` 的 `xkbSelectEventsReq` + 事件 detail）：
/// - 16 字节固定头：`deviceSpec`、`affectWhich`、`clear`、`selectAll`、
///   `affectMap`、`map`；
/// - `affectWhich` 中除 `XkbMapNotifyMask` 外，每个事件位按位序各跟一组
///   detail。`XkbNewKeyboardNotify`（bit 0）的 detail 是两个 u16：
///   `affect` 与 `values`，因此总长 20 字节（5 个 4 字节单位）。
///
/// `affectMap`/`map` 选 `XkbAllClientInfoMask`（KeyTypes | KeySyms |
/// ModifierMap），与 Xlib `_XkbLoadDpy` 一致：既覆盖本模块查表用到的
/// KeyTypes/KeySyms，也覆盖影响 `state` modifier 位的 ModifierMap。
/// 服务端只有在 `mapNotifyMask & changed != 0` 时才会向已 XKB 初始化的
/// 客户端补发 legacy core `MappingNotify`。
pub(crate) fn encode_select_events(major_opcode: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.push(major_opcode);
    out.push(XKB_SELECT_EVENTS_MINOR);
    out.extend_from_slice(&5u16.to_le_bytes());
    out.extend_from_slice(&XKB_USE_CORE_KBD.to_le_bytes());
    out.extend_from_slice(&(XKB_NEW_KEYBOARD_NOTIFY_MASK | XKB_MAP_NOTIFY_MASK).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // clear
    out.extend_from_slice(&0u16.to_le_bytes()); // selectAll
    out.extend_from_slice(&XKB_CLIENT_INFO_MASK.to_le_bytes()); // affectMap
    out.extend_from_slice(&XKB_CLIENT_INFO_MASK.to_le_bytes()); // map
                                                                // XkbNewKeyboardNotify 的 detail：affect 与 values 必须成对出现。
    out.extend_from_slice(&XKB_NKN_DETAIL_MASK.to_le_bytes());
    out.extend_from_slice(&XKB_NKN_DETAIL_MASK.to_le_bytes());
    debug_assert_eq!(out.len(), 20);
    out
}

/// XKB key type 的一条 level 映射。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct XkbKeyTypeMapEntry {
    active: bool,
    mask: u8,
    level: u8,
}

/// XKB key type：作用于一组 modifier 的 level 选择规则。
#[derive(Clone, Debug, PartialEq, Eq)]
struct XkbKeyType {
    mask: u8,
    num_levels: u8,
    map: Vec<XkbKeyTypeMapEntry>,
}

/// 一个 keycode 的 XKB 映射。
#[derive(Clone, Debug, PartialEq, Eq)]
struct XkbKey {
    kt_index: [u8; 4],
    group_info: u8,
    width: u8,
    keysyms: Vec<u32>,
}

/// 解析后的 XKB client map（只含 KeyTypes 与 KeySyms）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct XkbKeymap {
    first_keycode: u8,
    types: Vec<XkbKeyType>,
    keys: Vec<XkbKey>,
}

impl XkbKeymap {
    /// 该 XKB map 是否覆盖 `keycode`。
    ///
    /// 调用方据此区分“XKB 明确没有符号”与“XKB 覆盖范围之外，可回退 core map”。
    pub(crate) fn contains_keycode(&self, keycode: u8) -> bool {
        let Some(index) = (keycode as usize).checked_sub(self.first_keycode as usize) else {
            return false;
        };
        index < self.keys.len()
    }

    /// 按 core `state`（低 8 位 modifier + bit 13..14 group）解析 keysym。
    ///
    /// 返回 `None` 表示 keycode 不在 XKB 覆盖范围内、该 key 没有 group，
    /// 或映射结构异常；`Some(0)` 表示 NoSymbol（键位存在但没有输出）。
    pub(crate) fn keysym_for_state(&self, keycode: u8, state: u16) -> Option<u32> {
        let index = (keycode as usize).checked_sub(self.first_keycode as usize)?;
        let key = self.keys.get(index)?;
        let group_count = (key.group_info & 0x0f) as usize;
        if group_count == 0 || group_count > XKB_MAX_GROUPS {
            return None;
        }

        let requested_group = ((state >> 13) & 0x3) as usize;
        let effective_group = if requested_group < group_count {
            requested_group
        } else {
            match key.group_info & 0xc0 {
                0x40 => group_count - 1,
                0x80 => {
                    let redirect = ((key.group_info & 0x30) >> 4) as usize;
                    if redirect < group_count {
                        redirect
                    } else {
                        0
                    }
                }
                _ => requested_group % group_count,
            }
        };

        let type_index = *key.kt_index.get(effective_group)? as usize;
        let key_type = self.types.get(type_index)?;
        let width = key.width as usize;
        if width == 0 {
            return None;
        }

        let mods = (state & 0xff) as u8;
        let mut level = 0usize;
        for entry in &key_type.map {
            if entry.active && (mods & key_type.mask) == entry.mask {
                level = entry.level as usize;
                break;
            }
        }
        if level >= key_type.num_levels as usize || level >= width {
            return None;
        }
        let offset = effective_group.checked_mul(width)?.checked_add(level)?;
        key.keysyms.get(offset).copied()
    }
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = bytes.get(offset..end)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn take<'a>(bytes: &'a [u8], offset: &mut usize, len: usize) -> Result<&'a [u8], String> {
    let end = offset
        .checked_add(len)
        .ok_or_else(|| "XkbGetMap 回复长度计算溢出".to_string())?;
    let slice = bytes
        .get(*offset..end)
        .ok_or_else(|| format!("XkbGetMap 回复被截断：需要 {len} 字节，剩余不足"))?;
    *offset = end;
    Ok(slice)
}

/// 解析 `XkbGetMap` 回复的固定头与负载。
///
/// `head` 是通用 32 字节 reply 头；`extra` 是 `Reply.length * 4` 字节的
/// 附加数据，其中前 8 字节是 `xkbGetMapReply` 比通用 reply 头多出的
/// 尾部字段，随后依次是 key types 与 key syms 负载。
pub(crate) fn parse_get_map_reply(head: &[u8; 32], extra: &[u8]) -> Result<XkbKeymap, String> {
    if head[0] != 1 {
        return Err(format!("XkbGetMap 回复类型无效：byte0={}", head[0]));
    }
    let declared_extra =
        read_u32_le(head, 4).ok_or_else(|| "XkbGetMap 回复缺少 length".to_string())? as usize;
    let declared_extra = declared_extra
        .checked_mul(4)
        .ok_or_else(|| "XkbGetMap 回复 length 溢出".to_string())?;
    if declared_extra != extra.len() {
        return Err(format!(
            "XkbGetMap 回复长度不一致：声明 {declared_extra} 字节，实际 {}",
            extra.len()
        ));
    }
    if extra.len() < XKB_GET_MAP_REPLY_TAIL_BYTES {
        return Err(format!(
            "XkbGetMap 回复缺少 {XKB_GET_MAP_REPLY_TAIL_BYTES} 字节固定尾部（实际 {}）",
            extra.len()
        ));
    }

    let present = read_u16_le(head, 12).ok_or_else(|| "XkbGetMap 回复缺少 present".to_string())?;
    if present != XKB_CLIENT_MAP_MASK {
        return Err(format!(
            "XkbGetMap 回复的 present 不符合请求：{present:#06x}，期望 {XKB_CLIENT_MAP_MASK:#06x}"
        ));
    }

    let min_keycode = head[10];
    let max_keycode = head[11];
    if min_keycode > max_keycode {
        return Err(format!(
            "XkbGetMap 回复的 keycode 范围无效：min={min_keycode}, max={max_keycode}"
        ));
    }
    let first_type = head[14];
    let n_types = head[15];
    let total_types = head[16];
    let first_key_sym = head[17];
    let total_syms =
        read_u16_le(head, 18).ok_or_else(|| "XkbGetMap 回复缺少 totalSyms".to_string())? as usize;
    let n_key_syms = head[20];
    if n_types == 0 || n_key_syms == 0 {
        return Err("XkbGetMap 回复没有 key types 或 key syms".to_string());
    }
    if first_type != 0 || first_type as usize + n_types as usize > total_types as usize {
        return Err(format!(
            "XkbGetMap 回复的 type 范围无效：first={first_type}, n={n_types}, total={total_types}"
        ));
    }
    if first_key_sym != min_keycode {
        return Err(format!(
            "XkbGetMap 完整 key sym 范围起点错误：first={first_key_sym}, min={min_keycode}"
        ));
    }
    let expected_key_count = max_keycode as usize - min_keycode as usize + 1;
    if n_key_syms as usize != expected_key_count {
        return Err(format!(
            "XkbGetMap 回复的 key 数量不匹配：n={n_key_syms}, 期望 {expected_key_count}"
        ));
    }

    let payload = &extra[XKB_GET_MAP_REPLY_TAIL_BYTES..];
    let mut offset = 0usize;
    let mut types = Vec::with_capacity(n_types as usize);
    for type_index in 0..n_types {
        let header = take(payload, &mut offset, 8)?;
        let mask = header[0];
        let num_levels = header[4];
        let map_count = header[5];
        let has_preserve = header[6] != 0;
        let mut map = Vec::with_capacity(map_count as usize);
        for entry_index in 0..map_count {
            let entry = take(payload, &mut offset, 8)?;
            let active = entry[0] != 0;
            let entry_mask = entry[1];
            let level = entry[2];
            if level >= num_levels {
                return Err(format!(
                    "XkbGetMap key type {type_index} 的 map entry {entry_index} level 越界：\
                     level={level}, numLevels={num_levels}"
                ));
            }
            map.push(XkbKeyTypeMapEntry {
                active,
                mask: entry_mask,
                level,
            });
        }
        if has_preserve {
            let preserve_len = (map_count as usize)
                .checked_mul(4)
                .ok_or_else(|| "XkbGetMap preserve 段长度溢出".to_string())?;
            take(payload, &mut offset, preserve_len)?;
        }
        types.push(XkbKeyType {
            mask,
            num_levels,
            map,
        });
    }

    let mut keys = Vec::with_capacity(n_key_syms as usize);
    let mut sym_sum = 0usize;
    for key_index in 0..n_key_syms {
        let header = take(payload, &mut offset, 8)?;
        let kt_index = [header[0], header[1], header[2], header[3]];
        let group_info = header[4];
        let width = header[5];
        let n_syms = read_u16_le(header, 6)
            .ok_or_else(|| "XkbGetMap key sym 头缺少 nSyms".to_string())?
            as usize;
        let group_count = (group_info & 0x0f) as usize;
        if group_count > XKB_MAX_GROUPS {
            return Err(format!(
                "XkbGetMap key {key_index} 的 group 数量越界：{group_count}"
            ));
        }
        let expected_syms = (width as usize)
            .checked_mul(group_count)
            .ok_or_else(|| "XkbGetMap key sym 数量溢出".to_string())?;
        if n_syms != expected_syms {
            return Err(format!(
                "XkbGetMap key {key_index} 的 nSyms 不匹配：n={n_syms}, width*{group_count}={expected_syms}"
            ));
        }
        for (group, &index) in kt_index.iter().enumerate().take(group_count) {
            let type_index = index as usize;
            let key_type = types.get(type_index).ok_or_else(|| {
                format!(
                    "XkbGetMap key {key_index} group {group} 引用不存在的 key type {type_index}"
                )
            })?;
            if key_type.num_levels as usize > width as usize {
                return Err(format!(
                    "XkbGetMap key {key_index} group {group} 的 type levels 超过 key width：\
                     levels={}, width={width}",
                    key_type.num_levels
                ));
            }
        }
        let sym_bytes = n_syms
            .checked_mul(4)
            .ok_or_else(|| "XkbGetMap keysym 负载长度溢出".to_string())?;
        let raw_syms = take(payload, &mut offset, sym_bytes)?;
        let keysyms = raw_syms
            .chunks_exact(4)
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .collect::<Vec<_>>();
        sym_sum = sym_sum
            .checked_add(n_syms)
            .ok_or_else(|| "XkbGetMap totalSyms 溢出".to_string())?;
        keys.push(XkbKey {
            kt_index,
            group_info,
            width,
            keysyms,
        });
    }

    if offset != payload.len() {
        return Err(format!(
            "XkbGetMap 回复有未消费数据：已解析 {offset} / {} 字节",
            payload.len()
        ));
    }
    if sym_sum != total_syms {
        return Err(format!(
            "XkbGetMap 回复的 totalSyms 不一致：解析到 {sym_sum}，头部声明 {total_syms}"
        ));
    }

    Ok(XkbKeymap {
        first_keycode: first_key_sym,
        types,
        keys,
    })
}

/// 解析后的 XKB 键盘映射类事件（只覆盖本客户端订阅的两种）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum XkbKeyboardNotify {
    /// `XkbNewKeyboardNotify`（`xkbType = 0`）：core 键盘设备或 keycode 范围变化。
    NewKeyboard {
        /// 变化位（`XkbNKN_*`）。
        changed: u16,
        /// 新的最小 keycode。
        min_keycode: u8,
        /// 新的最大 keycode。
        max_keycode: u8,
    },
    /// `XkbMapNotify`（`xkbType = 1`）：KeyTypes / KeySyms / modifier map 等变化。
    Map {
        /// 变化组件位（`XkbKeyTypesMask` 等）。
        changed: u16,
        /// 当前最小 keycode。
        min_keycode: u8,
        /// 当前最大 keycode。
        max_keycode: u8,
        /// `xkbMapNotify.firstKeySym`。
        first_keycode: u8,
        /// `xkbMapNotify.nKeySyms`。
        count: u8,
    },
}

impl XkbKeyboardNotify {
    /// 归一化成 core `MappingNotify` 的三元组 `(request, first_keycode, count)`。
    ///
    /// `request` 沿用 X11 规范：`0` = Modifier，`1` = Keyboard。窗口层把任意
    /// `MappingNotify` 当作“重新拉取完整映射”的触发器；保留准确字段是为了让
    /// 公开 `X11Event` 消费者看到合理语义。
    pub(crate) fn as_mapping_notify(self) -> (u8, u8, u8) {
        match self {
            Self::NewKeyboard {
                min_keycode,
                max_keycode,
                ..
            } => (
                1,
                min_keycode,
                max_keycode.saturating_sub(min_keycode).saturating_add(1),
            ),
            Self::Map {
                changed,
                min_keycode,
                max_keycode,
                first_keycode,
                count,
            } => {
                let keymap_changed = changed & (XKB_KEY_TYPES_MASK | XKB_KEY_SYMS_MASK) != 0;
                let modmap_changed = changed & XKB_MODIFIER_MAP_MASK != 0;
                if keymap_changed || !modmap_changed {
                    let (first, n) = if count != 0 {
                        (first_keycode, count)
                    } else {
                        (
                            min_keycode,
                            max_keycode.saturating_sub(min_keycode).saturating_add(1),
                        )
                    };
                    (1, first, n)
                } else {
                    (0, 0, 0)
                }
            }
        }
    }
}

/// 尝试按 XKB 扩展事件解析 32 字节包。
///
/// `event_base` 是 `QueryExtension` 返回的 `first_event`。XKB 所有事件共用
/// 同一个 event code（`XkbEventCode == 0`），由字节 1 的 `xkbType` 区分；
/// 未知或未订阅的 `xkbType` 返回 `None`，绝不伪装成 core 事件。
pub(crate) fn decode_keyboard_notify(head: &[u8; 32], event_base: u8) -> Option<XkbKeyboardNotify> {
    if head[0] != event_base {
        return None;
    }
    match head[1] {
        XKB_NEW_KEYBOARD_NOTIFY => Some(XkbKeyboardNotify::NewKeyboard {
            changed: u16::from_le_bytes([head[16], head[17]]),
            min_keycode: head[10],
            max_keycode: head[11],
        }),
        XKB_MAP_NOTIFY => Some(XkbKeyboardNotify::Map {
            changed: u16::from_le_bytes([head[10], head[11]]),
            min_keycode: head[12],
            max_keycode: head[13],
            first_keycode: head[16],
            count: head[17],
        }),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    pub(crate) fn push_type(
        payload: &mut Vec<u8>,
        mask: u8,
        num_levels: u8,
        entries: &[(bool, u8, u8)],
        preserve: bool,
    ) {
        payload.extend_from_slice(&[
            mask,
            mask,
            0,
            0,
            num_levels,
            entries.len() as u8,
            u8::from(preserve),
            0,
        ]);
        for &(active, entry_mask, level) in entries {
            payload.extend_from_slice(&[
                u8::from(active),
                entry_mask,
                level,
                entry_mask,
                0,
                0,
                0,
                0,
            ]);
        }
        if preserve {
            for &(_, entry_mask, _) in entries {
                payload.extend_from_slice(&[entry_mask, entry_mask, 0, 0]);
            }
        }
    }

    pub(crate) fn push_key(
        payload: &mut Vec<u8>,
        kt_index: [u8; 4],
        group_info: u8,
        width: u8,
        keysyms: &[u32],
    ) {
        let groups = (group_info & 0x0f) as usize;
        assert_eq!(keysyms.len(), width as usize * groups);
        payload.extend_from_slice(&kt_index);
        payload.push(group_info);
        payload.push(width);
        payload.extend_from_slice(&(keysyms.len() as u16).to_le_bytes());
        for &keysym in keysyms {
            payload.extend_from_slice(&keysym.to_le_bytes());
        }
    }

    pub(crate) fn build_reply(
        min_keycode: u8,
        max_keycode: u8,
        n_types: u8,
        n_keys: u8,
        total_syms: u16,
        payload: &[u8],
    ) -> ([u8; 32], Vec<u8>) {
        assert_eq!(payload.len() % 4, 0);
        let units = 2 + payload.len() / 4;
        let mut head = [0u8; 32];
        head[0] = 1;
        head[4..8].copy_from_slice(&(units as u32).to_le_bytes());
        head[10] = min_keycode;
        head[11] = max_keycode;
        head[12..14].copy_from_slice(&XKB_CLIENT_MAP_MASK.to_le_bytes());
        head[14] = 0;
        head[15] = n_types;
        head[16] = n_types;
        head[17] = min_keycode;
        head[18..20].copy_from_slice(&total_syms.to_le_bytes());
        head[20] = n_keys;
        let mut extra = vec![0u8; XKB_GET_MAP_REPLY_TAIL_BYTES];
        extra.extend_from_slice(payload);
        (head, extra)
    }

    pub(crate) fn types_one_two_alphabetic() -> Vec<u8> {
        let mut payload = Vec::new();
        push_type(&mut payload, 0, 1, &[], false);
        push_type(&mut payload, 0x01, 2, &[(true, 0x01, 1)], false);
        push_type(
            &mut payload,
            0x03,
            2,
            &[(true, 0x01, 1), (true, 0x02, 1), (true, 0x03, 0)],
            true,
        );
        payload
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    const OPCODE: u8 = 0x60;

    #[test]
    fn encode_use_extension_and_get_map_have_exact_wire_layout() {
        assert_eq!(
            encode_use_extension(OPCODE, 1, 0),
            vec![OPCODE, 0, 2, 0, 1, 0, 0, 0]
        );
        let request = encode_get_map(OPCODE);
        assert_eq!(request.len(), 28);
        let expected = [
            OPCODE, 8, 7, 0, 0x00, 0x01, 0x03, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0,
        ];
        assert_eq!(request, expected);
    }

    #[test]
    fn use_extension_reply_reports_support_and_version() {
        let mut head = [0u8; 32];
        head[0] = 1;
        head[1] = 1;
        head[8..10].copy_from_slice(&1u16.to_le_bytes());
        head[10..12].copy_from_slice(&4u16.to_le_bytes());
        assert_eq!(parse_use_extension_reply(&head), Some((1, 4)));
        head[1] = 0;
        assert_eq!(parse_use_extension_reply(&head), None);
        head[0] = 0;
        assert_eq!(parse_use_extension_reply(&head), None);
    }

    #[test]
    fn group_switch_selects_keysyms_from_the_requested_group() {
        let mut payload = types_one_two_alphabetic();
        push_key(
            &mut payload,
            [2, 2, 0, 0],
            0x02,
            2,
            &[0x61, 0x41, 0x7A, 0x5A],
        );
        let (head, extra) = build_reply(38, 38, 3, 1, 4, &payload);
        let map = parse_get_map_reply(&head, &extra).expect("valid xkb map");

        assert!(map.contains_keycode(38));
        assert!(!map.contains_keycode(37));
        assert_eq!(map.keysym_for_state(37, 0), None);
        assert_eq!(map.keysym_for_state(38, 0), Some(0x61));
        assert_eq!(map.keysym_for_state(38, 0x01), Some(0x41));
        assert_eq!(map.keysym_for_state(38, 0x02), Some(0x41));
        assert_eq!(map.keysym_for_state(38, 0x03), Some(0x61));
        assert_eq!(map.keysym_for_state(38, 1 << 13), Some(0x7A));
        assert_eq!(map.keysym_for_state(38, (1 << 13) | 0x01), Some(0x5A));
        assert_eq!(map.keysym_for_state(38, (1 << 13) | 0x02), Some(0x5A));
        assert_eq!(map.keysym_for_state(38, (1 << 13) | 0x03), Some(0x7A));
        assert_eq!(map.keysym_for_state(38, 2 << 13), Some(0x61));
        assert_eq!(map.keysym_for_state(38, 3 << 13), Some(0x7A));
    }

    #[test]
    fn altgr_and_caps_lock_follow_the_key_type_map() {
        let mut payload = Vec::new();
        push_type(
            &mut payload,
            0x83,
            4,
            &[
                (true, 0x00, 0),
                (true, 0x01, 1),
                (true, 0x02, 1),
                (true, 0x80, 2),
                (true, 0x81, 3),
                (true, 0x82, 3),
                (true, 0x83, 2),
            ],
            false,
        );
        push_key(
            &mut payload,
            [0, 0, 0, 0],
            0x01,
            4,
            &[0x65, 0x45, 0x20AC, 0x2030],
        );
        let (head, extra) = build_reply(9, 9, 1, 1, 4, &payload);
        let map = parse_get_map_reply(&head, &extra).expect("valid xkb map");

        assert_eq!(map.keysym_for_state(9, 0), Some(0x65));
        assert_eq!(map.keysym_for_state(9, 0x01), Some(0x45));
        assert_eq!(map.keysym_for_state(9, 0x02), Some(0x45));
        assert_eq!(map.keysym_for_state(9, 0x03), Some(0x65));
        assert_eq!(map.keysym_for_state(9, 0x80), Some(0x20AC));
        assert_eq!(map.keysym_for_state(9, 0x81), Some(0x2030));
        assert_eq!(map.keysym_for_state(9, 0x82), Some(0x2030));
        assert_eq!(map.keysym_for_state(9, 0x83), Some(0x20AC));
        assert_eq!(
            map.keysym_for_state(9, 0x84),
            Some(0x20AC),
            "type mask 之外的 Control 不应影响 level"
        );
    }

    #[test]
    fn key_width_is_shared_across_groups_with_different_types() {
        let mut payload = Vec::new();
        push_type(&mut payload, 0x01, 2, &[(true, 0x01, 1)], false);
        push_type(
            &mut payload,
            0x81,
            4,
            &[
                (true, 0x00, 0),
                (true, 0x01, 1),
                (true, 0x80, 2),
                (true, 0x81, 3),
            ],
            false,
        );
        push_key(
            &mut payload,
            [0, 1, 0, 0],
            0x02,
            4,
            &[0x61, 0x41, 0, 0, 0x71, 0x51, 0x40, 0x03A9],
        );
        let (head, extra) = build_reply(24, 24, 2, 1, 8, &payload);
        let map = parse_get_map_reply(&head, &extra).expect("valid xkb map");

        assert_eq!(map.keysym_for_state(24, 0x01), Some(0x41));
        assert_eq!(
            map.keysym_for_state(24, 0x80),
            Some(0x61),
            "第一组 TWO_LEVEL 不应被 Mod5 影响"
        );
        assert_eq!(map.keysym_for_state(24, 1 << 13), Some(0x71));
        assert_eq!(map.keysym_for_state(24, (1 << 13) | 0x80), Some(0x40));
        assert_eq!(map.keysym_for_state(24, (1 << 13) | 0x81), Some(0x03A9));
    }

    #[test]
    fn out_of_range_groups_follow_wrap_clamp_and_redirect() {
        let mut types = Vec::new();
        push_type(&mut types, 0, 1, &[], false);
        for group_info in [0x02u8, 0x42, 0x82, 0x92, 0xA2] {
            let mut payload = types.clone();
            push_key(
                &mut payload,
                [0, 0, 0, 0],
                group_info,
                2,
                &[0x61, 0x41, 0x7A, 0x5A],
            );
            let (head, extra) = build_reply(38, 38, 1, 1, 4, &payload);
            let map = parse_get_map_reply(&head, &extra).expect("valid xkb map");
            let group2 = 2 << 13;
            let expected = match group_info {
                0x02 | 0x82 | 0xA2 => 0x61,
                0x42 | 0x92 => 0x7A,
                _ => unreachable!(),
            };
            assert_eq!(
                map.keysym_for_state(38, group2),
                Some(expected),
                "groupInfo={group_info:#04x}"
            );
        }
    }

    #[test]
    fn zero_group_key_is_covered_but_has_no_symbol() {
        let mut payload = Vec::new();
        push_type(&mut payload, 0, 1, &[], false);
        push_key(&mut payload, [0, 0, 0, 0], 0x00, 0, &[]);
        let (head, extra) = build_reply(8, 8, 1, 1, 0, &payload);
        let map = parse_get_map_reply(&head, &extra).expect("valid empty key");
        assert!(map.contains_keycode(8));
        assert_eq!(map.keysym_for_state(8, 0), None);
    }

    #[test]
    fn malformed_get_map_replies_fail_closed() {
        let mut payload = types_one_two_alphabetic();
        push_key(&mut payload, [2, 0, 0, 0], 0x01, 2, &[0x61, 0x41]);
        let (head, extra) = build_reply(38, 38, 3, 1, 2, &payload);
        assert!(parse_get_map_reply(&head, &extra).is_ok());

        let mut bad_present = head;
        bad_present[12] = 1;
        assert!(parse_get_map_reply(&bad_present, &extra).is_err());

        let (mut short_head, short_extra) = build_reply(38, 38, 3, 1, 2, &payload);
        short_head[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse_get_map_reply(&short_head, &short_extra[..4]).is_err());

        let (head, extra) = build_reply(38, 38, 3, 1, 2, &payload);
        assert!(
            parse_get_map_reply(&head, &extra[..extra.len() - 4]).is_err(),
            "声明长度与实际 extra 不一致"
        );

        let mut bad_type_index = Vec::new();
        push_type(&mut bad_type_index, 0, 1, &[], false);
        push_key(&mut bad_type_index, [1, 0, 0, 0], 0x01, 1, &[0x61]);
        let (head, extra) = build_reply(38, 38, 1, 1, 1, &bad_type_index);
        assert!(parse_get_map_reply(&head, &extra).is_err());

        let mut bad_group_count = Vec::new();
        push_type(&mut bad_group_count, 0, 1, &[], false);
        let mut key_header = Vec::new();
        key_header.extend_from_slice(&[0; 4]);
        key_header.push(0x05);
        key_header.push(0);
        key_header.extend_from_slice(&0u16.to_le_bytes());
        bad_group_count.extend_from_slice(&key_header);
        let (head, extra) = build_reply(38, 38, 1, 1, 0, &bad_group_count);
        assert!(parse_get_map_reply(&head, &extra).is_err());

        let mut trailing = payload.clone();
        trailing.extend_from_slice(&0u32.to_le_bytes());
        let (head, extra) = build_reply(38, 38, 3, 1, 2, &trailing);
        assert!(parse_get_map_reply(&head, &extra).is_err());

        let (head, extra) = build_reply(38, 38, 3, 1, 99, &payload);
        assert!(parse_get_map_reply(&head, &extra).is_err());
    }

    #[test]
    fn preserve_segment_is_skipped_and_does_not_shift_entries() {
        let mut payload = Vec::new();
        push_type(
            &mut payload,
            0x03,
            2,
            &[(true, 0x01, 1), (true, 0x02, 1)],
            true,
        );
        push_key(&mut payload, [0, 0, 0, 0], 0x01, 2, &[0x61, 0x41]);
        let (head, extra) = build_reply(8, 8, 1, 1, 2, &payload);
        let map = parse_get_map_reply(&head, &extra).expect("preserve segment should parse");
        assert_eq!(map.keysym_for_state(8, 0), Some(0x61));
        assert_eq!(map.keysym_for_state(8, 0x01), Some(0x41));
        assert_eq!(map.keysym_for_state(8, 0x02), Some(0x41));
        assert_eq!(map.keysym_for_state(8, 0x03), Some(0x61));
    }

    #[test]
    fn encode_select_events_has_exact_subscription_wire_layout() {
        let request = encode_select_events(OPCODE);
        assert_eq!(request.len(), 20);
        let expected = [
            OPCODE, 1, 5, 0, // opcode, SelectEvents, length = 5 units
            0x00, 0x01, // deviceSpec = XkbUseCoreKbd
            0x03, 0x00, // affectWhich = NewKeyboardNotify | MapNotify
            0x00, 0x00, // clear
            0x00, 0x00, // selectAll
            0x07, 0x00, // affectMap = KeyTypes | KeySyms | ModifierMap
            0x07, 0x00, // map = KeyTypes | KeySyms | ModifierMap
            0x05, 0x00, // NewKeyboardNotify detail: affect = keycodes | deviceID
            0x05, 0x00, // NewKeyboardNotify detail: values
        ];
        assert_eq!(request, expected);
    }

    #[test]
    fn decode_keyboard_notify_reads_map_and_new_keyboard_events() {
        let base = 0x55;
        let mut head = [0u8; 32];
        head[0] = base;
        head[1] = XKB_MAP_NOTIFY;
        head[10..12].copy_from_slice(&XKB_KEY_SYMS_MASK.to_le_bytes());
        head[12] = 38;
        head[13] = 39;
        head[16] = 38;
        head[17] = 2;
        assert_eq!(
            decode_keyboard_notify(&head, base),
            Some(XkbKeyboardNotify::Map {
                changed: XKB_KEY_SYMS_MASK,
                min_keycode: 38,
                max_keycode: 39,
                first_keycode: 38,
                count: 2,
            })
        );
        assert_eq!(
            decode_keyboard_notify(&head, base.wrapping_add(1)),
            None,
            "不同事件基址不得误解码"
        );

        head[1] = XKB_NEW_KEYBOARD_NOTIFY;
        head[10] = 8;
        head[11] = 255;
        head[16..18].copy_from_slice(&XKB_NKN_DETAIL_MASK.to_le_bytes());
        assert_eq!(
            decode_keyboard_notify(&head, base),
            Some(XkbKeyboardNotify::NewKeyboard {
                changed: XKB_NKN_DETAIL_MASK,
                min_keycode: 8,
                max_keycode: 255,
            })
        );

        head[1] = 2; // XkbStateNotify：未订阅，必须丢弃而不是伪装成 core 事件。
        assert_eq!(decode_keyboard_notify(&head, base), None);
    }

    #[test]
    fn keyboard_notify_maps_to_core_mapping_notify_fields() {
        assert_eq!(
            XkbKeyboardNotify::Map {
                changed: XKB_KEY_SYMS_MASK,
                min_keycode: 8,
                max_keycode: 255,
                first_keycode: 38,
                count: 2,
            }
            .as_mapping_notify(),
            (1, 38, 2)
        );
        assert_eq!(
            XkbKeyboardNotify::Map {
                changed: XKB_MODIFIER_MAP_MASK,
                min_keycode: 8,
                max_keycode: 255,
                first_keycode: 0,
                count: 0,
            }
            .as_mapping_notify(),
            (0, 0, 0)
        );
        assert_eq!(
            XkbKeyboardNotify::Map {
                changed: XKB_KEY_TYPES_MASK,
                min_keycode: 8,
                max_keycode: 255,
                first_keycode: 0,
                count: 0,
            }
            .as_mapping_notify(),
            (1, 8, 248)
        );
        assert_eq!(
            XkbKeyboardNotify::NewKeyboard {
                changed: XKB_NKN_DETAIL_MASK,
                min_keycode: 8,
                max_keycode: 255,
            }
            .as_mapping_notify(),
            (1, 8, 248)
        );
    }
}
