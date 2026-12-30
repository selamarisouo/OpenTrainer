# GameTrainer RS 通用单机修改器重构方案（v1.0 路线图）

> 编制日期：2026-12-30  
> 仓库名称：OpenTrainer（游改工坊）  
> 当前基线：`v0.2.0`（Rust + Tauri 2 + React/Vite 原型）  
> 目标定位：**面向 99% 普通单机玩家的“安全、零门槛、AI 可接管”的通用单机修改器**

---

## 1. 产品愿景与核心定位

### 1.1 为什么重做，而不是小修小补？

网上绝大多数玩家下载到“有毒/捆绑/挖矿”修改器，本质上有两个原因：
1. **专业工具（Cheat Engine）门槛太高**：数据类型、内存对齐、浮点精度、指针链、AOB 注入对普通玩家太晦涩；
2. **第三方成品修改器不透明**：闭源 `.exe` 无法审计，甚至连 CE 的 `.ct` 表都能内嵌任意 Lua 脚本执行恶意命令。

`GameTrainer RS` 重构后的核心卖点可以总结为三句话：
- **极简透明（安全）**：纯开源用户态 Rust 工具，零联网、零遥测、零加壳、内置反作弊熔断（绝不碰联机游戏），并采用**纯声明式、零脚本执行的 `.gtpack.json` 分享格式**——老玩家或 AI 配好一个游戏后导出几 KB 的 JSON，普通玩家导入即用，天然杜绝“下修改器/修改表就中木马”。
- **覆盖 99% 单机场景（通用）**：从“小白一键智能找值 / 无数字血条扫描”，到“附近内存窥视 / 多级指针链 / AOB 代码补丁”，再到“常见引擎与存档修改（带强制备份）”，形成完整的 6 层修改能力矩阵。
- **人机协同（`gt-ctl.exe` 接管 GUI）**：参照本机 `voice-studio` 的 `voice-ctl.exe` 成熟模式，淘汰难用的裸 HTTP 手工调用——**玩家开着界面不会操作时，直接叫 AI 用 `gt-ctl.exe` 操盘，桌面窗口全程实时同步展示结果**，改完玩家自己按游戏内热键开关或一键撤销。

---

## 2. 现有代码问题清零清单（必须先止血）

基于对 `v0.2.0` 全量源码的逐行审计，以下问题在进入新功能前必须根治：

| 类别 | 现状缺陷 | 根因定位 | 重构解法 |
|---|---|---|---|
| **致命 Bug** | GUI 扫描结果列表必报 404 | `Scan.tsx` 把 `?scan_id=...` 拼入 `path`，Tauri 侧 `lib.rs` 未拆 query 直接进 `route` | 统一改为强类型命令/结构化参数，不再拼原始 URL 字符串 |
| **致命 Bug** | 保存作弊表永远静默存 0 条 | 前端发 `"0x..."` 与纯数字，后端 `profiles.rs` 要求 `u64` 与 `Val` 枚举，`api.rs` 用 `unwrap_or_default()` 吞错 | 统一 DTO 契约与错误返回，升级为 `.gtpack.json`；修正 query URL 解码 |
| **逻辑 Bug** | 多轮“变大/变小/变化/未变”筛选错误 | `scanner.rs` 的 `refine` 把首轮 `old` 继续塞进 `st.prev`，从未更新为本轮新值 `v` | 改为 `st.prev.push(v)`，并增加扫描历史栈支持 Undo |
| **稳定性坑** | `alignment=0` 除零 panic、`i8` 经 `f64` 丢精度、空串/低地址下溢、目标退出后冻结线程空转 | `scanner.rs`、`api.rs`、`naninovel.rs`、`freezer.rs` 缺少输入校验与进程存活检测 | 全量入参防御校验、`i64` 直解、句柄 `WaitForSingleObject(0)` 探活自动解除附加 |
| **性能/OOM** | 大游戏首扫爆内存；复扫几十万候选必卡死界面 | `iter_chunks` 整区读入 `Vec`；`refine` 逐地址调 `ReadProcessMemory`；Tauri 命令同步阻塞主线程 | 改为单块流式扫描、按页合并批量读取的 `refine`、全异步 `spawn_blocking` + 取消令牌 + 进度推送 |
| **体验割裂** | 切 Tab 丢失扫描结果；进程无刷新无搜索；设置页是空壳；AI 调 API 时 GUI 不同步 | 状态散落在前端 `useState`；无事件广播机制 | **后端 `Engine` 作为单一状态真源**，任何变更推送 `gt-state-changed` 事件驱动 GUI 实时刷新 |

