//! Win32 内存引擎：进程/窗口/模块枚举、反作弊熔断、内存读写、改写保护位、暂停/恢复。

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use windows_sys::Win32::Foundation::{
    CloseHandle, BOOL, HANDLE, HWND, LPARAM, MAX_PATH, STILL_ACTIVE,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    FlushInstructionCache, ReadProcessMemory, WriteProcessMemory,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    VirtualProtectEx, VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT,
    PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_NOACCESS,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, IsWow64Process, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SUSPEND_RESUME, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};

pub const CHUNK: usize = 4 * 1024 * 1024;

const READABLE: &[u32] = &[0x02, 0x04, 0x08, 0x20, 0x40, 0x80];
const WRITABLE: &[u32] = &[0x04, 0x08, 0x40, 0x80];
const EXECUTABLE: &[u32] = &[0x10, 0x20, 0x40, 0x80];

// 常见联机网游与内核反作弊特征（检测到时默认熔断拒绝附加，避免误伤封号）
const ANTICHEAT_SIGNATURES: &[(&str, &str)] = &[
    ("easyanticheat", "Easy Anti-Cheat (EAC)"),
    ("beservice", "BattlEye"),
    ("bedaisy", "BattlEye"),
    ("vgk", "Riot Vanguard"),
    ("vgc", "Riot Vanguard"),
    ("ace-guard", "Tencent ACE"),
    ("sguard64", "Tencent ACE"),
    ("sguardsvc64", "Tencent ACE"),
    ("gamemon", "nProtect GameGuard"),
    ("nprotect", "nProtect GameGuard"),
    ("xhunter", "XIGNCODE3"),
    ("xigncode", "XIGNCODE3"),
    ("mhyprot", "HoYoverse Anti-Cheat"),
    ("hoyokprotect", "HoYoverse Anti-Cheat"),
    ("wellbia", "XIGNCODE3"),
    ("punkbuster", "PunkBuster"),
    ("faceit", "FACEIT Anti-Cheat"),
];

#[derive(Debug, Clone)]
pub struct GtError(pub String);

impl fmt::Display for GtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for GtError {}

pub type Result<T> = std::result::Result<T, GtError>;

// 数值与数据类型（扫描、改值、锁定与作弊表共用）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ValType {
    #[serde(rename = "i1")]
    I1,
    #[serde(rename = "i2")]
    I2,
    #[serde(rename = "i4")]
    I4,
    #[serde(rename = "i8")]
    I8,
    #[serde(rename = "u1")]
    U1,
    #[serde(rename = "u2")]
    U2,
    #[serde(rename = "u4")]
    U4,
    #[serde(rename = "u8")]
    U8,
    #[serde(rename = "f4")]
    F4,
    #[serde(rename = "f8")]
    F8,
    #[serde(rename = "utf8")]
    Utf8,
    #[serde(rename = "utf16")]
    Utf16,
    #[serde(rename = "bytes")]
    Bytes,
}

impl ValType {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "i1" | "int8" | "byte" => Some(Self::I1),
            "i2" | "int16" | "short" => Some(Self::I2),
            "i4" | "int32" | "int" => Some(Self::I4),
            "i8" | "int64" | "long" => Some(Self::I8),
            "u1" | "uint8" | "ubyte" => Some(Self::U1),
            "u2" | "uint16" | "ushort" => Some(Self::U2),
            "u4" | "uint32" | "uint" => Some(Self::U4),
            "u8" | "uint64" | "ulong" => Some(Self::U8),
            "f4" | "float" | "float32" => Some(Self::F4),
            "f8" | "double" | "float64" => Some(Self::F8),
            "utf8" | "str" | "string" => Some(Self::Utf8),
            "utf16" | "wstring" => Some(Self::Utf16),
            "bytes" | "aob" | "hex" => Some(Self::Bytes),
            _ => None,
        }
    }

    pub fn size(self) -> usize {
        match self {
            Self::I1 | Self::U1 => 1,
            Self::I2 | Self::U2 => 2,
            Self::I4 | Self::U4 | Self::F4 => 4,
            Self::I8 | Self::U8 | Self::F8 => 8,
            Self::Utf8 | Self::Utf16 | Self::Bytes => 0,
        }
    }

    pub fn default_alignment(self) -> u64 {
        match self {
            Self::I1 | Self::U1 | Self::Utf8 | Self::Bytes => 1,
            Self::I2 | Self::U2 | Self::Utf16 => 2,
            Self::I4 | Self::U4 | Self::F4 => 4,
            Self::I8 | Self::U8 | Self::F8 => 4,
        }
    }

    pub fn is_float(self) -> bool {
        matches!(self, Self::F4 | Self::F8)
    }

    pub fn is_numeric(self) -> bool {
        !matches!(self, Self::Utf8 | Self::Utf16 | Self::Bytes)
    }

    pub fn name(self) -> &'static str {
        match self {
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
            Self::Bytes => "bytes",
        }
    }
}

