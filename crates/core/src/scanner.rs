//! 高性能流式扫描器：支持智能全类型（Auto）、浮点容差、未知初始值（磁盘溢出快照）、
//! 按页批量读取 refine、正确 prev 更新、扫描取消与进度回调、AOB 与 UTF-16 特征扫描。

use memchr::memmem;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use crate::memory::{format_addr, GtError, Process, Region, Result, Val, ValType, CHUNK};

pub const MAX_RESULTS: usize = 2_000_000;
const REFINE_BATCH_SPAN: u64 = 64 * 1024;
const UNKNOWN_SNAPSHOT_MAX_BYTES: u64 = 768 * 1024 * 1024;

// 扫描目标类型（单类型或面向小白的智能全类型）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanType {
    Auto,
    I1,
    I2,
    I4,
    I8,
    U1,
    U2,
    U4,
    U8,
    F4,
    F8,
    Utf8,
    Utf16,
}

impl ScanType {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "all" | "smart" => Some(Self::Auto),
            "i1" => Some(Self::I1),
            "i2" => Some(Self::I2),
            "i4" => Some(Self::I4),
            "i8" => Some(Self::I8),
            "u1" => Some(Self::U1),
            "u2" => Some(Self::U2),
            "u4" => Some(Self::U4),
            "u8" => Some(Self::U8),
            "f4" | "float" => Some(Self::F4),
            "f8" | "double" => Some(Self::F8),
            "utf8" | "str" | "string" => Some(Self::Utf8),
            "utf16" | "wstring" => Some(Self::Utf16),
            _ => None,
        }
    }

    pub fn to_val_type(self) -> Option<ValType> {
        Some(match self {
            Self::Auto => return None,
            Self::I1 => ValType::I1,
            Self::I2 => ValType::I2,
            Self::I4 => ValType::I4,
            Self::I8 => ValType::I8,
            Self::U1 => ValType::U1,
            Self::U2 => ValType::U2,
            Self::U4 => ValType::U4,
            Self::U8 => ValType::U8,
            Self::F4 => ValType::F4,
            Self::F8 => ValType::F8,
            Self::Utf8 => ValType::Utf8,
            Self::Utf16 => ValType::Utf16,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::I1 => "i1",
            Self::I2 => "i2",
            Self::I4 => "i4",
            Self::I8 => "i8",
            Self::U1 => "u1",
            Self::U2 => "u2",
            Self::U4 => "u4",
            Self::U8 => "u8",
            Self::F4 => "f4",
            Self::F8 => "f8",
            Self::Utf8 => "utf8",
            Self::Utf16 => "utf16",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Condition {
    Exact,
    Approx,
    Between,
    Bigger,
    Smaller,
    Increased,
    Decreased,
    Changed,
    Unchanged,
    Unknown,
}

impl Condition {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "exact" => Some(Self::Exact),
            "approx" | "rounded" | "fuzzy" => Some(Self::Approx),
            "between" | "range" => Some(Self::Between),
            "bigger" | "gt" | "greater" => Some(Self::Bigger),
            "smaller" | "lt" | "less" => Some(Self::Smaller),
            "increased" | "inc" | "up" => Some(Self::Increased),
            "decreased" | "dec" | "down" => Some(Self::Decreased),
            "changed" | "diff" => Some(Self::Changed),
            "unchanged" | "same" => Some(Self::Unchanged),
            "unknown" | "unknown_initial" => Some(Self::Unknown),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScanProgress {
    pub active: bool,
    pub phase: String,
    pub scanned_bytes: u64,
    pub total_bytes: u64,
    pub found: usize,
    pub percent: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanCandidate {
    pub addr: u64,
    pub typecode: ValType,
    pub val: Val,
    pub prev: Val,
}

// 未知初始值快照分段索引（落盘在临时目录，避免大游戏内存爆掉）
#[derive(Debug, Clone)]
pub struct SnapshotChunk {
    pub base: u64,
    pub len: usize,
    pub file_offset: u64,
}

#[derive(Debug)]
pub struct UnknownSnapshot {
    pub file_path: PathBuf,
    pub scan_type: ScanType,
    pub alignment: u64,
    pub chunks: Vec<SnapshotChunk>,
    pub total_bytes: u64,
}

impl Drop for UnknownSnapshot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file_path);
    }
}

#[derive(Debug, Clone)]
pub struct ScanState {
    pub scan_type: ScanType,
    pub alignment: u64,
    pub writable_only: bool,
    pub candidates: Vec<ScanCandidate>,
    pub truncated: bool,
    pub round: u32,
}

impl ScanState {
    pub fn len(&self) -> usize {
        self.candidates.len()
    }

    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }
}

// 首扫参数
#[derive(Debug, Clone)]
pub struct FirstScanOpts {
    pub scan_type: ScanType,
    pub condition: Condition,
    pub value: Option<Val>,
    pub range: Option<(Val, Val)>,
    pub approx: f64,
    pub alignment: u64,
    pub writable_only: bool,
    pub module_filter: Option<(u64, u64)>,
}

// 复扫参数
#[derive(Debug, Clone)]
pub struct NextScanOpts {
    pub condition: Condition,
    pub value: Option<Val>,
    pub range: Option<(Val, Val)>,
    pub approx: f64,
}

// 单块流式读取遍历（固定复用单个 4MB+overlap 缓冲，绝不把整块大区域全拷贝进内存）
fn stream_regions<F>(
    proc: &Process,
    regions: &[Region],
    overlap: usize,
    cancel: &AtomicBool,
    mut on_chunk: F,
) -> Result<()>
where
    F: FnMut(u64, &[u8], usize, u64) -> bool,
{
    let mut buf = vec![0u8; CHUNK + overlap];
    let mut scanned: u64 = 0;

    for reg in regions {
        let mut cur = reg.base;
        let mut left = reg.size;
        while left > 0 {
            if cancel.load(AtomicOrdering::Relaxed) {
                return Err(GtError("扫描已取消".into()));
            }
            let n = (left as usize).min(CHUNK);
            let want = if left > n as u64 { n + overlap } else { n };
            let got = proc.read_into(cur, &mut buf[..want]);
            if got == 0 {
                cur = cur.saturating_add(n as u64);
                left = left.saturating_sub(n as u64);
                scanned = scanned.saturating_add(n as u64);
                continue;
            }
            let valid_len = got.min(n);
            scanned = scanned.saturating_add(valid_len as u64);
            let keep_going = on_chunk(cur, &buf[..got], valid_len, scanned);
            if !keep_going {
                return Ok(());
            }
            let step = valid_len.max(1);
            cur = cur.saturating_add(step as u64);
            left = left.saturating_sub(step as u64);
        }
    }
    Ok(())
}

fn filter_regions(
    proc: &Process,
    writable_only: bool,
    executable_only: bool,
    module_filter: Option<(u64, u64)>,
) -> Vec<Region> {
    let mut regs = proc.regions(writable_only, executable_only);
    if let Some((m_base, m_size)) = module_filter {
        let m_end = m_base.saturating_add(m_size);
        regs.retain(|r| {
            let r_end = r.base.saturating_add(r.size);
            r.base < m_end && r_end > m_base
        });
    }
    regs
}

// 未知初始值首扫：流式将可读/可写内存压缩快照落盘到临时文件，零 RAM 暴涨
pub fn first_scan_unknown<P>(
    proc: &Process,
    scan_type: ScanType,
    alignment: u64,
    writable_only: bool,
    module_filter: Option<(u64, u64)>,
    cancel: &AtomicBool,
    mut on_progress: P,
) -> Result<UnknownSnapshot>
where
    P: FnMut(ScanProgress),
{
    if alignment == 0 {
        return Err(GtError("对齐字节 alignment 不能为 0".into()));
    }
    if matches!(scan_type, ScanType::Utf8 | ScanType::Utf16) {
        return Err(GtError("未知初始值扫描仅支持数值类型或智能模式 (auto)".into()));
    }

    let regs = filter_regions(proc, writable_only, false, module_filter);
    let total_bytes: u64 = regs.iter().map(|r| r.size).sum();

    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let snap_dir = std::env::temp_dir().join("opentrain_snapshots");
    let _ = fs::create_dir_all(&snap_dir);
    let file_path = snap_dir.join(format!("snap_{}_{}.bin", proc.pid, ts));
    let file = File::create(&file_path)
        .map_err(|e| GtError(format!("创建未知初值快照文件失败: {e}")))?;
    let mut writer = BufWriter::with_capacity(1024 * 1024, file);

    let mut chunks = Vec::new();
    let mut file_offset: u64 = 0;

    let res = stream_regions(proc, &regs, 0, cancel, |base, data, valid_len, scanned| {
        if file_offset >= UNKNOWN_SNAPSHOT_MAX_BYTES {
            return false;
        }
        let write_len = valid_len.min((UNKNOWN_SNAPSHOT_MAX_BYTES - file_offset) as usize);
        if write_len > 0 && writer.write_all(&data[..write_len]).is_ok() {
            chunks.push(SnapshotChunk {
                base,
                len: write_len,
                file_offset,
            });
            file_offset += write_len as u64;
        }
        let pct = if total_bytes > 0 {
            ((scanned.saturating_mul(100)) / total_bytes).min(100) as u8
        } else {
            100
        };
        on_progress(ScanProgress {
            active: true,
            phase: "建立未知初值内存快照".to_string(),
            scanned_bytes: scanned,
            total_bytes,
            found: 0,
            percent: pct,
        });
        true
    });

    if let Err(e) = res {
        let _ = fs::remove_file(&file_path);
        return Err(e);
    }
    writer
        .flush()
        .map_err(|e| GtError(format!("落盘快照失败: {e}")))?;

    Ok(UnknownSnapshot {
        file_path,
        scan_type,
        alignment,
        chunks,
        total_bytes: file_offset,
    })
}

// 对未知初始值快照执行首次条件筛选，并生成标准候选列表 ScanState
pub fn refine_from_unknown<P>(
    proc: &Process,
    snap: &UnknownSnapshot,
    opts: &NextScanOpts,
    cancel: &AtomicBool,
    mut on_progress: P,
) -> Result<ScanState>
where
    P: FnMut(ScanProgress),
{
    let file = File::open(&snap.file_path)
        .map_err(|e| GtError(format!("读取未知初值快照失败: {e}")))?;
    let mut reader = BufReader::with_capacity(1024 * 1024, file);

    let types: Vec<ValType> = match snap.scan_type {
        ScanType::Auto => vec![ValType::I4, ValType::F4, ValType::F8],
        other => vec![other
            .to_val_type()
            .ok_or_else(|| GtError("未知初值不支持的类型".into()))?],
    };

    let mut old_buf = Vec::new();
    let mut live_buf = Vec::new();
    let mut candidates = Vec::new();
    let mut truncated = false;
    let mut scanned: u64 = 0;

    for chunk in &snap.chunks {
        if cancel.load(AtomicOrdering::Relaxed) {
            return Err(GtError("扫描已取消".into()));
        }
        old_buf.resize(chunk.len, 0);
        if reader.read_exact(&mut old_buf).is_err() {
            break;
        }
        live_buf.resize(chunk.len, 0);
        let got = proc.read_into(chunk.base, &mut live_buf);
        scanned = scanned.saturating_add(chunk.len as u64);
        if got == 0 {
            continue;
        }

        let align = snap.alignment.max(1) as usize;
        let first_off = align_offset(chunk.base, align);

        for &vt in &types {
            let sz = vt.size();
            if sz == 0 || got < sz {
                continue;
            }
            let step = align.max(1);
            let mut off = first_off;
            while off + sz <= got {
                if candidates.len() >= MAX_RESULTS {
                    truncated = true;
                    break;
                }
                if let (Some(old_v), Some(new_v)) = (
                    Val::unpack(vt, &old_buf[off..off + sz]),
                    Val::unpack(vt, &live_buf[off..off + sz]),
                ) {
                    if eval_condition(opts.condition, &new_v, Some(&old_v), opts.value.as_ref(), opts.range.as_ref(), opts.approx) {
                        candidates.push(ScanCandidate {
                            addr: chunk.base + off as u64,
                            typecode: vt,
                            val: new_v.clone(),
                            prev: new_v,
                        });
                    }
                }
                off += step;
            }
            if truncated {
                break;
            }
        }

        let pct = if snap.total_bytes > 0 {
            ((scanned.saturating_mul(100)) / snap.total_bytes).min(100) as u8
        } else {
            100
        };
        on_progress(ScanProgress {
            active: true,
            phase: "对比快照筛选变化值".to_string(),
            scanned_bytes: scanned,
            total_bytes: snap.total_bytes,
            found: candidates.len(),
            percent: pct,
        });
        if truncated {
            break;
        }
    }

    candidates.sort_by_key(|c| (c.addr, c.typecode.size()));
    Ok(ScanState {
        scan_type: snap.scan_type,
        alignment: snap.alignment,
        writable_only: true,
        candidates,
        truncated,
        round: 2,
    })
}

// 首次数值/字符串扫描（流式分块 + 智能全类型 + 浮点容差）
pub fn first_scan<P>(
    proc: &Process,
    opts: &FirstScanOpts,
    cancel: &AtomicBool,
    mut on_progress: P,
) -> Result<ScanState>
where
    P: FnMut(ScanProgress),
{
    if opts.alignment == 0 {
        return Err(GtError("对齐字节 alignment 不能为 0".into()));
    }
    if opts.condition == Condition::Unknown {
        return Err(GtError("未知初始值扫描请调用 first_scan_unknown".into()));
    }

    // 字符串精确搜索走专用高速路径
    if matches!(opts.scan_type, ScanType::Utf8 | ScanType::Utf16) {
        let vt = opts.scan_type.to_val_type().unwrap();
        let val = opts
            .value
            .as_ref()
            .ok_or_else(|| GtError("字符串扫描需要输入搜索文本".into()))?;
        let pattern = val
            .pack(vt)
            .filter(|b| !b.is_empty())
            .ok_or_else(|| GtError("搜索文本不能为空".into()))?;
        return scan_exact_pattern(proc, opts, vt, val, &pattern, cancel, on_progress);
    }

    // 单一整数类型的精确扫描走 memmem SIMD 快速路径
    if opts.condition == Condition::Exact && opts.approx <= 0.0 {
        if let Some(vt) = opts.scan_type.to_val_type() {
            if !vt.is_float() {
                let val = opts
                    .value
                    .as_ref()
                    .ok_or_else(|| GtError("精确扫描需要提供数值".into()))?;
                let pattern = val
                    .pack(vt)
                    .ok_or_else(|| GtError("数值打包失败".into()))?;
                return scan_exact_pattern(proc, opts, vt, val, &pattern, cancel, on_progress);
            }
        }
    }

    let regs = filter_regions(proc, opts.writable_only, false, opts.module_filter);
    let total_bytes: u64 = regs.iter().map(|r| r.size).sum();

    let types: Vec<ValType> = match opts.scan_type {
        ScanType::Auto => vec![ValType::I4, ValType::F4, ValType::F8],
        other => vec![other
            .to_val_type()
            .ok_or_else(|| GtError("不支持的扫描类型".into()))?],
    };

    // Auto 模式下，若用户输入整数如 100 且未显式给 approx，对浮点默认采用 0.5 四舍五入容差
    let auto_float_eps = if opts.scan_type == ScanType::Auto && opts.approx <= 0.0 {
        0.5
    } else if opts.approx > 0.0 {
        opts.approx
    } else if opts.condition == Condition::Approx {
        0.5
    } else {
        0.001
    };

    let mut candidates = Vec::new();
    let mut truncated = false;
    let align = opts.alignment as usize;

    // 针对 Auto 精确扫描同时用整数/浮点检查，单遍流式扫描完成全部类型
    stream_regions(proc, &regs, 7, cancel, |base, data, valid_len, scanned| {
        let first_off = align_offset(base, align);
        let mut off = first_off;
        while off < valid_len {
            if candidates.len() >= MAX_RESULTS {
                truncated = true;
                return false;
            }
            let addr = base + off as u64;
            for &vt in &types {
                let sz = vt.size();
                if off + sz > data.len() {
                    continue;
                }
                if let Some(v) = Val::unpack(vt, &data[off..off + sz]) {
                    let eff_cond = if vt.is_float() && opts.condition == Condition::Exact {
                        if opts.scan_type == ScanType::Auto || opts.approx > 0.0 {
                            Condition::Approx
                        } else {
                            Condition::Exact
                        }
                    } else {
                        opts.condition
                    };
                    let eps = if vt.is_float() {
                        auto_float_eps
                    } else {
                        opts.approx
                    };
                    if eval_condition(
                        eff_cond,
                        &v,
                        None,
                        opts.value.as_ref(),
                        opts.range.as_ref(),
                        eps,
                    ) {
                        candidates.push(ScanCandidate {
                            addr,
                            typecode: vt,
                            val: v.clone(),
                            prev: v,
                        });
                        if candidates.len() >= MAX_RESULTS {
                            truncated = true;
                            return false;
                        }
                    }
                }
            }
            off += align;
        }

        let pct = if total_bytes > 0 {
            ((scanned.saturating_mul(100)) / total_bytes).min(100) as u8
        } else {
            100
        };
        on_progress(ScanProgress {
            active: true,
            phase: "扫描游戏内存".to_string(),
            scanned_bytes: scanned,
            total_bytes,
            found: candidates.len(),
            percent: pct,
        });
        true
    })?;

    Ok(ScanState {
        scan_type: opts.scan_type,
        alignment: opts.alignment,
        writable_only: opts.writable_only,
        candidates,
        truncated,
        round: 1,
    })
}

fn scan_exact_pattern<P>(
    proc: &Process,
    opts: &FirstScanOpts,
    vt: ValType,
    val: &Val,
    pattern: &[u8],
    cancel: &AtomicBool,
    mut on_progress: P,
) -> Result<ScanState>
where
    P: FnMut(ScanProgress),
{
    let regs = filter_regions(proc, opts.writable_only, false, opts.module_filter);
    let total_bytes: u64 = regs.iter().map(|r| r.size).sum();
    let finder = memmem::Finder::new(pattern);
    let overlap = pattern.len().saturating_sub(1);
    let mut candidates = Vec::new();
    let mut truncated = false;

    stream_regions(proc, &regs, overlap, cancel, |base, data, valid_len, scanned| {
        let mut from = 0usize;
        while let Some(pos) = finder.find(&data[from..]) {
            let abs = from + pos;
            if abs >= valid_len {
                break;
            }
            let addr = base + abs as u64;
            if addr % opts.alignment == 0 {
                if candidates.len() >= MAX_RESULTS {
                    truncated = true;
                    return false;
                }
                candidates.push(ScanCandidate {
                    addr,
                    typecode: vt,
                    val: val.clone(),
                    prev: val.clone(),
                });
            }
            from = abs + 1;
            if from >= valid_len {
                break;
            }
        }
        let pct = if total_bytes > 0 {
            ((scanned.saturating_mul(100)) / total_bytes).min(100) as u8
        } else {
            100
        };
        on_progress(ScanProgress {
            active: true,
            phase: "高速精确扫描".to_string(),
            scanned_bytes: scanned,
            total_bytes,
            found: candidates.len(),
            percent: pct,
        });
        true
    })?;

    Ok(ScanState {
        scan_type: opts.scan_type,
        alignment: opts.alignment,
        writable_only: opts.writable_only,
        candidates,
        truncated,
        round: 1,
    })
}

// 再次筛选（按地址连续区间批量 ReadProcessMemory，彻底解决百万候选卡死；同时正确更新 prev 为本轮新值）
pub fn refine<P>(
    proc: &Process,
    state: &ScanState,
    opts: &NextScanOpts,
    cancel: &AtomicBool,
    mut on_progress: P,
) -> Result<ScanState>
where
    P: FnMut(ScanProgress),
{
    if opts.condition == Condition::Between && opts.range.is_none() {
        return Err(GtError("between 条件需要提供范围 [min, max]".into()));
    }

    let total = state.candidates.len();
    let mut out = Vec::with_capacity(total.min(65536));
    let mut batch_buf = vec![0u8; (REFINE_BATCH_SPAN as usize) + 256];

    let mut idx = 0usize;
    while idx < total {
        if cancel.load(AtomicOrdering::Relaxed) {
            return Err(GtError("扫描已取消".into()));
        }

        // 将相邻在 REFINE_BATCH_SPAN 内的候选打包成一次 ReadProcessMemory
        let start_addr = state.candidates[idx].addr;
        let mut end_idx = idx;
        let mut max_end = start_addr + candidate_read_len(&state.candidates[idx]) as u64;

        while end_idx + 1 < total {
            let next_c = &state.candidates[end_idx + 1];
            let next_end = next_c.addr.saturating_add(candidate_read_len(next_c) as u64);
            if next_c.addr >= start_addr && next_end.saturating_sub(start_addr) <= REFINE_BATCH_SPAN {
                max_end = max_end.max(next_end);
                end_idx += 1;
            } else {
                break;
            }
        }

        let span_len = (max_end.saturating_sub(start_addr) as usize).min(batch_buf.len());
        let got = proc.read_into(start_addr, &mut batch_buf[..span_len]);

        for c in &state.candidates[idx..=end_idx] {
            let rel = (c.addr - start_addr) as usize;
            let need = candidate_read_len(c);
            // 若整块批量读因跨空洞截断，则对该条单独回退读一次
            let unpacked = if rel + need <= got {
                Val::unpack(c.typecode, &batch_buf[rel..rel + need])
            } else {
                proc.read_val(c.addr, c.typecode)
            };
            let Some(new_val) = unpacked else {
                continue;
            };

            let eps = if c.typecode.is_float() && opts.approx <= 0.0 && opts.condition == Condition::Approx {
                0.5
            } else {
                opts.approx
            };
            let eff_cond = if c.typecode.is_float() && opts.condition == Condition::Exact && opts.approx > 0.0 {
                Condition::Approx
            } else {
                opts.condition
            };

            if eval_condition(
                eff_cond,
                &new_val,
                Some(&c.prev),
                opts.value.as_ref(),
                opts.range.as_ref(),
                eps,
            ) {
                // 关键修复：将本轮读到的 new_val 写入下一轮的 prev
                out.push(ScanCandidate {
                    addr: c.addr,
                    typecode: c.typecode,
                    val: new_val.clone(),
                    prev: new_val,
                });
            }
        }

        idx = end_idx + 1;
        if idx % 4096 == 0 || idx >= total {
            let pct = if total > 0 {
                ((idx as u64 * 100) / total as u64).min(100) as u8
            } else {
                100
            };
            on_progress(ScanProgress {
                active: true,
                phase: "二次筛选候选地址".to_string(),
                scanned_bytes: idx as u64,
                total_bytes: total as u64,
                found: out.len(),
                percent: pct,
            });
        }
    }

    Ok(ScanState {
        scan_type: state.scan_type,
        alignment: state.alignment,
        writable_only: state.writable_only,
        candidates: out,
        truncated: false,
        round: state.round + 1,
    })
}

fn candidate_read_len(c: &ScanCandidate) -> usize {
    match c.typecode {
        ValType::Utf8 => match &c.prev {
            Val::Str(s) => s.len().max(64).min(256),
            _ => 64,
        },
        ValType::Utf16 => match &c.prev {
            Val::Str(s) => (s.encode_utf16().count() * 2).max(128).min(512),
            _ => 128,
        },
        ValType::Bytes => 16,
        other => other.size(),
    }
}

fn eval_condition(
    cond: Condition,
    cur: &Val,
    old: Option<&Val>,
    target: Option<&Val>,
    range: Option<&(Val, Val)>,
    eps: f64,
) -> bool {
    match cond {
        Condition::Exact => target.map_or(false, |tv| {
            if eps > 0.0 {
                cur.approx_eq(tv, eps)
            } else {
                cur == tv
            }
        }),
        Condition::Approx => target.map_or(false, |tv| cur.approx_eq(tv, eps.max(0.5))),
        Condition::Bigger => target.map_or(false, |tv| cur.cmp_numeric(tv) == Some(Ordering::Greater)),
        Condition::Smaller => target.map_or(false, |tv| cur.cmp_numeric(tv) == Some(Ordering::Less)),
        Condition::Between => range.map_or(false, |(lo, hi)| {
            matches!(cur.cmp_numeric(lo), Some(Ordering::Greater | Ordering::Equal))
                && matches!(cur.cmp_numeric(hi), Some(Ordering::Less | Ordering::Equal))
        }),
        Condition::Increased => old.map_or(false, |o| cur.cmp_numeric(o) == Some(Ordering::Greater)),
        Condition::Decreased => old.map_or(false, |o| cur.cmp_numeric(o) == Some(Ordering::Less)),
        Condition::Changed => old.map_or(false, |o| cur != o),
        Condition::Unchanged => old.map_or(false, |o| cur == o),
        Condition::Unknown => true,
    }
}

fn align_offset(base: u64, align: usize) -> usize {
    let rem = (base % align as u64) as usize;
    if rem == 0 {
        0
    } else {
        align - rem
    }
}

// 解析 AOB 特征码："48 8B ?? 89" -> Vec<Option<u8>>
pub fn parse_aob(pattern: &str) -> Result<Vec<Option<u8>>> {
    let mut toks = Vec::new();
    for tk in pattern.replace(',', " ").split_whitespace() {
        if tk == "??" || tk == "?" || tk == "*" {
            toks.push(None);
        } else {
            let clean = tk.strip_prefix("0x").or_else(|| tk.strip_prefix("0X")).unwrap_or(tk);
            let b = u8::from_str_radix(clean, 16)
                .map_err(|_| GtError(format!("特征码字节 {tk} 不合法")))?;
            toks.push(Some(b));
        }
    }
    if toks.is_empty() {
        return Err(GtError("特征码不能为空".into()));
    }
    Ok(toks)
}

fn aob_match(data: &[u8], toks: &[Option<u8>]) -> bool {
    toks.iter()
        .zip(data.iter())
        .all(|(t, b)| t.map_or(true, |expected| expected == *b))
}

// AOB 特征码流式扫描（修复边界索引 Bug、强制限制 MAX_RESULTS、支持模块与可执行段限定）
pub fn scan_aob(
    proc: &Process,
    pattern: &str,
    alignment: u64,
    writable_only: bool,
    executable_only: bool,
    module_filter: Option<(u64, u64)>,
    cancel: &AtomicBool,
) -> Result<Vec<u64>> {
    if alignment == 0 {
        return Err(GtError("对齐字节 alignment 不能为 0".into()));
    }
    let toks = parse_aob(pattern)?;
    let plen = toks.len();

    let mut best = (0usize, 0usize);
    let mut i = 0usize;
    while i < toks.len() {
        if toks[i].is_some() {
            let s = i;
            while i < toks.len() && toks[i].is_some() {
                i += 1;
            }
            if i - s > best.1 {
                best = (s, i - s);
            }
        } else {
            i += 1;
        }
    }
    let lit_start = best.0;
    let literal: Vec<u8> = toks[lit_start..lit_start + best.1]
        .iter()
        .map(|t| t.unwrap())
        .collect();
    let finder = (!literal.is_empty()).then(|| memmem::Finder::new(&literal));

    let regs = filter_regions(proc, writable_only, executable_only, module_filter);
    let mut out = Vec::new();

    stream_regions(proc, &regs, plen.saturating_sub(1), cancel, |base, data, valid_len, _| {
        if data.len() < plen {
            return true;
        }
        if let Some(ref f) = finder {
            let mut from = 0usize;
            while let Some(pos) = f.find(&data[from..]) {
                let abs = from + pos;
                if abs >= lit_start {
                    let win = abs - lit_start;
                    if win < valid_len && win + plen <= data.len() && aob_match(&data[win..win + plen], &toks) {
                        let addr = base + win as u64;
                        if addr % alignment == 0 {
                            out.push(addr);
                            if out.len() >= MAX_RESULTS {
                                return false;
                            }
                        }
                    }
                }
                from = abs + 1;
                if from + literal.len() > data.len() {
                    break;
                }
            }
        } else {
            // 全通配特征码受 MAX_RESULTS 严格约束
            let max_off = valid_len.min(data.len() - plen + 1);
            for off in 0..max_off {
                let addr = base + off as u64;
                if addr % alignment == 0 && aob_match(&data[off..off + plen], &toks) {
                    out.push(addr);
                    if out.len() >= MAX_RESULTS {
                        return false;
                    }
                }
            }
        }
        true
    })?;

    Ok(out)
}

// 查找 .NET UTF-16 字符串对象（修正空串与低地址下溢保护）
pub fn first_scan_utf16_string(proc: &Process, text: &str, cancel: &AtomicBool) -> Result<Vec<u64>> {
    let pat: Vec<u16> = text.encode_utf16().collect();
    if pat.is_empty() {
        return Err(GtError("搜索字符串不能为空".into()));
    }
    let pat_bytes: Vec<u8> = pat.iter().flat_map(|u| u.to_le_bytes()).collect();
    let finder = memmem::Finder::new(&pat_bytes);
    let regs = proc.regions(true, false);
    let mut out = Vec::new();

    stream_regions(proc, &regs, pat_bytes.len().saturating_sub(1), cancel, |base, data, valid_len, _| {
        let mut from = 0usize;
        while let Some(pos) = finder.find(&data[from..]) {
            let abs = from + pos;
            if abs >= valid_len {
                break;
            }
            let char_addr = base + abs as u64;
            if let Some(obj) = char_addr.checked_sub(0x14) {
                if obj % 8 == 0 && obj >= base {
                    let hdr = proc.read(obj + 0x10, 4);
                    if hdr.len() == 4 {
                        let slen = i32::from_le_bytes(hdr[..4].try_into().unwrap());
                        if slen == pat.len() as i32 {
                            out.push(obj);
                            if out.len() >= 10_000 {
                                return false;
                            }
                        }
                    }
                }
            }
            from = abs + 1;
            if from >= valid_len {
                break;
            }
        }
        true
    })?;

    Ok(out)
}

// 全可写内存搜 8 字节指针值引用位置
pub fn find_refs_qword(proc: &Process, value: u64, cancel: &AtomicBool) -> Result<Vec<u64>> {
    let opts = FirstScanOpts {
        scan_type: ScanType::U8,
        condition: Condition::Exact,
        value: Some(Val::U(value)),
        range: None,
        approx: 0.0,
        alignment: 8,
        writable_only: true,
        module_filter: None,
    };
    let st = first_scan(proc, &opts, cancel, |_| {})?;
    Ok(st.candidates.into_iter().map(|c| c.addr).collect())
}

// 供前端/CLI 展示的单条扫描结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResultRow {
    pub addr: String,
    pub typecode: ValType,
    pub value: String,
    pub prev: String,
    pub changed: bool,
}

pub fn format_results(proc: &Process, state: &ScanState, limit: usize, live_refresh: bool) -> Vec<ScanResultRow> {
    let cap = limit.min(state.candidates.len());
    let mut rows = Vec::with_capacity(cap);
    for c in state.candidates.iter().take(cap) {
        let cur = if live_refresh {
            proc.read_val(c.addr, c.typecode).unwrap_or_else(|| c.val.clone())
        } else {
            c.val.clone()
        };
        let changed = cur != c.prev;
        rows.push(ScanResultRow {
            addr: format_addr(c.addr),
            typecode: c.typecode,
            value: cur.to_display(),
            prev: c.prev.to_display(),
            changed,
        });
    }
    rows
}