---

## 3. 面向 99% 单机玩家的 6 层修改能力矩阵

为了让不同技术水平、不同游戏类型的玩家都能搞定修改，核心引擎按 6 层能力分层建设：

| 层级 | 能力模块 | 解决什么游戏/痛点 | 面向小白的关键设计 | 规划阶段 |
|---|---|---|---|---|
| **L1 数值扫描与冻结** | 全类型（`i1..i8`、`u1..u8`、`f4/f8`、字符串、字节数组）、**智能扫描（All）**、浮点容差/取整、**未知初始值**、范围扫描、扫描撤销（Undo）、定时冻结 | 约 50% 常规单机游戏（含无数字血条、小数血量） | 默认提供“智能匹配（同时查整数+浮点近似）”和“血条模式（未知初始值）”，无需懂字节与对齐 | Phase 0 + 2 |
| **L2 内存探索与指针链** | 枚举模块基址、**邻近内存窥视（Struct Peek）**、多级指针链解析（`Module+Off -> [+Off]`）、轻量级 1~3 级指针扫描 | 找到血量顺藤摸瓜改蓝量/金币；解决**游戏重开地址失效**问题 | 窥视面板自动按 `整数/浮点/文本` 同屏翻译并标红跳动项，一键加表 | Phase 2 + 3 |
| **L3 特征码与代码补丁** | AOB 特征扫描（支持通配、可执行段扫描）、`VirtualProtectEx` 安全写入补丁、**原字节自动校验与一键还原** | 真正稳定的无敌/不减反增/无限耐久，不与游戏抢写、跨重启可用 | 写入前必须验证原字节完全匹配，防版本不对改崩游戏；退出默认自动还原 | Phase 3 |
| **L4 引擎专项适配** | 通用 Unity Mono 类/字段浏览与读写、升级版 Naninovel 模块（支持完整变量列表差分 + 同长度/安全改写）、后续按需扩展 Godot/UE | Unity / Galgame / 视觉小说（占 Steam 国产与二次元单机大半） | 附加进程时自动识别游戏引擎（Unity Mono / IL2CPP / Godot / RPG Maker / Ren'Py），主动推荐最佳改法 | Phase 3 |
| **L5 安全存档助手** | 常见明文/轻量格式存档解析（JSON、XML、SQLite、RPG Maker `.rpgsave` LZString、Unity `PlayerPrefs`） | 不开游戏直接改背包/金钱/全图鉴；彻底绕开 JS/Python/加密内存难题 | **任何修改前强制自动备份到时间戳目录**，支持一键回滚原存档 | Phase 3 |
| **L6 进程控制与全局热键** | 一键暂停/恢复目标游戏（`NtSuspendProcess`）、游戏内全局热键（`tauri-plugin-global-shortcut`） | 瞬时数值（如倒计时/受击瞬间）冻住再扫；全屏游戏不切屏开关功能 | 异常退出保护：修改器关闭时强制恢复被暂停的游戏，防游戏卡死 | Phase 2 |

> **安全边界与防误杀红线**：
> - **反作弊自动熔断**：附加前检测常见网游/内核反作弊进程或已加载模块（EAC、BattlEye、Vanguard、ACE、nProtect、XIGNCODE 等），命中后默认拦截并明确提示“仅支持离线单机游戏”，避免普通玩家误触封号。
> - **纯用户态、零注入优先**：L1/L2/L3/L5/L6 全部基于标准用户态 Win32 API，不装任何内核驱动；仅在 L4 进阶能力中谨慎按需启用且明示用户。

---

## 4. 核心架构升级：单真源 + `gt-ctl.exe` 控制桥

直接复刻本机已验证成熟的 `voice-studio` + `voice-ctl.exe` 架构，把“裸 HTTP 接口”升级为**对外纯 CLI、对内本机安全回环 + GUI 双向实时同步**：

```mermaid
flowchart LR
    User["玩家 (桌面窗口 GUI)"] <-->|Tauri Async IPC + 事件推送| Core["Rust 单一真源 Engine"]
    AI["AI 助手 / 脚本"] -->|执行命令行| CLI["gt-ctl.exe"]
    CLI -->|读取 runtime.json + 127.0.0.1 TCP| Bridge["本机控制桥 (control/)"]
    Bridge -->|读写状态 + 广播 gt-state-changed| Core
    Bridge -->|remote-ui-request / ui tree & click| User
    Core -->|Win32 API / 存档IO| Game["单机游戏进程 / 存档"]
```