// 统一数值载荷（整数保留完整 64 位精度，不经由 f64 中转）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Val {
    I(i64),
    U(u64),
    F(f64),
    Str(String),
    Bytes(Vec<u8>),
}

impl PartialEq for Val {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Val::I(a), Val::I(b)) => a == b,
            (Val::U(a), Val::U(b)) => a == b,
            (Val::I(a), Val::U(b)) => *a >= 0 && (*a as u64) == *b,
            (Val::U(a), Val::I(b)) => *b >= 0 && *a == (*b as u64),
            (Val::F(a), Val::F(b)) => a == b,
            (Val::Str(a), Val::Str(b)) => a == b,
            (Val::Bytes(a), Val::Bytes(b)) => a == b,
            _ => match (self.as_f64_opt(), other.as_f64_opt()) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            },
        }
    }
}

impl Val {
    pub fn as_f64_opt(&self) -> Option<f64> {
        match self {
            Val::I(v) => Some(*v as f64),
            Val::U(v) => Some(*v as f64),
            Val::F(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Val::I(v) => Some(*v),
            Val::U(v) => i64::try_from(*v).ok(),
            Val::F(v) if v.is_finite() => Some(*v as i64),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Val::U(v) => Some(*v),
            Val::I(v) if *v >= 0 => Some(*v as u64),
            Val::F(v) if v.is_finite() && *v >= 0.0 => Some(*v as u64),
            _ => None,
        }
    }

    // 保留 64 位整数精度的数值比较
    pub fn cmp_numeric(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Val::I(a), Val::I(b)) => Some(a.cmp(b)),
            (Val::U(a), Val::U(b)) => Some(a.cmp(b)),
            (Val::I(a), Val::U(b)) => {
                if *a < 0 {
                    Some(Ordering::Less)
                } else {
                    Some((*a as u64).cmp(b))
                }
            }
            (Val::U(a), Val::I(b)) => {
                if *b < 0 {
                    Some(Ordering::Greater)
                } else {
                    Some(a.cmp(&(*b as u64)))
                }
            }
            _ => {
                let a = self.as_f64_opt()?;
                let b = other.as_f64_opt()?;
                a.partial_cmp(&b)
            }
        }
    }

    pub fn approx_eq(&self, target: &Self, eps: f64) -> bool {
        if eps <= 0.0 {
            return self == target;
        }
        match (self.as_f64_opt(), target.as_f64_opt()) {
            (Some(a), Some(b)) if a.is_finite() && b.is_finite() => (a - b).abs() <= eps,
            _ => self == target,
        }
    }

    pub fn to_display(&self) -> String {
        match self {
            Val::I(v) => v.to_string(),
            Val::U(v) => v.to_string(),
            Val::F(v) => {
                if !v.is_finite() {
                    return "NaN".to_string();
                }
                let formatted = format!("{:.6}", v);
                let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
                if trimmed.is_empty() || trimmed == "-0" {
                    "0".to_string()
                } else {
                    trimmed.to_string()
                }
            }
            Val::Str(s) => s.clone(),
            Val::Bytes(b) => b
                .iter()
                .map(|x| format!("{x:02X}"))
                .collect::<Vec<_>>()
                .join(" "),
        }
    }

    // 从 JSON 值按目标类型解析（兼容纯数字、字符串、及旧版 {"I":...}/{"F":...} 封装）
    pub fn from_json(t: ValType, raw: &serde_json::Value) -> Result<Self> {
        if let Some(obj) = raw.as_object() {
            if let Some(inner) = obj.get("I").or_else(|| obj.get("U")).or_else(|| obj.get("F")) {
                return Self::from_json(t, inner);
            }
        }
        match t {
            ValType::Utf8 | ValType::Utf16 => {
                if let Some(s) = raw.as_str() {
                    Ok(Val::Str(s.to_string()))
                } else {
                    Ok(Val::Str(raw.to_string()))
                }
            }
            ValType::Bytes => {
                if let Some(s) = raw.as_str() {
                    Ok(Val::Bytes(parse_hex_bytes(s)?))
                } else if let Some(arr) = raw.as_array() {
                    let mut out = Vec::with_capacity(arr.len());
                    for item in arr {
                        let n = item
                            .as_u64()
                            .ok_or_else(|| GtError("字节数组元素需为 0~255 整数".into()))?;
                        let b = u8::try_from(n)
                            .map_err(|_| GtError(format!("字节越界: {n}")))?;
                        out.push(b);
                    }
                    Ok(Val::Bytes(out))
                } else {
                    Err(GtError("bytes 类型需要十六进制字符串或字节数组".into()))
                }
            }
            ValType::F4 | ValType::F8 => {
                let f = if let Some(n) = raw.as_f64() {
                    n
                } else if let Some(s) = raw.as_str() {
                    s.trim()
                        .parse::<f64>()
                        .map_err(|_| GtError(format!("无效浮点数: {s}")))?
                } else {
                    return Err(GtError("需要有效数字".into()));
                };
                if !f.is_finite() {
                    return Err(GtError("不接受 NaN 或无穷大".into()));
                }
                Ok(Val::F(f))
            }
            ValType::I1 | ValType::I2 | ValType::I4 | ValType::I8 => {
                let v = if let Some(n) = raw.as_i64() {
                    n
                } else if let Some(s) = raw.as_str() {
                    parse_i64_str(s)?
                } else if let Some(n) = raw.as_f64() {
                    if !n.is_finite() || n.fract() != 0.0 {
                        return Err(GtError("整数类型不接受小数".into()));
                    }
                    if n < (i64::MIN as f64) || n > (i64::MAX as f64) {
                        return Err(GtError("整数超出 i64 范围".into()));
                    }
                    n as i64
                } else {
                    return Err(GtError("需要有效整数".into()));
                };
                check_signed_range(t, v)?;
                Ok(Val::I(v))
            }
            ValType::U1 | ValType::U2 | ValType::U4 | ValType::U8 => {
                let v = if let Some(n) = raw.as_u64() {
                    n
                } else if let Some(s) = raw.as_str() {
                    parse_u64_str(s)?
                } else if let Some(n) = raw.as_f64() {
                    if !n.is_finite() || n.fract() != 0.0 || n < 0.0 {
                        return Err(GtError("无符号整数不接受负数或小数".into()));
                    }
                    n as u64
                } else {
                    return Err(GtError("需要有效无符号整数".into()));
                };
                check_unsigned_range(t, v)?;
                Ok(Val::U(v))
            }
        }
    }

    // 从字符串按类型解析（供 CLI / 前端输入框使用）
    pub fn from_str(t: ValType, s: &str) -> Result<Self> {
        let trimmed = s.trim();
        match t {
            ValType::Utf8 | ValType::Utf16 => Ok(Val::Str(s.to_string())),
            ValType::Bytes => Ok(Val::Bytes(parse_hex_bytes(trimmed)?)),
            ValType::F4 | ValType::F8 => {
                let f = trimmed
                    .parse::<f64>()
                    .map_err(|_| GtError(format!("无效浮点数: {trimmed}")))?;
                if !f.is_finite() {
                    return Err(GtError("不接受 NaN 或无穷大".into()));
                }
                Ok(Val::F(f))
            }
            ValType::I1 | ValType::I2 | ValType::I4 | ValType::I8 => {
                let v = parse_i64_str(trimmed)?;
                check_signed_range(t, v)?;
                Ok(Val::I(v))
            }
            ValType::U1 | ValType::U2 | ValType::U4 | ValType::U8 => {
                let v = parse_u64_str(trimmed)?;
                check_unsigned_range(t, v)?;
                Ok(Val::U(v))
            }
        }
    }

    // 按类型打包成小端字节序列
    pub fn pack(&self, t: ValType) -> Option<Vec<u8>> {
        Some(match t {
            ValType::I1 => (self.as_i64()? as i8).to_le_bytes().to_vec(),
            ValType::I2 => (self.as_i64()? as i16).to_le_bytes().to_vec(),
            ValType::I4 => (self.as_i64()? as i32).to_le_bytes().to_vec(),
            ValType::I8 => self.as_i64()?.to_le_bytes().to_vec(),
            ValType::U1 => (self.as_u64()? as u8).to_le_bytes().to_vec(),
            ValType::U2 => (self.as_u64()? as u16).to_le_bytes().to_vec(),
            ValType::U4 => (self.as_u64()? as u32).to_le_bytes().to_vec(),
            ValType::U8 => self.as_u64()?.to_le_bytes().to_vec(),
            ValType::F4 => (self.as_f64_opt()? as f32).to_le_bytes().to_vec(),
            ValType::F8 => self.as_f64_opt()?.to_le_bytes().to_vec(),
            ValType::Utf8 => match self {
                Val::Str(s) => s.as_bytes().to_vec(),
                _ => return None,
            },
            ValType::Utf16 => match self {
                Val::Str(s) => s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect(),
                _ => return None,
            },
            ValType::Bytes => match self {
                Val::Bytes(b) => b.clone(),
                _ => return None,
            },
        })
    }

    // 从小端字节切片解包
    pub fn unpack(t: ValType, b: &[u8]) -> Option<Self> {
        Some(match t {
            ValType::I1 => Val::I(i8::from_le_bytes(b.get(..1)?.try_into().ok()?) as i64),
            ValType::I2 => Val::I(i16::from_le_bytes(b.get(..2)?.try_into().ok()?) as i64),
            ValType::I4 => Val::I(i32::from_le_bytes(b.get(..4)?.try_into().ok()?) as i64),
            ValType::I8 => Val::I(i64::from_le_bytes(b.get(..8)?.try_into().ok()?)),
            ValType::U1 => Val::U(u8::from_le_bytes(b.get(..1)?.try_into().ok()?) as u64),
            ValType::U2 => Val::U(u16::from_le_bytes(b.get(..2)?.try_into().ok()?) as u64),
            ValType::U4 => Val::U(u32::from_le_bytes(b.get(..4)?.try_into().ok()?) as u64),
            ValType::U8 => Val::U(u64::from_le_bytes(b.get(..8)?.try_into().ok()?)),
            ValType::F4 => {
                let v = f32::from_le_bytes(b.get(..4)?.try_into().ok()?) as f64;
                if !v.is_finite() {
                    return None;
                }
                Val::F(v)
            }
            ValType::F8 => {
                let v = f64::from_le_bytes(b.get(..8)?.try_into().ok()?);
                if !v.is_finite() {
                    return None;
                }
                Val::F(v)
            }
            ValType::Utf8 => {
                let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                Val::Str(String::from_utf8_lossy(&b[..end]).to_string())
            }
            ValType::Utf16 => {
                let mut units = Vec::new();
                for chunk in b.chunks_exact(2) {
                    let u = u16::from_le_bytes([chunk[0], chunk[1]]);
                    if u == 0 {
                        break;
                    }
                    units.push(u);
                }
                Val::Str(String::from_utf16_lossy(&units))
            }
            ValType::Bytes => Val::Bytes(b.to_vec()),
        })
    }
}

