//! 邻近内存窥视器（结构体雷达）：查看目标地址前后内存并同步按多类型解码、高亮跳动偏移。

use serde::{Deserialize, Serialize};

use crate::memory::{format_addr, GtError, Process, Result};

const MAX_PEEK_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HexLine {
    pub addr: String,
    pub rel_offset: String,
    pub hex: String,
    pub ascii: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecodedSlot {
    pub addr: String,
    pub offset: i64,
    pub offset_label: String,
    pub i4: Option<i32>,
    pub u4: Option<u32>,
    pub f4: Option<String>,
    pub i8: Option<i64>,
    pub f8: Option<String>,
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeekResult {
    pub center_addr: String,
    pub start_addr: String,
    pub size: usize,
    pub hex_lines: Vec<HexLine>,
    pub slots: Vec<DecodedSlot>,
}

#[derive(Debug, Clone)]
pub struct PeekSnapshot {
    pub start_addr: u64,
    pub bytes: Vec<u8>,
}

pub fn peek_memory(
    proc: &Process,
    center_addr: u64,
    before: usize,
    after: usize,
    prev: Option<&PeekSnapshot>,
) -> Result<(PeekResult, PeekSnapshot)> {
    let before = before.min(MAX_PEEK_BYTES / 2);
    let after = after.min(MAX_PEEK_BYTES / 2).max(16);
    let start_addr = center_addr.saturating_sub(before as u64);
    let total = (before + after).min(MAX_PEEK_BYTES);

    let bytes = proc.read(start_addr, total);
    if bytes.is_empty() {
        return Err(GtError(format!(
            "无法读取 {} 附近内存",
            format_addr(center_addr)
        )));
    }

    let mut hex_lines = Vec::new();
    for (row_idx, chunk) in bytes.chunks(16).enumerate() {
        let row_addr = start_addr + (row_idx * 16) as u64;
        let rel = row_addr as i128 - center_addr as i128;
        let hex = chunk
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ");
        let ascii: String = chunk
            .iter()
            .map(|&b| {
                if (0x20..=0x7E).contains(&b) {
                    b as char
                } else {
                    '.'
                }
            })
            .collect();
        hex_lines.push(HexLine {
            addr: format_addr(row_addr),
            rel_offset: format_signed_hex(rel as i64),
            hex,
            ascii,
        });
    }

    let mut slots = Vec::new();
    let mut off = 0usize;
    while off + 4 <= bytes.len() {
        let slot_addr = start_addr + off as u64;
        let rel = (slot_addr as i128 - center_addr as i128) as i64;
        let i4 = Some(i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()));
        let u4 = Some(u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()));
        let f4_raw = f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        let f4 = if f4_raw.is_finite() && f4_raw.abs() < 1e9 && (f4_raw == 0.0 || f4_raw.abs() >= 1e-4) {
            Some(format_float(f4_raw as f64))
        } else {
            None
        };

        let (i8_val, f8_val) = if off + 8 <= bytes.len() && rel % 8 == 0 {
            let iv = i64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
            let fv = f64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
            let f8_str = if fv.is_finite() && fv.abs() < 1e12 && (fv == 0.0 || fv.abs() >= 1e-4) {
                Some(format_float(fv))
            } else {
                None
            };
            (Some(iv), f8_str)
        } else {
            (None, None)
        };

        let changed = prev.map_or(false, |p| {
            if slot_addr >= p.start_addr {
                let p_off = (slot_addr - p.start_addr) as usize;
                if p_off + 4 <= p.bytes.len() {
                    return p.bytes[p_off..p_off + 4] != bytes[off..off + 4];
                }
            }
            false
        });

        slots.push(DecodedSlot {
            addr: format_addr(slot_addr),
            offset: rel,
            offset_label: format_signed_hex(rel),
            i4,
            u4,
            f4,
            i8: i8_val,
            f8: f8_val,
            changed,
        });
        off += 4;
    }

    let snap = PeekSnapshot { start_addr, bytes };
    let res = PeekResult {
        center_addr: format_addr(center_addr),
        start_addr: format_addr(start_addr),
        size: snap.bytes.len(),
        hex_lines,
        slots,
    };
    Ok((res, snap))
}

fn format_signed_hex(v: i64) -> String {
    if v >= 0 {
        format!("+0x{v:X}")
    } else {
        format!("-0x{:X}", v.unsigned_abs())
    }
}

fn format_float(v: f64) -> String {
    let s = format!("{v:.4}");
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" {
        "0".to_string()
    } else {
        t.to_string()
    }
}
