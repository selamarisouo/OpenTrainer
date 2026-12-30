//! gt-ctl — 游改工坊 (OpenTrainer) 本机命令行控制器（供 AI 助手与玩家脚本调用）。
//! 自动发现运行中的 OpenTrainer.exe（支持 --launch 自动拉起），所有操作实时同步显示在桌面窗口上。

use gt_core::pack::app_data_dir;
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "windows"))]
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Deserialize)]
struct RuntimeInfo {
    pid: u32,
    port: u16,
    token: String,
}

fn user_runtime_info_path() -> PathBuf {
    app_data_dir().join("runtime.json")
}

// RAII 控制台代码页守卫：执行期间切至 UTF-8 输出，退出恢复原代码页，防 PowerShell 5.1 中文乱码
#[cfg(target_os = "windows")]
struct ConsoleCpGuard {
    prev_out: u32,
    prev_in: u32,
}

#[cfg(target_os = "windows")]
impl ConsoleCpGuard {
    fn enter_utf8() -> Self {
        unsafe {
            let prev_out = windows_sys::Win32::System::Console::GetConsoleOutputCP();
            let prev_in = windows_sys::Win32::System::Console::GetConsoleCP();
            if prev_out != 0 {
                windows_sys::Win32::System::Console::SetConsoleOutputCP(65001);
            }
            if prev_in != 0 {
                windows_sys::Win32::System::Console::SetConsoleCP(65001);
            }
            Self { prev_out, prev_in }
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ConsoleCpGuard {
    fn drop(&mut self) {
        unsafe {
            if self.prev_out != 0 {
                windows_sys::Win32::System::Console::SetConsoleOutputCP(self.prev_out);
            }
            if self.prev_in != 0 {
                windows_sys::Win32::System::Console::SetConsoleCP(self.prev_in);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
struct ConsoleCpGuard;
#[cfg(not(target_os = "windows"))]
impl ConsoleCpGuard {
    fn enter_utf8() -> Self {
        Self
    }
}

fn print_help() {
    println!(
        r#"gt-ctl — 游改工坊 (OpenTrainer) 本机 CLI 控制器（AI 与脚本操控入口）

全局选项（可放任意位置）:
  --launch                  若主窗口未运行则自动拉起 OpenTrainer.exe 并等待就绪
  --focus                   操作后将游改工坊窗口提到前台
  --pretty                  美化缩进输出 JSON（默认紧凑 JSON）

常用子命令:
  status                    查询附加状态、识别到的引擎、扫描进度、作弊表、热键与 UI 上下文
  ps [--filter 词] [--windows-only] [--limit N]
                            枚举可附加进程（含窗口标题、架构与反作弊标记）
  attach <PID或名称>        按 PID、进程名或窗口标题附加单机游戏（同步更新 GUI 顶栏）
  detach | pause | resume   断开附加 / 暂停游戏 / 恢复游戏
  modules                   列出目标进程已加载模块基址与大小

  scan first [--type auto|i1..i8|u1..u8|f4|f8|utf8|utf16] [--value V | --unknown | --min A --max B]
             [--cond exact|approx|between|bigger|smaller|unknown] [--approx EPS]
             [--alignment N] [--all-mem] [--module 模块名]
  scan next  --cond <exact|approx|between|bigger|smaller|increased|decreased|changed|unchanged>
             [--value V | --min A --max B] [--approx EPS]
  scan results [--limit 50] [--no-refresh]
  scan undo | reset | cancel
  scan aob <特征码> [--module 模块名] [--exec-only] [--writable-only] [--limit 200]

  mem read <地址> [--type i4]
  mem write <地址> --value <值> [--type i4]
  mem peek <地址> [--before 64] [--after 128]

  pointer resolve "<模块+偏移 -> +0x10>"
  pointer scan <目标地址> [--max-offset 0x1000] [--depth 2] [--limit 100]

  cheat list
  cheat add <地址或模块+偏移指针链> [--name 名称] [--type i4] [--freeze] [--hotkey F1]
  cheat set <id> <新值>
  cheat freeze <id> [--value 锁定值]
  cheat unfreeze <id>
  cheat undo <id>
  cheat remove <id>

  patch add --name <名称> --pattern "<AOB>" --patch "<字节>" [--expected "<原字节>"]
            [--module 模块] [--offset 0] [--hotkey F2] [--no-enable]
  patch enable <id> | restore <id> | restore-all

  pack save | export <路径> [--notes 说明] [--author 作者] | import <路径> [--merge]

  naninovel find <变量名> | write <变量名> <同长度新值>

  save inspect <存档路径> [--query 关键词] [--limit 100]
  save edit <存档路径> --pointer </路径> --value <JSON值>
  save backups | restore <备份ID>

  playerprefs games [--filter 词]
  playerprefs read <HKCU子键>
  playerprefs write <HKCU子键> --name <键名> --value <值> [--kind dword|sz|binary]

  navigate <home|scan|cheats|inspector|engines|settings>
  window focus | show | hide | minimize
  ui tree | ui click <目标文字或选择器> [--id ID] | ui set --id <ID> --value <值>
"#
    );
}

fn main() {
    let _cp = ConsoleCpGuard::enter_utf8();
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.is_empty()
        || raw_args
            .iter()
            .any(|a| a == "-h" || a == "--help" || a == "help")
    {
        print_help();
        return;
    }

    let mut auto_launch = false;
    let mut focus = false;
    let mut pretty = false;
    let mut args = Vec::new();
    for a in raw_args {
        match a.as_str() {
            "--launch" => auto_launch = true,
            "--focus" => focus = true,
            "--pretty" => pretty = true,
            _ => args.push(a),
        }
    }

    if args.is_empty() {
        print_help();
        return;
    }

    let res = run_cli(&args, auto_launch, focus);
    match res {
        Ok(val) => {
            if pretty {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string())
                );
            } else {
                println!("{}", val);
            }
        }
        Err(msg) => {
            eprintln!("{}", json!({ "ok": false, "error": msg }));
            std::process::exit(1);
        }
    }
}

fn run_cli(args: &[String], auto_launch: bool, focus: bool) -> Result<Value, String> {
    let rt = discover_or_launch(auto_launch)?;
    let cmd = args[0].to_ascii_lowercase();
    let rest = &args[1..];

    let (method, path, mut body) = match cmd.as_str() {
        "status" => ("GET", "/api/status", json!({})),
        "ps" => {
            let filter = opt_val(rest, "--filter");
            let windows_only = has_flag(rest, "--windows-only") || has_flag(rest, "-w");
            let limit = opt_u64(rest, "--limit").unwrap_or(80);
            (
                "POST",
                "/api/ps",
                json!({ "filter": filter, "windows_only": windows_only, "limit": limit }),
            )
        }
        "attach" => {
            let target = first_pos(rest).ok_or("用法: gt-ctl attach <PID或进程名>")?;
            if let Ok(pid) = target.parse::<u32>() {
                ("POST", "/api/attach", json!({ "pid": pid, "focus": focus }))
            } else {
                ("POST", "/api/attach", json!({ "query": target, "focus": focus }))
            }
        }
        "detach" => ("POST", "/api/detach", json!({})),
        "pause" => ("POST", "/api/pause", json!({})),
        "resume" => ("POST", "/api/resume", json!({})),
        "modules" => ("GET", "/api/modules", json!({})),

        "scan" => build_scan_req(rest)?,
        "mem" => build_mem_req(rest)?,
        "pointer" => build_pointer_req(rest)?,
        "cheat" => build_cheat_req(rest)?,
        "patch" => build_patch_req(rest)?,
        "pack" => build_pack_req(rest)?,
        "naninovel" => build_naninovel_req(rest)?,
        "save" => build_save_req(rest)?,
        "playerprefs" => build_playerprefs_req(rest)?,

        "navigate" => {
            let tab = first_pos(rest).ok_or("用法: gt-ctl navigate <home|scan|cheats|inspector|engines|settings>")?;
            ("POST", "/api/navigate", json!({ "tab": tab, "focus": focus }))
        }
        "window" => {
            let action = first_pos(rest).unwrap_or("focus");
            ("POST", "/api/window", json!({ "action": action }))
        }
        "ui" => build_ui_req(rest, focus)?,
        other => return Err(format!("未知子命令: {other}（执行 gt-ctl --help 查看全部命令）")),
    };

    if focus && method == "POST" {
        if let Some(obj) = body.as_object_mut() {
            obj.entry("focus").or_insert(json!(true));
        }
    }

    let timeout = if path.starts_with("/api/scan") || path.starts_with("/api/pointer") || path.starts_with("/api/naninovel") {
        Duration::from_secs(120)
    } else {
        Duration::from_secs(15)
    };

    let (status, resp) = http_json_call(&rt, method, path, &body, timeout)?;
    if status >= 400 || resp.get("ok") == Some(&Value::Bool(false)) {
        let msg = resp
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("请求失败")
            .to_string();
        return Err(msg);
    }
    Ok(resp)
}

fn build_scan_req(rest: &[String]) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "first" => {
            let stype = opt_val(sub_args, "--type").unwrap_or_else(|| "auto".into());
            let unknown = has_flag(sub_args, "--unknown");
            let cond = opt_val(sub_args, "--cond").unwrap_or_else(|| {
                if unknown {
                    "unknown".into()
                } else if opt_val(sub_args, "--min").is_some() {
                    "between".into()
                } else {
                    "exact".into()
                }
            });
            let value = opt_val(sub_args, "--value").map(parse_json_scalar);
            let range = match (opt_val(sub_args, "--min"), opt_val(sub_args, "--max")) {
                (Some(a), Some(b)) => Some(json!([parse_json_scalar(a), parse_json_scalar(b)])),
                _ => None,
            };
            let approx = opt_f64(sub_args, "--approx").unwrap_or(0.0);
            let alignment = opt_u64(sub_args, "--alignment");
            let writable_only = !has_flag(sub_args, "--all-mem");
            let module = opt_val(sub_args, "--module");
            Ok((
                "POST",
                "/api/scan/first",
                json!({
                    "type": stype,
                    "condition": cond,
                    "unknown": unknown,
                    "value": value,
                    "range": range,
                    "approx": approx,
                    "alignment": alignment,
                    "writable_only": writable_only,
                    "module": module,
                }),
            ))
        }
        "next" => {
            let cond = opt_val(sub_args, "--cond")
                .or_else(|| first_pos(sub_args).map(|s| s.to_string()))
                .ok_or("用法: gt-ctl scan next --cond <decreased|increased|exact|...>")?;
            let value = opt_val(sub_args, "--value").map(parse_json_scalar);
            let range = match (opt_val(sub_args, "--min"), opt_val(sub_args, "--max")) {
                (Some(a), Some(b)) => Some(json!([parse_json_scalar(a), parse_json_scalar(b)])),
                _ => None,
            };
            let approx = opt_f64(sub_args, "--approx").unwrap_or(0.0);
            Ok((
                "POST",
                "/api/scan/next",
                json!({ "condition": cond, "value": value, "range": range, "approx": approx }),
            ))
        }
        "results" => {
            let limit = opt_u64(sub_args, "--limit").unwrap_or(50);
            let refresh = !has_flag(sub_args, "--no-refresh");
            Ok((
                "POST",
                "/api/scan/results",
                json!({ "limit": limit, "refresh": refresh }),
            ))
        }
        "undo" => Ok(("POST", "/api/scan/undo", json!({}))),
        "reset" => Ok(("POST", "/api/scan/reset", json!({}))),
        "cancel" => Ok(("POST", "/api/scan/cancel", json!({}))),
        "aob" => {
            let pattern = first_pos(sub_args)
                .map(|s| s.to_string())
                .or_else(|| opt_val(sub_args, "--pattern"))
                .ok_or("用法: gt-ctl scan aob \"48 8B ?? 89\"")?;
            let module = opt_val(sub_args, "--module");
            let writable_only = has_flag(sub_args, "--writable-only");
            let executable_only = has_flag(sub_args, "--exec-only");
            let limit = opt_u64(sub_args, "--limit").unwrap_or(200);
            Ok((
                "POST",
                "/api/scan/aob",
                json!({
                    "pattern": pattern,
                    "module": module,
                    "writable_only": writable_only,
                    "executable_only": executable_only,
                    "limit": limit
                }),
            ))
        }
        _ => Err("用法: gt-ctl scan <first|next|results|undo|reset|cancel|aob>".into()),
    }
}

fn build_mem_req(rest: &[String]) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "read" => {
            let addr = first_pos(sub_args).ok_or("用法: gt-ctl mem read <地址> [--type i4]")?;
            let vt = opt_val(sub_args, "--type").unwrap_or_else(|| "i4".into());
            Ok(("POST", "/api/mem/read", json!({ "addr": addr, "type": vt })))
        }
        "write" => {
            let addr = first_pos(sub_args).ok_or("用法: gt-ctl mem write <地址> --value <值> [--type i4]")?;
            let vt = opt_val(sub_args, "--type").unwrap_or_else(|| "i4".into());
            let val = opt_val(sub_args, "--value").ok_or("缺少 --value")?;
            Ok((
                "POST",
                "/api/mem/write",
                json!({ "addr": addr, "type": vt, "value": parse_json_scalar(val) }),
            ))
        }
        "peek" => {
            let addr = first_pos(sub_args).ok_or("用法: gt-ctl mem peek <地址> [--before 64] [--after 128]")?;
            let before = opt_u64(sub_args, "--before").unwrap_or(64);
            let after = opt_u64(sub_args, "--after").unwrap_or(128);
            Ok((
                "POST",
                "/api/mem/peek",
                json!({ "addr": addr, "before": before, "after": after }),
            ))
        }
        _ => Err("用法: gt-ctl mem <read|write|peek>".into()),
    }
}

fn build_pointer_req(rest: &[String]) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "resolve" => {
            let expr = first_pos(sub_args).ok_or("用法: gt-ctl pointer resolve \"Game.exe+0x1234 -> 0x10\"")?;
            let extra: Vec<&str> = sub_args
                .iter()
                .skip(1)
                .filter(|s| !s.starts_with("--"))
                .map(|s| s.as_str())
                .collect();
            Ok((
                "POST",
                "/api/pointer/resolve",
                json!({ "expr": expr, "offsets": extra }),
            ))
        }
        "scan" => {
            let addr = first_pos(sub_args).ok_or("用法: gt-ctl pointer scan <目标地址>")?;
            let max_offset = opt_val(sub_args, "--max-offset")
                .and_then(|s| gt_core::memory::parse_addr_str(&s))
                .unwrap_or(0x1000);
            let max_depth = opt_u64(sub_args, "--depth").unwrap_or(2);
            let limit = opt_u64(sub_args, "--limit").unwrap_or(100);
            Ok((
                "POST",
                "/api/pointer/scan",
                json!({ "addr": addr, "max_offset": max_offset, "max_depth": max_depth, "limit": limit }),
            ))
        }
        _ => Err("用法: gt-ctl pointer <resolve|scan>".into()),
    }
}