### 4.1 工作区目录重组

```text
GameTrainerRS/
├── Cargo.toml
├── docs/
│   └── refactor-plan.md             # 本方案
├── crates/
│   └── core/                        # gt-core：纯核心引擎（与 Tauri/HTTP 解耦）
│       └── src/
│           ├── engine.rs            # 单一真源状态机（扫描/Undo/作弊表/补丁/事件回调/取消令牌）
│           ├── memory.rs            # Win32 进程/模块/区域/读写/改保护/暂停恢复/反作弊检测
│           ├── scanner.rs           # 流式首扫、智能全类型、浮点容差、未知值快照、按页批量 refine
│           ├── pointer.rs           # 模块+多级指针解析与轻量级指针扫描
│           ├── inspector.rs         # 邻近内存窥视 (peek) + 变化差分
│           ├── patcher.rs           # AOB 扫描 + 原字节校验补丁 + 一键还原
│           ├── freezer.rs           # 支持指针链重算与进程探活的冻结线程
│           ├── pack.rs              # 零脚本声明式分享包 (.gtpack.json) 读写与校验
│           ├── engines/
│           │   ├── detect.rs        # 自动识别 Unity Mono/IL2CPP、Godot、RPG Maker、Ren'Py 等
│           │   ├── naninovel.rs     # 修正 UTF-16 长度与下溢的 Naninovel 支持
│           │   └── unity_mono.rs    # Unity Mono 运行时读取（Phase 3）
│           └── save_editor/         # 安全存档解析与强制备份（Phase 3）
├── src-tauri/
│   ├── src/
│   │   ├── lib.rs                   # Tauri 入口、异步命令、热键注册、退出安全清理
│   │   ├── control/
│   │   │   ├── mod.rs               # runtime.json 管理、256-bit CSPRNG Token、remote-ui 请求回执
│   │   │   ├── http.rs              # 仅 127.0.0.1 + Host/Origin 校验 + 并发限流
│   │   │   └── handlers.rs          # CLI 指令路由，所有变更自动 emit("gt-state-changed")
│   │   └── bin/
│   │       └── gt-ctl.rs            # 独立 CLI：gt-ctl.exe（自动发现、--launch、UTF-8 守卫）
└── src/                             # React + Vite 前端（与后端事件双向同步）
    ├── store/                       # 全局状态监听 gt-state-changed，切 Tab 永不丢状态
    ├── components/                  # 进程搜索器、新手引导条、数值对比单元格、操作撤销栏
    └── pages/
        ├── HomeWizard.tsx           # 小白引导首页（看得到数字 / 血条模式 / 存档修改 / 导入分享包）
        ├── Scan.tsx                 # 扫描页（支持智能匹配、未知值、Undo、实时变化高亮）
        ├── Cheats.tsx               # 作弊表（支持手动加地址、指针链、热键、原值回滚、导出 .gtpack）
        ├── Inspector.tsx            # 邻近内存窥视 + AOB 代码补丁管理
        ├── Engines.tsx              # 引擎专项（Naninovel / Unity / 存档助手）
        └── Settings.tsx             # 真正的设置页（热键、冻结频率、安全保护、CLI 状态、备份目录）
```

> **关于原 `gametrainer-headless.exe`**：不再单独维护会抢端口、互覆盖 `gametrainer.token` 的双入口；日常统一用 `GameTrainerRS.exe` + `gt-ctl.exe`（`--launch` 可自动拉起窗口）。如有无头自动化需求，后续可在 `gt-ctl.exe` 中提供 `gt-ctl headless` 子命令或直接复用 `gt-core`，单文件零冲突。

### 4.2 本机控制桥安全与跨权限设计（复用 `voice-studio` 实践）

