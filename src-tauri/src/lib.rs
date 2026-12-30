//! 游改工坊 (OpenTrainer) Tauri 桌面主程序：
//! 异步 IPC + 游戏内全局热键 + 本机控制桥 (gt-ctl.exe) + 1s 实时探活同步 + 退出安全还原。

pub mod commands;
pub mod control;
pub mod hotkeys;
pub mod state;

use state::{emit_state_changed, AppState};
use std::time::Duration;
use tauri::{Manager, RunEvent};
use tauri_plugin_global_shortcut::ShortcutState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app_state = AppState::new();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        hotkeys::handle_shortcut_pressed(app, shortcut);
                    }
                })
                .build(),
        )
        .manage(app_state)
        .setup(|app| {
            let handle = app.handle().clone();
            control::start_local_control_server(handle.clone());

            // 后台 1s 轻量刷新线程：自动探测目标游戏是否退出，并实时更新作弊表当前数值
            let monitor_handle = handle.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(1000));
                let state = monitor_handle.state::<AppState>();
                let should_emit = {
                    let Ok(mut eng) = state.engine.lock() else {
                        continue;
                    };
                    if eng.proc.is_none() {
                        false
                    } else {
                        let was_attached = eng.proc.is_some();
                        let still_alive = eng.check_process_alive();
                        if still_alive {
                            eng.refresh_cheats_live();
                        }
                        was_attached
                    }
                };
                if should_emit {
                    emit_state_changed(&monitor_handle);
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::gt_get_snapshot,
            commands::gt_list_processes,
            commands::gt_attach,
            commands::gt_detach,
            commands::gt_pause,
            commands::gt_resume,
            commands::gt_get_modules,
            commands::gt_scan_first,
            commands::gt_scan_next,
            commands::gt_scan_undo,
            commands::gt_scan_reset,
            commands::gt_scan_cancel,
            commands::gt_scan_refresh_rows,
            commands::gt_scan_aob,
            commands::gt_mem_peek,
            commands::gt_mem_write,
            commands::gt_pointer_resolve,
            commands::gt_pointer_scan,
            commands::gt_cheat_add,
            commands::gt_cheat_set,
            commands::gt_cheat_undo,
            commands::gt_cheat_freeze,
            commands::gt_cheat_update,
            commands::gt_cheat_remove,
            commands::gt_patch_add,
            commands::gt_patch_toggle,
            commands::gt_patch_restore_all,
            commands::gt_patch_remove,
            commands::gt_pack_save_profile,
            commands::gt_pack_export_dialog,
            commands::gt_pack_import_dialog,
            commands::gt_pick_save_file_dialog,
            commands::gt_naninovel_find,
            commands::gt_naninovel_write,
            commands::gt_save_inspect,
            commands::gt_save_edit,
            commands::gt_save_backups,
            commands::gt_save_restore,
            commands::gt_playerprefs_games,
            commands::gt_playerprefs_read,
            commands::gt_playerprefs_write,
            commands::gt_update_settings,
            commands::gt_get_control_info,
            commands::gt_report_ui_ready,
            commands::gt_update_ui_snapshot,
            commands::gt_complete_remote_ui_request,
        ])
        .build(tauri::generate_context!())
        .expect("构建 OpenTrainer Tauri 应用失败");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            // 退出前安全收尾：自动恢复暂停的游戏、还原代码补丁、清理 runtime.json
            let state = app_handle.state::<AppState>();
            if let Ok(mut eng) = state.engine.lock() {
                let _ = eng.detach("exit");
            }
            control::cleanup_runtime_files();
        }
    });
}