fn build_cheat_req(rest: &[String]) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "list" => Ok(("GET", "/api/cheat/list", json!({}))),
        "add" => {
            let target = first_pos(sub_args).ok_or("用法: gt-ctl cheat add <地址或模块+偏移> [--name 名称]")?;
            let is_ptr = target.contains('+') || target.contains("->");
            let name = opt_val(sub_args, "--name").unwrap_or_default();
            let vt = opt_val(sub_args, "--type").unwrap_or_else(|| "i4".into());
            let freeze = has_flag(sub_args, "--freeze");
            let hotkey = opt_val(sub_args, "--hotkey");
            Ok((
                "POST",
                "/api/cheat/add",
                json!({
                    "name": name,
                    "addr": if is_ptr { Value::Null } else { json!(target) },
                    "pointer": if is_ptr { json!(target) } else { Value::Null },
                    "type": vt,
                    "freeze": freeze,
                    "hotkey": hotkey
                }),
            ))
        }
        "set" => {
            let pos = positional_args(sub_args);
            let id = pos.first().ok_or("用法: gt-ctl cheat set <id> <新值>")?;
            let val = pos
                .get(1)
                .map(|s| s.to_string())
                .or_else(|| opt_val(sub_args, "--value"))
                .ok_or("用法: gt-ctl cheat set <id> <新值>")?;
            Ok(("POST", "/api/cheat/set", json!({ "id": id, "value": val })))
        }
        "freeze" => {
            let id = first_pos(sub_args).ok_or("用法: gt-ctl cheat freeze <id> [--value V]")?;
            let val = opt_val(sub_args, "--value");
            Ok((
                "POST",
                "/api/cheat/freeze",
                json!({ "id": id, "frozen": true, "value": val }),
            ))
        }
        "unfreeze" => {
            let id = first_pos(sub_args).ok_or("用法: gt-ctl cheat unfreeze <id>")?;
            Ok(("POST", "/api/cheat/freeze", json!({ "id": id, "frozen": false })))
        }
        "undo" => {
            let id = first_pos(sub_args).ok_or("用法: gt-ctl cheat undo <id>")?;
            Ok(("POST", "/api/cheat/undo", json!({ "id": id })))
        }
        "remove" | "rm" => {
            let id = first_pos(sub_args).ok_or("用法: gt-ctl cheat remove <id>")?;
            Ok(("POST", "/api/cheat/remove", json!({ "id": id })))
        }
        _ => Err("用法: gt-ctl cheat <list|add|set|freeze|unfreeze|undo|remove>".into()),
    }
}

