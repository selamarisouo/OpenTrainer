//! 本机控制桥：供 gt-ctl.exe 自动发现运行中的游改工坊窗口并安全通信（复刻 voice-studio 架构）。

pub mod handlers;
pub mod http;

use chrono::Local;
use gt_core::pack::{app_data_dir, atomic_write};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

use crate::state::AppState;

const MAX_CONCURRENT_CONNS: usize = 16;
pub(super) const MAX_HEADER_BYTES: usize = 16 * 1024;
pub(super) const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

static REMOTE_UI_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

// 写入 %LOCALAPPDATA%\OpenTrainer\runtime.json，供 gt-ctl.exe 自动发现端口与令牌
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInfo {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub version: String,
    pub data_dir: String,
    pub exe_path: String,
    pub elevated: bool,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteUiRequestPayload {
    pub req_id: String,
    pub kind: String,
    pub payload: Value,
}

pub fn user_runtime_info_path() -> PathBuf {
    app_data_dir().join("runtime.json")
}

// 使用操作系统 CSPRNG 生成 256-bit 随机 Bearer Token
pub(super) fn generate_session_token() -> String {
    let mut raw = [0u8; 32];
    if getrandom::fill(&mut raw).is_ok() {
        return hex::encode(raw);
    }
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.update(nanos.to_le_bytes());
    hasher.update((&raw as *const [u8; 32] as usize).to_le_bytes());
    hex::encode(hasher.finalize())
}

pub(super) fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn cleanup_runtime_files() {
    let my_pid = std::process::id();
    let path = user_runtime_info_path();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(info) = serde_json::from_str::<RuntimeInfo>(&raw) {
            if info.pid == my_pid {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

struct ConnPermit {
    active: Arc<AtomicUsize>,
}

impl Drop for ConnPermit {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

// 启动仅绑定 127.0.0.1 的本机控制服务（动态端口 17920..=17940 + 256-bit Token + Host/Origin 校验）
pub fn start_local_control_server(app: AppHandle) {
    let mut bound: Option<TcpListener> = None;
    for port in 17920u16..=17940u16 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) {
            bound = Some(listener);
            break;
        }
    }
    let listener = match bound.or_else(|| TcpListener::bind(("127.0.0.1", 0)).ok()) {
        Some(l) => l,
        None => {
            eprintln!("[control] 无法绑定本机控制端口 127.0.0.1");
            return;
        }
    };

    let Ok(local_addr) = listener.local_addr() else {
        return;
    };
    let port = local_addr.port();
    let token = generate_session_token();
    let exe_path = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let state = app.state::<AppState>();
    state.control_port.store(port, Ordering::SeqCst);
    if let Ok(mut guard) = state.control_token.lock() {
        *guard = token.clone();
    }

    let runtime = RuntimeInfo {
        pid: std::process::id(),
        port,
        token: token.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        data_dir: app_data_dir().to_string_lossy().to_string(),
        exe_path,
        elevated: state.elevated,
        started_at: Local::now().to_rfc3339(),
    };
    if let Ok(json_text) = serde_json::to_string_pretty(&runtime) {
        let _ = atomic_write(&user_runtime_info_path(), json_text.as_bytes());
    }

    let active_conns = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(mut stream) = incoming else {
                continue;
            };
            let prev = active_conns.fetch_add(1, Ordering::AcqRel);
            if prev >= MAX_CONCURRENT_CONNS {
                active_conns.fetch_sub(1, Ordering::AcqRel);
                http::write_json_response(
                    &mut stream,
                    429,
                    &json!({ "ok": false, "error": "本机控制接口并发连接数过多，请稍后重试" }),
                );
                continue;
            }
            let permit = ConnPermit {
                active: active_conns.clone(),
            };
            let app_c = app.clone();
            let token_c = token.clone();
            std::thread::spawn(move || {
                let _permit = permit;
                http::handle_client(stream, &app_c, &token_c, port);
            });
        }
    });
}

pub fn bring_main_window_front(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

// 通过 Tauri 事件向前端派发远程 UI 指令并同步等待回执（支持 ui tree / click / set / navigate）
pub(super) fn dispatch_remote_ui_request(
    app: &AppHandle,
    kind: &str,
    payload: Value,
    timeout_ms: u64,
) -> Result<Value, (u16, String)> {
    let state = app.state::<AppState>();
    if !state.ui_ready.load(Ordering::SeqCst) {
        return Err((503, "游改工坊主界面仍在初始化中，请稍后重试".to_string()));
    }

    let seq = REMOTE_UI_REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    let req_id = format!("rui_{}_{}", std::process::id(), seq);
    let (tx, rx) = std::sync::mpsc::channel::<Value>();

    {
        let mut pending = state
            .remote_ui_pending
            .lock()
            .map_err(|e| (500, e.to_string()))?;
        pending.insert(req_id.clone(), tx);
    }

    struct PendingCleanup<'a> {
        state: &'a AppState,
        req_id: String,
    }
    impl Drop for PendingCleanup<'_> {
        fn drop(&mut self) {
            if let Ok(mut pending) = self.state.remote_ui_pending.lock() {
                pending.remove(&self.req_id);
            }
        }
    }
    let _cleanup = PendingCleanup {
        state: state.inner(),
        req_id: req_id.clone(),
    };

    let req_payload = RemoteUiRequestPayload {
        req_id,
        kind: kind.to_string(),
        payload,
    };
    if let Err(e) = app.emit("remote-ui-request", &req_payload) {
        return Err((500, format!("向前端派发 UI 指令失败: {e}")));
    }

    let wait = Duration::from_millis(timeout_ms.clamp(1_000, 60_000));
    match rx.recv_timeout(wait) {
        Ok(val) => Ok(val),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err((
            504,
            format!("前端响应远程 UI 指令 '{kind}' 超时（>{}ms）", wait.as_millis()),
        )),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err((500, "前端远程 UI 响应通道意外中断".to_string()))
        }
    }
}
