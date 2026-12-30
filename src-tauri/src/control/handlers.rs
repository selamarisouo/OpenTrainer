//! 本机控制桥业务路由：gt-ctl.exe 的全部指令均在此落地到单一真源 Engine 并实时广播给 GUI。

use gt_core::engines::naninovel;
use gt_core::memory::{
    format_addr, list_processes, parse_addr_json, Val, ValType,
};
use gt_core::pointer::{self, PointerChain};
use gt_core::save_editor;
use gt_core::scanner::{self, Condition, FirstScanOpts, NextScanOpts, ScanType};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Manager};

use super::{bring_main_window_front, dispatch_remote_ui_request};
use crate::hotkeys;
use crate::state::{emit_state_changed, emit_toast, AppState};

fn ok_json(data: Value) -> (u16, Value) {
    (200, json!({ "ok": true, "data": data }))
}

fn err_json(code: u16, msg: impl Into<String>) -> (u16, Value) {
    (code, json!({ "ok": false, "error": msg.into() }))
}

pub fn dispatch(
    app: &AppHandle,
    method: &str,
    route: &str,
    _query: &str,
    body: &Value,
    port: u16,
) -> (u16, Value) {
    let state = app.state::<AppState>();

    match (method, route) {
        ("GET", "/api/status") => {
            let snap = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.check_process_alive();
                eng.refresh_cheats_live();
                eng.snapshot(false)
            };
            let ui = state.ui_snapshot.lock().map(|u| u.clone()).unwrap_or_default();
            let hotkeys = state
                .hotkey_statuses
                .lock()
                .map(|h| h.clone())
                .unwrap_or_default();
            ok_json(json!({
                "control_port": port,
                "elevated": state.elevated,
                "ui": ui,
                "hotkeys": hotkeys,
                "engine": snap,
            }))
        }

        ("POST", "/api/ps") => {
            let filter = body["filter"].as_str().unwrap_or("").trim().to_ascii_lowercase();
            let windows_only = body["windows_only"].as_bool().unwrap_or(false);
            let limit = body["limit"].as_u64().unwrap_or(80).clamp(1, 500) as usize;
            match list_processes() {
                Ok(mut list) => {
                    if windows_only {
                        list.retain(|p| p.window_title.is_some());
                    }
                    if !filter.is_empty() {
                        list.retain(|p| {
                            p.name.to_ascii_lowercase().contains(&filter)
                                || p.window_title
                                    .as_deref()
                                    .map_or(false, |t| t.to_ascii_lowercase().contains(&filter))
                                || p.pid.to_string() == filter
                        });
                    }
                    let total = list.len();
                    list.truncate(limit);
                    ok_json(json!({ "total": total, "processes": list }))
                }
                Err(e) => err_json(500, e.to_string()),
            }
        }

        ("POST", "/api/attach") => {
            let pid = body["pid"].as_u64().map(|n| n as u32);
            let query = body["query"].as_str().or_else(|| body["name"].as_str());
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.attach_by_pid_or_query(pid, query, "cli")
            };
            match res {
                Ok(snap) => {
                    hotkeys::sync_hotkeys(app);
                    emit_state_changed(app);
                    emit_toast(
                        app,
                        format!(
                            "AI 已附加进程：{}",
                            snap.process_name.as_deref().unwrap_or("")
                        ),
                    );
                    if body["focus"].as_bool().unwrap_or(false) {
                        bring_main_window_front(app);
                    }
                    ok_json(json!(snap))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/detach") => {
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.detach("cli")
            };
            match res {
                Ok(snap) => {
                    hotkeys::sync_hotkeys(app);
                    emit_state_changed(app);
                    ok_json(json!(snap))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/pause") => {
            let res = state
                .engine
                .lock()
                .map_err(|_| "engine poisoned".to_string())
                .and_then(|mut eng| eng.pause_target("cli").map_err(|e| e.to_string()));
            match res {
                Ok(snap) => {
                    emit_state_changed(app);
                    ok_json(json!(snap))
                }
                Err(e) => err_json(400, e),
            }
        }

        ("POST", "/api/resume") => {
            let res = state
                .engine
                .lock()
                .map_err(|_| "engine poisoned".to_string())
                .and_then(|mut eng| eng.resume_target("cli").map_err(|e| e.to_string()));
            match res {
                Ok(snap) => {
                    emit_state_changed(app);
                    ok_json(json!(snap))
                }
                Err(e) => err_json(400, e),
            }
        }

        ("GET", "/api/modules") => {
            let Ok(eng) = state.engine.lock() else {
                return err_json(500, "engine poisoned");
            };
            if eng.proc.is_none() {
                return err_json(400, "尚未附加游戏进程");
            }
            ok_json(json!({ "count": eng.modules.len(), "modules": eng.modules }))
        }

        ("POST", "/api/scan/first") => {
            let stype_str = body["type"].as_str().unwrap_or("auto");
            let Some(scan_type) = ScanType::from_str(stype_str) else {
                return err_json(400, format!("不支持的扫描类型: {stype_str}"));
            };
            let cond_str = if body["unknown"].as_bool().unwrap_or(false) {
                "unknown"
            } else {
                body["condition"].as_str().unwrap_or("exact")
            };
            let Some(cond) = Condition::from_str(cond_str) else {
                return err_json(400, format!("不支持的扫描条件: {cond_str}"));
            };

            let approx = body["approx"].as_f64().unwrap_or(0.0);
            let default_align = scan_type.to_val_type().map_or(4, |v| v.default_alignment());
            let alignment = body["alignment"].as_u64().unwrap_or(default_align);
            let writable_only = body["writable_only"].as_bool().unwrap_or(true);
            let module_name = body["module"].as_str();

            let (value, range) = match parse_scan_inputs(scan_type, cond, body) {
                Ok(v) => v,
                Err(msg) => return err_json(400, msg),
            };

            let (proc, mod_filter, cancel) = {
                let Ok(eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                let (p, _, c) = match eng.prepare_first_scan_context() {
                    Ok(ctx) => ctx,
                    Err(e) => return err_json(400, e.to_string()),
                };
                let mf = match eng.resolve_module_filter(module_name) {
                    Ok(m) => m,
                    Err(e) => return err_json(400, e.to_string()),
                };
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

            if cond == Condition::Unknown {
                match scanner::first_scan_unknown(
                    &proc,
                    opts.scan_type,
                    opts.alignment,
                    opts.writable_only,
                    opts.module_filter,
                    &cancel,
                    |_| {},
                ) {
                    Ok(snap) => {
                        if let Ok(mut eng) = state.engine.lock() {
                            eng.set_active_scan_unknown(snap, "cli");
                        }
                        let out = emit_state_changed(app);
                        ok_json(json!(out))
                    }
                    Err(e) => err_json(400, e.to_string()),
                }
            } else {
                match scanner::first_scan(&proc, &opts, &cancel, |_| {}) {
                    Ok(st) => {
                        if let Ok(mut eng) = state.engine.lock() {
                            eng.set_active_scan_candidates(st, false, "cli");
                        }
                        let out = emit_state_changed(app);
                        ok_json(json!(out))
                    }
                    Err(e) => err_json(400, e.to_string()),
                }
            }
        }

        ("POST", "/api/scan/next") => {
            let cond_str = body["condition"].as_str().unwrap_or("");
            let Some(cond) = Condition::from_str(cond_str) else {
                return err_json(400, format!("不支持的复扫条件: {cond_str}"));
            };
            let approx = body["approx"].as_f64().unwrap_or(0.0);

            let scan_type = {
                let Ok(eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                match &eng.active_scan {
                    Some(gt_core::engine::ActiveScan::Candidates(st)) => st.scan_type,
                    Some(gt_core::engine::ActiveScan::Unknown(sn)) => sn.scan_type,
                    None => return err_json(400, "请先执行首次扫描"),
                }
            };

            let (value, range) = match parse_scan_inputs(scan_type, cond, body) {
                Ok(v) => v,
                Err(msg) => return err_json(400, msg),
            };
            let opts = NextScanOpts {
                condition: cond,
                value,
                range,
                approx,
            };

            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.run_next_scan_sync(opts, "cli")
            };
            match res {
                Ok(_) => {
                    let out = emit_state_changed(app);
                    ok_json(json!(out))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/scan/undo") => {
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.undo_scan("cli")
            };
            match res {
                Ok(_) => ok_json(json!(emit_state_changed(app))),
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/scan/reset") => {
            if let Ok(mut eng) = state.engine.lock() {
                eng.reset_scan("cli");
            }
            ok_json(json!(emit_state_changed(app)))
        }

        ("POST", "/api/scan/cancel") => {
            if let Ok(eng) = state.engine.lock() {
                eng.scan_cancel.store(true, Ordering::SeqCst);
            }
            ok_json(json!({ "cancelled": true }))
        }

        ("POST", "/api/scan/results") => {
            let limit = body["limit"].as_u64().unwrap_or(50).clamp(1, 1000) as usize;
            let live = body["refresh"].as_bool().unwrap_or(true);
            let Ok(eng) = state.engine.lock() else {
                return err_json(500, "engine poisoned");
            };
            let Some(ref proc) = eng.proc else {
                return err_json(400, "尚未附加游戏进程");
            };
            match &eng.active_scan {
                Some(gt_core::engine::ActiveScan::Candidates(st)) => {
                    let rows = scanner::format_results(proc, st, limit, live);
                    ok_json(json!({
                        "round": st.round,
                        "count": st.len(),
                        "truncated": st.truncated,
                        "can_undo": !eng.scan_history.is_empty(),
                        "results": rows
                    }))
                }
                Some(gt_core::engine::ActiveScan::Unknown(sn)) => ok_json(json!({
                    "mode": "unknown_snapshot",
                    "snapshot_bytes": sn.total_bytes,
                    "results": []
                })),
                None => ok_json(json!({ "count": 0, "results": [] })),
            }
        }

        ("POST", "/api/scan/aob") => {
            let pattern = body["pattern"].as_str().unwrap_or("");
            let alignment = body["alignment"].as_u64().unwrap_or(1);
            let writable_only = body["writable_only"].as_bool().unwrap_or(false);
            let executable_only = body["executable_only"].as_bool().unwrap_or(false);
            let module_name = body["module"].as_str();
            let limit = body["limit"].as_u64().unwrap_or(200).clamp(1, 2000) as usize;

            let (proc, mod_filter, cancel) = {
                let Ok(eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                let (p, _, c) = match eng.prepare_first_scan_context() {
                    Ok(ctx) => ctx,
                    Err(e) => return err_json(400, e.to_string()),
                };
                let mf = match eng.resolve_module_filter(module_name) {
                    Ok(m) => m,
                    Err(e) => return err_json(400, e.to_string()),
                };
                (p, mf, c)
            };

            match scanner::scan_aob(
                &proc,
                pattern,
                alignment,
                writable_only,
                executable_only,
                mod_filter,
                &cancel,
            ) {
                Ok(hits) => {
                    let total = hits.len();
                    let addrs: Vec<String> = hits.into_iter().take(limit).map(format_addr).collect();
                    ok_json(json!({ "count": total, "addresses": addrs }))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/mem/read") => {
            let Some(addr) = parse_addr_json(&body["addr"]) else {
                return err_json(400, "无效地址 addr");
            };
            let Some(t) = ValType::from_str(body["type"].as_str().unwrap_or("i4")) else {
                return err_json(400, "无效数据类型 type");
            };
            let Ok(eng) = state.engine.lock() else {
                return err_json(500, "engine poisoned");
            };
            let proc = match eng.require_proc() {
                Ok(p) => p,
                Err(e) => return err_json(400, e.to_string()),
            };
            let v = proc.read_val(addr, t);
            ok_json(json!({
                "addr": format_addr(addr),
                "type": t.name(),
                "value": v.as_ref().map(|x| x.to_display()),
            }))
        }

        ("POST", "/api/mem/write") => {
            let Some(addr) = parse_addr_json(&body["addr"]) else {
                return err_json(400, "无效地址 addr");
            };
            let Some(t) = ValType::from_str(body["type"].as_str().unwrap_or("i4")) else {
                return err_json(400, "无效数据类型 type");
            };
            let val = match Val::from_json(t, &body["value"]) {
                Ok(v) => v,
                Err(e) => return err_json(400, e.to_string()),
            };
            let Ok(mut eng) = state.engine.lock() else {
                return err_json(500, "engine poisoned");
            };
            let proc = match eng.require_proc() {
                Ok(p) => p,
                Err(e) => return err_json(400, e.to_string()),
            };
            let old_val = proc.read_val(addr, t).map(|v| v.to_display());
            let wrote = proc.write_val(addr, t, &val);
            if !wrote {
                return err_json(500, "写入内存失败（可能需要管理员权限）");
            }
            let back = proc.read_val(addr, t).map(|v| v.to_display());
            eng.push_log(
                "cli",
                format!(
                    "直接改写 {} ({}) : {} -> {}",
                    format_addr(addr),
                    t.name(),
                    old_val.as_deref().unwrap_or("?"),
                    val.to_display()
                ),
            );
            drop(eng);
            emit_state_changed(app);
            ok_json(json!({
                "addr": format_addr(addr),
                "old_value": old_val,
                "value": back
            }))
        }

        ("POST", "/api/mem/peek") => {
            let Some(addr) = parse_addr_json(&body["addr"]) else {
                return err_json(400, "无效地址 addr");
            };
            let before = body["before"].as_u64().unwrap_or(64) as usize;
            let after = body["after"].as_u64().unwrap_or(128) as usize;
            let Ok(mut eng) = state.engine.lock() else {
                return err_json(500, "engine poisoned");
            };
            match eng.peek(addr, before, after) {
                Ok(res) => ok_json(json!(res)),
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/pointer/resolve") => {
            let expr = body["expr"].as_str().unwrap_or("");
            let extra: Vec<String> = body["offsets"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()).or_else(|| v.as_i64().map(|n| n.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            let chain = match PointerChain::parse(expr, &extra) {
                Ok(c) => c,
                Err(e) => return err_json(400, e.to_string()),
            };
            let Ok(eng) = state.engine.lock() else {
                return err_json(500, "engine poisoned");
            };
            let proc = match eng.require_proc() {
                Ok(p) => p,
                Err(e) => return err_json(400, e.to_string()),
            };
            let trace = pointer::resolve_chain_trace(&proc, &eng.modules, &chain);
            ok_json(json!(trace))
        }

        ("POST", "/api/pointer/scan") => {
            let Some(target) = parse_addr_json(&body["addr"]) else {
                return err_json(400, "无效目标地址 addr");
            };
            let max_offset = body["max_offset"].as_u64().unwrap_or(0x1000);
            let max_depth = body["max_depth"].as_u64().unwrap_or(2).clamp(1, 2) as u8;
            let max_results = body["limit"].as_u64().unwrap_or(100) as usize;
            let (proc, mods, cancel) = {
                let Ok(eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                match eng.prepare_first_scan_context() {
                    Ok(ctx) => ctx,
                    Err(e) => return err_json(400, e.to_string()),
                }
            };
            match pointer::scan_static_pointers(
                &proc,
                &mods,
                target,
                max_offset,
                max_depth,
                max_results,
                &cancel,
            ) {
                Ok(chains) => {
                    let formatted: Vec<Value> = chains
                        .iter()
                        .map(|c| json!({ "expr": c.display_expr(), "chain": c }))
                        .collect();
                    ok_json(json!({ "count": formatted.len(), "chains": formatted }))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("GET", "/api/cheat/list") => {
            let Ok(mut eng) = state.engine.lock() else {
                return err_json(500, "engine poisoned");
            };
            eng.refresh_cheats_live();
            ok_json(json!({ "cheats": eng.cheats }))
        }

        ("POST", "/api/cheat/add") => {
            let name = body["name"].as_str().unwrap_or("").to_string();
            let addr = body["addr"].as_str().map(|s| s.to_string());
            let pointer_chain = if let Some(expr) = body["pointer"].as_str().filter(|s| !s.trim().is_empty()) {
                match PointerChain::parse(expr, &[]) {
                    Ok(c) => Some(c),
                    Err(e) => return err_json(400, e.to_string()),
                }
            } else {
                None
            };
            let Some(typecode) = ValType::from_str(body["type"].as_str().unwrap_or("i4")) else {
                return err_json(400, "无效类型 type");
            };
            let freeze = body["freeze"].as_bool().unwrap_or(false);
            let hotkey = body["hotkey"].as_str().map(|s| s.to_string());

            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.add_cheat(name, addr, pointer_chain, typecode, freeze, hotkey, "cli")
            };
            match res {
                Ok(item) => {
                    hotkeys::sync_hotkeys(app);
                    emit_state_changed(app);
                    ok_json(json!(item))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/cheat/set") => {
            let id = body["id"].as_str().unwrap_or("");
            let val_str = json_to_string(&body["value"]);
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.set_cheat_value(id, &val_str, "cli")
            };
            match res {
                Ok(item) => {
                    emit_state_changed(app);
                    ok_json(json!(item))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/cheat/freeze") => {
            let id = body["id"].as_str().unwrap_or("");
            let frozen = body["frozen"].as_bool().unwrap_or(true);
            let ov = if body.get("value").map_or(false, |v| !v.is_null()) {
                Some(json_to_string(&body["value"]))
            } else {
                None
            };
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.set_cheat_frozen(id, frozen, ov.as_deref(), "cli")
            };
            match res {
                Ok(item) => {
                    emit_state_changed(app);
                    ok_json(json!(item))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/cheat/undo") => {
            let id = body["id"].as_str().unwrap_or("");
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.undo_cheat_value(id, "cli")
            };
            match res {
                Ok(item) => {
                    emit_state_changed(app);
                    ok_json(json!(item))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/cheat/remove") => {
            let id = body["id"].as_str().unwrap_or("");
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.remove_cheat(id, "cli")
            };
            match res {
                Ok(_) => {
                    hotkeys::sync_hotkeys(app);
                    emit_state_changed(app);
                    ok_json(json!({ "removed": id }))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/patch/add") => {
            let name = body["name"].as_str().unwrap_or("代码补丁").to_string();
            let module = body["module"].as_str().map(|s| s.to_string());
            let pattern = body["pattern"].as_str().unwrap_or("").to_string();
            let patch_offset = body["patch_offset"].as_i64().unwrap_or(0);
            let expected_bytes = body["expected_bytes"].as_str().map(|s| s.to_string());
            let patch_bytes = body["patch_bytes"].as_str().unwrap_or("").to_string();
            let enable_now = body["enable"].as_bool().unwrap_or(true);
            let hotkey = body["hotkey"].as_str().map(|s| s.to_string());

            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.add_patch(
                    name,
                    module,
                    pattern,
                    patch_offset,
                    expected_bytes,
                    patch_bytes,
                    enable_now,
                    hotkey,
                    "cli",
                )
            };
            match res {
                Ok(p) => {
                    hotkeys::sync_hotkeys(app);
                    emit_state_changed(app);
                    ok_json(json!(p))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/patch/toggle") => {
            let id = body["id"].as_str().unwrap_or("");
            let enable = body["enable"].as_bool().unwrap_or(true);
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.toggle_patch(id, enable, "cli")
            };
            match res {
                Ok(p) => {
                    emit_state_changed(app);
                    ok_json(json!(p))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/patch/restore-all") => {
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.restore_all_patches("cli")
            };
            match res {
                Ok(n) => {
                    emit_state_changed(app);
                    ok_json(json!({ "restored": n }))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/pack/save") => {
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.save_current_profile("cli")
            };
            match res {
                Ok(path) => {
                    emit_state_changed(app);
                    ok_json(json!({ "path": path }))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/pack/export") => {
            let Some(path_str) = body["path"].as_str().filter(|s| !s.trim().is_empty()) else {
                return err_json(400, "需要导出路径 path");
            };
            let notes = body["notes"].as_str().map(|s| s.to_string());
            let author = body["author"].as_str().map(|s| s.to_string());
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.export_current_pack(&PathBuf::from(path_str), notes, author, "cli")
            };
            match res {
                Ok(p) => {
                    emit_state_changed(app);
                    ok_json(json!({ "path": p }))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/pack/import") => {
            let Some(path_str) = body["path"].as_str().filter(|s| !s.trim().is_empty()) else {
                return err_json(400, "需要修改包路径 path");
            };
            let merge = body["merge"].as_bool().unwrap_or(false);
            let res = {
                let Ok(mut eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                eng.import_pack_file(&PathBuf::from(path_str), merge, "cli")
            };
            match res {
                Ok(snap) => {
                    hotkeys::sync_hotkeys(app);
                    emit_state_changed(app);
                    ok_json(json!(snap))
                }
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/naninovel/find") => {
            let name = body["name"].as_str().unwrap_or("");
            let (proc, cancel) = {
                let Ok(eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                match eng.prepare_first_scan_context() {
                    Ok((p, _, c)) => (p, c),
                    Err(e) => return err_json(400, e.to_string()),
                }
            };
            match naninovel::find_variable(&proc, name, &cancel) {
                Ok(Some(hit)) => ok_json(json!({ "found": true, "hit": hit })),
                Ok(None) => ok_json(json!({ "found": false })),
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/naninovel/write") => {
            let name = body["name"].as_str().unwrap_or("");
            let new_val = body["value"].as_str().unwrap_or("");
            let (proc, cancel) = {
                let Ok(eng) = state.engine.lock() else {
                    return err_json(500, "engine poisoned");
                };
                match eng.prepare_first_scan_context() {
                    Ok((p, _, c)) => (p, c),
                    Err(e) => return err_json(400, e.to_string()),
                }
            };
            match naninovel::find_variable(&proc, name, &cancel) {
                Ok(Some(hit)) => {
                    if let Err(e) = naninovel::write_value_same_length(&proc, hit.value_chars, new_val, &hit.value) {
                        return err_json(400, e.to_string());
                    }
                    let back = naninovel::find_variable(&proc, name, &cancel)
                        .ok()
                        .flatten()
                        .map(|h| h.value);
                    if let Ok(mut eng) = state.engine.lock() {
                        eng.push_log("cli", format!("已改写 Naninovel 变量 {name} -> {new_val}"));
                    }
                    emit_state_changed(app);
                    ok_json(json!({ "written": true, "value": back }))
                }
                Ok(None) => err_json(404, format!("未找到 Naninovel 变量: {name}")),
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/save/inspect") => {
            let Some(path_str) = body["path"].as_str() else {
                return err_json(400, "需要存档路径 path");
            };
            let query = body["query"].as_str().unwrap_or("");
            let limit = body["limit"].as_u64().unwrap_or(100) as usize;
            match save_editor::inspect_save(&PathBuf::from(path_str), query, limit) {
                Ok(r) => ok_json(json!(r)),
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/save/edit") => {
            let Some(path_str) = body["path"].as_str() else {
                return err_json(400, "需要存档路径 path");
            };
            let Some(ptr) = body["pointer"].as_str() else {
                return err_json(400, "需要字段 JSON Pointer 路径 pointer");
            };
            let new_val = body["value"].clone();
            match save_editor::edit_save_field(&PathBuf::from(path_str), ptr, new_val) {
                Ok(bk) => ok_json(json!({ "backup": bk })),
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("GET", "/api/save/backups") => ok_json(json!({ "backups": save_editor::list_backups() })),

        ("POST", "/api/save/restore") => {
            let id = body["id"].as_str().unwrap_or("");
            match save_editor::restore_backup(id) {
                Ok(p) => ok_json(json!({ "restored_path": p })),
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/playerprefs/games") => {
            let filter = body["filter"].as_str().unwrap_or("");
            ok_json(json!({ "games": save_editor::list_unity_playerprefs_games(filter) }))
        }

        ("POST", "/api/playerprefs/read") => {
            let subkey = body["subkey"].as_str().unwrap_or("");
            match save_editor::read_playerprefs(subkey) {
                Ok(entries) => ok_json(json!({ "entries": entries })),
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/playerprefs/write") => {
            let subkey = body["subkey"].as_str().unwrap_or("");
            let name = body["name"].as_str().unwrap_or("");
            let value = json_to_string(&body["value"]);
            let kind = body["kind"].as_str().unwrap_or("dword");
            match save_editor::write_playerpref(subkey, name, &value, kind) {
                Ok(bk) => ok_json(json!({ "backup": bk.to_string_lossy() })),
                Err(e) => err_json(400, e.to_string()),
            }
        }

        ("POST", "/api/window") => {
            let action = body["action"].as_str().unwrap_or("focus");
            if let Some(win) = app.get_webview_window("main") {
                match action {
                    "focus" | "show" => bring_main_window_front(app),
                    "hide" => {
                        let _ = win.hide();
                    }
                    "minimize" => {
                        let _ = win.minimize();
                    }
                    _ => return err_json(400, format!("未知窗口动作: {action}")),
                }
            }
            ok_json(json!({ "action": action }))
        }

        ("POST", "/api/navigate") => {
            let tab = body["tab"].as_str().unwrap_or("home");
            if body["focus"].as_bool().unwrap_or(false) {
                bring_main_window_front(app);
            }
            match dispatch_remote_ui_request(app, "navigate", json!({ "tab": tab }), 5_000) {
                Ok(v) => ok_json(v),
                Err((code, msg)) => err_json(code, msg),
            }
        }

        ("POST", "/api/ui") => {
            let kind = body["kind"].as_str().unwrap_or("tree");
            if body["focus"].as_bool().unwrap_or(false) {
                bring_main_window_front(app);
            }
            match dispatch_remote_ui_request(app, kind, body.clone(), 8_000) {
                Ok(v) => ok_json(v),
                Err((code, msg)) => err_json(code, msg),
            }
        }

        _ => err_json(404, format!("未知控制路由: {method} {route}")),
    }
}

fn json_to_string(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        s.to_string()
    } else if v.is_null() {
        String::new()
    } else {
        v.to_string()
    }
}

pub fn parse_scan_inputs(
    scan_type: ScanType,
    cond: Condition,
    body: &Value,
) -> Result<(Option<Val>, Option<(Val, Val)>), String> {
    let parse_type = match scan_type {
        ScanType::Auto => ValType::F8,
        other => other.to_val_type().unwrap_or(ValType::I4),
    };

    let value = if matches!(
        cond,
        Condition::Exact | Condition::Approx | Condition::Bigger | Condition::Smaller
    ) {
        let raw = body.get("value").filter(|v| !v.is_null());
        let Some(raw_v) = raw else {
            return Err("该扫描条件需要提供数值 value".to_string());
        };
        let parsed = if scan_type == ScanType::Auto {
            // Auto 模式下，整数值保留浮点/整数兼容
            Val::from_json(ValType::F8, raw_v).map_err(|e| e.to_string())?
        } else {
            Val::from_json(parse_type, raw_v).map_err(|e| e.to_string())?
        };
        Some(parsed)
    } else {
        None
    };

    let range = if cond == Condition::Between {
        let Some(arr) = body.get("range").and_then(|r| r.as_array()) else {
            return Err("between 条件需要提供 range: [min, max]".to_string());
        };
        if arr.len() != 2 {
            return Err("range 必须包含 2 个数字 [min, max]".to_string());
        }
        let lo = Val::from_json(parse_type, &arr[0]).map_err(|e| e.to_string())?;
        let hi = Val::from_json(parse_type, &arr[1]).map_err(|e| e.to_string())?;
        Some((lo, hi))
    } else {
        None
    };

    Ok((value, range))
}
