//! 单一真源引擎状态机：统一托管进程、扫描(含 Undo 与未知初值快照)、作弊表、补丁、设置与操作日志。
//! GUI 与 gt-ctl.exe 共享同一 Engine 实例，任何变更都会产出一致的快照供前端实时同步。

use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::engines::detect::{detect_engine, EngineDetection};
use crate::freezer::{FreezeEntry, FreezeTarget, Freezer};
use crate::inspector::{peek_memory, PeekResult, PeekSnapshot};
use crate::memory::{
    format_addr, list_processes, parse_addr_str, GtError, ModuleInfo, Process, ProcessInfo, Result,
    Val, ValType,
};
use crate::pack::{
    app_data_dir, atomic_write, export_pack, import_pack, load_profile, save_profile, CheatItem,
    CheatKind, GtPack, PackMeta, PACK_SCHEMA,
};
use crate::patcher::{apply_patch, restore_patch, CodePatch};
use crate::pointer::{resolve_chain, PointerChain};
use crate::scanner::{
    self, Condition, FirstScanOpts, NextScanOpts, ScanProgress, ScanResultRow, ScanState, ScanType,
    UnknownSnapshot,
};

const MAX_UNDO_HISTORY: usize = 5;
const MAX_UNDO_CANDIDATES: usize = 500_000;
const MAX_ACTIVITY_LOG: usize = 60;

static NEXT_ITEM_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_id(prefix: &str) -> String {
    let seq = NEXT_ITEM_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{seq}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub freeze_interval_ms: u64,
    pub auto_restore_patches_on_exit: bool,
    pub auto_resume_on_exit: bool,
    pub beginner_mode: bool,
    pub cli_enabled: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            freeze_interval_ms: 50,
            auto_restore_patches_on_exit: true,
            auto_resume_on_exit: true,
            beginner_mode: true,
            cli_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub time: String,
    pub source: String,
    pub message: String,
}

