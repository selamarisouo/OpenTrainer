//! 零脚本声明式修改包（.gtpack.json）与按游戏自动存档配置。
//! 严禁包含任何脚本代码、Shell 命令或外部可执行体，彻底消除恶意修改表风险。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

use crate::memory::{format_addr, parse_addr_str, GtError, Result, Val, ValType};
use crate::patcher::CodePatch;
use crate::pointer::PointerChain;

pub const PACK_SCHEMA: &str = "gametrainer.pack.v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheatKind {
    Address,
    Pointer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheatItem {
    pub id: String,
    pub name: String,
    pub kind: CheatKind,
    pub addr: Option<String>,
    pub pointer: Option<PointerChain>,
    pub typecode: ValType,
    pub value: Option<String>,
    pub original_value: Option<String>,
    pub freeze_value: Option<String>,
    pub frozen: bool,
    pub hotkey: Option<String>,
    #[serde(default)]
    pub resolved_addr: Option<String>,
    #[serde(default)]
    pub changed: bool,
}

impl CheatItem {
    pub fn parsed_addr(&self) -> Option<u64> {
        self.addr.as_deref().and_then(parse_addr_str)
    }

    pub fn parsed_freeze_val(&self) -> Option<Val> {
        let s = self
            .freeze_value
            .as_deref()
            .or(self.value.as_deref())?;
        Val::from_str(self.typecode, s).ok()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackMeta {
    pub game: String,
    pub process: String,
    pub arch: String,
    #[serde(default)]
    pub game_version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub notes: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GtPack {
    pub schema: String,
    pub meta: PackMeta,
    #[serde(default)]
    pub cheats: Vec<CheatItem>,
    #[serde(default)]
    pub patches: Vec<CodePatch>,
}

// 统一数据目录：%LOCALAPPDATA%\OpenTrainer（测试模式走临时目录）
pub fn app_data_dir() -> PathBuf {
    if cfg!(test) {
        let dir = std::env::temp_dir().join("opentrain_rs_test_data");
        let _ = fs::create_dir_all(&dir);
        return dir;
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let dir = PathBuf::from(local).join("OpenTrainer");
        let _ = fs::create_dir_all(&dir);
        return dir;
    }
    let dir = std::env::temp_dir().join("OpenTrainer");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn profiles_dir() -> PathBuf {
    let dir = app_data_dir().join("profiles");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn profile_path_for(process_name: &str) -> PathBuf {
    let key = process_name.trim().to_ascii_lowercase();
    let digest = Sha256::digest(key.as_bytes());
    let name = format!("{}.gtpack.json", hex::encode(digest));
    profiles_dir().join(name)
}

// 原子写入文件（先写临时文件再替换，避免中途崩溃损坏配置）
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| GtError(format!("创建目录失败 {}: {e}", parent.display())))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|e| GtError(format!("写入临时文件失败: {e}")))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        GtError(format!("替换文件失败 {}: {e}", path.display()))
    })
}

pub fn save_profile(pack: &GtPack) -> Result<PathBuf> {
    if pack.meta.process.trim().is_empty() {
        return Err(GtError("保存配置需要进程名".into()));
    }
    let path = profile_path_for(&pack.meta.process);
    export_pack(pack, &path)?;
    Ok(path)
}

pub fn load_profile(process_name: &str) -> Option<GtPack> {
    if process_name.trim().is_empty() {
        return None;
    }
    let path = profile_path_for(process_name);
    import_pack(&path).ok()
}

pub fn export_pack(pack: &GtPack, path: &Path) -> Result<()> {
    let mut clean = pack.clone();
    clean.schema = PACK_SCHEMA.to_string();
    // 导出时统一将地址规范化为 0x 大写十六进制，且默认导出补丁为未激活态防导入即自动改写
    for c in &mut clean.cheats {
        if let Some(a) = c.parsed_addr() {
            c.addr = Some(format_addr(a));
        }
        c.resolved_addr = None;
        c.changed = false;
    }
    for p in &mut clean.patches {
        p.enabled = false;
        p.resolved_addr = None;
    }
    let json_bytes = serde_json::to_vec_pretty(&clean)
        .map_err(|e| GtError(format!("序列化修改包失败: {e}")))?;
    atomic_write(path, &json_bytes)
}

// 严格校验导入的 .gtpack.json（拒绝任何非法脚本字段或格式错误）
pub fn import_pack(path: &Path) -> Result<GtPack> {
    let raw = fs::read(path)
        .map_err(|e| GtError(format!("读取修改包失败 {}: {e}", path.display())))?;
    let val: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|e| GtError(format!("修改包不是合法 JSON: {e}")))?;

    if let Some(obj) = val.as_object() {
        for forbidden in ["script", "lua", "command", "exec", "shell", "dll"] {
            if obj.contains_key(forbidden) {
                return Err(GtError(format!(
                    "安全拦截：修改包包含禁止的可执行字段 '{forbidden}'，本工具只接受零脚本声明式修改包"
                )));
            }
        }
    }

    let mut pack: GtPack = serde_json::from_value(val)
        .map_err(|e| GtError(format!("修改包结构校验失败: {e}")))?;
    if pack.schema != PACK_SCHEMA {
        return Err(GtError(format!(
            "不支持的修改包版本 '{}'（当前支持 {}）",
            pack.schema, PACK_SCHEMA
        )));
    }
    // 校验所有补丁字节均合法，且默认保持未启用由用户确认开启
    for p in &mut pack.patches {
        crate::scanner::parse_aob(&p.pattern)?;
        crate::memory::parse_hex_bytes(&p.patch_bytes)?;
        if let Some(ref exp) = p.expected_bytes {
            if !exp.trim().is_empty() {
                crate::memory::parse_hex_bytes(exp)?;
            }
        }
        p.enabled = false;
        p.resolved_addr = None;
    }
    Ok(pack)
}
