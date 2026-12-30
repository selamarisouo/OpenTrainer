//! 游改工坊 (OpenTrainer) 核心引擎 `gt-core`：
//! Win32 内存读写、流式/智能/未知初值扫描、邻近内存窥视、模块与多级指针链、
//! AOB 代码补丁、安全零脚本修改包 (.gtpack.json)、引擎识别与安全存档助手。

pub mod engine;
pub mod engines;
pub mod freezer;
pub mod inspector;
pub mod memory;
pub mod pack;
pub mod patcher;
pub mod pointer;
pub mod save_editor;
pub mod scanner;