fn check_signed_range(t: ValType, v: i64) -> Result<()> {
    let ok = match t {
        ValType::I1 => (i8::MIN as i64..=i8::MAX as i64).contains(&v),
        ValType::I2 => (i16::MIN as i64..=i16::MAX as i64).contains(&v),
        ValType::I4 => (i32::MIN as i64..=i32::MAX as i64).contains(&v),
        ValType::I8 => true,
        _ => true,
    };
    if !ok {
        return Err(GtError(format!("数值 {v} 超出 {} 范围", t.name())));
    }
    Ok(())
}

fn check_unsigned_range(t: ValType, v: u64) -> Result<()> {
    let ok = match t {
        ValType::U1 => v <= u8::MAX as u64,
        ValType::U2 => v <= u16::MAX as u64,
        ValType::U4 => v <= u32::MAX as u64,
        ValType::U8 => true,
        _ => true,
    };
    if !ok {
        return Err(GtError(format!("数值 {v} 超出 {} 范围", t.name())));
    }
    Ok(())
}

fn parse_i64_str(s: &str) -> Result<i64> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).map_err(|_| GtError(format!("无效十六进制整数: {t}")))
    } else if let Some(hex) = t.strip_prefix("-0x").or_else(|| t.strip_prefix("-0X")) {
        i64::from_str_radix(hex, 16)
            .map(|n| -n)
            .map_err(|_| GtError(format!("无效十六进制整数: {t}")))
    } else {
        t.parse::<i64>()
            .map_err(|_| GtError(format!("无效整数: {t}")))
    }
}

