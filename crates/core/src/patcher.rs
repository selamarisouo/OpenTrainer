//! AOB 代码补丁引擎：写入前校验原始字节匹配、改写保护位、支持一键安全还原。

use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;

use crate::memory::{
    format_addr, format_hex_bytes, parse_hex_bytes, GtError, ModuleInfo, Process, Result,
};
use crate::scanner;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodePatch {
    pub id: String,
    pub name: String,
    pub module: Option<String>,
    pub pattern: String,
    pub patch_offset: i64,
    pub resolved_addr: Option<String>,
    pub expected_bytes: Option<String>,
    pub patch_bytes: String,
    pub original_bytes: Option<String>,
    pub enabled: bool,
    pub hotkey: Option<String>,
}

// 定位并应用代码补丁（写入前强制校验原字节，防止游戏版本不对写坏代码）
pub fn apply_patch(
    proc: &Process,
    modules: &[ModuleInfo],
    patch: &mut CodePatch,
    cancel: &AtomicBool,
) -> Result<()> {
    let patch_raw = parse_hex_bytes(&patch.patch_bytes)?;
    let addr = resolve_patch_addr(proc, modules, patch, cancel)?;

    let current = proc.read(addr, patch_raw.len());
    if current.len() != patch_raw.len() {
        return Err(GtError(format!(
            "无法读取补丁地址 {} 的当前字节",
            format_addr(addr)
        )));
    }

    if current == patch_raw {
        patch.resolved_addr = Some(format_addr(addr));
        patch.enabled = true;
        return Ok(());
    }

    if let Some(ref exp_str) = patch.expected_bytes {
        if !exp_str.trim().is_empty() {
            let exp_raw = parse_hex_bytes(exp_str)?;
            if current != exp_raw {
                return Err(GtError(format!(
                    "安全校验失败：地址 {} 当前字节为 [{}]，与预期 [{}] 不一致（游戏版本可能已更新），已阻止写入",
                    format_addr(addr),
                    format_hex_bytes(&current),
                    format_hex_bytes(&exp_raw)
                )));
            }
        }
    }

    let orig = proc.write_protected(addr, &patch_raw)?;
    if patch.original_bytes.is_none() {
        patch.original_bytes = Some(format_hex_bytes(&orig));
    }
    patch.resolved_addr = Some(format_addr(addr));
    patch.enabled = true;
    Ok(())
}

// 还原单个代码补丁为原始字节
pub fn restore_patch(proc: &Process, patch: &mut CodePatch) -> Result<()> {
    if !patch.enabled {
        return Ok(());
    }
    let Some(ref addr_str) = patch.resolved_addr else {
        patch.enabled = false;
        return Ok(());
    };
    let Some(ref orig_str) = patch.original_bytes else {
        return Err(GtError(format!("补丁 {} 缺少原始字节备份，无法自动还原", patch.name)));
    };
    let addr = crate::memory::parse_addr_str(addr_str)
        .ok_or_else(|| GtError(format!("补丁地址无效: {addr_str}")))?;
    let orig_raw = parse_hex_bytes(orig_str)?;
    proc.write_protected(addr, &orig_raw)?;
    patch.enabled = false;
    Ok(())
}

fn resolve_patch_addr(
    proc: &Process,
    modules: &[ModuleInfo],
    patch: &CodePatch,
    cancel: &AtomicBool,
) -> Result<u64> {
    if let Some(ref existing) = patch.resolved_addr {
        if let Some(addr) = crate::memory::parse_addr_str(existing) {
            if addr != 0 {
                return Ok(addr);
            }
        }
    }

    let mod_filter = if let Some(ref mname) = patch.module {
        if mname.trim().is_empty() {
            None
        } else {
            let m = modules
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(mname.trim()))
                .ok_or_else(|| GtError(format!("未找到补丁目标模块: {mname}")))?;
            Some((m.base, m.size))
        }
    } else {
        None
    };

    // 优先扫可执行代码段；若未命中（如测试假目标或 JIT 堆区）再回退到全可读内存
    let mut hits = scanner::scan_aob(proc, &patch.pattern, 1, false, true, mod_filter, cancel)?;
    if hits.is_empty() {
        hits = scanner::scan_aob(proc, &patch.pattern, 1, false, false, mod_filter, cancel)?;
    }

    if hits.is_empty() {
        return Err(GtError(format!("未找到 AOB 特征码: {}", patch.pattern)));
    }
    if hits.len() > 1 {
        return Err(GtError(format!(
            "AOB 特征码命中 {} 处（不唯一），为防改错代码已拒绝写入，请提供更精确的特征码或限定模块",
            hits.len()
        )));
    }

    let base = hits[0];
    let target = if patch.patch_offset >= 0 {
        base.checked_add(patch.patch_offset as u64)
    } else {
        base.checked_sub(patch.patch_offset.unsigned_abs())
    }
    .ok_or_else(|| GtError("补丁偏移计算越界".into()))?;
    Ok(target)
}
