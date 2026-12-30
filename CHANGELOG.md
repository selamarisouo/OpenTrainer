# 变更记录（CHANGELOG）

## 0.3.0（2026-12-30）

### 品牌与架构重构
- 正式定名为 **游改工坊 · OpenTrainer**，定位为面向普通单机玩家的开源安全通用修改器。
- 移除独立 `gametrainer-headless` 与旧版 `gametrainer.token` 裸 HTTP 模式，全面重构为 **Rust 单一真源引擎 + 本机安全控制桥 + `gt-ctl.exe` CLI 控制器**，实现与桌面窗口的实时双向同步（支持 `--launch` 自动拉起、`navigate` 与 `ui tree/click/set`）。
- Tauri 命令全量升级为 `async` + `spawn_blocking`，扫描期间支持实时进度推送与中断取消，不再卡死界面。
- 移除已弃用的旧版 `profiles.rs` / `http.rs` / `api.rs`，数据与运行时信息统一落盘在 `%LOCALAPPDATA%\OpenTrainer\`。

### 修复的严重 Bug
- 修复 GUI 扫描页将 `?scan_id=...` 拼入路由路径导致必然报 `404 unknown route` 的问题。
- 修复作弊表保存配置因前后端 JSON 类型不匹配导致静默保存 `0` 条及 URL 编码路径不匹配的问题。
- 修复多轮相对扫描（变大/变小/变化/未变）中 `prev` 快照永不更新的逻辑错误。
- 修复 `alignment=0` 除零 panic、`i8` 经由 `f64` 丢精度、AOB 前置通配边界漏匹配与无上限 OOM、Naninovel 非 BMP 字符 UTF-16 长度误判、以及目标进程退出后冻结线程空转的问题。
- 修复切页卸载导致扫描状态丢失的问题。

### 新增核心能力（L1–L6）
- **L1 高性能流式扫描**：固定缓冲流式扫描杜绝整区 OOM；按 64KB 区间批量 `ReadProcessMemory` 提速复扫；新增**智能全类型匹配 (`auto`)**、浮点容差、**磁盘快照未知初始值（血条模式）**、扫描 Undo 撤销栈与无符号/字符串类型。
- **L2 内存探索与指针链**：新增**邻近内存窥视器（结构体雷达）**与变化差分高亮、模块基址枚举、多级指针链解析与 1~2 级静态指针扫描；冻结线程支持指针链动态重算。
- **L3 AOB 代码补丁**：新增带预期原字节强校验、`VirtualProtectEx` 保护位恢复与一键/退出自动还原的代码补丁引擎。
- **L4 引擎自动识别**：附加游戏时自动识别 Unity Mono / IL2CPP / Naninovel / Unreal / Godot / RPG Maker / Ren'Py 并推荐修改路线。
- **L5 安全存档助手**：内置强制时间戳备份与一键还原，支持明文 JSON、RPG Maker MV `.rpgsave`（纯 Rust LZString）与 Unity `PlayerPrefs` 注册表。
- **L6 进程控制、全局热键与安全护栏**：内置联机反作弊自动熔断、游戏暂停/恢复、全局快捷键绑定（`tauri-plugin-global-shortcut`）、**零脚本声明式 `.gtpack.json` 安全分享包**，以及新手/专家双模式与亮暗色自适应界面。
- 新增 GitHub Actions 自动测试、打包与 `SHA256SUMS.txt` 发布流水线。

---

## 0.2.0（2026-10-30）

- 从 Python 版重写为 Rust 内核与 Tauri 2 桌面应用。界面包含扫描、作弊表、Naninovel 和设置四页。
- 增加独立 headless 程序及本机 HTTP 接口。桌面版和 headless 版共享同一个核心和路由实现。
- 发布时通过四组核心集成测试，并验证了发布产物的本机 API。2026-10-31 完成单机 Godot 游戏的首轮验收，随后退役 Python 旧版。
- 2026-11-01 完成项目目录迁出与相对路径化配置改造。

## 0.1（2026-10-30，Python 旧版）

- 首个单机版本采用 Python 3.10 与 ctypes，提供进程附加、数值及 AOB 扫描、冻结、全局热键、按游戏保存配置和 Naninovel 变量面板。
- 原 Python 旧版目录在 2026-10-31 验收 Rust 版后移除。