fn parse_u64_str(s: &str) -> Result<u64> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|_| GtError(format!("无效十六进制无符号整数: {t}")))
    } else {
        t.parse::<u64>()
            .map_err(|_| GtError(format!("无效无符号整数: {t}")))
    }
}

// 解析十六进制地址（兼容 0x/0X 前缀、纯十六进制或十进制数字）
pub fn parse_addr_str(s: &str) -> Option<u64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok();
    }
    if t.chars().any(|c| matches!(c, 'a'..='f' | 'A'..='F')) {
        return u64::from_str_radix(t, 16).ok();
    }
    u64::from_str_radix(t, 16).ok().or_else(|| t.parse::<u64>().ok())
}

pub fn parse_addr_json(v: &serde_json::Value) -> Option<u64> {
    if let Some(s) = v.as_str() {
        parse_addr_str(s)
    } else {
        v.as_u64()
    }
}

pub fn parse_offset_str(s: &str) -> Option<i64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = t.strip_prefix('-') {
        (true, r.trim())
    } else if let Some(r) = t.strip_prefix('+') {
        (false, r.trim())
    } else {
        (false, t)
    };
    let mag = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()?
    } else if rest.chars().any(|c| matches!(c, 'a'..='f' | 'A'..='F')) {
        i64::from_str_radix(rest, 16).ok()?
    } else {
        rest.parse::<i64>().ok()?
    };
    Some(if neg { -mag } else { mag })
}