pub enum ActiveScan {
    Candidates(Arc<ScanState>),
    Unknown(Arc<UnknownSnapshot>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSummary {
    pub mode: String,
    pub scan_type: ScanType,
    pub count: usize,
    pub round: u32,
    pub truncated: bool,
    pub can_undo: bool,
    pub snapshot_bytes: u64,
    pub rows: Vec<ScanResultRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSnapshot {
    pub version: String,
    pub attached: bool,
    pub pid: Option<u32>,
    pub process_name: Option<String>,
    pub window_title: Option<String>,
    pub arch: Option<String>,
    pub readonly: bool,
    pub suspended: bool,
    pub engine_hint: Option<EngineDetection>,
    pub module_count: usize,
    pub frozen_count: usize,
    pub active_patch_count: usize,
    pub scan: Option<ScanSummary>,
    pub scan_progress: ScanProgress,
    pub cheats: Vec<CheatItem>,
    pub patches: Vec<CodePatch>,
    pub settings: AppSettings,
    pub recent_logs: Vec<ActivityEntry>,
}

pub struct Engine {
    pub proc: Option<Arc<Process>>,
    pub modules: Vec<ModuleInfo>,
    pub engine_hint: Option<EngineDetection>,
    pub active_scan: Option<ActiveScan>,
    pub scan_history: Vec<Arc<ScanState>>,
    pub scan_progress: ScanProgress,
    pub scan_cancel: Arc<AtomicBool>,
    pub cheats: Vec<CheatItem>,
    pub patches: Vec<CodePatch>,
    pub freezer: Option<Freezer>,
    pub settings: AppSettings,
    pub last_peek: Option<PeekSnapshot>,
    pub logs: VecDeque<ActivityEntry>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Self {
        let settings = load_settings();
        Self {
            proc: None,
            modules: Vec::new(),
            engine_hint: None,
            active_scan: None,
            scan_history: Vec::new(),
            scan_progress: ScanProgress::default(),
            scan_cancel: Arc::new(AtomicBool::new(false)),
            cheats: Vec::new(),
            patches: Vec::new(),
            freezer: None,
            settings,
            last_peek: None,
            logs: VecDeque::new(),
        }
    }

    pub fn push_log(&mut self, source: &str, message: impl Into<String>) {
        let entry = ActivityEntry {
            time: Local::now().format("%H:%M:%S").to_string(),
            source: source.to_string(),
            message: message.into(),
        };
        self.logs.push_front(entry);
        while self.logs.len() > MAX_ACTIVITY_LOG {
            self.logs.pop_back();
        }
    }

    // 探活检查：若目标进程已退出则自动安全断开，避免僵尸句柄与冻结线程空转
    pub fn check_process_alive(&mut self) -> bool {
        let dead = match (&self.proc, &self.freezer) {
            (Some(p), Some(f)) => !f.is_target_alive() || !p.is_alive(),
            (Some(p), None) => !p.is_alive(),
            _ => false,
        };
        if dead {
            let name = self
                .proc
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_default();
            self.force_clear_attached();
            self.push_log("system", format!("目标游戏 {name} 已退出，已自动断开附加"));
            return false;
        }
        self.proc.is_some()
    }

    pub fn require_proc(&self) -> Result<Arc<Process>> {
        self.proc
            .clone()
            .ok_or_else(|| GtError("尚未附加游戏进程，请先选择并附加一个单机游戏".into()))
    }

    // 按 PID 或进程名/窗口标题关键词附加进程
    pub fn attach_by_pid_or_query(&mut self, pid: Option<u32>, query: Option<&str>, source: &str) -> Result<EngineSnapshot> {
        let procs = list_processes()?;
        let target: ProcessInfo = if let Some(target_pid) = pid {
            procs
                .into_iter()
                .find(|p| p.pid == target_pid)
                .unwrap_or(ProcessInfo {
                    pid: target_pid,
                    name: format!("pid_{target_pid}"),
                    window_title: None,
                    exe_path: None,
                    is_wow64: None,
                    anticheat: None,
                })
        } else if let Some(q) = query.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let ql = q.to_ascii_lowercase();
            // 优先精确匹配进程名，其次子串匹配进程名或窗口标题
            procs
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(q))
                .or_else(|| {
                    procs.iter().find(|p| {
                        p.name.to_ascii_lowercase().contains(&ql)
                            || p.window_title
                                .as_deref()
                                .map_or(false, |t| t.to_ascii_lowercase().contains(&ql))
                    })
                })
                .cloned()
                .ok_or_else(|| GtError(format!("未找到匹配 '{q}' 的运行中进程")))?
        } else {
            return Err(GtError("需要提供 pid 或进程名关键词".into()));
        };

        // 先安全断开旧进程（还原补丁、恢复暂停）
        if self.proc.is_some() {
            let _ = self.detach(source);
        }

        let p = Process::open(target.pid, &target.name, target.window_title.clone())?;
        let arc = Arc::new(p);
        let mods = arc.modules().unwrap_or_default();
        let hint = detect_engine(&arc, &mods);

        let mut fz = Freezer::new(arc.clone(), mods.clone(), self.settings.freeze_interval_ms);
        fz.start();

        self.proc = Some(arc.clone());
        self.modules = mods;
        self.engine_hint = Some(hint.clone());
        self.freezer = Some(fz);
        self.active_scan = None;
        self.scan_history.clear();
        self.last_peek = None;
        self.cheats.clear();
        self.patches.clear();

        // 自动载入该游戏上次保存的配置（但补丁和冻结默认按安全策略同步状态）
        if let Some(saved) = load_profile(&arc.name) {
            let loaded_cheats = saved.cheats.len();
            let loaded_patches = saved.patches.len();
            self.cheats = saved.cheats;
            self.patches = saved.patches;
            // 载入条目默认不自动开启冻结，避免重开游戏旧绝对地址误写；指针链项由用户一键启用
            for c in &mut self.cheats {
                c.frozen = false;
            }
            self.refresh_cheats_live();
            self.push_log(
                source,
                format!(
                    "已附加 {} (PID {}) [{}]，并载入历史配置（{} 条数值，{} 条补丁）",
                    arc.name, arc.pid, hint.label, loaded_cheats, loaded_patches
                ),
            );
        } else {
            self.push_log(
                source,
                format!("已附加 {} (PID {}) [{}]", arc.name, arc.pid, hint.label),
            );
        }

        Ok(self.snapshot(false))
    }

    pub fn detach(&mut self, source: &str) -> Result<EngineSnapshot> {
        if let Some(ref proc) = self.proc {
            let name = proc.name.clone();
            if self.settings.auto_restore_patches_on_exit && proc.is_alive() {
                for patch in &mut self.patches {
                    if patch.enabled {
                        let _ = restore_patch(proc, patch);
                    }
                }
            }
            if self.settings.auto_resume_on_exit && proc.is_suspended() {
                let _ = proc.resume();
            }
            self.force_clear_attached();
            self.push_log(source, format!("已安全断开进程 {name}"));
        }
        Ok(self.snapshot(false))
    }

    fn force_clear_attached(&mut self) {
        self.freezer = None;
        self.proc = None;
        self.modules.clear();
        self.engine_hint = None;
        self.active_scan = None;
        self.scan_history.clear();
        self.last_peek = None;
        self.cheats.clear();
        self.patches.clear();
        self.scan_progress = ScanProgress::default();
    }

    pub fn pause_target(&mut self, source: &str) -> Result<EngineSnapshot> {
        let proc = self.require_proc()?;
        proc.suspend()?;
        self.push_log(source, format!("已暂停游戏进程 {}", proc.name));
        Ok(self.snapshot(false))
    }

    pub fn resume_target(&mut self, source: &str) -> Result<EngineSnapshot> {
        let proc = self.require_proc()?;
        proc.resume()?;
        self.push_log(source, format!("已恢复游戏进程 {}", proc.name));
        Ok(self.snapshot(false))
    }

    pub fn set_active_scan_candidates(&mut self, state: ScanState, push_prev_undo: bool, source: &str) {
        if push_prev_undo {
            if let Some(ActiveScan::Candidates(prev)) = self.active_scan.take() {
                if prev.candidates.len() <= MAX_UNDO_CANDIDATES {
                    self.scan_history.push(prev);
                    while self.scan_history.len() > MAX_UNDO_HISTORY {
                        self.scan_history.remove(0);
                    }
                }
            }
        } else {
            self.scan_history.clear();
        }
        let count = state.len();
        let round = state.round;
        self.active_scan = Some(ActiveScan::Candidates(Arc::new(state)));
        self.scan_progress.active = false;
        self.push_log(source, format!("第 {round} 轮扫描完成：剩余 {count} 个候选地址"));
    }

    pub fn set_active_scan_unknown(&mut self, snap: UnknownSnapshot, source: &str) {
        self.scan_history.clear();
        let mb = snap.total_bytes as f64 / (1024.0 * 1024.0);
        self.active_scan = Some(ActiveScan::Unknown(Arc::new(snap)));
        self.scan_progress.active = false;
        self.push_log(
            source,
            format!("未知初始值快照已建立（{mb:.1} MB），请在游戏内变动数值后执行下一轮筛选"),
        );
    }

    pub fn undo_scan(&mut self, source: &str) -> Result<EngineSnapshot> {
        let prev = self
            .scan_history
            .pop()
            .ok_or_else(|| GtError("没有可撤销的上一轮扫描记录".into()))?;
        let count = prev.len();
        let round = prev.round;
        self.active_scan = Some(ActiveScan::Candidates(prev));
        self.push_log(source, format!("已撤销扫描，回到第 {round} 轮（{count} 条候选）"));
        Ok(self.snapshot(false))
    }

    pub fn reset_scan(&mut self, source: &str) -> EngineSnapshot {
        self.active_scan = None;
        self.scan_history.clear();
        self.scan_progress = ScanProgress::default();
        self.push_log(source, "已清空当前扫描状态");
        self.snapshot(false)
    }

    // 解析某条作弊项的实时内存地址（支持固定地址与多级指针链）
    pub fn resolve_cheat_addr(&self, item: &CheatItem) -> Option<u64> {
        let proc = self.proc.as_ref()?;
        match item.kind {
            CheatKind::Address => item.parsed_addr(),
            CheatKind::Pointer => item
                .pointer
                .as_ref()
                .and_then(|chain| resolve_chain(proc, &self.modules, chain)),
        }
    }

    // 刷新所有作弊表条目的当前实时数值与变化标记
    pub fn refresh_cheats_live(&mut self) {
        let Some(proc) = self.proc.clone() else {
            return;
        };
        let mods = self.modules.clone();
        for item in &mut self.cheats {
            let addr = match item.kind {
                CheatKind::Address => item.parsed_addr(),
                CheatKind::Pointer => item
                    .pointer
                    .as_ref()
                    .and_then(|chain| resolve_chain(&proc, &mods, chain)),
            };
            item.resolved_addr = addr.map(format_addr);
            if let Some(a) = addr {
                if let Some(v) = proc.read_val(a, item.typecode) {
                    let disp = v.to_display();
                    item.changed = item.value.as_deref().map_or(false, |old| old != disp);
                    if item.original_value.is_none() {
                        item.original_value = Some(disp.clone());
                    }
                    item.value = Some(disp);
                } else {
                    item.changed = false;
                }
            }
        }
    }

    // 添加地址或指针链到作弊表
    pub fn add_cheat(
        &mut self,
        name: String,
        addr: Option<String>,
        pointer: Option<PointerChain>,
        typecode: ValType,
        freeze: bool,
        hotkey: Option<String>,
        source: &str,
    ) -> Result<CheatItem> {
        let proc = self.require_proc()?;
        let (kind, clean_addr) = if pointer.is_some() {
            (CheatKind::Pointer, None)
        } else {
            let a = addr
                .as_deref()
                .and_then(parse_addr_str)
                .ok_or_else(|| GtError("需要有效地址（如 0x1A2B3C）或指针链".into()))?;
            (CheatKind::Address, Some(format_addr(a)))
        };

        // 避免重复添加同一地址或同一指针链
        if let Some(existing) = self.cheats.iter().find(|c| {
            (c.addr.is_some() && c.addr == clean_addr && c.typecode == typecode)
                || (c.pointer.is_some() && c.pointer == pointer && c.typecode == typecode)
        }) {
            return Ok(existing.clone());
        }

        let resolved = match &kind {
            CheatKind::Address => clean_addr.as_deref().and_then(parse_addr_str),
            CheatKind::Pointer => pointer
                .as_ref()
                .and_then(|ch| resolve_chain(&proc, &self.modules, ch)),
        };
        let cur_val = resolved.and_then(|a| proc.read_val(a, typecode));
        let cur_str = cur_val.as_ref().map(|v| v.to_display());

        let label = if name.trim().is_empty() {
            match &pointer {
                Some(ch) => ch.display_expr(),
                None => clean_addr.clone().unwrap_or_else(|| "未命名".into()),
            }
        } else {
            name.trim().to_string()
        };

        let item = CheatItem {
            id: next_id("cheat"),
            name: label.clone(),
            kind,
            addr: clean_addr,
            pointer,
            typecode,
            value: cur_str.clone(),
            original_value: cur_str.clone(),
            freeze_value: cur_str,
            frozen: false,
            hotkey: hotkey.filter(|h| !h.trim().is_empty()),
            resolved_addr: resolved.map(format_addr),
            changed: false,
        };
        let id = item.id.clone();
        self.cheats.push(item);

        if freeze {
            self.set_cheat_frozen(&id, true, None, source)?;
        } else {
            self.push_log(source, format!("已加入作弊表：{label}"));
        }

        Ok(self.cheats.iter().find(|c| c.id == id).unwrap().clone())
    }

    // 修改作弊表某一项的数值（记录原值、同步更新冻结目标）
    pub fn set_cheat_value(&mut self, id: &str, new_val_str: &str, source: &str) -> Result<CheatItem> {
        let proc = self.require_proc()?;
        let idx = self
            .cheats
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| GtError(format!("作弊项不存在: {id}")))?;

        let typecode = self.cheats[idx].typecode;
        let parsed = Val::from_str(typecode, new_val_str)?;
        let addr = self
            .resolve_cheat_addr(&self.cheats[idx])
            .ok_or_else(|| GtError("无法解析该作弊项的当前内存地址（指针可能未初始化）".into()))?;

        if self.cheats[idx].original_value.is_none() {
            if let Some(old) = proc.read_val(addr, typecode) {
                self.cheats[idx].original_value = Some(old.to_display());
            }
        }

        if !proc.write_val(addr, typecode, &parsed) {
            return Err(GtError(format!(
                "写入 {} 失败（目标内存不可写或需要管理员权限）",
                format_addr(addr)
            )));
        }

        let disp = parsed.to_display();
        self.cheats[idx].value = Some(disp.clone());
        self.cheats[idx].freeze_value = Some(disp.clone());

        if self.cheats[idx].frozen {
            self.sync_freezer_item(idx);
        }
        let cname = self.cheats[idx].name.clone();
        self.push_log(source, format!("已修改「{cname}」为 {disp}"));
        Ok(self.cheats[idx].clone())
    }