1. **自动发现文件**：写入 `%LOCALAPPDATA%\GameTrainerRS\runtime.json`（原子写入，含 `pid / port / token / version / exe_path / elevated / started_at`），进程退出时校验 `pid == self_pid` 后自动删除；
2. **动态端口池**：按序探测 `17920..=17940`（全部占用则回落系统随机端口 `0`），彻底告别硬编码 `7878/7879` 冲突；
3. **加密令牌与防劫持**：使用 `getrandom` 生成 256-bit Bearer Token + 常量时间比较 + `Host`/`Origin` 强校验（防止恶意网页通过 DNS Rebinding 访问本机修改器）；
4. **跨提权通信无障碍**：当 `GameTrainerRS.exe` 以管理员身份运行时，普通权限终端里的 `gt-ctl.exe` 通过本机 `127.0.0.1` TCP 照样可无缝控制，不受 Windows UIPI 拦截；
5. **Windows 中文防乱码**：`gt-ctl.exe` 内置 `ConsoleCpGuard`（RAII 切控制台代码页 65001 并在退出时恢复），确保 PowerShell 5.1 下中文游戏名/变量名/作弊项描述零乱码。

### 4.3 `gt-ctl.exe` 命令设计预览

所有命令默认返回结构化 JSON（便于 AI 解析），加 `--table` 可输出人类易读表格；全部支持 `--launch`（窗口未开则自动拉起并等待就绪）与 `--focus`（把修改器提到前台）：

```powershell
# 1. 上下文与进程管理
gt-ctl status [--launch]                                  # 查当前附加游戏、引擎识别、扫描进度、作弊表与热键
gt-ctl ps [--filter "Hollow"] [--windows-only]            # 枚举进程（带窗口标题/位数/反作弊状态）
gt-ctl attach <PID或进程名>                                # 附加进程（自动识别引擎并加载历史配置）
gt-ctl detach | pause | resume                            # 断开 / 暂停游戏 / 恢复游戏

# 2. 扫描找值（执行结果实时同步显示在 GUI「扫描」页）
gt-ctl scan first --type auto --value 100                 # 智能首扫（i4 + f4近似 + f8近似）
gt-ctl scan first --type f4 --value 100 --approx 0.5      # 浮点容差首扫
gt-ctl scan first --type i4 --unknown                     # 未知初始值（血条模式）
gt-ctl scan next --cond decreased                         # 再次筛选（decreased/increased/changed/unchanged/exact/between）
gt-ctl scan undo                                          # 撤销误操作的一轮筛选
gt-ctl scan results [--limit 50] [--refresh]              # 查看候选并实时刷当前值
gt-ctl scan cancel | reset                                # 中断耗时扫描 / 清空扫描

# 3. 内存窥视、指针与代码补丁
gt-ctl mem read <addr> --type i4                          # 读取单值
gt-ctl mem write <addr> --type i4 --value 9999            # 写入（自动记录原值支持 undo）
gt-ctl mem peek <addr> --before 64 --after 128            # 邻近内存结构体雷达（自动多类型解码）
gt-ctl modules                                            # 列出目标进程已加载模块基址与大小
gt-ctl pointer resolve "Game.exe+0x1A2B30" 0x10 0x28      # 解析多级指针链
gt-ctl patch aob "29 43 10" --replace "90 90 90" --name "不扣血"
gt-ctl patch list | restore <id> | restore-all

# 4. 作弊表与安全分享包（执行结果实时显示在 GUI「作弊表」页）
gt-ctl cheat list
gt-ctl cheat add <addr或指针链> --type f4 --name "生命值" [--freeze] [--hotkey F1]
gt-ctl cheat set <id> --value 999
gt-ctl cheat freeze <id> | unfreeze <id> | undo <id> | remove <id>
gt-ctl pack export <路径.gtpack.json> | import <路径.gtpack.json>

# 5. 引擎专项与存档助手
gt-ctl engine detect                                      # 识别目标游戏引擎并给出推荐修改路线
gt-ctl naninovel find <变量名> | write <变量名> <新值>
gt-ctl save backup <文件> | inspect <文件> | restore <备份ID>

# 6. 界面实时联动控制（与 voice-ctl 同款）
gt-ctl navigate <home|scan|cheats|inspector|engines|settings> [--focus]
gt-ctl window focus | hide | show
gt-ctl ui tree | ui click <目标> | ui set <目标> --value <值>
```

---

## 5. 零脚本声明式分享格式（`.gtpack.json`）

为了实现“**一人摸索（或 AI 摸索），万人安全复用，彻底消灭有毒修改器**”，作弊表和补丁统一采用纯数据声明格式，**严禁内嵌任何脚本代码、Shell 命令或 DLL 加载字段**：

