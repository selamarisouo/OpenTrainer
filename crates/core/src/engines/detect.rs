//! 游戏引擎自动识别：根据进程模块与目录结构判断引擎，向玩家和 AI 推荐最优修改路线。

use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::memory::{ModuleInfo, Process};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameEngineKind {
    UnityMono,
    UnityMonoNaninovel,
    UnityIl2Cpp,
    UnrealEngine,
    Godot,
    RpgMaker,
    RenPy,
    GenericNative,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineDetection {
    pub kind: GameEngineKind,
    pub label: String,
    pub summary: String,
    pub recommended_methods: Vec<String>,
    pub save_hints: Vec<String>,
}

pub fn detect_engine(proc: &Process, modules: &[ModuleInfo]) -> EngineDetection {
    let mod_names: Vec<String> = modules
        .iter()
        .map(|m| m.name.to_ascii_lowercase())
        .collect();
    let has_mod = |needle: &str| mod_names.iter().any(|m| m.contains(needle));

    let exe_dir = proc
        .exe_path
        .as_deref()
        .and_then(|p| Path::new(p).parent());

    // 1. Unity Mono / Naninovel / IL2CPP
    if has_mod("unityplayer.dll") || has_mod("mono-2.0-bdwgc.dll") || has_mod("gameassembly.dll") {
        let is_il2cpp = has_mod("gameassembly.dll");
        if is_il2cpp {
            return EngineDetection {
                kind: GameEngineKind::UnityIl2Cpp,
                label: "Unity (IL2CPP)".to_string(),
                summary: "检测到 Unity IL2CPP 引擎游戏，数值多为整数或单精度浮点，部分游戏含 PlayerPrefs/JSON 存档。".to_string(),
                recommended_methods: vec![
                    "首选「智能扫描 (auto)」或浮点近似匹配".to_string(),
                    "血条/隐藏值用「未知初始值」模式".to_string(),
                    "长期复用可结合 GameAssembly.dll 模块指针链或 AOB 补丁".to_string(),
                ],
                save_hints: vec!["可检查「存档助手 -> Unity PlayerPrefs」或游戏目录/AppData LocalLow 下的 JSON 存档".to_string()],
            };
        }

        let is_naninovel = exe_dir.map_or(false, |dir| has_naninovel_dll(dir));
        if is_naninovel {
            return EngineDetection {
                kind: GameEngineKind::UnityMonoNaninovel,
                label: "Unity Mono + Naninovel".to_string(),
                summary: "检测到 Naninovel 视觉小说/剧情框架，自定义变量以 .NET 字符串字典存储，可直接按变量名定位。".to_string(),
                recommended_methods: vec![
                    "优先使用「引擎工具 -> Naninovel 变量」按变量名查找改写".to_string(),
                    "常规数值也可配合「智能扫描」查找".to_string(),
                ],
                save_hints: vec!["Naninovel .nson 存档通常加密，优先改内存变量".to_string()],
            };
        }

        return EngineDetection {
            kind: GameEngineKind::UnityMono,
            label: "Unity (Mono)".to_string(),
            summary: "检测到 Unity Mono 引擎游戏，内存结构清晰，通常以 i4/f4 存储数值。".to_string(),
            recommended_methods: vec![
                "首选「智能扫描 (auto)」查找血量/金币/道具".to_string(),
                "找到一个属性后用「邻近窥视」常能一次找到同角色其余属性".to_string(),
                "可同时检查 Unity PlayerPrefs 或本地 JSON 存档".to_string(),
            ],
            save_hints: vec!["检查注册表 PlayerPrefs 或 %USERPROFILE%\\AppData\\LocalLow".to_string()],
        };
    }

    // 2. RPG Maker MV / MZ / VX Ace
    if let Some(dir) = exe_dir {
        let has_rm_mv = dir.join("www").join("data").join("System.json").exists()
            || dir.join("www").join("save").exists();
        let has_rm_mz = dir.join("data").join("System.json").exists()
            && (dir.join("save").exists() || dir.join("js").join("rmmz_core.js").exists());
        if has_rm_mv || has_rm_mz || has_mod("nw.dll") {
            let mut hints = Vec::new();
            if dir.join("www").join("save").exists() {
                hints.push(dir.join("www").join("save").to_string_lossy().to_string());
            }
            if dir.join("save").exists() {
                hints.push(dir.join("save").to_string_lossy().to_string());
            }
            return EngineDetection {
                kind: GameEngineKind::RpgMaker,
                label: "RPG Maker (MV/MZ)".to_string(),
                summary: "检测到 RPG Maker 游戏！JS 堆内存变动频繁，直接用「存档助手」改 .rpgsave 比扫内存快 10 倍且零崩溃。".to_string(),
                recommended_methods: vec![
                    "强烈推荐「引擎工具 -> 安全存档助手」直接编辑 .rpgsave 金钱/属性/物品".to_string(),
                    "内存改值可尝试双精度浮点 (f8) 或整数 (i4) 扫描".to_string(),
                ],
                save_hints: hints,
            };
        }

        // 3. Ren'Py
        if dir.join("renpy").exists() {
            return EngineDetection {
                kind: GameEngineKind::RenPy,
                label: "Ren'Py 视觉小说".to_string(),
                summary: "检测到 Ren'Py (Python) 引擎游戏，数值以 Python 对象存储，建议用智能扫描或未知初始值模式。".to_string(),
                recommended_methods: vec![
                    "数字属性使用 i8 / i4 扫描".to_string(),
                    "无数字好感度尝试「未知初始值」变化筛选".to_string(),
                ],
                save_hints: vec![dir.join("game").join("saves").to_string_lossy().to_string()],
            };
        }

        // 4. Unreal Engine
        if proc.name.to_ascii_lowercase().contains("-shipping")
            || dir.join("Engine").exists()
            || has_mod("unrealengine")
        {
            return EngineDetection {
                kind: GameEngineKind::UnrealEngine,
                label: "Unreal Engine (虚幻引擎)".to_string(),
                summary: "检测到虚幻引擎游戏，血量/体力/坐标多为 f4/f8，推荐浮点近似或未知初值扫描，持久化推荐 AOB 补丁。".to_string(),
                recommended_methods: vec![
                    "优先用「智能扫描 (auto)」或「浮点近似 (f4/f8)」".to_string(),
                    "找到扣血逻辑后可用 AOB 代码补丁实现稳定锁血".to_string(),
                ],
                save_hints: Vec::new(),
            };
        }

        // 5. Godot
        if has_godot_pck(dir) || proc.name.to_ascii_lowercase().contains("godot") {
            return EngineDetection {
                kind: GameEngineKind::Godot,
                label: "Godot 引擎".to_string(),
                summary: "检测到 Godot 引擎游戏，GDScript 变量常用 i8(64位整数) 或 f8(双精度浮点)，也常见 i4/f4。".to_string(),
                recommended_methods: vec![
                    "首选「智能扫描 (auto)」，若搜不到再试 i8 (整数8字节)".to_string(),
                    "检查 %APPDATA%\\Godot\\app_userdata 下的明文配置/存档".to_string(),
                ],
                save_hints: Vec::new(),
            };
        }
    }

    EngineDetection {
        kind: GameEngineKind::GenericNative,
        label: "常规原生单机游戏".to_string(),
        summary: "标准 Windows 单机程序，适合全套数值扫描、邻近窥视、指针链与 AOB 代码补丁。".to_string(),
        recommended_methods: vec![
            "屏幕有数字：直接用「智能扫描 (auto)」输入数字，变动后再筛 1~2 轮".to_string(),
            "屏幕只有血条：使用「未知初始值」模式，掉血点变小、回血点变大".to_string(),
            "找到主属性后点「邻近窥视」，常可顺手找到同结构体下的其它属性".to_string(),
        ],
        save_hints: Vec::new(),
    }
}

fn has_naninovel_dll(exe_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(exe_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.ends_with("_data") {
                let managed = p.join("Managed");
                if managed.join("Elringus.Naninovel.Runtime.dll").exists()
                    || managed.join("Naninovel.Runtime.dll").exists()
                {
                    return true;
                }
            }
        }
    }
    false
}

fn has_godot_pck(exe_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(exe_dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.path()
            .extension()
            .and_then(|s| s.to_str())
            .map_or(false, |ext| ext.eq_ignore_ascii_case("pck"))
    })
}