fn build_patch_req(rest: &[String]) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "add" => {
            let name = opt_val(sub_args, "--name").unwrap_or_else(|| "代码补丁".into());
            let pattern = opt_val(sub_args, "--pattern").ok_or("缺少 --pattern")?;
            let patch_bytes = opt_val(sub_args, "--patch").ok_or("缺少 --patch")?;
            let expected = opt_val(sub_args, "--expected");
            let module = opt_val(sub_args, "--module");
            let offset = opt_val(sub_args, "--offset")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let enable = !has_flag(sub_args, "--no-enable");
            let hotkey = opt_val(sub_args, "--hotkey");
            Ok((
                "POST",
                "/api/patch/add",
                json!({
                    "name": name,
                    "module": module,
                    "pattern": pattern,
                    "patch_offset": offset,
                    "expected_bytes": expected,
                    "patch_bytes": patch_bytes,
                    "enable": enable,
                    "hotkey": hotkey
                }),
            ))
        }
        "enable" => {
            let id = first_pos(sub_args).ok_or("用法: gt-ctl patch enable <id>")?;
            Ok(("POST", "/api/patch/toggle", json!({ "id": id, "enable": true })))
        }
        "restore" | "disable" => {
            let id = first_pos(sub_args).ok_or("用法: gt-ctl patch restore <id>")?;
            Ok(("POST", "/api/patch/toggle", json!({ "id": id, "enable": false })))
        }
        "restore-all" => Ok(("POST", "/api/patch/restore-all", json!({}))),
        _ => Err("用法: gt-ctl patch <add|enable|restore|restore-all>".into()),
    }
}

