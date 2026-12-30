//! 安全存档助手：任何修改前强制时间戳备份，支持一键还原。
//! 支持格式：
//! 1. 通用明文 JSON 存档（.json / .sav / .dat）
//! 2. RPG Maker MV 存档（.rpgsave，内置纯 Rust LZString Base64 编解码）
//! 3. Unity PlayerPrefs（Windows 注册表 HKCU\Software\<Company>\<Product>）

use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_BINARY, REG_DWORD, REG_SZ,
};

use crate::memory::{GtError, Result};
use crate::pack::{app_data_dir, atomic_write};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveBackupInfo {
    pub id: String,
    pub original_path: String,
    pub backup_path: String,
    pub created_at: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveFieldHit {
    pub path: String,
    pub value: Value,
    pub value_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveInspectResult {
    pub file_path: String,
    pub format: String,
    pub total_fields: usize,
    pub matches: Vec<SaveFieldHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerPrefEntry {
    pub name: String,
    pub kind: String,
    pub value: String,
}

pub fn backups_dir() -> PathBuf {
    let dir = app_data_dir().join("save_backups");
    let _ = fs::create_dir_all(&dir);
    dir
}

// 强制备份原存档并记录元数据，返回备份 ID
pub fn backup_file(path: &Path) -> Result<SaveBackupInfo> {
    if !path.exists() {
        return Err(GtError(format!("存档文件不存在: {}", path.display())));
    }
    let meta = fs::metadata(path).map_err(|e| GtError(format!("读取存档元信息失败: {e}")))?;
    let stamp = Local::now().format("%Y%m%d_%H%M%S_%3f").to_string();
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "save.dat".to_string());
    let id = format!("{stamp}_{fname}");
    let backup_path = backups_dir().join(&id);

    fs::copy(path, &backup_path)
        .map_err(|e| GtError(format!("自动备份存档失败（已中止修改以保护原档）: {e}")))?;

    let info = SaveBackupInfo {
        id: id.clone(),
        original_path: path.to_string_lossy().to_string(),
        backup_path: backup_path.to_string_lossy().to_string(),
        created_at: Local::now().to_rfc3339(),
        size_bytes: meta.len(),
    };
    let meta_path = backups_dir().join(format!("{id}.meta.json"));
    if let Ok(bytes) = serde_json::to_vec_pretty(&info) {
        let _ = atomic_write(&meta_path, &bytes);
    }
    Ok(info)
}

pub fn list_backups() -> Vec<SaveBackupInfo> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(backups_dir()) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.file_name()
            .and_then(|s| s.to_str())
            .map_or(false, |n| n.ends_with(".meta.json"))
        {
            if let Ok(raw) = fs::read(&p) {
                if let Ok(info) = serde_json::from_slice::<SaveBackupInfo>(&raw) {
                    out.push(info);
                }
            }
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}

pub fn restore_backup(backup_id: &str) -> Result<String> {
    let meta_path = backups_dir().join(format!("{backup_id}.meta.json"));
    let raw = fs::read(&meta_path)
        .map_err(|_| GtError(format!("未找到备份记录: {backup_id}")))?;
    let info: SaveBackupInfo = serde_json::from_slice(&raw)
        .map_err(|e| GtError(format!("备份元数据损坏: {e}")))?;
    let src = PathBuf::from(&info.backup_path);
    let dst = PathBuf::from(&info.original_path);
    if !src.exists() {
        return Err(GtError("备份文件已丢失，无法恢复".into()));
    }
    fs::copy(&src, &dst).map_err(|e| GtError(format!("恢复存档失败: {e}")))?;
    Ok(info.original_path)
}

// 解码存档为 JSON（自动识别明文 JSON 与 RPG Maker .rpgsave）
fn decode_save_json(path: &Path) -> Result<(String, Value)> {
    let text = fs::read_to_string(path)
        .map_err(|e| GtError(format!("读取存档失败 {}: {e}", path.display())))?;
    let trimmed = text.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let v: Value = serde_json::from_str(trimmed)
            .map_err(|e| GtError(format!("JSON 解析失败: {e}")))?;
        return Ok(("json".to_string(), v));
    }
    // 尝试 RPG Maker MV LZString Base64 解压
    if let Some(decoded) = lzstring_decompress_from_base64(trimmed) {
        if let Ok(v) = serde_json::from_str::<Value>(&decoded) {
            return Ok(("rpgsave_lzstring".to_string(), v));
        }
    }
    Err(GtError(
        "暂不支持该存档格式（目前支持明文 JSON 与 RPG Maker .rpgsave；加密二进制存档请优先用内存扫描）"
            .into(),
    ))
}

fn encode_save_json(format: &str, v: &Value) -> Result<Vec<u8>> {
    match format {
        "json" => serde_json::to_vec_pretty(v)
            .map_err(|e| GtError(format!("序列化 JSON 失败: {e}"))),
        "rpgsave_lzstring" => {
            let compact = serde_json::to_string(v)
                .map_err(|e| GtError(format!("序列化存档 JSON 失败: {e}")))?;
            let compressed = lzstring_compress_to_base64(&compact);
            Ok(compressed.into_bytes())
        }
        other => Err(GtError(format!("未知编码格式: {other}"))),
    }
}

// 检索存档字段（支持按字段名或数值关键词过滤，返回 JSON Pointer 路径）
pub fn inspect_save(path: &Path, query: &str, limit: usize) -> Result<SaveInspectResult> {
    let (format, root) = decode_save_json(path)?;
    let q = query.trim().to_ascii_lowercase();
    let mut total_fields = 0usize;
    let mut matches = Vec::new();
    let cap = limit.clamp(1, 500);

    collect_fields(&root, String::new(), &q, cap, &mut total_fields, &mut matches);

    Ok(SaveInspectResult {
        file_path: path.to_string_lossy().to_string(),
        format,
        total_fields,
        matches,
    })
}

fn collect_fields(
    node: &Value,
    pointer: String,
    q: &str,
    cap: usize,
    total: &mut usize,
    out: &mut Vec<SaveFieldHit>,
) {
    match node {
        Value::Object(map) => {
            for (k, v) in map {
                let escaped = k.replace('~', "~0").replace('/', "~1");
                let child = format!("{pointer}/{escaped}");
                collect_fields(v, child, q, cap, total, out);
            }
        }
        Value::Array(arr) => {
            for (i, v) in arr.iter().enumerate() {
                let child = format!("{pointer}/{i}");
                collect_fields(v, child, q, cap, total, out);
            }
        }
        _ => {
            *total += 1;
            if out.len() >= cap {
                return;
            }
            let vtype = match node {
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Bool(_) => "bool",
                Value::Null => "null",
                _ => "other",
            };
            let matched = if q.is_empty() {
                !node.is_null()
            } else {
                pointer.to_ascii_lowercase().contains(q)
                    || node.to_string().to_ascii_lowercase().contains(q)
            };
            if matched {
                out.push(SaveFieldHit {
                    path: pointer,
                    value: node.clone(),
                    value_type: vtype.to_string(),
                });
            }
        }
    }
}

// 修改存档内指定 JSON Pointer 路径字段（修改前强制自动备份）
pub fn edit_save_field(path: &Path, json_pointer: &str, new_value: Value) -> Result<SaveBackupInfo> {
    let (format, mut root) = decode_save_json(path)?;
    let slot = root
        .pointer_mut(json_pointer)
        .ok_or_else(|| GtError(format!("存档中不存在路径: {json_pointer}")))?;
    if slot.is_object() || slot.is_array() {
        return Err(GtError("为安全起见，不支持直接覆写整个对象或数组节点，请定位到具体叶子字段".into()));
    }
    let backup = backup_file(path)?;
    *slot = new_value;
    let out_bytes = encode_save_json(&format, &root)?;
    atomic_write(path, &out_bytes)?;
    Ok(backup)
}

// 列出 Windows 注册表 HKCU\Software 下的 Unity PlayerPrefs 路径
pub fn list_unity_playerprefs_games(filter: &str) -> Vec<String> {
    let mut found = Vec::new();
    let f = filter.trim().to_ascii_lowercase();
    for company in enum_hkcu_subkeys("Software") {
        let comp_path = format!("Software\\{company}");
        for product in enum_hkcu_subkeys(&comp_path) {
            let full = format!("{comp_path}\\{product}");
            if !f.is_empty() && !full.to_ascii_lowercase().contains(&f) {
                continue;
            }
            // Unity PlayerPrefs 通常包含 _h<hash> 后缀的键名或 Screenmanager 字段
            let vals = read_hkcu_values(&full);
            let looks_unity = vals.iter().any(|v| {
                v.name.starts_with("Screenmanager ")
                    || v.name.starts_with("unity.")
                    || v.name.contains("_h")
            });
            if looks_unity {
                found.push(full);
            }
        }
    }
    found.sort();
    found
}

pub fn read_playerprefs(subkey: &str) -> Result<Vec<PlayerPrefEntry>> {
    validate_playerprefs_subkey(subkey)?;
    Ok(read_hkcu_values(subkey))
}

// 修改 Unity PlayerPrefs 注册表键（仅允许 HKCU\Software\...，修改前自动导出一份 JSON 备份）
pub fn write_playerpref(subkey: &str, name: &str, value: &str, kind: &str) -> Result<PathBuf> {
    validate_playerprefs_subkey(subkey)?;
    let snapshot = read_hkcu_values(subkey);
    let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let safe_key = subkey.replace(['\\', '/', ':', ' '], "_");
    let backup_path = backups_dir().join(format!("playerprefs_{stamp}_{safe_key}.json"));
    if let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) {
        let _ = atomic_write(&backup_path, &bytes);
    }

    let wide_sub: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = RegOpenKeyExW(HKEY_CURRENT_USER, wide_sub.as_ptr(), 0, KEY_WRITE, &mut hkey);
        if rc != 0 {
            return Err(GtError(format!("打开注册表键失败 (code={rc}): HKCU\\{subkey}")));
        }
        let write_rc = match kind.to_ascii_lowercase().as_str() {
            "dword" | "int" | "i4" => {
                let n = value
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| GtError(format!("无效整数: {value}")))?;
                let bytes = (n as u32).to_le_bytes();
                RegSetValueExW(
                    hkey,
                    wide_name.as_ptr(),
                    0,
                    REG_DWORD,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                )
            }
            "sz" | "string" => {
                let w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes: Vec<u8> = w.iter().flat_map(|u| u.to_le_bytes()).collect();
                RegSetValueExW(
                    hkey,
                    wide_name.as_ptr(),
                    0,
                    REG_SZ,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                )
            }
            "binary" | "utf8_bin" => {
                let mut bytes = value.as_bytes().to_vec();
                bytes.push(0);
                RegSetValueExW(
                    hkey,
                    wide_name.as_ptr(),
                    0,
                    REG_BINARY,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                )
            }
            other => {
                RegCloseKey(hkey);
                return Err(GtError(format!("不支持的 PlayerPrefs 类型: {other}")));
            }
        };
        RegCloseKey(hkey);
        if write_rc != 0 {
            return Err(GtError(format!("写入 PlayerPrefs 失败 (code={write_rc})")));
        }
    }
    Ok(backup_path)
}

