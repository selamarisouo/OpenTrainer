//! Naninovel / Unity Mono 变量无注入定位与安全同长度改写。
//! 修复了旧版按 Unicode char 计数而非 UTF-16 码元计数可能写穿堆内存的缺陷。

use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;

use crate::memory::{format_addr, GtError, Process, Result};
use crate::scanner::{find_refs_qword, first_scan_utf16_string};

pub fn read_dotnet_string(proc: &Process, obj: u64) -> Option<String> {
    if obj < 0x10000 {
        return None;
    }
    let hdr = proc.read(obj + 0x10, 4);
    if hdr.len() != 4 {
        return None;
    }
    let slen = i32::from_le_bytes(hdr[..4].try_into().ok()?);
    if slen < 0 || slen > 4096 {
        return None;
    }
    let slen = slen as usize;
    if slen == 0 {
        return Some(String::new());
    }
    let raw = proc.read(obj + 0x14, slen * 2);
    if raw.len() != slen * 2 {
        return None;
    }
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NvHit {
    pub name: String,
    pub name_obj: String,
    pub entry: String,
    pub value_obj: String,
    pub value_chars: u64,
    pub value: String,
    pub utf16_len: usize,
}

pub fn find_variable(proc: &Process, name: &str, cancel: &AtomicBool) -> Result<Option<NvHit>> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(GtError("变量名不能为空".into()));
    }
    let name_objs = first_scan_utf16_string(proc, trimmed, cancel)?;
    for name_obj in name_objs {
        for r in find_refs_qword(proc, name_obj, cancel)? {
            if r % 8 != 0 || r < 8 {
                continue;
            }
            // Dictionary Entry 布局：[hash:4][next:4][key:8][value:8]
            let entry = r - 8;
            let vraw = proc.read(entry + 16, 8);
            if vraw.len() != 8 {
                continue;
            }
            let vobj = u64::from_le_bytes(vraw[..8].try_into().unwrap());
            if let Some(val) = read_dotnet_string(proc, vobj) {
                let kraw = proc.read(entry + 8, 8);
                if kraw.len() == 8 {
                    let kobj = u64::from_le_bytes(kraw[..8].try_into().unwrap());
                    if read_dotnet_string(proc, kobj).as_deref() == Some(trimmed) {
                        let utf16_len = val.encode_utf16().count();
                        return Ok(Some(NvHit {
                            name: trimmed.to_string(),
                            name_obj: format_addr(name_obj),
                            entry: format_addr(entry),
                            value_obj: format_addr(vobj),
                            value_chars: vobj + 0x14,
                            value: val,
                            utf16_len,
                        }));
                    }
                }
            }
        }
    }
    Ok(None)
}

// 严格按 UTF-16 码元长度校验后原位覆写，防止非 BMP 字符写穿相邻堆对象
pub fn write_value_same_length(
    proc: &Process,
    value_chars: u64,
    new_text: &str,
    old_text: &str,
) -> Result<()> {
    let old_units = old_text.encode_utf16().count();
    let new_units: Vec<u16> = new_text.encode_utf16().collect();
    if new_units.len() != old_units {
        return Err(GtError(format!(
            "无注入原位改写仅支持相同 UTF-16 长度：当前 '{}' 占 {} 个码元，新值占 {} 个码元",
            old_text,
            old_units,
            new_units.len()
        )));
    }
    let bytes: Vec<u8> = new_units.iter().flat_map(|u| u.to_le_bytes()).collect();
    if !proc.write(value_chars, &bytes) {
        return Err(GtError("写入 Naninovel 变量内存失败（可能需要管理员权限）".into()));
    }
    Ok(())
}