fn build_pack_req(rest: &[String]) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "save" => Ok(("POST", "/api/pack/save", json!({}))),
        "export" => {
            let path = first_pos(sub_args).ok_or("用法: gt-ctl pack export <路径>")?;
            let notes = opt_val(sub_args, "--notes");
            let author = opt_val(sub_args, "--author");
            Ok((
                "POST",
                "/api/pack/export",
                json!({ "path": path, "notes": notes, "author": author }),
            ))
        }
        "import" => {
            let path = first_pos(sub_args).ok_or("用法: gt-ctl pack import <路径> [--merge]")?;
            let merge = has_flag(sub_args, "--merge");
            Ok(("POST", "/api/pack/import", json!({ "path": path, "merge": merge })))
        }
        _ => Err("用法: gt-ctl pack <save|export|import>".into()),
    }
}

fn build_naninovel_req(rest: &[String]) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "find" => {
            let name = first_pos(sub_args).ok_or("用法: gt-ctl naninovel find <变量名>")?;
            Ok(("POST", "/api/naninovel/find", json!({ "name": name })))
        }
        "write" => {
            let pos = positional_args(sub_args);
            if pos.len() < 2 {
                return Err("用法: gt-ctl naninovel write <变量名> <同长度新值>".into());
            }
            Ok((
                "POST",
                "/api/naninovel/write",
                json!({ "name": pos[0], "value": pos[1] }),
            ))
        }
        _ => Err("用法: gt-ctl naninovel <find|write>".into()),
    }
}