pub fn format_addr(addr: u64) -> String {
    format!("0x{addr:X}")
}

pub fn parse_hex_bytes(s: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for tk in s.replace(',', " ").split_whitespace() {
        let clean = tk.strip_prefix("0x").or_else(|| tk.strip_prefix("0X")).unwrap_or(tk);
        let b = u8::from_str_radix(clean, 16)
            .map_err(|_| GtError(format!("非法十六进制字节: {tk}")))?;
        out.push(b);
    }
    if out.is_empty() {
        return Err(GtError("字节序列不能为空".into()));
    }
    Ok(out)
}

pub fn format_hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn detect_anticheat_name(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    for (needle, label) in ANTICHEAT_SIGNATURES {
        if lower.contains(needle) {
            return Some(label);
        }
    }
    None
}

// 进程摘要（附带可见窗口标题与反作弊标记）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub window_title: Option<String>,
    pub exe_path: Option<String>,
    pub is_wow64: Option<bool>,
    pub anticheat: Option<String>,
}

// 目标进程加载模块信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleInfo {
    pub name: String,
    pub base: u64,
    pub base_hex: String,
    pub size: u64,
    pub path: String,
}

// 已提交可读内存区域
#[derive(Debug, Clone, Serialize)]
pub struct Region {
    pub base: u64,
    pub size: u64,
    pub protect: u32,
    pub writable: bool,
    pub executable: bool,
}

type NtProcessFn = unsafe extern "system" fn(HANDLE) -> i32;

pub struct Process {
    pub pid: u32,
    pub name: String,
    pub window_title: Option<String>,
    pub exe_path: Option<String>,
    pub handle: HANDLE,
    pub readonly: bool,
    pub is_wow64: bool,
    suspended: AtomicBool,
}

unsafe impl Send for Process {}
unsafe impl Sync for Process {}

impl Process {
    pub fn open(pid: u32, name: &str, window_title: Option<String>) -> Result<Self> {
        if pid == 0 {
            return Err(GtError("无效进程 PID (0)".into()));
        }
        if pid == std::process::id() {
            return Err(GtError("禁止附加修改器自身进程".into()));
        }
        if let Some(ac) = detect_anticheat_name(name) {
            return Err(GtError(format!(
                "检测到联机反作弊组件（{ac}），本工具仅支持离线单机游戏，已安全拒绝附加"
            )));
        }

        unsafe {
            let full_access = PROCESS_QUERY_INFORMATION
                | PROCESS_VM_READ
                | PROCESS_VM_WRITE
                | PROCESS_VM_OPERATION
                | PROCESS_SUSPEND_RESUME;
            let mut h = OpenProcess(full_access, 0, pid);
            let readonly;
            if h.is_null() {
                h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
                if h.is_null() {
                    return Err(GtError(format!(
                        "无法打开进程 {name} ({pid})：目标可能以管理员权限运行或受系统保护，请右键以管理员身份运行本工具"
                    )));
                }
                readonly = true;
            } else {
                readonly = false;
            }

            let exe_path = query_exe_path(h);
            let is_wow64 = query_is_wow64(h);

            let proc = Self {
                pid,
                name: name.to_string(),
                window_title,
                exe_path,
                handle: h,
                readonly,
                is_wow64,
                suspended: AtomicBool::new(false),
            };

            if let Some(ac) = proc.check_loaded_anticheat() {
                return Err(GtError(format!(
                    "目标进程加载了联机反作弊模块（{ac}），为防封号已自动中断附加。本工具仅限离线单机游戏"
                )));
            }

            Ok(proc)
        }
    }