    // 一键还原作弊项到修改前原值
    pub fn undo_cheat_value(&mut self, id: &str, source: &str) -> Result<CheatItem> {
        let orig = self
            .cheats
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.original_value.clone())
            .ok_or_else(|| GtError("该条目未记录原始值，无法一键还原".into()))?;
        self.set_cheat_frozen(id, false, None, source)?;
        self.set_cheat_value(id, &orig, source)
    }

    // 开启或关闭冻结
    pub fn set_cheat_frozen(
        &mut self,
        id: &str,
        frozen: bool,
        override_val: Option<&str>,
        source: &str,
    ) -> Result<CheatItem> {
        let proc = self.require_proc()?;
        let idx = self
            .cheats
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| GtError(format!("作弊项不存在: {id}")))?;

        if !frozen {
            self.cheats[idx].frozen = false;
            if let Some(ref fz) = self.freezer {
                fz.remove(id);
            }
            let cname = self.cheats[idx].name.clone();
            self.push_log(source, format!("已解锁「{cname}」"));
            return Ok(self.cheats[idx].clone());
        }

        let typecode = self.cheats[idx].typecode;
        let target_val = if let Some(ov) = override_val {
            let v = Val::from_str(typecode, ov)?;
            self.cheats[idx].freeze_value = Some(v.to_display());
            v
        } else if let Some(addr) = self.resolve_cheat_addr(&self.cheats[idx]) {
            if let Some(cur) = proc.read_val(addr, typecode) {
                let d = cur.to_display();
                self.cheats[idx].value = Some(d.clone());
                self.cheats[idx].freeze_value = Some(d);
                cur
            } else {
                self.cheats[idx]
                    .parsed_freeze_val()
                    .ok_or_else(|| GtError("读取当前值失败，请手动指定锁定值".into()))?
            }
        } else {
            self.cheats[idx]
                .parsed_freeze_val()
                .ok_or_else(|| GtError("无法解析指针地址且未指定锁定值".into()))?
        };

        // 立刻写一次再交给后台冻结线程
        if let Some(addr) = self.resolve_cheat_addr(&self.cheats[idx]) {
            let _ = proc.write_val(addr, typecode, &target_val);
        }
        self.cheats[idx].frozen = true;
        self.sync_freezer_item(idx);
        let cname = self.cheats[idx].name.clone();
        self.push_log(
            source,
            format!("已锁定「{cname}」= {}", target_val.to_display()),
        );
        Ok(self.cheats[idx].clone())
    }

    pub fn update_cheat_meta(
        &mut self,
        id: &str,
        name: Option<String>,
        hotkey: Option<Option<String>>,
        source: &str,
    ) -> Result<CheatItem> {
        let item = self
            .cheats
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| GtError(format!("作弊项不存在: {id}")))?;
        if let Some(n) = name {
            item.name = n.trim().to_string();
        }
        if let Some(hk) = hotkey {
            item.hotkey = hk.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        }
        let cloned = item.clone();
        self.push_log(source, format!("已更新作弊项「{}」", cloned.name));
        Ok(cloned)
    }

    pub fn remove_cheat(&mut self, id: &str, source: &str) -> Result<()> {
        if let Some(ref fz) = self.freezer {
            fz.remove(id);
        }
        if let Some(pos) = self.cheats.iter().position(|c| c.id == id) {
            let removed = self.cheats.remove(pos);
            self.push_log(source, format!("已移除作弊项「{}」", removed.name));
            Ok(())
        } else {
            Err(GtError(format!("作弊项不存在: {id}")))
        }
    }

    fn sync_freezer_item(&self, idx: usize) {
        let Some(ref fz) = self.freezer else {
            return;
        };
        let item = &self.cheats[idx];
        let Some(val) = item.parsed_freeze_val() else {
            return;
        };
        let target = match item.kind {
            CheatKind::Address => match item.parsed_addr() {
                Some(a) => FreezeTarget::Addr(a),
                None => return,
            },
            CheatKind::Pointer => match item.pointer.clone() {
                Some(ch) => FreezeTarget::Pointer(ch),
                None => return,
            },
        };
        fz.set(FreezeEntry {
            id: item.id.clone(),
            target,
            typecode: item.typecode,
            value: val,
        });
    }

    // 添加并可选立即启用 AOB 代码补丁
    pub fn add_patch(
        &mut self,
        name: String,
        module: Option<String>,
        pattern: String,
        patch_offset: i64,
        expected_bytes: Option<String>,
        patch_bytes: String,
        enable_now: bool,
        hotkey: Option<String>,
        source: &str,
    ) -> Result<CodePatch> {
        crate::scanner::parse_aob(&pattern)?;
        crate::memory::parse_hex_bytes(&patch_bytes)?;
        let mut patch = CodePatch {
            id: next_id("patch"),
            name: if name.trim().is_empty() {
                "代码补丁".to_string()
            } else {
                name.trim().to_string()
            },
            module: module.filter(|s| !s.trim().is_empty()),
            pattern: pattern.trim().to_string(),
            patch_offset,
            resolved_addr: None,
            expected_bytes: expected_bytes.filter(|s| !s.trim().is_empty()),
            patch_bytes: patch_bytes.trim().to_string(),
            original_bytes: None,
            enabled: false,
            hotkey: hotkey.filter(|s| !s.trim().is_empty()),
        };
        if enable_now {
            let proc = self.require_proc()?;
            apply_patch(&proc, &self.modules, &mut patch, &self.scan_cancel)?;
        }
        let cloned = patch.clone();
        self.patches.push(patch);
        self.push_log(
            source,
            format!(
                "已添加代码补丁「{}」({})",
                cloned.name,
                if cloned.enabled { "已生效" } else { "待启用" }
            ),
        );
        Ok(cloned)
    }

    pub fn toggle_patch(&mut self, id: &str, enable: bool, source: &str) -> Result<CodePatch> {
        let proc = self.require_proc()?;
        let mods = self.modules.clone();
        let cancel = self.scan_cancel.clone();
        let idx = self
            .patches
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| GtError(format!("代码补丁不存在: {id}")))?;
        if enable {
            apply_patch(&proc, &mods, &mut self.patches[idx], &cancel)?;
        } else {
            restore_patch(&proc, &mut self.patches[idx])?;
        }
        let cloned = self.patches[idx].clone();
        self.push_log(
            source,
            format!(
                "代码补丁「{}」已{}",
                cloned.name,
                if cloned.enabled { "启用" } else { "还原" }
            ),
        );
        Ok(cloned)
    }

    pub fn restore_all_patches(&mut self, source: &str) -> Result<usize> {
        let proc = self.require_proc()?;
        let mut count = 0usize;
        for p in &mut self.patches {
            if p.enabled {
                restore_patch(&proc, p)?;
                count += 1;
            }
        }
        self.push_log(source, format!("已一键还原 {count} 项代码补丁"));
        Ok(count)
    }

    pub fn remove_patch(&mut self, id: &str, source: &str) -> Result<()> {
        if let Some(pos) = self.patches.iter().position(|p| p.id == id) {
            if self.patches[pos].enabled {
                if let Ok(proc) = self.require_proc() {
                    let _ = restore_patch(&proc, &mut self.patches[pos]);
                }
            }
            let removed = self.patches.remove(pos);
            self.push_log(source, format!("已删除代码补丁「{}」", removed.name));
            Ok(())
        } else {
            Err(GtError(format!("代码补丁不存在: {id}")))
        }
    }

    // 邻近内存窥视（同时记录快照用于下次高亮跳动项）
    pub fn peek(&mut self, addr: u64, before: usize, after: usize) -> Result<PeekResult> {
        let proc = self.require_proc()?;
        let (res, snap) = peek_memory(&proc, addr, before, after, self.last_peek.as_ref())?;
        self.last_peek = Some(snap);
        Ok(res)
    }

    // 构造当前游戏的 .gtpack.json 数据包
    pub fn build_pack(&self, notes: Option<String>, author: Option<String>) -> Result<GtPack> {
        let proc = self.require_proc()?;
        Ok(GtPack {
            schema: PACK_SCHEMA.to_string(),
            meta: PackMeta {
                game: proc
                    .window_title
                    .clone()
                    .unwrap_or_else(|| proc.name.clone()),
                process: proc.name.clone(),
                arch: if proc.is_wow64 { "x86" } else { "x64" }.to_string(),
                game_version: String::new(),
                author: author.unwrap_or_else(|| "local".to_string()),
                notes: notes.unwrap_or_else(|| "仅用于单机离线模式".to_string()),
                updated_at: Local::now().to_rfc3339(),
            },
            cheats: self.cheats.clone(),
            patches: self.patches.clone(),
        })
    }

    pub fn save_current_profile(&mut self, source: &str) -> Result<String> {
        let pack = self.build_pack(None, None)?;
        let path = save_profile(&pack)?;
        self.push_log(
            source,
            format!(
                "已保存配置（{} 条数值，{} 条补丁）",
                pack.cheats.len(),
                pack.patches.len()
            ),
        );
        Ok(path.to_string_lossy().to_string())
    }

    pub fn export_current_pack(
        &mut self,
        path: &Path,
        notes: Option<String>,
        author: Option<String>,
        source: &str,
    ) -> Result<String> {
        let pack = self.build_pack(notes, author)?;
        export_pack(&pack, path)?;
        self.push_log(source, format!("已导出安全修改包到 {}", path.display()));
        Ok(path.to_string_lossy().to_string())
    }

    pub fn import_pack_file(&mut self, path: &Path, merge: bool, source: &str) -> Result<EngineSnapshot> {
        let pack = import_pack(path)?;
        if !merge {
            if let Some(ref fz) = self.freezer {
                fz.clear();
            }
            self.cheats.clear();
            self.patches.clear();
        }
        let c_len = pack.cheats.len();
        let p_len = pack.patches.len();
        for mut c in pack.cheats {
            c.id = next_id("cheat");
            c.frozen = false;
            self.cheats.push(c);
        }
        for mut p in pack.patches {
            p.id = next_id("patch");
            p.enabled = false;
            self.patches.push(p);
        }
        self.refresh_cheats_live();
        self.push_log(
            source,
            format!(
                "已导入安全修改包「{}」（{} 条数值，{} 条补丁）",
                pack.meta.game, c_len, p_len
            ),
        );
        Ok(self.snapshot(false))
    }

    pub fn update_settings(&mut self, next: AppSettings, source: &str) -> Result<AppSettings> {
        let mut clamped = next;
        clamped.freeze_interval_ms = clamped.freeze_interval_ms.clamp(10, 2000);
        if let Some(ref fz) = self.freezer {
            fz.set_interval_ms(clamped.freeze_interval_ms);
        }
        save_settings(&clamped)?;
        self.settings = clamped.clone();
        self.push_log(source, "已保存应用设置");
        Ok(clamped)
    }

    pub fn prepare_first_scan_context(&self) -> Result<(Arc<Process>, Vec<ModuleInfo>, Arc<AtomicBool>)> {
        let proc = self.require_proc()?;
        self.scan_cancel.store(false, Ordering::SeqCst);
        Ok((proc, self.modules.clone(), self.scan_cancel.clone()))
    }

    pub fn resolve_module_filter(&self, module_name: Option<&str>) -> Result<Option<(u64, u64)>> {
        let Some(name) = module_name.map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let m = self
            .modules
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| GtError(format!("未找到模块: {name}")))?;
        Ok(Some((m.base, m.size)))
    }

    // 打包完整状态快照（供 GUI 实时同步与 gt-ctl status 展示）
    pub fn snapshot(&self, live_scan_refresh: bool) -> EngineSnapshot {
        let scan_summary = match &self.active_scan {
            Some(ActiveScan::Candidates(st)) => {
                let rows = if let Some(ref proc) = self.proc {
                    scanner::format_results(proc, st, 200, live_scan_refresh)
                } else {
                    Vec::new()
                };
                Some(ScanSummary {
                    mode: "candidates".to_string(),
                    scan_type: st.scan_type,
                    count: st.len(),
                    round: st.round,
                    truncated: st.truncated,
                    can_undo: !self.scan_history.is_empty(),
                    snapshot_bytes: 0,
                    rows,
                })
            }
            Some(ActiveScan::Unknown(snap)) => Some(ScanSummary {
                mode: "unknown_snapshot".to_string(),
                scan_type: snap.scan_type,
                count: 0,
                round: 1,
                truncated: false,
                can_undo: false,
                snapshot_bytes: snap.total_bytes,
                rows: Vec::new(),
            }),
            None => None,
        };

        EngineSnapshot {
            version: env!("CARGO_PKG_VERSION").to_string(),
            attached: self.proc.is_some(),
            pid: self.proc.as_ref().map(|p| p.pid),
            process_name: self.proc.as_ref().map(|p| p.name.clone()),
            window_title: self.proc.as_ref().and_then(|p| p.window_title.clone()),
            arch: self
                .proc
                .as_ref()
                .map(|p| if p.is_wow64 { "x86" } else { "x64" }.to_string()),
            readonly: self.proc.as_ref().map_or(false, |p| p.readonly),
            suspended: self.proc.as_ref().map_or(false, |p| p.is_suspended()),
            engine_hint: self.engine_hint.clone(),
            module_count: self.modules.len(),
            frozen_count: self.freezer.as_ref().map_or(0, |f| f.count()),
            active_patch_count: self.patches.iter().filter(|p| p.enabled).count(),
            scan: scan_summary,
            scan_progress: self.scan_progress.clone(),
            cheats: self.cheats.clone(),
            patches: self.patches.clone(),
            settings: self.settings.clone(),
            recent_logs: self.logs.iter().take(20).cloned().collect(),
        }
    }

    // 便捷方法：同步执行完整首扫（供集成测试与同步调用场景）
    pub fn run_first_scan_sync(&mut self, opts: FirstScanOpts, source: &str) -> Result<EngineSnapshot> {
        let proc = self.require_proc()?;
        self.scan_cancel.store(false, Ordering::SeqCst);
        if opts.condition == Condition::Unknown {
            let snap = scanner::first_scan_unknown(
                &proc,
                opts.scan_type,
                opts.alignment,
                opts.writable_only,
                opts.module_filter,
                &self.scan_cancel,
                |_| {},
            )?;
            self.set_active_scan_unknown(snap, source);
        } else {
            let st = scanner::first_scan(&proc, &opts, &self.scan_cancel, |_| {})?;
            self.set_active_scan_candidates(st, false, source);
        }
        Ok(self.snapshot(false))
    }

    // 便捷方法：同步执行复扫（自动识别是从未知初值快照还是常规候选列表继续）
    pub fn run_next_scan_sync(&mut self, opts: NextScanOpts, source: &str) -> Result<EngineSnapshot> {
        let proc = self.require_proc()?;
        self.scan_cancel.store(false, Ordering::SeqCst);
        let cancel = self.scan_cancel.clone();
        match &self.active_scan {
            Some(ActiveScan::Unknown(snap)) => {
                let st = scanner::refine_from_unknown(&proc, snap, &opts, &cancel, |_| {})?;
                self.set_active_scan_candidates(st, false, source);
                Ok(self.snapshot(false))
            }
            Some(ActiveScan::Candidates(cur)) => {
                let st = scanner::refine(&proc, cur, &opts, &cancel, |_| {})?;
                self.set_active_scan_candidates(st, true, source);
                Ok(self.snapshot(false))
            }
            None => Err(GtError("请先执行首次扫描".into())),
        }
    }
}

fn settings_path() -> std::path::PathBuf {
    app_data_dir().join("settings.json")
}

fn load_settings() -> AppSettings {
    std::fs::read(settings_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_settings(s: &AppSettings) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(s)
        .map_err(|e| GtError(format!("序列化设置失败: {e}")))?;
    atomic_write(&settings_path(), &bytes)
}