fn build_save_req(rest: &[String]) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "inspect" => {
            let path = first_pos(sub_args).ok_or("用法: gt-ctl save inspect <存档路径> [--query 词]")?;
            let query = opt_val(sub_args, "--query").unwrap_or_default();
            let limit = opt_u64(sub_args, "--limit").unwrap_or(100);
            Ok((
                "POST",
                "/api/save/inspect",
                json!({ "path": path, "query": query, "limit": limit }),
            ))
        }
        "edit" => {
            let path = first_pos(sub_args).ok_or("用法: gt-ctl save edit <存档路径> --pointer </字段> --value <值>")?;
            let pointer = opt_val(sub_args, "--pointer").ok_or("缺少 --pointer")?;
            let val_raw = opt_val(sub_args, "--value").ok_or("缺少 --value")?;
            let parsed = serde_json::from_str::<Value>(&val_raw).unwrap_or_else(|_| parse_json_scalar(val_raw));
            Ok((
                "POST",
                "/api/save/edit",
                json!({ "path": path, "pointer": pointer, "value": parsed }),
            ))
        }
        "backups" => Ok(("GET", "/api/save/backups", json!({}))),
        "restore" => {
            let id = first_pos(sub_args).ok_or("用法: gt-ctl save restore <备份ID>")?;
            Ok(("POST", "/api/save/restore", json!({ "id": id })))
        }
        _ => Err("用法: gt-ctl save <inspect|edit|backups|restore>".into()),
    }
}