fn validate_playerprefs_subkey(subkey: &str) -> Result<()> {
    let lower = subkey.trim().to_ascii_lowercase();
    if !lower.starts_with("software\\") || lower.contains("..") {
        return Err(GtError("安全限制：PlayerPrefs 路径必须位于 HKCU\\Software\\ 下".into()));
    }
    // 禁止碰敏感系统分支
    if lower.starts_with("software\\microsoft\\windows\\currentversion\\run")
        || lower.starts_with("software\\policies")
    {
        return Err(GtError("安全限制：拒绝访问系统关键注册表分支".into()));
    }
    Ok(())
}

fn enum_hkcu_subkeys(subkey: &str) -> Vec<String> {
    let mut out = Vec::new();
    let wide: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return out;
        }
        let mut idx = 0u32;
        let mut name_buf = vec![0u16; 256];
        loop {
            let mut len = name_buf.len() as u32;
            let rc = RegEnumKeyExW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if rc != 0 {
                break;
            }
            out.push(String::from_utf16_lossy(&name_buf[..len as usize]));
            idx += 1;
        }
        RegCloseKey(hkey);
    }
    out
}

fn read_hkcu_values(subkey: &str) -> Vec<PlayerPrefEntry> {
    let mut out = Vec::new();
    let wide: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return out;
        }
        let mut idx = 0u32;
        let mut name_buf = vec![0u16; 512];
        let mut data_buf = vec![0u8; 4096];
        loop {
            let mut nlen = name_buf.len() as u32;
            let mut dlen = data_buf.len() as u32;
            let mut vtype = 0u32;
            let rc = RegEnumValueW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut nlen,
                std::ptr::null_mut(),
                &mut vtype,
                data_buf.as_mut_ptr(),
                &mut dlen,
            );
            if rc != 0 {
                break;
            }
            let name = String::from_utf16_lossy(&name_buf[..nlen as usize]);
            let slice = &data_buf[..(dlen as usize).min(data_buf.len())];
            let (kind, value) = match vtype {
                REG_DWORD if slice.len() >= 4 => (
                    "dword".to_string(),
                    i32::from_le_bytes(slice[..4].try_into().unwrap()).to_string(),
                ),
                REG_SZ => {
                    let units: Vec<u16> = slice
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .take_while(|&u| u != 0)
                        .collect();
                    ("sz".to_string(), String::from_utf16_lossy(&units))
                }
                REG_BINARY => {
                    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
                    let text = String::from_utf8(slice[..end].to_vec())
                        .unwrap_or_else(|_| crate::memory::format_hex_bytes(slice));
                    ("binary".to_string(), text)
                }
                _ => ("other".to_string(), crate::memory::format_hex_bytes(slice)),
            };
            out.push(PlayerPrefEntry { name, kind, value });
            idx += 1;
        }
        RegCloseKey(hkey);
    }
    out
}

