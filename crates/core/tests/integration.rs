//! gt-core 完整集成测试：覆盖内存读写、智能/浮点/未知初值扫描、多轮 prev 更新、
//! Undo、邻近窥视、AOB 补丁校验与还原、.gtpack 安全拦截、Naninovel 与安全存档助手。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use gt_core::engine::Engine;
use gt_core::engines::naninovel;
use gt_core::freezer::{FreezeEntry, FreezeTarget, Freezer};
use gt_core::inspector;
use gt_core::memory::{detect_anticheat_name, list_processes, Process, Val, ValType};
use gt_core::pack::{export_pack, import_pack, CheatItem, CheatKind, GtPack, PackMeta, PACK_SCHEMA};
use gt_core::patcher::{apply_patch, restore_patch, CodePatch};
use gt_core::save_editor;
use gt_core::scanner::{self, Condition, FirstScanOpts, NextScanOpts, ScanType};

const MAGIC_LE: [u8; 4] = 0x12345678u32.to_le_bytes();

struct Target {
    child: Child,
    info: serde_json::Value,
}

impl Target {
    fn spawn() -> Option<Target> {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/selftest_target.py");
        let mut child = Command::new("python")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let info: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        thread::spawn(move || {
            for _ in reader.lines() {}
        });
        Some(Target { child, info })
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = writeln!(stdin, "quit");
            let _ = stdin.flush();
        }
        let _ = self.child.wait();
    }
}

fn u64_of(v: &serde_json::Value, k: &str) -> u64 {
    v[k].as_u64().unwrap()
}

#[test]
fn m1_memory_core_and_anticheat_guard() {
    assert!(detect_anticheat_name("EasyAntiCheat_EOS.exe").is_some());
    assert!(detect_anticheat_name("BEService.exe").is_some());
    assert!(detect_anticheat_name("HollowKnight.exe").is_none());

    let t = match Target::spawn() {
        Some(t) => t,
        None => return,
    };
    let pid = t.info["pid"].as_u64().unwrap() as u32;
    let b1 = u64_of(&t.info, "buf1");
    let b2 = u64_of(&t.info, "buf2");

    let procs = list_processes().unwrap();
    assert!(procs.iter().any(|p| p.pid == pid), "enum-processes");

    let proc = Process::open(pid, "selftest_target.exe", None).unwrap();
    assert!(!proc.readonly);
    assert!(proc.is_alive());

    let mods = proc.modules().unwrap();
    assert!(!mods.is_empty(), "modules-not-empty");

    let raw = proc.read(b1, 64);
    assert_eq!(raw.len(), 64);
    assert_eq!(&raw[0..4], &MAGIC_LE);
    assert_eq!(i32::from_le_bytes(raw[8..12].try_into().unwrap()), 42);

    assert!(proc.write_val(b2 + 24, ValType::I4, &Val::I(555)));
    assert_eq!(proc.read_val(b2 + 24, ValType::I4), Some(Val::I(555)));

    // 验证 64 位大整数不经 f64 丢失精度
    let big: i64 = 9_007_199_254_740_995;
    let parsed = Val::from_json(ValType::I8, &serde_json::json!(big)).unwrap();
    assert_eq!(parsed, Val::I(big));

    // 验证暂停与恢复
    proc.suspend().unwrap();
    assert!(proc.is_suspended());
    proc.resume().unwrap();
    assert!(!proc.is_suspended());
}

