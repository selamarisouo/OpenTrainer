//! 模块基址 + 多级指针链解析与轻量级静态指针扫描。

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::memory::{format_addr, parse_addr_str, parse_offset_str, GtError, ModuleInfo, Process, Result, CHUNK};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerChain {
    pub module: String,
    pub base_offset: u64,
    pub offsets: Vec<i64>,
}

impl PointerChain {
    pub fn display_expr(&self) -> String {
        let mut s = format!("{}+0x{:X}", self.module, self.base_offset);
        for &off in &self.offsets {
            if off >= 0 {
                s.push_str(&format!(" -> [+0x{:X}]", off));
            } else {
                s.push_str(&format!(" -> [-0x{:X}]", off.unsigned_abs()));
            }
        }
        s
    }

    // 解析表达式："Game.exe+0x1234 -> 0x10 -> 0x28" 或 ("Game.exe+0x1234", &["0x10", "0x28"])
    pub fn parse(base_expr: &str, extra_offsets: &[String]) -> Result<Self> {
        let parts: Vec<&str> = base_expr.split("->").map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
        let head = parts
            .first()
            .ok_or_else(|| GtError("指针基址表达式不能为空（格式如 Game.exe+0x1234）".into()))?;
        let (module, off_str) = head
            .split_once('+')
            .ok_or_else(|| GtError("指针基址需为 模块名+偏移 格式，例如 Game.exe+0x1A2B30".into()))?;
        let base_offset = parse_addr_str(off_str)
            .ok_or_else(|| GtError(format!("无效基址偏移: {off_str}")))?;

        let mut offsets = Vec::new();
        for p in parts.iter().skip(1) {
            let clean = p.trim_matches(|c| c == '[' || c == ']' || c == ' ');
            let off = parse_offset_str(clean)
                .ok_or_else(|| GtError(format!("无效指针偏移: {p}")))?;
            offsets.push(off);
        }
        for p in extra_offsets {
            let clean = p.trim_matches(|c| c == '[' || c == ']' || c == ' ');
            let off = parse_offset_str(clean)
                .ok_or_else(|| GtError(format!("无效指针偏移: {p}")))?;
            offsets.push(off);
        }
        Ok(Self {
            module: module.trim().to_string(),
            base_offset,
            offsets,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PointerResolveStep {
    pub label: String,
    pub addr: String,
    pub deref_value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PointerResolveResult {
    pub ok: bool,
    pub final_addr: Option<String>,
    pub expr: String,
    pub steps: Vec<PointerResolveStep>,
    pub error: Option<String>,
}

// 解析模块基址 + 多级偏移链，返回最终目标地址
pub fn resolve_chain(proc: &Process, modules: &[ModuleInfo], chain: &PointerChain) -> Option<u64> {
    let m = modules
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(&chain.module))?;
    let ptr_sz = proc.pointer_size();
    let mut cur = m.base.checked_add(chain.base_offset)?;

    if chain.offsets.is_empty() {
        return Some(cur);
    }

    for &off in &chain.offsets {
        let ptr = read_pointer(proc, cur, ptr_sz)?;
        if ptr < 0x10000 {
            return None;
        }
        cur = apply_signed_offset(ptr, off)?;
    }
    Some(cur)
}

// 带分步轨迹的指针解析（用于界面与 AI 调试）
pub fn resolve_chain_trace(
    proc: &Process,
    modules: &[ModuleInfo],
    chain: &PointerChain,
) -> PointerResolveResult {
    let expr = chain.display_expr();
    let Some(m) = modules.iter().find(|m| m.name.eq_ignore_ascii_case(&chain.module)) else {
        return PointerResolveResult {
            ok: false,
            final_addr: None,
            expr,
            steps: Vec::new(),
            error: Some(format!("未找到已加载模块: {}", chain.module)),
        };
    };

    let ptr_sz = proc.pointer_size();
    let mut steps = Vec::new();
    let Some(mut cur) = m.base.checked_add(chain.base_offset) else {
        return PointerResolveResult {
            ok: false,
            final_addr: None,
            expr,
            steps,
            error: Some("基址偏移溢出".into()),
        };
    };

    if chain.offsets.is_empty() {
        steps.push(PointerResolveStep {
            label: format!("{}+0x{:X}", m.name, chain.base_offset),
            addr: format_addr(cur),
            deref_value: None,
        });
        return PointerResolveResult {
            ok: true,
            final_addr: Some(format_addr(cur)),
            expr,
            steps,
            error: None,
        };
    }

    for (idx, &off) in chain.offsets.iter().enumerate() {
        let Some(ptr) = read_pointer(proc, cur, ptr_sz) else {
            return PointerResolveResult {
                ok: false,
                final_addr: None,
                expr,
                steps,
                error: Some(format!("第 {} 级读取指针 {} 失败", idx + 1, format_addr(cur))),
            };
        };
        steps.push(PointerResolveStep {
            label: if idx == 0 {
                format!("[{}+0x{:X}]", m.name, chain.base_offset)
            } else {
                format!("第 {} 级解引用", idx + 1)
            },
            addr: format_addr(cur),
            deref_value: Some(format_addr(ptr)),
        });
        if ptr < 0x10000 {
            return PointerResolveResult {
                ok: false,
                final_addr: None,
                expr,
                steps,
                error: Some(format!("第 {} 级解引用得到空/无效指针 {}", idx + 1, format_addr(ptr))),
            };
        }
        let Some(next) = apply_signed_offset(ptr, off) else {
            return PointerResolveResult {
                ok: false,
                final_addr: None,
                expr,
                steps,
                error: Some("指针偏移计算越界".into()),
            };
        };
        cur = next;
    }

    steps.push(PointerResolveStep {
        label: "最终目标地址".to_string(),
        addr: format_addr(cur),
        deref_value: None,
    });

    PointerResolveResult {
        ok: true,
        final_addr: Some(format_addr(cur)),
        expr,
        steps,
        error: None,
    }
}

fn read_pointer(proc: &Process, addr: u64, ptr_sz: usize) -> Option<u64> {
    let b = proc.read(addr, ptr_sz);
    if b.len() < ptr_sz {
        return None;
    }
    if ptr_sz == 4 {
        Some(u32::from_le_bytes(b[..4].try_into().ok()?) as u64)
    } else {
        Some(u64::from_le_bytes(b[..8].try_into().ok()?))
    }
}

fn apply_signed_offset(base: u64, off: i64) -> Option<u64> {
    if off >= 0 {
        base.checked_add(off as u64)
    } else {
        base.checked_sub(off.unsigned_abs())
    }
}

// 轻量级静态指针扫描（1 级 + 2 级）：定位模块静态区指向 target_addr 附近的指针链
pub fn scan_static_pointers(
    proc: &Process,
    modules: &[ModuleInfo],
    target_addr: u64,
    max_offset: u64,
    max_depth: u8,
    max_results: usize,
    cancel: &AtomicBool,
) -> Result<Vec<PointerChain>> {
    let ptr_sz = proc.pointer_size();
    let max_offset = max_offset.min(0x10000);
    let max_results = max_results.clamp(1, 2000);
    let mut results = Vec::new();
    let mut buf = vec![0u8; CHUNK];

    // 第 1 步：扫全部模块的可写静态段，找直接落在 [target - max_offset ..= target] 的指针
    let target_lo = target_addr.saturating_sub(max_offset);
    let regs = proc.regions(true, false);

    // 顺便记录指向其他堆区域的模块静态指针（用于 2 级展开）
    let mut level1_static_ptrs: Vec<(String, u64, u64)> = Vec::new();

    for m in modules {
        if cancel.load(Ordering::Relaxed) {
            return Err(GtError("指针扫描已取消".into()));
        }
        let m_end = m.base.saturating_add(m.size);
        for reg in &regs {
            if reg.base >= m_end || reg.base.saturating_add(reg.size) <= m.base {
                continue;
            }
            let scan_start = reg.base.max(m.base);
            let scan_end = reg.base.saturating_add(reg.size).min(m_end);
            let mut cur = scan_start;
            while cur < scan_end {
                if cancel.load(Ordering::Relaxed) {
                    return Err(GtError("指针扫描已取消".into()));
                }
                let want = ((scan_end - cur) as usize).min(CHUNK);
                let got = proc.read_into(cur, &mut buf[..want]);
                if got < ptr_sz {
                    cur = cur.saturating_add(want as u64);
                    continue;
                }
                let mut off = 0usize;
                while off + ptr_sz <= got {
                    let p = if ptr_sz == 4 {
                        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as u64
                    } else {
                        u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
                    };
                    if p >= target_lo && p <= target_addr {
                        let base_off = (cur + off as u64) - m.base;
                        let delta = (target_addr - p) as i64;
                        results.push(PointerChain {
                            module: m.name.clone(),
                            base_offset: base_off,
                            offsets: vec![delta],
                        });
                        if results.len() >= max_results {
                            return Ok(results);
                        }
                    } else if max_depth >= 2 && p >= 0x10000 && p < 0x7FFF_FFFF_FFFF && level1_static_ptrs.len() < 40_000 {
                        // 检查目标是否像有效可读地址（按 8 字节对齐启发过滤）
                        if p % (ptr_sz as u64) == 0 {
                            level1_static_ptrs.push((m.name.clone(), (cur + off as u64) - m.base, p));
                        }
                    }
                    off += ptr_sz;
                }
                cur = cur.saturating_add(got.max(ptr_sz) as u64);
            }
        }
    }

    // 第 2 步：若需要 2 级指针且结果未满，检查 1 级静态指针指向的邻近结构体槽位
    if max_depth >= 2 && results.len() < max_results {
        let probe_span = (max_offset as usize).min(0x1000);
        let mut probe_buf = vec![0u8; probe_span];
        for (mod_name, base_off, obj_addr) in level1_static_ptrs {
            if cancel.load(Ordering::Relaxed) {
                return Err(GtError("指针扫描已取消".into()));
            }
            let got = proc.read_into(obj_addr, &mut probe_buf);
            if got < ptr_sz {
                continue;
            }
            let mut off1 = 0usize;
            while off1 + ptr_sz <= got {
                let p2 = if ptr_sz == 4 {
                    u32::from_le_bytes(probe_buf[off1..off1 + 4].try_into().unwrap()) as u64
                } else {
                    u64::from_le_bytes(probe_buf[off1..off1 + 8].try_into().unwrap())
                };
                if p2 >= target_lo && p2 <= target_addr {
                    let delta2 = (target_addr - p2) as i64;
                    results.push(PointerChain {
                        module: mod_name.clone(),
                        base_offset: base_off,
                        offsets: vec![off1 as i64, delta2],
                    });
                    if results.len() >= max_results {
                        return Ok(results);
                    }
                }
                off1 += ptr_sz;
            }
        }
    }

    Ok(results)
}