fn build_playerprefs_req(rest: &[String]) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "games" => {
            let filter = opt_val(sub_args, "--filter").unwrap_or_default();
            Ok(("POST", "/api/playerprefs/games", json!({ "filter": filter })))
        }
        "read" => {
            let subkey = first_pos(sub_args).ok_or("用法: gt-ctl playerprefs read <HKCU子键>")?;
            Ok(("POST", "/api/playerprefs/read", json!({ "subkey": subkey })))
        }
        "write" => {
            let subkey = first_pos(sub_args).ok_or("用法: gt-ctl playerprefs write <子键> --name <名> --value <值>")?;
            let name = opt_val(sub_args, "--name").ok_or("缺少 --name")?;
            let value = opt_val(sub_args, "--value").ok_or("缺少 --value")?;
            let kind = opt_val(sub_args, "--kind").unwrap_or_else(|| "dword".into());
            Ok((
                "POST",
                "/api/playerprefs/write",
                json!({ "subkey": subkey, "name": name, "value": value, "kind": kind }),
            ))
        }
        _ => Err("用法: gt-ctl playerprefs <games|read|write>".into()),
    }
}

fn build_ui_req(rest: &[String], focus: bool) -> Result<(&'static str, &'static str, Value), String> {
    let sub = rest.first().map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let sub_args = if rest.len() > 1 { &rest[1..] } else { &[] };
    match sub.as_str() {
        "tree" => Ok(("POST", "/api/ui", json!({ "kind": "tree", "focus": focus }))),
        "click" => {
            let id = opt_val(sub_args, "--id");
            let selector = opt_val(sub_args, "--selector");
            let text = first_pos(sub_args).map(|s| s.to_string());
            Ok((
                "POST",
                "/api/ui",
                json!({ "kind": "click", "id": id, "selector": selector, "text": text, "focus": focus }),
            ))
        }
        "set" => {
            let id = opt_val(sub_args, "--id");
            let selector = opt_val(sub_args, "--selector");
            let value = opt_val(sub_args, "--value").ok_or("用法: gt-ctl ui set --id <ID> --value <值>")?;
            Ok((
                "POST",
                "/api/ui",
                json!({ "kind": "set", "id": id, "selector": selector, "value": value, "focus": focus }),
            ))
        }
        _ => Err("用法: gt-ctl ui <tree|click|set>".into()),
    }
}

fn parse_json_scalar(s: String) -> Value {
    if let Ok(i) = s.parse::<i64>() {
        return json!(i);
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.is_finite() {
            return json!(f);
        }
    }
    if s.eq_ignore_ascii_case("true") {
        return json!(true);
    }
    if s.eq_ignore_ascii_case("false") {
        return json!(false);
    }
    json!(s)
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn opt_val(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        if let Some(v) = args[i].strip_prefix(&format!("{flag}=")) {
            return Some(v.to_string());
        }
        i += 1;
    }
    None
}

fn opt_u64(args: &[String], flag: &str) -> Option<u64> {
    opt_val(args, flag).and_then(|s| s.parse().ok())
}

fn opt_f64(args: &[String], flag: &str) -> Option<f64> {
    opt_val(args, flag).and_then(|s| s.parse().ok())
}