#[test]
fn m2_scanner_prev_update_smart_approx_and_unknown() {
    let t = match Target::spawn() {
        Some(t) => t,
        None => return,
    };
    let pid = t.info["pid"].as_u64().unwrap() as u32;
    let b1 = u64_of(&t.info, "buf1");
    let b2 = u64_of(&t.info, "buf2");
    let hp_addr = u64_of(&t.info, "hp_float_addr");
    let hidden_addr = u64_of(&t.info, "hidden_addr");
    let proc = Process::open(pid, "selftest_target.exe", None).unwrap();
    let cancel = AtomicBool::new(false);

    // 1. 回归测试：多轮相对扫描 prev 必须正确更新（100 -> 80 decreased -> 90 increased -> 90 unchanged）
    let st1 = scanner::first_scan(
        &proc,
        &FirstScanOpts {
            scan_type: ScanType::I4,
            condition: Condition::Exact,
            value: Some(Val::I(100)),
            range: None,
            approx: 0.0,
            alignment: 4,
            writable_only: true,
            module_filter: None,
        },
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(st1.candidates.iter().any(|c| c.addr == b2 + 24));

    // 掉到 80，扫 decreased
    proc.write_val(b2 + 24, ValType::I4, &Val::I(80));
    let st2 = scanner::refine(
        &proc,
        &st1,
        &NextScanOpts {
            condition: Condition::Decreased,
            value: None,
            range: None,
            approx: 0.0,
        },
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(st2.candidates.iter().any(|c| c.addr == b2 + 24));

    // 回血到 90（仍小于首扫 100，但大于上轮 80！），旧版此处会误筛掉，新版必须保留！
    proc.write_val(b2 + 24, ValType::I4, &Val::I(90));
    let st3 = scanner::refine(
        &proc,
        &st2,
        &NextScanOpts {
            condition: Condition::Increased,
            value: None,
            range: None,
            approx: 0.0,
        },
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(
        st3.candidates.iter().any(|c| c.addr == b2 + 24),
        "prev 必须更新为 80，使得 90 命中 Increased"
    );

    // 2. 智能匹配 (Auto) 扫描 100 应同时命中内存为 99.94 的 f4 血量
    let st_auto = scanner::first_scan(
        &proc,
        &FirstScanOpts {
            scan_type: ScanType::Auto,
            condition: Condition::Exact,
            value: Some(Val::F(100.0)),
            range: None,
            approx: 0.5,
            alignment: 4,
            writable_only: true,
            module_filter: None,
        },
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(
        st_auto
            .candidates
            .iter()
            .any(|c| c.addr == hp_addr && c.typecode == ValType::F4),
        "Auto 模式应命中近似浮点 99.94"
    );

    // 3. 未知初始值快照 -> 隐藏数值变动 -> 精准定位
    let snap = scanner::first_scan_unknown(&proc, ScanType::I4, 4, true, None, &cancel, |_| {}).unwrap();
    assert!(snap.total_bytes > 0);
    proc.write_val(hidden_addr, ValType::I4, &Val::I(4300));
    let st_u1 = scanner::refine_from_unknown(
        &proc,
        &snap,
        &NextScanOpts {
            condition: Condition::Decreased,
            value: None,
            range: None,
            approx: 0.0,
        },
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(st_u1.candidates.iter().any(|c| c.addr == hidden_addr));
    proc.write_val(hidden_addr, ValType::I4, &Val::I(4350));
    let st_u2 = scanner::refine(
        &proc,
        &st_u1,
        &NextScanOpts {
            condition: Condition::Increased,
            value: None,
            range: None,
            approx: 0.0,
        },
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(st_u2.candidates.iter().any(|c| c.addr == hidden_addr));

    // 4. alignment=0 必须安全报错而非除零 panic
    assert!(scanner::first_scan(
        &proc,
        &FirstScanOpts {
            scan_type: ScanType::I4,
            condition: Condition::Exact,
            value: Some(Val::I(1)),
            range: None,
            approx: 0.0,
            alignment: 0,
            writable_only: true,
            module_filter: None,
        },
        &cancel,
        |_| {},
    )
    .is_err());

    // 5. AOB 前置通配边界测试（修复旧版 abs + plen <= data.len() 边界 Bug）
    let aob = scanner::scan_aob(&proc, "?? 8B 05 ?? ?? ?? ?? 89 02", 1, true, false, None, &cancel).unwrap();
    assert!(aob.contains(&(b1 + 40)));
}

#[test]
fn m3_peek_patcher_and_freezer() {
    let t = match Target::spawn() {
        Some(t) => t,
        None => return,
    };
    let pid = t.info["pid"].as_u64().unwrap() as u32;
    let hp_addr = u64_of(&t.info, "hp_float_addr");
    let patch_addr = u64_of(&t.info, "patch_addr");
    let b2 = u64_of(&t.info, "buf2");
    let proc = Arc::new(Process::open(pid, "selftest_target.exe", None).unwrap());
    let mods = proc.modules().unwrap();
    let cancel = AtomicBool::new(false);

    // 1. 邻近内存窥视：应同时看到 +0x04 的 55.5 与 +0x08 的 7777
    let (peek1, snap1) = inspector::peek_memory(&proc, hp_addr, 16, 32, None).unwrap();
    assert!(peek1.slots.iter().any(|s| s.offset == 4 && s.f4.as_deref() == Some("55.5")));
    assert!(peek1.slots.iter().any(|s| s.offset == 8 && s.i4 == Some(7777)));
    proc.write_val(hp_addr + 8, ValType::I4, &Val::I(8888));
    let (peek2, _) = inspector::peek_memory(&proc, hp_addr, 16, 32, Some(&snap1)).unwrap();
    assert!(peek2.slots.iter().any(|s| s.offset == 8 && s.i4 == Some(8888) && s.changed));

    // 2. AOB 代码补丁：预期字节不匹配必须拒绝；匹配后成功打补丁并一键还原
    let mut bad_patch = CodePatch {
        id: "p_bad".into(),
        name: "bad".into(),
        module: None,
        pattern: "F3 0F 5C C1 DE AD BE EF 90 C3".into(),
        patch_offset: 0,
        resolved_addr: None,
        expected_bytes: Some("11 22 33 44".into()),
        patch_bytes: "90 90 90 90".into(),
        original_bytes: None,
        enabled: false,
        hotkey: None,
    };
    assert!(apply_patch(&proc, &mods, &mut bad_patch, &cancel).is_err());

    let mut good_patch = CodePatch {
        id: "p_good".into(),
        name: "no_dmg".into(),
        module: None,
        pattern: "F3 0F 5C C1 DE AD BE EF 90 C3".into(),
        patch_offset: 0,
        resolved_addr: None,
        expected_bytes: Some("F3 0F 5C C1".into()),
        patch_bytes: "90 90 90 90".into(),
        original_bytes: None,
        enabled: false,
        hotkey: None,
    };
    apply_patch(&proc, &mods, &mut good_patch, &cancel).unwrap();
    assert!(good_patch.enabled);
    assert_eq!(proc.read(patch_addr, 4), vec![0x90, 0x90, 0x90, 0x90]);
    restore_patch(&proc, &mut good_patch).unwrap();
    assert!(!good_patch.enabled);
    assert_eq!(proc.read(patch_addr, 4), vec![0xF3, 0x0F, 0x5C, 0xC1]);

    // 3. 冻结器生效测试
    let mut fz = Freezer::new(proc.clone(), mods, 20);
    fz.set(FreezeEntry {
        id: "f1".into(),
        target: FreezeTarget::Addr(b2 + 24),
        typecode: ValType::I4,
        value: Val::I(777),
    });
    fz.start();

    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let p2 = proc.clone();
    let enemy = thread::spawn(move || {
        while !stop2.load(Ordering::Relaxed) {
            p2.write_val(b2 + 24, ValType::I4, &Val::I(999));
            thread::sleep(Duration::from_millis(80));
        }
    });
    thread::sleep(Duration::from_millis(240));
    stop.store(true, Ordering::Relaxed);
    enemy.join().unwrap();
    thread::sleep(Duration::from_millis(120));
    assert_eq!(proc.read_val(b2 + 24, ValType::I4), Some(Val::I(777)));
    drop(fz);
}

#[test]
fn m4_engine_pack_naninovel_and_save_editor() {
    let t = match Target::spawn() {
        Some(t) => t,
        None => return,
    };
    let pid = t.info["pid"].as_u64().unwrap() as u32;
    let b2 = u64_of(&t.info, "buf2");
    let nv_entry = u64_of(&t.info, "nv_entry");

    // 1. Engine 单真源全流程：附加 -> 加作弊项 -> 改值 -> 一键回滚原值 -> Undo 扫描
    let mut eng = Engine::new();
    let snap = eng.attach_by_pid_or_query(Some(pid), None, "test").unwrap();
    assert!(snap.attached);

    let item = eng
        .add_cheat(
            "金币".into(),
            Some(format!("0x{:X}", b2 + 24)),
            None,
            ValType::I4,
            false,
            Some("F1".into()),
            "test",
        )
        .unwrap();
    assert_eq!(item.value.as_deref(), Some("100"));
    eng.set_cheat_value(&item.id, "9999", "test").unwrap();
    assert_eq!(
        eng.require_proc().unwrap().read_val(b2 + 24, ValType::I4),
        Some(Val::I(9999))
    );
    eng.undo_cheat_value(&item.id, "test").unwrap();
    assert_eq!(
        eng.require_proc().unwrap().read_val(b2 + 24, ValType::I4),
        Some(Val::I(100))
    );

    // 2. .gtpack.json 往返导出导入 + 恶意脚本字段安全拦截
    let tmp_pack = std::env::temp_dir().join("opentrain_test_pack.gtpack.json");
    eng.export_current_pack(&tmp_pack, Some("demo".into()), Some("tester".into()), "test")
        .unwrap();
    let imported = import_pack(&tmp_pack).unwrap();
    assert_eq!(imported.schema, PACK_SCHEMA);
    assert_eq!(imported.cheats.len(), 1);
    assert_eq!(imported.cheats[0].name, "金币");
    let _ = std::fs::remove_file(&tmp_pack);

    let evil_pack = std::env::temp_dir().join("opentrain_evil_pack.gtpack.json");
    std::fs::write(
        &evil_pack,
        r#"{"schema":"gametrainer.pack.v1","lua":"os.execute('calc')","meta":{},"cheats":[]}"#,
    )
    .unwrap();
    assert!(import_pack(&evil_pack).is_err(), "必须拦截包含脚本字段的恶意包");
    let _ = std::fs::remove_file(&evil_pack);

    // 3. Naninovel 查找、同长度改写、拒绝变长与代理对安全校验
    let proc = eng.require_proc().unwrap();
    let cancel = AtomicBool::new(false);
    let hit = naninovel::find_variable(&proc, "PlayerMoney", &cancel)
        .unwrap()
        .expect("find-variable");
    assert_eq!(hit.entry, format!("0x{nv_entry:X}"));
    assert_eq!(hit.value, "500");
    naninovel::write_value_same_length(&proc, hit.value_chars, "999", &hit.value).unwrap();
    assert_eq!(
        naninovel::find_variable(&proc, "PlayerMoney", &cancel)
            .unwrap()
            .unwrap()
            .value,
        "999"
    );
    // 非 BMP 字符占 2 个 UTF-16 码元，即使 chars().count()==3 也必须被拒绝
    assert!(naninovel::write_value_same_length(&proc, hit.value_chars, "9😀9", "999").is_err());

    // 4. 安全存档助手：RPG Maker .rpgsave 备份 -> 修改 -> 验证 -> 还原
    let tmp_save = std::env::temp_dir().join("opentrain_test_file1.rpgsave");
    let orig_json = r#"{"party":{"_gold":500,"_name":"勇者"},"actors":[1,2]}"#;
    let compressed = save_editor::lzstring_compress_to_base64(orig_json);
    std::fs::write(&tmp_save, &compressed).unwrap();

    let inspected = save_editor::inspect_save(&tmp_save, "gold", 20).unwrap();
    assert_eq!(inspected.format, "rpgsave_lzstring");
    assert!(inspected.matches.iter().any(|m| m.path == "/party/_gold"));

    let backup = save_editor::edit_save_field(&tmp_save, "/party/_gold", serde_json::json!(99999)).unwrap();
    let after = save_editor::inspect_save(&tmp_save, "gold", 20).unwrap();
    assert_eq!(after.matches[0].value, serde_json::json!(99999));

    save_editor::restore_backup(&backup.id).unwrap();
    let restored = save_editor::inspect_save(&tmp_save, "gold", 20).unwrap();
    assert_eq!(restored.matches[0].value, serde_json::json!(500));
    let _ = std::fs::remove_file(&tmp_save);

    // 验证 pack 结构空导出
    let empty_pack = GtPack {
        schema: PACK_SCHEMA.to_string(),
        meta: PackMeta {
            game: "G".into(),
            process: "G.exe".into(),
            arch: "x64".into(),
            game_version: String::new(),
            author: String::new(),
            notes: String::new(),
            updated_at: String::new(),
        },
        cheats: vec![CheatItem {
            id: "c1".into(),
            name: "test".into(),
            kind: CheatKind::Address,
            addr: Some("0x1000".into()),
            pointer: None,
            typecode: ValType::I4,
            value: None,
            original_value: None,
            freeze_value: None,
            frozen: false,
            hotkey: None,
            resolved_addr: None,
            changed: false,
        }],
        patches: Vec::new(),
    };
    let tmp_p2 = std::env::temp_dir().join("opentrain_test_p2.gtpack.json");
    export_pack(&empty_pack, &tmp_p2).unwrap();
    assert!(import_pack(&tmp_p2).is_ok());
    let _ = std::fs::remove_file(&tmp_p2);

    eng.detach("test").unwrap();
}