    pub fn is_alive(&self) -> bool {
        unsafe {
            let mut code: u32 = 0;
            GetExitCodeProcess(self.handle, &mut code) != 0 && code == STILL_ACTIVE as u32
        }
    }

    pub fn pointer_size(&self) -> usize {
        if self.is_wow64 {
            4
        } else {
            8
        }
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended.load(AtomicOrdering::Acquire)
    }

    // 读取到外部复用的缓冲区中（避免热点路径重复分配内存）
    pub fn read_into(&self, addr: u64, buf: &mut [u8]) -> usize {
        let mut total = 0usize;
        let mut cur = addr;
        unsafe {
            while total < buf.len() {
                let n = (buf.len() - total).min(CHUNK);
                let mut got: usize = 0;
                let ok = ReadProcessMemory(
                    self.handle,
                    cur as *const _,
                    buf[total..total + n].as_mut_ptr() as *mut _,
                    n,
                    &mut got,
                );
                if ok == 0 || got == 0 {
                    break;
                }
                total += got;
                cur = cur.saturating_add(got as u64);
            }
        }
        total
    }

    pub fn read(&self, addr: u64, size: usize) -> Vec<u8> {
        if size == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size];
        let got = self.read_into(addr, &mut buf);
        buf.truncate(got);
        buf
    }

    pub fn write(&self, addr: u64, data: &[u8]) -> bool {
        if self.readonly || data.is_empty() {
            return false;
        }
        let mut cur = addr;
        let mut off = 0usize;
        unsafe {
            while off < data.len() {
                let n = (data.len() - off).min(CHUNK);
                let mut got: usize = 0;
                let ok = WriteProcessMemory(
                    self.handle,
                    cur as *const _,
                    data[off..off + n].as_ptr() as *const _,
                    n,
                    &mut got,
                );
                if ok == 0 || got != n {
                    return false;
                }
                off += n;
                cur = cur.saturating_add(n as u64);
            }
        }
        true
    }

    // 修改代码段/只读页保护位并安全写入，返回原字节并刷新指令缓存
    pub fn write_protected(&self, addr: u64, data: &[u8]) -> Result<Vec<u8>> {
        if self.readonly {
            return Err(GtError("当前为只读附加，需要管理员权限才能写入代码补丁".into()));
        }
        if data.is_empty() {
            return Err(GtError("写入字节为空".into()));
        }
        let original = self.read(addr, data.len());
        if original.len() != data.len() {
            return Err(GtError(format!(
                "无法读取地址 {} 处原始字节（期望 {} 字节，仅读到 {} 字节）",
                format_addr(addr),
                data.len(),
                original.len()
            )));
        }
        unsafe {
            let mut old_prot: u32 = 0;
            let ok_prot = VirtualProtectEx(
                self.handle,
                addr as *const _,
                data.len(),
                PAGE_EXECUTE_READWRITE,
                &mut old_prot,
            );
            if ok_prot == 0 {
                return Err(GtError(format!(
                    "VirtualProtectEx 修改 {} 内存保护失败",
                    format_addr(addr)
                )));
            }
            let wrote = self.write(addr, data);
            if wrote {
                FlushInstructionCache(self.handle, addr as *const _, data.len());
            }
            let mut dummy: u32 = 0;
            VirtualProtectEx(self.handle, addr as *const _, data.len(), old_prot, &mut dummy);
            if !wrote {
                return Err(GtError(format!(
                    "WriteProcessMemory 写入 {} 失败",
                    format_addr(addr)
                )));
            }
        }
        Ok(original)
    }

    pub fn read_val(&self, addr: u64, t: ValType) -> Option<Val> {
        let sz = match t {
            ValType::Utf8 => 128,
            ValType::Utf16 => 256,
            ValType::Bytes => 16,
            _ => t.size(),
        };
        let b = self.read(addr, sz);
        if t.is_numeric() && b.len() < sz {
            return None;
        }
        if b.is_empty() {
            return None;
        }
        Val::unpack(t, &b)
    }

    pub fn write_val(&self, addr: u64, t: ValType, v: &Val) -> bool {
        match v.pack(t) {
            Some(b) => self.write(addr, &b),
            None => false,
        }
    }

    // 暂停目标进程全部线程（便于抓取瞬时数值）
    pub fn suspend(&self) -> Result<()> {
        if self.readonly {
            return Err(GtError("只读权限无法暂停目标进程".into()));
        }
        if self.suspended.load(AtomicOrdering::Acquire) {
            return Ok(());
        }
        call_nt_process_fn(b"NtSuspendProcess\0", self.handle)?;
        self.suspended.store(true, AtomicOrdering::Release);
        Ok(())
    }

    // 恢复目标进程运行
    pub fn resume(&self) -> Result<()> {
        if !self.suspended.load(AtomicOrdering::Acquire) {
            return Ok(());
        }
        call_nt_process_fn(b"NtResumeProcess\0", self.handle)?;
        self.suspended.store(false, AtomicOrdering::Release);
        Ok(())
    }

    // 枚举目标进程加载的模块（用于指针链基址与模块限定扫描）
    pub fn modules(&self) -> Result<Vec<ModuleInfo>> {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, self.pid);
            if (snap as isize) == -1 {
                return Err(GtError("枚举目标进程模块失败（可能需要管理员权限）".into()));
            }
            let mut out = Vec::new();
            let mut me: MODULEENTRY32W = std::mem::zeroed();
            me.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
            let mut ok = Module32FirstW(snap, &mut me);
            while ok != 0 {
                let name = utf16_cstr(&me.szModule);
                let path = utf16_cstr(&me.szExePath);
                let base = me.modBaseAddr as u64;
                out.push(ModuleInfo {
                    name,
                    base,
                    base_hex: format_addr(base),
                    size: me.modBaseSize as u64,
                    path,
                });
                ok = Module32NextW(snap, &mut me);
            }
            CloseHandle(snap);
            Ok(out)
        }
    }

    pub fn check_loaded_anticheat(&self) -> Option<String> {
        let mods = self.modules().ok()?;
        for m in mods {
            if let Some(ac) = detect_anticheat_name(&m.name) {
                return Some(format!("{ac} ({})", m.name));
            }
        }
        None
    }

    // 遍历已提交可读区域（按系统最大用户地址上限停止，合并相邻同保护区）
    pub fn regions(&self, writable_only: bool, executable_only: bool) -> Vec<Region> {
        unsafe {
            let mut sys_info: SYSTEM_INFO = std::mem::zeroed();
            GetSystemInfo(&mut sys_info);
            let max_addr = (sys_info.lpMaximumApplicationAddress as u64).max(0x7FFF_FFFF);

            let mut out: Vec<Region> = Vec::new();
            let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let mut addr: u64 = sys_info.lpMinimumApplicationAddress as u64;

            while addr < max_addr {
                let ret = VirtualQueryEx(
                    self.handle,
                    addr as *const _,
                    &mut mbi,
                    std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                );
                if ret == 0 {
                    break;
                }
                let base = mbi.BaseAddress as u64;
                let size = mbi.RegionSize as u64;
                if size == 0 {
                    break;
                }
                let prot = mbi.Protect & 0xFF;
                if mbi.State == MEM_COMMIT
                    && READABLE.contains(&prot)
                    && (mbi.Protect & PAGE_GUARD) == 0
                    && (mbi.Protect & PAGE_NOACCESS) == 0
                {
                    let wr = WRITABLE.contains(&prot);
                    let ex = EXECUTABLE.contains(&prot);
                    if (!writable_only || wr) && (!executable_only || ex) {
                        if let Some(last) = out.last_mut() {
                            if last.base + last.size == base
                                && last.protect == mbi.Protect
                                && last.size < 128 * 1024 * 1024
                            {
                                last.size += size;
                                match base.checked_add(size) {
                                    Some(next) => addr = next,
                                    None => break,
                                }
                                continue;
                            }
                        }
                        out.push(Region {
                            base,
                            size,
                            protect: mbi.Protect,
                            writable: wr,
                            executable: ex,
                        });
                    }
                }
                match base.checked_add(size) {
                    Some(next) if next > addr => addr = next,
                    _ => break,
                }
            }
            out
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.suspended.load(AtomicOrdering::Acquire) {
            let _ = self.resume();
        }
        unsafe { CloseHandle(self.handle) };
    }
}

