# 游改工坊 · OpenTrainer

> **开源、干净、零加壳、AI 可接管的通用单机游戏修改器**（Rust + Tauri 2 + React）

[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

让普通单机玩家不再因为不会用复杂工具而被迫去网上下载来路不明、捆绑木马的第三方修改器：
- **开源透明、零毒零加壳**：纯用户态 Win32 API，无内核驱动、无遥测联网、无 UPX 加壳，GitHub Actions 可复现构建并提供 `SHA256SUMS.txt` 校验。
- **反作弊自动熔断**：仅限离线单机游戏，附加前自动检测 EAC / BattlEye / Vanguard / ACE / nProtect / XIGNCODE 等联机反作弊，命中直接拦截防误封。
- **零脚本安全分享包（`.gtpack.json`）**：不同于允许嵌入任意 Lua/Shell 的传统修改表，`.gtpack.json` 严格只包含纯数据声明（指针链、带原字节校验的 AOB 补丁、热键与备注），一人或 AI 摸索后导出几 KB 的 JSON，万人可安心导入复用。
- **双模式 + AI CLI 副驾驶（`gt-ctl.exe`）**：普通玩家默认走“新手向导（智能找值 / 血条模式 / 存档助手）”；遇到难改的游戏或不想动手操作时，保持窗口打开，让 AI 通过 `gt-ctl.exe` 接管操作，**桌面窗口全程实时同步直播**，每步均支持一键还原。

---

## 核心能力（覆盖 99% 单机场景）

| 层次 | 能力 | 解决的问题 |
|---|---|---|
| **L1 数值扫描与冻结** | 智能全类型匹配 (`auto`: `i4+f4近似+f8近似`)、全整数/无符号/浮点/文本、浮点容差、**未知初始值（磁盘快照防 OOM）**、扫描撤销 (Undo)、定时回写冻结 | 常规单机游戏血量、金币、子弹、经验、无数字血条 |
| **L2 内存探索与指针链** | **邻近内存窥视器（结构体雷达）** + 跳动差分标红、模块枚举、多级指针链解析、1~2 级静态指针扫描 | 找到血量顺手摸出蓝量/金币；游戏重启后作弊表不失效 |
| **L3 AOB 代码补丁** | 特征码定位（支持模块与可执行段限定）、**预期原字节强校验**、`VirtualProtectEx` 安全写入、一键/退出自动还原 | 稳定的受击不扣血、无限耐久、不减反增 |
| **L4 引擎自动识别** | 自动识别 Unity Mono / IL2CPP / Naninovel / Unreal / Godot / RPG Maker / Ren'Py 并推荐最优改法；内置安全 UTF-16 同长度 Naninovel 变量改写 | 省去盲目试错，直达最佳修改路径 |
| **L5 安全存档助手** | 支持明文 JSON、**RPG Maker MV `.rpgsave`（内置纯 Rust LZString 编解码）**、**Unity `PlayerPrefs` 注册表**；**任何修改前强制时间戳自动备份**，支持一键恢复 | 不开游戏 3 秒改钱/道具/图鉴，彻底绕开复杂内存加密 |
| **L6 进程控制与热键** | 一键暂停/恢复目标游戏（退出自动恢复防卡死）、游戏内全局热键（如 `F1` / `Ctrl+F1`） | 抓瞬时倒计时/受击数值；全屏游戏不切屏开关功能 |

---

## 快速上手

### 1. 桌面端使用

直接运行 `OpenTrainer.exe`（位于发布压缩包或 `dist-rs/` 目录）：
1. 点击顶栏 **「选择游戏进程」**（自动优先显示带窗口标题的游戏，支持搜索与刷新）；
2. 在 **「向导首页」** 查看自动识别的引擎建议，选择：
   - **看得到数字**：填数字点「智能搜索数字」，回游戏变动后筛选 1~2 轮；
   - **只有血条没数字**：点「建血条快照」，回游戏掉血后点「变小了」；
   - **直接改存档**：切到「引擎与存档」选存档搜索修改（自动备份）；
3. 双击结果加入 **「作弊表」**，可双击改名、改值、绑定全局热键（`F1`、`Ctrl+F1`）或一键还原原值。

> 目标游戏若以管理员权限运行，请右键以管理员身份运行 `OpenTrainer.exe`。

### 2. CLI / AI 副驾驶操控（`gt-ctl.exe`）

`OpenTrainer.exe` 启动后会在本机回环 `127.0.0.1` 动态端口启动安全控制桥（256-bit CSPRNG 令牌 + Host/Origin 跨域拦截），连接信息原子写入 `%LOCALAPPDATA%\OpenTrainer\runtime.json`。

通过同目录的 `gt-ctl.exe` 即可免配置操控已打开的窗口（加 `--launch` 可自动拉起窗口），所有变更实时同步到桌面界面：

```powershell
# 查看状态（未启动时自动拉起桌面窗口）
.\gt-ctl.exe status --launch

# 枚举窗口进程并附加游戏
.\gt-ctl.exe ps --windows-only --filter "Hollow"
.\gt-ctl.exe attach "HollowKnight"

# 智能首扫 + 变动后复扫 + 窥视邻近内存
.\gt-ctl.exe scan first --type auto --value 100
.\gt-ctl.exe scan next --cond decreased
.\gt-ctl.exe scan results --limit 20
.\gt-ctl.exe mem peek 0x1A2B3C40

# 加入作弊表、锁定并切到作弊表页展示
.\gt-ctl.exe cheat add 0x1A2B3C40 --name "生命值" --type f4 --freeze --hotkey F1
.\gt-ctl.exe navigate cheats --focus

# 安全存档检查与修改（自动备份）
.\gt-ctl.exe save inspect "D:\Games\Demo\www\save\file1.rpgsave" --query gold
.\gt-ctl.exe save edit "D:\Games\Demo\www\save\file1.rpgsave" --pointer "/party/_gold" --value 99999
```

完整子命令见 `gt-ctl.exe --help`。

---

## 本地开发与构建

前置环境：Rust 1.80+、Node.js 20+、Windows 10/11（WebView2）。

```powershell
# 安装前端依赖
npm install

# 运行核心单元与跨进程集成测试（需要 Python 3）
cargo test --workspace

# 开发模式运行
npm run tauri dev

# 构建发布版桌面程序与 CLI 控制器
npx tauri build --no-bundle
cargo build --release --bin gt-ctl
```

发布产物位于 `target/release/OpenTrainer.exe` 与 `target/release/gt-ctl.exe`。

> 中国大陆开发者可在本地自行配置 `.cargo/config.toml`（rsproxy）与 `.npmrc`（npmmirror），两者已列入 `.gitignore` 不会影响 GitHub Actions 构建。

---

## 安全与免责声明

- 本项目**仅限离线单机游戏的个人体验调整与内存/程序结构学习**，严禁用于任何联机/网游/竞技对抗环境。
- 内存读写 API 可能被部分杀毒软件启发式误报，请核对 GitHub Release 提供的 `SHA256SUMS.txt` 或自行从源码构建。
- 重构架构与设计细则见 [docs/refactor-plan.md](docs/refactor-plan.md)。