```json
{
  "schema": "gametrainer.pack.v1",
  "meta": {
    "game": "ExampleGame",
    "process": "ExampleGame.exe",
    "arch": "x64",
    "game_version": "1.2.4",
    "author": "community",
    "notes": "仅用于单机离线模式"
  },
  "entries": [
    {
      "id": "hp",
      "name": "生命值",
      "kind": "pointer",
      "module": "GameAssembly.dll",
      "base_offset": "0x024A1C80",
      "offsets": ["0xB8", "0x0", "0x28"],
      "type": "f4",
      "default_freeze_value": 100.0,
      "hotkey": "F1"
    },
    {
      "id": "no_damage",
      "name": "受击不扣血",
      "kind": "aob_patch",
      "module": "GameAssembly.dll",
      "pattern": "F3 0F 5C C1 F3 0F 11 43 28",
      "patch_offset": 0,
      "expected_bytes": "F3 0F 5C C1",
      "patch_bytes": "90 90 90 90",
      "hotkey": "F2"
    }
  ]
}
```

安全校验机制：导入与启用前校验 `expected_bytes` / 指针有效性，版本对不上直接安全拒绝并提示，不乱写内存、不崩游戏、更不会执行任何外部代码。

---

## 6. 面向普通玩家的界面与体验重构

1. **双模式切换（默认小白友好，一键进专家模式）**：
   - **新手模式**：用大白话替代术语——“看得见数字（智能找值）”、“只有血条没数字（未知值模式）”、“直接改存档”、“导入安全修改包”；每项修改自动记录“修改前原值”，提供醒目的**「改坏了？一键还原」**按钮。
   - **专家模式**：展开对齐字节、只扫可写、AOB 特征码、邻近内存 Hex/结构体窥视器、模块基址与指针链编辑、Naninovel/Unity 工具。
2. **进程选择器彻底重做**：
   - 默认优先展示**有可见主窗口的游戏/应用**（带窗口标题 + 进程名 + PID + 架构 32/64 位 + 是否需要管理员权限提示），顶部带实时搜索框和刷新按钮，勾选“显示全部后台进程”才展开系统杂项。
3. **可视化 AI 副驾驶提示**：
   - 当 `gt-ctl.exe` 正在操作时，顶栏显示温和的状态胶囊（如“AI 正在通过 CLI 执行扫描…”）并实时同步页面内容，让玩家随时能看懂、能打断、能接管。
4. **内置“3 分钟互动靶场”**（Phase 4）：
   - 内置一个轻量练习目标（模拟血量整数、浮点体力条、动态指针金币），普通玩家不用拿自己珍贵的游戏存档试错，3 分钟就能学会自己改值；同时这套靶场也能作为端到端自动化验收的基准。

---

## 7. 分阶段实施路线与验收标准

为避免一次性改动面过大失控，严格分 5 个可独立交付与验收的阶段推进：

### Phase 0：底座止血与架构重塑（预计 1~2 天）
- **目标**：初始化 Git 仓库；清零现有全部 6 项硬 Bug；重构 `gt-core` 单一真源引擎与高性能异步扫描内核。
- **核心改动**：
  - 修复 `prev` 不更新、GUI 404、`alignment=0`、`i8` 精度、`naninovel` UTF-16 长度与下溢、profile 序列化失败；
  - `scanner.rs` 改为单块流式读取（固定 4MB 复用缓冲，杜绝 OOM）+ 按内存页分组批量 `ReadProcessMemory` 的 `refine` + `AtomicBool` 扫描取消令牌 + 扫描进度回调 + Undo 栈；
  - `memory.rs` 补齐模块枚举、窗口标题枚举、目标存活检测、进程暂停/恢复、反作弊进程/模块检测；
  - `src-tauri` 全部 command 改为 `async` + `spawn_blocking`，前端状态改由全局 Store 承接，切 Tab 不再丢失状态；
  - 扩充 `crates/core/tests/integration.rs`，补齐多轮相对筛选（涨→跌→不变）、百万级模拟候选 `refine`、profile 往返序列化、取消与边界输入测试。
- **验收标准**：`cargo test --workspace` 全绿；GUI 首扫/复扫/保存/加载/切 Tab 全部零报错且扫描时窗口不卡顿。