fn call_nt_process_fn(func_name: &[u8], handle: HANDLE) -> Result<()> {
    unsafe {
        let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        let hmod = GetModuleHandleW(ntdll.as_ptr());
        if hmod.is_null() {
            return Err(GtError("无法获取 ntdll.dll 句柄".into()));
        }
        let proc_ptr = GetProcAddress(hmod, func_name.as_ptr());
        let Some(f) = proc_ptr else {
            return Err(GtError("ntdll 未导出目标进程控制函数".into()));
        };
        let typed: NtProcessFn = std::mem::transmute(f);
        let status = typed(handle);
        if status < 0 {
            return Err(GtError(format!(
                "进程暂停/恢复调用失败 (NTSTATUS=0x{:08X})",
                status as u32
            )));
        }
        Ok(())
    }
}

fn query_exe_path(handle: HANDLE) -> Option<String> {
    unsafe {
        let mut buf = vec![0u16; MAX_PATH as usize * 4];
        let mut len = buf.len() as u32;
        if QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0
            && len > 0
        {
            return Some(String::from_utf16_lossy(&buf[..len as usize]));
        }
        None
    }
}

fn query_is_wow64(handle: HANDLE) -> bool {
    unsafe {
        let mut wow: BOOL = 0;
        if IsWow64Process(handle, &mut wow) != 0 {
            return wow != 0;
        }
        false
    }
}

