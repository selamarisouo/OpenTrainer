//! 后台冻结引擎：支持固定地址与多级指针链动态重算、在线调整刷新间隔、目标进程退出自动停机。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::memory::{ModuleInfo, Process, Val, ValType};
use crate::pointer::{resolve_chain, PointerChain};

#[derive(Debug, Clone)]
pub enum FreezeTarget {
    Addr(u64),
    Pointer(PointerChain),
}

#[derive(Debug, Clone)]
pub struct FreezeEntry {
    pub id: String,
    pub target: FreezeTarget,
    pub typecode: ValType,
    pub value: Val,
}

pub struct Freezer {
    proc: Arc<Process>,
    modules: Arc<Mutex<Vec<ModuleInfo>>>,
    entries: Arc<Mutex<HashMap<String, FreezeEntry>>>,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    interval_ms: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

impl Freezer {
    pub fn new(proc: Arc<Process>, modules: Vec<ModuleInfo>, interval_ms: u64) -> Self {
        Self {
            proc,
            modules: Arc::new(Mutex::new(modules)),
            entries: Arc::new(Mutex::new(HashMap::new())),
            stop: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(true)),
            interval_ms: Arc::new(AtomicU64::new(interval_ms.clamp(10, 2000))),
            handle: None,
        }
    }

    pub fn start(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let proc = self.proc.clone();
        let modules = self.modules.clone();
        let entries = self.entries.clone();
        let stop = self.stop.clone();
        let alive = self.alive.clone();
        let interval_ms = self.interval_ms.clone();

        self.handle = Some(std::thread::spawn(move || {
            let mut last_alive_check = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                if last_alive_check.elapsed() >= Duration::from_millis(800) {
                    if !proc.is_alive() {
                        alive.store(false, Ordering::Release);
                        break;
                    }
                    last_alive_check = Instant::now();
                }

                // 若目标被用户主动暂停，跳过本轮回写避免无意义调用
                if !proc.is_suspended() {
                    let snap: Vec<FreezeEntry> = entries
                        .lock()
                        .map(|m| m.values().cloned().collect())
                        .unwrap_or_default();
                    if !snap.is_empty() {
                        let mods = modules.lock().map(|m| m.clone()).unwrap_or_default();
                        for entry in snap {
                            let resolved = match &entry.target {
                                FreezeTarget::Addr(a) => Some(*a),
                                FreezeTarget::Pointer(chain) => resolve_chain(&proc, &mods, chain),
                            };
                            if let Some(addr) = resolved {
                                let _ = proc.write_val(addr, entry.typecode, &entry.value);
                            }
                        }
                    }
                }

                let ms = interval_ms.load(Ordering::Relaxed).clamp(10, 2000);
                std::thread::sleep(Duration::from_millis(ms));
            }
        }));
    }

    pub fn is_target_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn set_interval_ms(&self, ms: u64) {
        self.interval_ms.store(ms.clamp(10, 2000), Ordering::Relaxed);
    }

    pub fn interval_ms(&self) -> u64 {
        self.interval_ms.load(Ordering::Relaxed)
    }

    pub fn update_modules(&self, mods: Vec<ModuleInfo>) {
        if let Ok(mut guard) = self.modules.lock() {
            *guard = mods;
        }
    }

    pub fn set(&self, entry: FreezeEntry) {
        if let Ok(mut m) = self.entries.lock() {
            m.insert(entry.id.clone(), entry);
        }
    }

    pub fn remove(&self, id: &str) {
        if let Ok(mut m) = self.entries.lock() {
            m.remove(id);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut m) = self.entries.lock() {
            m.clear();
        }
    }

    pub fn count(&self) -> usize {
        self.entries.lock().map(|m| m.len()).unwrap_or(0)
    }

    pub fn snapshot(&self) -> Vec<FreezeEntry> {
        self.entries
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }
}

impl Drop for Freezer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
