//! Tauri 全局应用状态、热键映射、UI 镜像与事件广播助手。

use gt_core::engine::{Engine, EngineSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16};
use std::sync::{mpsc, Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiSnapshot {
    #[serde(default)]
    pub active_tab: String,
    #[serde(default)]
    pub beginner_mode: bool,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub status_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeyStatus {
    pub target_id: String,
    pub target_name: String,
    pub kind: String,
    pub shortcut: String,
    pub registered: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum HotkeyAction {
    ToggleCheatFreeze(String),
    TogglePatch(String),
}

pub struct AppState {
    pub engine: Arc<Mutex<Engine>>,
    pub ui_ready: AtomicBool,
    pub ui_snapshot: Mutex<UiSnapshot>,
    pub remote_ui_pending: Mutex<HashMap<String, mpsc::Sender<Value>>>,
    pub hotkey_bindings: Mutex<HashMap<String, HotkeyAction>>,
    pub hotkey_statuses: Mutex<Vec<HotkeyStatus>>,
    pub control_port: AtomicU16,
    pub control_token: Mutex<String>,
    pub elevated: bool,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            engine: Arc::new(Mutex::new(Engine::new())),
            ui_ready: AtomicBool::new(false),
            ui_snapshot: Mutex::new(UiSnapshot {
                active_tab: "home".to_string(),
                beginner_mode: true,
                busy: false,
                status_text: String::new(),
            }),
            remote_ui_pending: Mutex::new(HashMap::new()),
            hotkey_bindings: Mutex::new(HashMap::new()),
            hotkey_statuses: Mutex::new(Vec::new()),
            control_port: AtomicU16::new(0),
            control_token: Mutex::new(String::new()),
            elevated: check_process_elevated(),
        }
    }
}

// 向前端实时广播最新引擎快照，确保 GUI 与 gt-ctl.exe 100% 同步
pub fn emit_state_changed(app: &AppHandle) -> Option<EngineSnapshot> {
    let state = app.state::<AppState>();
    let snap = {
        let mut eng = state.engine.lock().ok()?;
        eng.check_process_alive();
        eng.snapshot(false)
    };
    let _ = app.emit("gt-state-changed", &snap);
    Some(snap)
}

pub fn emit_toast(app: &AppHandle, message: impl Into<String>) {
    let _ = app.emit("gt-toast", message.into());
}

// 检测当前修改器进程是否以管理员权限运行（Windows TokenElevation）
pub fn check_process_elevated() -> bool {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::Security::{
            GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elev: TOKEN_ELEVATION = std::mem::zeroed();
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&mut elev as *mut TOKEN_ELEVATION) as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}
