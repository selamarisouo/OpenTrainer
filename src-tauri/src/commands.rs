//! 异步 Tauri IPC 命令层：所有耗时扫描与文件操作均在 tokio::spawn_blocking 中执行，绝不阻塞界面线程。

use gt_core::engine::{ActiveScan, AppSettings, EngineSnapshot};
use gt_core::engines::naninovel::{self, NvHit};
use gt_core::inspector::PeekResult;
use gt_core::memory::{
    format_addr, list_processes, parse_addr_str, ModuleInfo, ProcessInfo, Val, ValType,
};
use gt_core::pack::CheatItem;
use gt_core::patcher::CodePatch;
use gt_core::pointer::{self, PointerChain, PointerResolveResult};
use gt_core::save_editor::{self, PlayerPrefEntry, SaveBackupInfo, SaveInspectResult};
use gt_core::scanner::{self, Condition, FirstScanOpts, NextScanOpts, ScanResultRow, ScanType};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;

use crate::control::handlers::parse_scan_inputs;
use crate::control::user_runtime_info_path;
use crate::hotkeys;
use crate::state::{emit_state_changed, AppState, HotkeyStatus, UiSnapshot};

#[tauri::command]
pub async fn gt_get_snapshot(state: State<'_, AppState>) -> Result<EngineSnapshot, String> {
    let eng_arc = state.engine.clone();
    tokio::task::spawn_blocking(move || {
        let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.check_process_alive();
        eng.refresh_cheats_live();
        Ok(eng.snapshot(false))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_list_processes(
    windows_only: Option<bool>,
    filter: Option<String>,
) -> Result<Vec<ProcessInfo>, String> {
    tokio::task::spawn_blocking(move || {
        let mut list = list_processes().map_err(|e| e.to_string())?;
        if windows_only.unwrap_or(false) {
            list.retain(|p| p.window_title.is_some());
        }
        if let Some(q) = filter.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()) {
            list.retain(|p| {
                p.name.to_ascii_lowercase().contains(&q)
                    || p.window_title
                        .as_deref()
                        .map_or(false, |t| t.to_ascii_lowercase().contains(&q))
                    || p.pid.to_string() == q
            });
        }
        Ok(list)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_attach(
    app: AppHandle,
    state: State<'_, AppState>,
    pid: Option<u32>,
    query: Option<String>,
) -> Result<EngineSnapshot, String> {
    let eng_arc = state.engine.clone();
    let snap = tokio::task::spawn_blocking(move || {
        let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.attach_by_pid_or_query(pid, query.as_deref(), "gui")
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    hotkeys::sync_hotkeys(&app);
    emit_state_changed(&app);
    Ok(snap)
}

#[tauri::command]
pub async fn gt_detach(app: AppHandle, state: State<'_, AppState>) -> Result<EngineSnapshot, String> {
    let eng_arc = state.engine.clone();
    let snap = tokio::task::spawn_blocking(move || {
        let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.detach("gui").map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    hotkeys::sync_hotkeys(&app);
    emit_state_changed(&app);
    Ok(snap)
}

#[tauri::command]
pub async fn gt_pause(app: AppHandle, state: State<'_, AppState>) -> Result<EngineSnapshot, String> {
    let eng_arc = state.engine.clone();
    let snap = tokio::task::spawn_blocking(move || {
        let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.pause_target("gui").map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_state_changed(&app);
    Ok(snap)
}

#[tauri::command]
pub async fn gt_resume(app: AppHandle, state: State<'_, AppState>) -> Result<EngineSnapshot, String> {
    let eng_arc = state.engine.clone();
    let snap = tokio::task::spawn_blocking(move || {
        let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.resume_target("gui").map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_state_changed(&app);
    Ok(snap)
}

#[tauri::command]
pub async fn gt_get_modules(state: State<'_, AppState>) -> Result<Vec<ModuleInfo>, String> {
    let eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
    Ok(eng.modules.clone())
}

#[tauri::command]
pub async fn gt_scan_first(
    app: AppHandle,
    state: State<'_, AppState>,
    payload: Value,
) -> Result<EngineSnapshot, String> {
    let stype_str = payload["type"].as_str().unwrap_or("auto");
    let scan_type = ScanType::from_str(stype_str)
        .ok_or_else(|| format!("不支持的扫描类型: {stype_str}"))?;
    let cond_str = if payload["unknown"].as_bool().unwrap_or(false) {
        "unknown"
    } else {
        payload["condition"].as_str().unwrap_or("exact")
    };
    let cond = Condition::from_str(cond_str)
        .ok_or_else(|| format!("不支持的扫描条件: {cond_str}"))?;
    let approx = payload["approx"].as_f64().unwrap_or(0.0);
    let default_align = scan_type.to_val_type().map_or(4, |v| v.default_alignment());
    let alignment = payload["alignment"].as_u64().unwrap_or(default_align);
    let writable_only = payload["writable_only"].as_bool().unwrap_or(true);
    let module_name = payload["module"].as_str().map(|s| s.to_string());

    let (value, range) = parse_scan_inputs(scan_type, cond, &payload)?;

    let (proc, mod_filter, cancel) = {
        let eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        let (p, _, c) = eng.prepare_first_scan_context().map_err(|e| e.to_string())?;
        let mf = eng
            .resolve_module_filter(module_name.as_deref())
            .map_err(|e| e.to_string())?;
        (p, mf, c)
    };

    let opts = FirstScanOpts {
        scan_type,
        condition: cond,
        value,
        range,
        approx,
        alignment,
        writable_only,
        module_filter: mod_filter,
    };

    let eng_arc = state.engine.clone();
    let app_clone = app.clone();
    tokio::task::spawn_blocking(move || {
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let mut emit_progress = |p: scanner::ScanProgress| {
            if last_emit.elapsed() >= Duration::from_millis(80) || p.percent >= 100 {
                let _ = app_clone.emit("gt-scan-progress", &p);
                last_emit = Instant::now();
            }
        };

        if cond == Condition::Unknown {
            let snap = scanner::first_scan_unknown(
                &proc,
                opts.scan_type,
                opts.alignment,
                opts.writable_only,
                opts.module_filter,
                &cancel,
                &mut emit_progress,
            )
            .map_err(|e| e.to_string())?;
            let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
            eng.set_active_scan_unknown(snap, "gui");
            Ok::<EngineSnapshot, String>(eng.snapshot(false))
        } else {
            let st = scanner::first_scan(&proc, &opts, &cancel, &mut emit_progress)
                .map_err(|e| e.to_string())?;
            let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
            eng.set_active_scan_candidates(st, false, "gui");
            Ok::<EngineSnapshot, String>(eng.snapshot(false))
        }
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(emit_state_changed(&app).unwrap_or_else(|| {
        state.engine.lock().unwrap().snapshot(false)
    }))
}

#[tauri::command]
pub async fn gt_scan_next(
    app: AppHandle,
    state: State<'_, AppState>,
    payload: Value,
) -> Result<EngineSnapshot, String> {
    let cond_str = payload["condition"].as_str().unwrap_or("");
    let cond = Condition::from_str(cond_str)
        .ok_or_else(|| format!("不支持的复扫条件: {cond_str}"))?;
    let approx = payload["approx"].as_f64().unwrap_or(0.0);

    // 零拷贝取出当前 Arc 句柄后立刻释放锁，保证扫描期间界面完全流畅
    enum TaskInput {
        Candidates(std::sync::Arc<scanner::ScanState>),
        Unknown(std::sync::Arc<scanner::UnknownSnapshot>),
    }

    let (proc, cancel, scan_type, input) = {
        let eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        let proc = eng.require_proc().map_err(|e| e.to_string())?;
        eng.scan_cancel.store(false, Ordering::SeqCst);
        let cancel = eng.scan_cancel.clone();
        match &eng.active_scan {
            Some(ActiveScan::Candidates(st)) => (proc, cancel, st.scan_type, TaskInput::Candidates(st.clone())),
            Some(ActiveScan::Unknown(sn)) => (proc, cancel, sn.scan_type, TaskInput::Unknown(sn.clone())),
            None => return Err("请先执行首次扫描".to_string()),
        }
    };

    let (value, range) = parse_scan_inputs(scan_type, cond, &payload)?;
    let opts = NextScanOpts {
        condition: cond,
        value,
        range,
        approx,
    };

    let eng_arc = state.engine.clone();
    let app_clone = app.clone();
    tokio::task::spawn_blocking(move || {
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let mut emit_progress = |p: scanner::ScanProgress| {
            if last_emit.elapsed() >= Duration::from_millis(80) || p.percent >= 100 {
                let _ = app_clone.emit("gt-scan-progress", &p);
                last_emit = Instant::now();
            }
        };

        let next_state = match input {
            TaskInput::Candidates(st) => {
                scanner::refine(&proc, &st, &opts, &cancel, &mut emit_progress)
                    .map_err(|e| e.to_string())?
            }
            TaskInput::Unknown(sn) => {
                scanner::refine_from_unknown(&proc, &sn, &opts, &cancel, &mut emit_progress)
                    .map_err(|e| e.to_string())?
            }
        };

        let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        let push_undo = matches!(eng.active_scan, Some(ActiveScan::Candidates(_)));
        eng.set_active_scan_candidates(next_state, push_undo, "gui");
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(emit_state_changed(&app).unwrap_or_else(|| {
        state.engine.lock().unwrap().snapshot(false)
    }))
}

#[tauri::command]
pub async fn gt_scan_undo(app: AppHandle, state: State<'_, AppState>) -> Result<EngineSnapshot, String> {
    {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.undo_scan("gui").map_err(|e| e.to_string())?;
    }
    Ok(emit_state_changed(&app).unwrap())
}

#[tauri::command]
pub async fn gt_scan_reset(app: AppHandle, state: State<'_, AppState>) -> Result<EngineSnapshot, String> {
    {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.reset_scan("gui");
    }
    Ok(emit_state_changed(&app).unwrap())
}

#[tauri::command]
pub fn gt_scan_cancel(state: State<'_, AppState>) -> Result<(), String> {
    let eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
    eng.scan_cancel.store(true, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub async fn gt_scan_refresh_rows(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<Vec<ScanResultRow>, String> {
    let eng_arc = state.engine.clone();
    let lim = limit.unwrap_or(200).clamp(1, 500);
    tokio::task::spawn_blocking(move || {
        let eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        let Some(ref proc) = eng.proc else {
            return Ok(Vec::new());
        };
        match &eng.active_scan {
            Some(ActiveScan::Candidates(st)) => Ok(scanner::format_results(proc, st, lim, true)),
            _ => Ok(Vec::new()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_scan_aob(
    state: State<'_, AppState>,
    pattern: String,
    module: Option<String>,
    writable_only: Option<bool>,
    executable_only: Option<bool>,
) -> Result<Value, String> {
    let (proc, mod_filter, cancel) = {
        let eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        let (p, _, c) = eng.prepare_first_scan_context().map_err(|e| e.to_string())?;
        let mf = eng
            .resolve_module_filter(module.as_deref())
            .map_err(|e| e.to_string())?;
        (p, mf, c)
    };
    let wr = writable_only.unwrap_or(false);
    let ex = executable_only.unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        let hits = scanner::scan_aob(&proc, &pattern, 1, wr, ex, mod_filter, &cancel)
            .map_err(|e| e.to_string())?;
        let total = hits.len();
        let addrs: Vec<String> = hits.into_iter().take(500).map(format_addr).collect();
        Ok(json!({ "count": total, "addresses": addrs }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_mem_peek(
    state: State<'_, AppState>,
    addr: String,
    before: Option<usize>,
    after: Option<usize>,
) -> Result<PeekResult, String> {
    let target = parse_addr_str(&addr).ok_or_else(|| format!("无效地址: {addr}"))?;
    let eng_arc = state.engine.clone();
    tokio::task::spawn_blocking(move || {
        let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.peek(target, before.unwrap_or(64), after.unwrap_or(192))
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_mem_write(
    app: AppHandle,
    state: State<'_, AppState>,
    addr: String,
    typecode: String,
    value: String,
) -> Result<String, String> {
    let target = parse_addr_str(&addr).ok_or_else(|| format!("无效地址: {addr}"))?;
    let vt = ValType::from_str(&typecode).ok_or_else(|| format!("无效类型: {typecode}"))?;
    let parsed = Val::from_str(vt, &value).map_err(|e| e.to_string())?;
    {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        let proc = eng.require_proc().map_err(|e| e.to_string())?;
        if !proc.write_val(target, vt, &parsed) {
            return Err("写入内存失败".to_string());
        }
        eng.push_log(
            "gui",
            format!("直接写入 {} ({}) = {}", format_addr(target), vt.name(), parsed.to_display()),
        );
    }
    emit_state_changed(&app);
    Ok(parsed.to_display())
}

#[tauri::command]
pub async fn gt_pointer_resolve(
    state: State<'_, AppState>,
    expr: String,
) -> Result<PointerResolveResult, String> {
    let chain = PointerChain::parse(&expr, &[]).map_err(|e| e.to_string())?;
    let eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
    let proc = eng.require_proc().map_err(|e| e.to_string())?;
    Ok(pointer::resolve_chain_trace(&proc, &eng.modules, &chain))
}

#[tauri::command]
pub async fn gt_pointer_scan(
    state: State<'_, AppState>,
    addr: String,
    max_offset: Option<u64>,
    max_depth: Option<u8>,
) -> Result<Vec<Value>, String> {
    let target = parse_addr_str(&addr).ok_or_else(|| format!("无效地址: {addr}"))?;
    let (proc, mods, cancel) = {
        let eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.prepare_first_scan_context().map_err(|e| e.to_string())?
    };
    tokio::task::spawn_blocking(move || {
        let chains = pointer::scan_static_pointers(
            &proc,
            &mods,
            target,
            max_offset.unwrap_or(0x1000),
            max_depth.unwrap_or(2),
            120,
            &cancel,
        )
        .map_err(|e| e.to_string())?;
        Ok(chains
            .into_iter()
            .map(|c| json!({ "expr": c.display_expr(), "chain": c }))
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_cheat_add(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    addr: Option<String>,
    pointer_expr: Option<String>,
    typecode: String,
    freeze: Option<bool>,
    hotkey: Option<String>,
) -> Result<CheatItem, String> {
    let vt = ValType::from_str(&typecode).ok_or_else(|| format!("无效类型: {typecode}"))?;
    let chain = match pointer_expr.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(expr) => Some(PointerChain::parse(expr, &[]).map_err(|e| e.to_string())?),
        None => None,
    };
    let item = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.add_cheat(
            name,
            addr,
            chain,
            vt,
            freeze.unwrap_or(false),
            hotkey,
            "gui",
        )
        .map_err(|e| e.to_string())?
    };
    hotkeys::sync_hotkeys(&app);
    emit_state_changed(&app);
    Ok(item)
}

#[tauri::command]
pub async fn gt_cheat_set(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    value: String,
) -> Result<CheatItem, String> {
    let item = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.set_cheat_value(&id, &value, "gui")
            .map_err(|e| e.to_string())?
    };
    emit_state_changed(&app);
    Ok(item)
}

#[tauri::command]
pub async fn gt_cheat_undo(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<CheatItem, String> {
    let item = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.undo_cheat_value(&id, "gui")
            .map_err(|e| e.to_string())?
    };
    emit_state_changed(&app);
    Ok(item)
}

#[tauri::command]
pub async fn gt_cheat_freeze(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    frozen: bool,
    value: Option<String>,
) -> Result<CheatItem, String> {
    let item = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.set_cheat_frozen(&id, frozen, value.as_deref(), "gui")
            .map_err(|e| e.to_string())?
    };
    emit_state_changed(&app);
    Ok(item)
}

#[tauri::command]
pub async fn gt_cheat_update(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    name: Option<String>,
    hotkey: Option<Option<String>>,
) -> Result<CheatItem, String> {
    let item = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.update_cheat_meta(&id, name, hotkey, "gui")
            .map_err(|e| e.to_string())?
    };
    hotkeys::sync_hotkeys(&app);
    emit_state_changed(&app);
    Ok(item)
}

#[tauri::command]
pub async fn gt_cheat_remove(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.remove_cheat(&id, "gui").map_err(|e| e.to_string())?;
    }
    hotkeys::sync_hotkeys(&app);
    emit_state_changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn gt_patch_add(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    module: Option<String>,
    pattern: String,
    patch_offset: Option<i64>,
    expected_bytes: Option<String>,
    patch_bytes: String,
    enable_now: Option<bool>,
    hotkey: Option<String>,
) -> Result<CodePatch, String> {
    let eng_arc = state.engine.clone();
    let patch = tokio::task::spawn_blocking(move || {
        let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.add_patch(
            name,
            module,
            pattern,
            patch_offset.unwrap_or(0),
            expected_bytes,
            patch_bytes,
            enable_now.unwrap_or(true),
            hotkey,
            "gui",
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    hotkeys::sync_hotkeys(&app);
    emit_state_changed(&app);
    Ok(patch)
}

#[tauri::command]
pub async fn gt_patch_toggle(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    enable: bool,
) -> Result<CodePatch, String> {
    let eng_arc = state.engine.clone();
    let patch = tokio::task::spawn_blocking(move || {
        let mut eng = eng_arc.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.toggle_patch(&id, enable, "gui")
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_state_changed(&app);
    Ok(patch)
}

#[tauri::command]
pub async fn gt_patch_restore_all(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<usize, String> {
    let count = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.restore_all_patches("gui").map_err(|e| e.to_string())?
    };
    emit_state_changed(&app);
    Ok(count)
}

#[tauri::command]
pub async fn gt_patch_remove(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.remove_patch(&id, "gui").map_err(|e| e.to_string())?;
    }
    hotkeys::sync_hotkeys(&app);
    emit_state_changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn gt_pack_save_profile(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let path = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.save_current_profile("gui").map_err(|e| e.to_string())?
    };
    emit_state_changed(&app);
    Ok(path)
}

#[tauri::command]
pub async fn gt_pack_export_dialog(
    app: AppHandle,
    state: State<'_, AppState>,
    notes: Option<String>,
    author: Option<String>,
) -> Result<Option<String>, String> {
    let app_clone = app.clone();
    let picked = tokio::task::spawn_blocking(move || {
        app_clone
            .dialog()
            .file()
            .set_title("导出安全修改包 (.gtpack.json)")
            .set_file_name("game.gtpack.json")
            .add_filter("OpenTrainer 修改包", &["json"])
            .blocking_save_file()
    })
    .await
    .map_err(|e| e.to_string())?;

    let Some(fp) = picked else {
        return Ok(None);
    };
    let path = fp.into_path().map_err(|e| e.to_string())?;
    let saved = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.export_current_pack(&path, notes, author, "gui")
            .map_err(|e| e.to_string())?
    };
    emit_state_changed(&app);
    Ok(Some(saved))
}

#[tauri::command]
pub async fn gt_pack_import_dialog(
    app: AppHandle,
    state: State<'_, AppState>,
    merge: Option<bool>,
) -> Result<Option<EngineSnapshot>, String> {
    let app_clone = app.clone();
    let picked = tokio::task::spawn_blocking(move || {
        app_clone
            .dialog()
            .file()
            .set_title("导入安全修改包 (.gtpack.json)")
            .add_filter("OpenTrainer 修改包", &["json"])
            .blocking_pick_file()
    })
    .await
    .map_err(|e| e.to_string())?;

    let Some(fp) = picked else {
        return Ok(None);
    };
    let path = fp.into_path().map_err(|e| e.to_string())?;
    let snap = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.import_pack_file(&path, merge.unwrap_or(false), "gui")
            .map_err(|e| e.to_string())?
    };
    hotkeys::sync_hotkeys(&app);
    emit_state_changed(&app);
    Ok(Some(snap))
}

#[tauri::command]
pub async fn gt_pick_save_file_dialog(app: AppHandle) -> Result<Option<String>, String> {
    let app_clone = app.clone();
    let picked = tokio::task::spawn_blocking(move || {
        app_clone
            .dialog()
            .file()
            .set_title("选择游戏存档文件")
            .add_filter("游戏存档", &["json", "rpgsave", "sav", "dat", "txt"])
            .blocking_pick_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    match picked {
        Some(fp) => Ok(Some(
            fp.into_path()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .to_string(),
        )),
        None => Ok(None),
    }
}

#[tauri::command]
pub async fn gt_naninovel_find(
    state: State<'_, AppState>,
    name: String,
) -> Result<Option<NvHit>, String> {
    let (proc, cancel) = {
        let eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        let (p, _, c) = eng.prepare_first_scan_context().map_err(|e| e.to_string())?;
        (p, c)
    };
    tokio::task::spawn_blocking(move || {
        naninovel::find_variable(&proc, &name, &cancel).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_naninovel_write(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    value: String,
) -> Result<String, String> {
    let (proc, cancel) = {
        let eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        let (p, _, c) = eng.prepare_first_scan_context().map_err(|e| e.to_string())?;
        (p, c)
    };
    let name_c = name.clone();
    let val_c = value.clone();
    let verified = tokio::task::spawn_blocking(move || {
        let hit = naninovel::find_variable(&proc, &name_c, &cancel)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到变量: {name_c}"))?;
        naninovel::write_value_same_length(&proc, hit.value_chars, &val_c, &hit.value)
            .map_err(|e| e.to_string())?;
        let back = naninovel::find_variable(&proc, &name_c, &cancel)
            .map_err(|e| e.to_string())?
            .map(|h| h.value)
            .unwrap_or(val_c);
        Ok::<String, String>(back)
    })
    .await
    .map_err(|e| e.to_string())??;

    if let Ok(mut eng) = state.engine.lock() {
        eng.push_log("gui", format!("已改写 Naninovel 变量 {name} -> {verified}"));
    }
    emit_state_changed(&app);
    Ok(verified)
}

#[tauri::command]
pub async fn gt_save_inspect(
    path: String,
    query: String,
) -> Result<SaveInspectResult, String> {
    tokio::task::spawn_blocking(move || {
        save_editor::inspect_save(&PathBuf::from(path), &query, 150).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_save_edit(
    path: String,
    pointer: String,
    value: Value,
) -> Result<SaveBackupInfo, String> {
    tokio::task::spawn_blocking(move || {
        save_editor::edit_save_field(&PathBuf::from(path), &pointer, value)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_save_backups() -> Result<Vec<SaveBackupInfo>, String> {
    tokio::task::spawn_blocking(save_editor::list_backups)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn gt_save_restore(id: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        save_editor::restore_backup(&id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_playerprefs_games(filter: Option<String>) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || {
        save_editor::list_unity_playerprefs_games(filter.as_deref().unwrap_or(""))
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn gt_playerprefs_read(subkey: String) -> Result<Vec<PlayerPrefEntry>, String> {
    tokio::task::spawn_blocking(move || {
        save_editor::read_playerprefs(&subkey).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_playerprefs_write(
    subkey: String,
    name: String,
    value: String,
    kind: String,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        save_editor::write_playerpref(&subkey, &name, &value, &kind)
            .map(|p| p.to_string_lossy().to_string())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn gt_update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let saved = {
        let mut eng = state.engine.lock().map_err(|_| "engine poisoned".to_string())?;
        eng.update_settings(settings, "gui")
            .map_err(|e| e.to_string())?
    };
    emit_state_changed(&app);
    Ok(saved)
}

#[tauri::command]
pub fn gt_get_control_info(state: State<'_, AppState>) -> Result<Value, String> {
    let port = state.control_port.load(Ordering::SeqCst);
    let hotkeys: Vec<HotkeyStatus> = state
        .hotkey_statuses
        .lock()
        .map(|h| h.clone())
        .unwrap_or_default();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let ctl_path = exe_dir
        .map(|d| d.join("gt-ctl.exe").to_string_lossy().to_string())
        .unwrap_or_else(|| "gt-ctl.exe".to_string());
    Ok(json!({
        "port": port,
        "elevated": state.elevated,
        "ctl_path": ctl_path,
        "runtime_path": user_runtime_info_path().to_string_lossy().to_string(),
        "data_dir": gt_core::pack::app_data_dir().to_string_lossy().to_string(),
        "backups_dir": save_editor::backups_dir().to_string_lossy().to_string(),
        "hotkeys": hotkeys,
    }))
}

#[tauri::command]
pub fn gt_report_ui_ready(state: State<'_, AppState>) {
    state.ui_ready.store(true, Ordering::SeqCst);
}

#[tauri::command]
pub fn gt_update_ui_snapshot(state: State<'_, AppState>, snapshot: UiSnapshot) {
    if let Ok(mut guard) = state.ui_snapshot.lock() {
        *guard = snapshot;
    }
}

#[tauri::command]
pub fn gt_complete_remote_ui_request(
    state: State<'_, AppState>,
    req_id: String,
    result: Value,
) {
    if let Ok(mut map) = state.remote_ui_pending.lock() {
        if let Some(tx) = map.remove(&req_id) {
            let _ = tx.send(result);
        }
    }
}