### Phase 1：`gt-ctl.exe` CLI + GUI 双向实时同步 + Skill（预计 1~2 天）
- **目标**：彻底取代裸 HTTP 手工调用，达到与 `voice-ctl.exe` 同等的操控体验。
- **核心改动**：
  - 落地 `src-tauri/src/control/`（`runtime.json`、动态端口、256-bit Token、Host/Origin 校验、并发限流、退出清理、`remote-ui-request`）；
  - 后端所有状态变更统一推送 `gt-state-changed` 事件，前端实时刷新进程、扫描列表、作弊表、当前页签；
  - 实现 `gt-ctl.exe`（`ConsoleCpGuard`、`--launch`、`--focus`、全领域子命令 + `navigate / window / ui tree / ui click / ui set`）；
  - 编写并安装本机 Agent Skill `game-trainer-ctl/SKILL.md`。
- **验收标准**：不碰鼠标，仅通过 `gt-ctl.exe` 完成“拉起 GUI → 附加靶场进程 → 首扫 → 复扫 → 加入作弊表并锁定 → 切到作弊表页”，桌面窗口全程同步可见且验证通过。

### Phase 2：覆盖 80% 玩家的“小白友好 + 核心修改”完全体（预计 2~3 天）
- **目标**：让普通玩家能自己改掉绝大多数常规单机游戏。
- **核心改动**：
  - 扫描器新增：**智能全类型首扫（All）**、浮点容差/四舍五入匹配、**未知初始值首扫**（大内存时自动落盘临时快照防爆内存）、无符号整数与 UTF-8/UTF-16 字符串扫描；
  - 新增**邻近内存窥视器（`mem peek` + Inspector 页）**，支持多类型同屏解码与变化标红；
  - 接入 `tauri-plugin-global-shortcut` 实现游戏内全局热键；
  - 重构 UI（新手/专家双模式、带搜索和窗口标题的进程选择器、单条数值一键回滚、完整可用的设置页）。
- **验收标准**：使用真实单机游戏（至少覆盖 1 款整数游戏 + 1 款浮点/血条游戏）实测：新手模式下 1 分钟内找到数值、通过窥视找到邻近属性、游戏内热键开关锁血无卡顿。

### Phase 3：覆盖 95%+ 的“持久分享 + 补丁 + 引擎/存档扩展”（预计 3~4 天）
- **目标**：解决游戏重启失效、动态逻辑修改、Unity/RPG Maker 等特殊引擎，并跑通安全分享包闭环。
- **核心改动**：
  - **模块基址 + 多级指针链 + 轻量级指针扫描**（支持冻结线程动态重算指针地址）；
  - **AOB 代码补丁引擎**（`VirtualProtectEx` + 原字节校验 + 一键/退出自动还原）；
  - **`.gtpack.json` 零脚本声明式分享包**的导入/导出与版本校验；
  - **引擎自动识别** + 升级版 Naninovel/Unity Mono 只读浏览；
  - **安全存档助手 v1**（自动备份回滚 + JSON / RPG Maker `.rpgsave` / Unity `PlayerPrefs` 可视化搜索改值）。
- **验收标准**：游戏关闭重开后，导入导出的 `.gtpack.json`（含指针链与 AOB 补丁）仍可一键生效并干净还原；存档修改后能无损回滚。

### Phase 4：面向大众发布的信任建设与打磨（按需推进）
- **目标**：达到可以公开发布给成千上万玩家放心使用的交付标准。
- **核心改动**：
  - 内置“3 分钟新手互动靶场”；
  - GitHub 开源仓库整理 + GitHub Actions 可复现构建（自动产出绿色单包 + 安装包 + `SHA256SUMS.txt`）；
  - 完善 README、安全透明说明、反作弊红线声明与免责条款；
  - 同步更新知识库文档与版本号规范（按 `项目版本号升级规范` 发版）。

---

## 8. 需要你拍板的 3 个关键决策

在启动 **Phase 0** 动手改代码之前，确认一下你的偏好：

1. **CLI 与无头模式取舍**：是否同意**移除独立的 `gametrainer-headless.exe`**，统一成“主程序 `GameTrainerRS.exe` + 控制器 `gt-ctl.exe`（支持 `--launch` 自动拉起，如需纯无界面后续再在 `gt-ctl` 内支持）”，减少打包产物和配置冲突？
2. **第一阶段实测目标**：除了内置 Python/Rust 靶场外，你手头有没有 1~2 款想拿来当“首发实战验收”的本机单机游戏（例如某款 Steam 独立游戏、Unity 游戏或 Godot 游戏）？
3. **开源与命名**：重构后的项目名字继续沿用 **GameTrainer RS**（对外可取个更好记的中文名），还是有其他心仪名字？另外是否现在就在项目根目录 `git init` 建立本地版本控制（强烈建议，方便每个 Phase 随时回退）？