// =========================================================================
// 纯 Rust 实现 Pieroxy LZString Base64（兼容 RPG Maker MV .rpgsave 存档）
// =========================================================================

const LZ_KEY_STR_BASE64: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";

pub fn lzstring_compress_to_base64(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let res = lz_compress(input, 6, |a| LZ_KEY_STR_BASE64[a as usize] as char);
    match res.len() % 4 {
        0 => res,
        1 => format!("{res}==="),
        2 => format!("{res}=="),
        3 => format!("{res}="),
        _ => res,
    }
}

pub fn lzstring_decompress_from_base64(input: &str) -> Option<String> {
    if input.is_empty() {
        return Some(String::new());
    }
    let mut rev = [255u8; 128];
    for (i, &ch) in LZ_KEY_STR_BASE64.iter().enumerate() {
        rev[ch as usize] = i as u8;
    }
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if bytes.is_empty() {
        return Some(String::new());
    }
    lz_decompress(bytes.len(), 32, |idx| {
        let b = *bytes.get(idx)?;
        if (b as usize) < 128 && rev[b as usize] != 255 {
            Some(rev[b as usize] as u32)
        } else {
            None
        }
    })
}

fn lz_compress<F>(uncompressed: &str, bits_per_char: u32, get_char: F) -> String
where
    F: Fn(u32) -> char,
{
    let units: Vec<u16> = uncompressed.encode_utf16().collect();
    let mut dict: HashMap<Vec<u16>, u32> = HashMap::new();
    let mut dict_to_create: HashMap<Vec<u16>, bool> = HashMap::new();
    let mut context_w: Vec<u16> = Vec::new();
    let mut context_enlarge_in: i32 = 2;
    let mut context_dict_size: u32 = 3;
    let mut context_num_bits: u32 = 2;
    let mut context_data = String::new();
    let mut context_data_val: u32 = 0;
    let mut context_data_pos: u32 = 0;

    let write_bits = |val: u32,
                      num_bits: u32,
                      data: &mut String,
                      data_val: &mut u32,
                      data_pos: &mut u32| {
        let mut v = val;
        for _ in 0..num_bits {
            *data_val = (*data_val << 1) | (v & 1);
            if *data_pos == bits_per_char - 1 {
                *data_pos = 0;
                data.push(get_char(*data_val));
                *data_val = 0;
            } else {
                *data_pos += 1;
            }
            v >>= 1;
        }
    };

    for &c_unit in &units {
        let c = vec![c_unit];
        if !dict.contains_key(&c) {
            dict.insert(c.clone(), context_dict_size);
            context_dict_size += 1;
            dict_to_create.insert(c.clone(), true);
        }
        let mut wc = context_w.clone();
        wc.push(c_unit);
        if dict.contains_key(&wc) {
            context_w = wc;
        } else {
            if dict_to_create.remove(&context_w).is_some() {
                let first = context_w[0] as u32;
                if first < 256 {
                    write_bits(0, context_num_bits, &mut context_data, &mut context_data_val, &mut context_data_pos);
                    write_bits(first, 8, &mut context_data, &mut context_data_val, &mut context_data_pos);
                } else {
                    write_bits(1, context_num_bits, &mut context_data, &mut context_data_val, &mut context_data_pos);
                    write_bits(first, 16, &mut context_data, &mut context_data_val, &mut context_data_pos);
                }
                context_enlarge_in -= 1;
                if context_enlarge_in == 0 {
                    context_enlarge_in = 1 << context_num_bits;
                    context_num_bits += 1;
                }
            } else if let Some(&code) = dict.get(&context_w) {
                write_bits(code, context_num_bits, &mut context_data, &mut context_data_val, &mut context_data_pos);
            }
            context_enlarge_in -= 1;
            if context_enlarge_in == 0 {
                context_enlarge_in = 1 << context_num_bits;
                context_num_bits += 1;
            }
            dict.insert(wc, context_dict_size);
            context_dict_size += 1;
            context_w = c;
        }
    }

    if !context_w.is_empty() {
        if dict_to_create.remove(&context_w).is_some() {
            let first = context_w[0] as u32;
            if first < 256 {
                write_bits(0, context_num_bits, &mut context_data, &mut context_data_val, &mut context_data_pos);
                write_bits(first, 8, &mut context_data, &mut context_data_val, &mut context_data_pos);
            } else {
                write_bits(1, context_num_bits, &mut context_data, &mut context_data_val, &mut context_data_pos);
                write_bits(first, 16, &mut context_data, &mut context_data_val, &mut context_data_pos);
            }
            context_enlarge_in -= 1;
            if context_enlarge_in == 0 {
                context_enlarge_in = 1 << context_num_bits;
                context_num_bits += 1;
            }
        } else if let Some(&code) = dict.get(&context_w) {
            write_bits(code, context_num_bits, &mut context_data, &mut context_data_val, &mut context_data_pos);
        }
        context_enlarge_in -= 1;
        if context_enlarge_in == 0 {
            context_num_bits += 1;
        }
    }

    // 写入 EOF 标记 2
    write_bits(2, context_num_bits, &mut context_data, &mut context_data_val, &mut context_data_pos);

    loop {
        context_data_val <<= 1;
        if context_data_pos == bits_per_char - 1 {
            context_data.push(get_char(context_data_val));
            break;
        } else {
            context_data_pos += 1;
        }
    }
    context_data
}