fn utf16_cstr(slice: &[u16]) -> String {
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len])
}

// 收集可见顶层窗口标题，按 PID 映射
fn collect_visible_windows() -> HashMap<u32, String> {
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return 1;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if got > 0 {
            let title = String::from_utf16_lossy(&buf[..got as usize])
                .trim()
                .to_string();
            if !title.is_empty() {
                let map = &mut *(lparam as *mut HashMap<u32, String>);
                map.entry(pid).or_insert(title);
            }
        }
        1
    }

    let mut map: HashMap<u32, String> = HashMap::new();
    unsafe {
        EnumWindows(Some(enum_cb), (&mut map as *mut HashMap<u32, String>) as LPARAM);
    }
    map
}

// 枚举当前系统进程（附带可见窗口标题与反作弊标记，有窗口者排在前列）
pub fn list_processes() -> Result<Vec<ProcessInfo>> {
    let windows = collect_visible_windows();
    let self_pid = std::process::id();

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if (snap as isize) == -1 {
            return Err(GtError("CreateToolhelp32Snapshot 失败".into()));
        }
        let mut out = Vec::new();
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut pe);
        while ok != 0 {
            let pid = pe.th32ProcessID;
            if pid > 4 && pid != self_pid {
                let name = utf16_cstr(&pe.szExeFile);
                let lower = name.to_ascii_lowercase();
                if !matches!(
                    lower.as_str(),
                    "system" | "registry" | "smss.exe" | "csrss.exe" | "wininit.exe" | "services.exe" | "lsass.exe" | "memory compression"
                ) {
                    let window_title = windows.get(&pid).cloned();
                    let anticheat = detect_anticheat_name(&name).map(|s| s.to_string());
                    // 仅对拥有可见窗口的进程轻查路径/位数，避免枚举几百个后台进程耗时
                    let (exe_path, is_wow64) = if window_title.is_some() {
                        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                        if !h.is_null() {
                            let ep = query_exe_path(h);
                            let wow = Some(query_is_wow64(h));
                            CloseHandle(h);
                            (ep, wow)
                        } else {
                            (None, None)
                        }
                    } else {
                        (None, None)
                    };
                    out.push(ProcessInfo {
                        pid,
                        name,
                        window_title,
                        exe_path,
                        is_wow64,
                        anticheat,
                    });
                }
            }
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);

        out.sort_by(|a, b| {
            let a_win = a.window_title.is_some();
            let b_win = b.window_title.is_some();
            b_win
                .cmp(&a_win)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
                .then_with(|| a.pid.cmp(&b.pid))
        });

        Ok(out)
    }
}