fn positional_args(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.starts_with("--") {
            if !a.contains('=')
                && !matches!(
                    a.as_str(),
                    "--windows-only"
                        | "--unknown"
                        | "--all-mem"
                        | "--no-refresh"
                        | "--exec-only"
                        | "--writable-only"
                        | "--freeze"
                        | "--no-enable"
                        | "--merge"
                )
            {
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if a == "-w" {
            i += 1;
            continue;
        }
        out.push(a.as_str());
        i += 1;
    }
    out
}

fn first_pos(args: &[String]) -> Option<&str> {
    positional_args(args).into_iter().next()
}

fn read_runtime_info() -> Option<RuntimeInfo> {
    let path = user_runtime_info_path();
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn ping_runtime(rt: &RuntimeInfo) -> Option<Value> {
    let (status, v) = http_json_call(rt, "GET", "/api/ping", &json!({}), Duration::from_secs(2)).ok()?;
    if status == 200
        && v.get("ok") == Some(&Value::Bool(true))
        && v.get("pid").and_then(|p| p.as_u64()) == Some(rt.pid as u64)
    {
        Some(v)
    } else {
        None
    }
}

#[cfg(target_os = "windows")]
fn spawn_gui_detached(exe: &Path) -> Result<(), String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, PROCESS_INFORMATION,
        STARTUPINFOW,
    };

    let app_w: Vec<u16> = exe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut cmdline_w: Vec<u16> = format!("\"{}\"", exe.display())
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let cwd_w: Option<Vec<u16>> = exe.parent().map(|p| {
        p.as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(Some(0))
            .collect()
    });

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let ok = unsafe {
        CreateProcessW(
            app_w.as_ptr(),
            cmdline_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            std::ptr::null(),
            cwd_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(format!(
            "启动 {} 失败 ({})",
            exe.display(),
            std::io::Error::last_os_error()
        ));
    }
    unsafe {
        if !pi.hThread.is_null() {
            CloseHandle(pi.hThread);
        }
        if !pi.hProcess.is_null() {
            CloseHandle(pi.hProcess);
        }
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn spawn_gui_detached(exe: &Path) -> Result<(), String> {
    Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("启动 {} 失败: {e}", exe.display()))?;
    Ok(())
}

fn discover_or_launch(auto_launch: bool) -> Result<RuntimeInfo, String> {
    if let Some(rt) = read_runtime_info() {
        if ping_runtime(&rt).is_some() {
            return Ok(rt);
        }
    }

    if !auto_launch {
        return Err(
            "未检测到正在运行的游改工坊 (OpenTrainer.exe)；请先打开程序或加 --launch 自动启动"
                .into(),
        );
    }

    let gui_exe = find_gui_executable()?;
    spawn_gui_detached(&gui_exe)?;

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(rt) = read_runtime_info() {
            if let Some(ping) = ping_runtime(&rt) {
                if ping["ui_ready"].as_bool().unwrap_or(false) {
                    return Ok(rt);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    if let Some(rt) = read_runtime_info() {
        if ping_runtime(&rt).is_some() {
            return Ok(rt);
        }
    }
    Err("等待游改工坊窗口启动超时（15 秒）".into())
}

fn find_gui_executable() -> Result<PathBuf, String> {
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            for cand in ["OpenTrainer.exe", "GameTrainerRS.exe"] {
                let p = dir.join(cand);
                if p.exists() {
                    return Ok(p);
                }
            }
        }
    }
    Err("未在 gt-ctl.exe 同目录找到 OpenTrainer.exe".into())
}

fn http_json_call(
    rt: &RuntimeInfo,
    method: &str,
    path: &str,
    body: &Value,
    timeout: Duration,
) -> Result<(u16, Value), String> {
    let addr: SocketAddr = format!("127.0.0.1:{}", rt.port)
        .parse()
        .map_err(|e| format!("端口无效: {e}"))?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|e| format!("无法连接游改工坊本机控制端口 {}: {e}", rt.port))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let body_bytes = if method == "GET" {
        Vec::new()
    } else {
        serde_json::to_vec(body).map_err(|e| format!("序列化请求失败: {e}"))?
    };

    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        rt.port,
        rt.token,
        body_bytes.len()
    );
    stream
        .write_all(req.as_bytes())
        .and_then(|_| stream.write_all(&body_bytes))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("发送本机控制请求失败: {e}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("读取本机控制响应失败: {e}"))?;

    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("无效的 HTTP 响应格式")?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    let resp_body = &raw[sep + 4..];
    let json_val: Value = serde_json::from_slice(resp_body)
        .unwrap_or_else(|_| json!({ "ok": false, "error": String::from_utf8_lossy(resp_body).to_string() }));
    Ok((status, json_val))
}