fn lz_decompress<F>(length: usize, reset_value: u32, get_next_val: F) -> Option<String>
where
    F: Fn(usize) -> Option<u32>,
{
    let mut dict: Vec<Vec<u16>> = vec![vec![0], vec![1], vec![2]];
    let mut enlarge_in: i32 = 4;
    let mut num_bits: u32 = 3;

    let mut data_val = get_next_val(0)?;
    let mut data_pos = reset_value;
    let mut data_index = 1usize;

    let read_bits = |max_power: u32,
                     val: &mut u32,
                     pos: &mut u32,
                     idx: &mut usize| -> Option<u32> {
        let mut bits = 0u32;
        let mut power = 1u32;
        while power != max_power {
            let resb = *val & *pos;
            *pos >>= 1;
            if *pos == 0 {
                *pos = reset_value;
                *val = get_next_val(*idx)?;
                *idx += 1;
            }
            if resb > 0 {
                bits |= power;
            }
            power <<= 1;
        }
        Some(bits)
    };

    let next = read_bits(4, &mut data_val, &mut data_pos, &mut data_index)?;
    let first_char: u16 = match next {
        0 => read_bits(256, &mut data_val, &mut data_pos, &mut data_index)? as u16,
        1 => read_bits(65536, &mut data_val, &mut data_pos, &mut data_index)? as u16,
        2 => return Some(String::new()),
        _ => return None,
    };

    let mut w = vec![first_char];
    dict.push(w.clone());
    let mut result: Vec<u16> = w.clone();

    loop {
        if data_index > length {
            return None;
        }
        let max_power = 1u32.checked_shl(num_bits)?;
        let c = read_bits(max_power, &mut data_val, &mut data_pos, &mut data_index)?;
        let entry: Vec<u16> = match c {
            0 => {
                let ch = read_bits(256, &mut data_val, &mut data_pos, &mut data_index)? as u16;
                dict.push(vec![ch]);
                enlarge_in -= 1;
                if enlarge_in == 0 {
                    enlarge_in = 1 << num_bits;
                    num_bits += 1;
                }
                vec![ch]
            }
            1 => {
                let ch = read_bits(65536, &mut data_val, &mut data_pos, &mut data_index)? as u16;
                dict.push(vec![ch]);
                enlarge_in -= 1;
                if enlarge_in == 0 {
                    enlarge_in = 1 << num_bits;
                    num_bits += 1;
                }
                vec![ch]
            }
            2 => {
                return String::from_utf16(&result).ok();
            }
            idx => {
                let idx = idx as usize;
                if idx < dict.len() {
                    dict[idx].clone()
                } else if idx == dict.len() {
                    let mut tmp = w.clone();
                    tmp.push(*w.first()?);
                    tmp
                } else {
                    return None;
                }
            }
        };

        result.extend_from_slice(&entry);
        let mut new_seq = w.clone();
        new_seq.push(*entry.first()?);
        dict.push(new_seq);
        enlarge_in -= 1;
        w = entry;
        if enlarge_in == 0 {
            enlarge_in = 1 << num_bits;
            num_bits += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lzstring_roundtrip_chinese_json() {
        let sample = r#"{"party":{"_gold":99999,"_actors":[1,2],"_name":"冒险者小队"},"switches":{"_data":[null,true,false]}}"#;
        let enc = lzstring_compress_to_base64(sample);
        assert!(!enc.is_empty());
        let dec = lzstring_decompress_from_base64(&enc).expect("decompress");
        assert_eq!(dec, sample);
    }
}
