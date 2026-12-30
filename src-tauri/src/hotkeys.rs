//! 游戏内全局热键管理：支持为任意作弊项和代码补丁绑定快捷键，游戏全屏内直接开关。

use std::collections::HashMap;
use std::str::FromStr;
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

use crate::state::{emit_state_changed, emit_toast, AppState, HotkeyAction, HotkeyStatus};

pub fn shortcut_signature(s: &Shortcut) -> String {
    format!("{:?}:{:?}", s.mods, s.key)
}

// 将作弊表与补丁列表中的快捷键全量同步注册到操作系统
pub fn sync_hotkeys(app: &AppHandle) -> Vec<HotkeyStatus> {
    let state = app.state::<AppState>();
    let _ = app.global_shortcut().unregister_all();

    let (cheat_items, patch_items) = {
        let Ok(eng) = state.engine.lock() else {
            return Vec::new();
        };
        (
            eng.cheats
                .iter()
                .filter_map(|c| {
                    c.hotkey
                        .as_ref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|hk| (c.id.clone(), c.name.clone(), hk.trim().to_string()))
                })
                .collect::<Vec<_>>(),
            eng.patches
                .iter()
                .filter_map(|p| {
                    p.hotkey
                        .as_ref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|hk| (p.id.clone(), p.name.clone(), hk.trim().to_string()))
                })
                .collect::<Vec<_>>(),
        )
    };

    let mut bindings: HashMap<String, HotkeyAction> = HashMap::new();
    let mut statuses: Vec<HotkeyStatus> = Vec::new();

    for (id, name, hk_str) in cheat_items {
        register_one(
            app,
            &id,
            &name,
            "cheat",
            &hk_str,
            HotkeyAction::ToggleCheatFreeze(id.clone()),
            &mut bindings,
            &mut statuses,
        );
    }

    for (id, name, hk_str) in patch_items {
        register_one(
            app,
            &id,
            &name,
            "patch",
            &hk_str,
            HotkeyAction::TogglePatch(id.clone()),
            &mut bindings,
            &mut statuses,
        );
    }

    if let Ok(mut guard) = state.hotkey_bindings.lock() {
        *guard = bindings;
    }
    if let Ok(mut guard) = state.hotkey_statuses.lock() {
        *guard = statuses.clone();
    }
    statuses
}

fn register_one(
    app: &AppHandle,
    target_id: &str,
    target_name: &str,
    kind: &str,
    hk_str: &str,
    action: HotkeyAction,
    bindings: &mut HashMap<String, HotkeyAction>,
    statuses: &mut Vec<HotkeyStatus>,
) {
    match Shortcut::from_str(hk_str) {
        Ok(sc) => {
            let sig = shortcut_signature(&sc);
            if bindings.contains_key(&sig) {
                statuses.push(HotkeyStatus {
                    target_id: target_id.to_string(),
                    target_name: target_name.to_string(),
                    kind: kind.to_string(),
                    shortcut: hk_str.to_string(),
                    registered: false,
                    error: Some("快捷键与其他条目冲突".to_string()),
                });
                return;
            }
            match app.global_shortcut().register(sc) {
                Ok(_) => {
                    bindings.insert(sig, action);
                    statuses.push(HotkeyStatus {
                        target_id: target_id.to_string(),
                        target_name: target_name.to_string(),
                        kind: kind.to_string(),
                        shortcut: hk_str.to_string(),
                        registered: true,
                        error: None,
                    });
                }
                Err(e) => {
                    statuses.push(HotkeyStatus {
                        target_id: target_id.to_string(),
                        target_name: target_name.to_string(),
                        kind: kind.to_string(),
                        shortcut: hk_str.to_string(),
                        registered: false,
                        error: Some(format!("注册失败（可能被其他程序占用）: {e}")),
                    });
                }
            }
        }
        Err(e) => {
            statuses.push(HotkeyStatus {
                target_id: target_id.to_string(),
                target_name: target_name.to_string(),
                kind: kind.to_string(),
                shortcut: hk_str.to_string(),
                registered: false,
                error: Some(format!("快捷键格式无效（示例 F1 / Ctrl+F1）: {e}")),
            });
        }
    }
}

// 响应操作系统热键按下事件
pub fn handle_shortcut_pressed(app: &AppHandle, shortcut: &Shortcut) {
    let sig = shortcut_signature(shortcut);
    let action = {
        let state = app.state::<AppState>();
        state
            .hotkey_bindings
            .lock()
            .ok()
            .and_then(|map| map.get(&sig).cloned())
    };
    let Some(act) = action else {
        return;
    };

    let state = app.state::<AppState>();
    match act {
        HotkeyAction::ToggleCheatFreeze(id) => {
            let msg = {
                let Ok(mut eng) = state.engine.lock() else {
                    return;
                };
                let cur_frozen = eng
                    .cheats
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.frozen)
                    .unwrap_or(false);
                match eng.set_cheat_frozen(&id, !cur_frozen, None, "hotkey") {
                    Ok(item) => format!(
                        "热键触发：「{}」已{}",
                        item.name,
                        if item.frozen { "锁定" } else { "解锁" }
                    ),
                    Err(e) => format!("热键执行失败：{e}"),
                }
            };
            emit_state_changed(app);
            emit_toast(app, msg);
        }
        HotkeyAction::TogglePatch(id) => {
            let msg = {
                let Ok(mut eng) = state.engine.lock() else {
                    return;
                };
                let cur_enabled = eng
                    .patches
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| p.enabled)
                    .unwrap_or(false);
                match eng.toggle_patch(&id, !cur_enabled, "hotkey") {
                    Ok(p) => format!(
                        "热键触发：补丁「{}」已{}",
                        p.name,
                        if p.enabled { "启用" } else { "还原" }
                    ),
                    Err(e) => format!("热键执行失败：{e}"),
                }
            };
            emit_state_changed(app);
            emit_toast(app, msg);
        }
    }
}
