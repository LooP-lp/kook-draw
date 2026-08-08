# kook-draw 🎯

> 在 KOOK 的全屏置顶悬浮窗上绘制自定义画面 —— 一次关于 **Windows 透明置顶窗口** 与 **DLL 劫持 + IAT Hook** 的动手实践。

<p align="center">
<img alt="Rust" src="https://img.shields.io/badge/language-Rust-orange">
<img alt="Windows" src="https://img.shields.io/badge/platform-Windows_11-blue">
<img alt="License" src="https://img.shields.io/badge/license-MIT-green">
</p>

## 这是什么？

KOOK 是一款基于 Electron 的语音/游戏工具。当你在游戏中呼出 KOOK 时，它会弹出一个 **全屏置顶的透明悬浮窗**（用于显示语音频道成员列表等）。这个窗口横在游戏画面上，正常情况下你无法在上面画任何东西。

本项目做的事情很简单：**在这个悬浮窗上叠加自己的图形**（边框、十字线、FPS 计数等）。

## 原理

本 crate 编译出一个名为 `dbghelp.dll` 的 DLL，放入 KOOK 的 `app-*/` 目录。由于应用目录优先于 `System32`，KOOK 所有进程启动时都会自动加载它（`dbghelp` 会被 Electron 静态导入）。加载后：

1. **转发**：`build.rs` 解析真实 `System32\dbghelp.dll` 的导出表，生成等量的汇编空桩（经 `FWD_SLOTS` 槽跳转）；`DllMain` 时把全部槽指向真实 dbghelp，保证 KOOK 功能不受影响。
2. **Hook**：仅当本进程是 overlay 主进程（命令行含 `--overlay-main`）时启动 worker 线程，手工解析各模块 PE 导入表，把指向 `user32!UpdateLayeredWindow` 的 IAT 槽改写成我们的 detour。
3. **绘制**：detour 在 KOOK 真正合成之前向 `hdcSrc` 里画图形（含 32bpp DIB 的 Alpha 修复），并每 16ms 主动触发一次 `UpdateLayeredWindow`，顶到 ~60fps。

## 怎么用

```powershell
# 构建（release 优化，产物位于 target/release/dbghelp.dll）
cargo build -r

# 手动部署：把 DLL 复制到 KOOK 的 app-*/ 目录
Copy-Item .\target\release\dbghelp.dll "D:\KOOK\app-*\dbghelp.dll"

# 重新运行 KOOK 使悬浮窗生效
# KOOK 每次更新后（出现新 app-* 目录）需重新构建并部署
```

## 目录结构

```
kook-draw/
├── Cargo.toml            # cdylib，产物名为 dbghelp.dll
├── build.rs              # 解析真实 dbghelp 导出表，生成 .def + forwarders.rs 空桩
├── src/
│   ├── lib.rs            # DllMain：转发初始化 + IAT Hook UpdateLayeredWindow + GDI 绘制
│   └── forwarders_mod.rs # 把 FWD_SLOTS 填充为真实 System32\dbghelp.dll 函数指针
└── KOOK_OVERLAY_HOOK_ANALYSIS.md   # 完整逆向分析文档（进程表/渲染管线）
```

## 技术亮点拆解

### 1. 导出表空桩转发

不需要真正的转发器实现：`build.rs` 直接读取真实 `dbghelp.dll` 的 PE 导出表，为每个导出生成一段 `global_asm` 跳板（`lea rax, [rip+FWD_SLOTS]` + `jmp [rax+i*8]`），`init_forwarders` 时用 `GetProcAddress` 填好槽。解析失败则回退到内置符号清单。

### 2. 为什么选 dbghelp（以及 dbghelp 是什么）

`dbghelp.dll` 是微软的 **Debug Help Library**（调试助手库），Debugging Tools for Windows 的核心组件之一，主要提供符号解析（`SymInitialize` / `SymFromAddr`）、调用栈回溯（`StackWalk64`）、minidump 转储（`MiniDumpWriteDump`）等能力。几乎所有 Windows 调试工具，以及 Chromium / Electron（其崩溃收集组件 crashpad 依赖它）都会用到它。

选择它作为劫持目标，原因有三：

1. **无需注入器**：Chromium 的崩溃处理链在进程启动早期就会静态导入 `dbghelp`，只要把 DLL 放进 KOOK 的 `app-*/` 目录，所有 KOOK 进程启动时就会自动加载它。这是"进程内 Hook"里最省事的一条路径。
2. **不影响功能**：dbghelp 的导出数量多达上百个，而本项目并不需要调用其中任何一个。通过"导出表空桩转发"把全部导出符号透明地转发回真实的 System32 版本，KOOK 根本察觉不到自己被劫持了。
3. **全进程覆盖**：Electron 是多进程应用，主进程、renderer、GPU、overlay 全都会加载同一份 dbghelp。一份 DLL 就拿到了所有进程的入口，再在 `DllMain` 里按命令行参数挑出目标进程干活。

#### 2.1 Windows DLL 搜索顺序（为什么要放对位置）

Windows 加载器查找 DLL 时按以下顺序（x64）：

```
1. 应用程序目录（KOOK 的 app-*/ 目录）
2. 系统目录 System32
3. 16 位系统目录
4. Windows 目录
5. 当前目录
6. PATH 环境变量中的目录
```

因此只要把我们的 `dbghelp.dll` 放到 `KOOK\app-*\` 下，加载器就会优先选中它，而把 System32 里的"真身"晾在一边。这就是业界常说的 **DLL Search Order Hijacking**（DLL 搜索顺序劫持），也是 Windows 上最经典、最"合法"的 DLL 注入途径之一。

#### 2.2 导出表空桩转发：透明地"冒充" dbghelp

既然是冒充，就必须把 dbghelp 的所有导出函数都补齐，否则 Chromium 按名字解析导入时找不到符号，进程直接起不来。项目没有手写几百个转发器，而是由 `build.rs` 在编译期**直接解析真实 `C:\Windows\System32\dbghelp.dll` 的 PE 导出表**，自动生成：

1. `.def` 文件：声明全部导出符号（通过 `/DEF:` 链接参数交给 MSVC）；
2. `forwarders.rs`：为每个导出生成一段 `global_asm` 跳板，统一经过 `FWD_SLOTS` 槽转发。

```rust
// build.rs 为每个导出生成的一段 x64 跳板
core::arch::global_asm!(
    ".globl {s}",
    "{s}:",
    "lea rax, [rip + FWD_SLOTS]",           // 拿到槽表基址（PIC 相对寻址）
    "mov rax, qword ptr [rax + {idx} * 8]", // 取第 idx 个槽里的函数指针
    "jmp rax"                               // 跳转，参数 / 返回值原样传递
);
```

`DllMain` 里由 `forwarders_mod::init_forwarders()` 完成填槽：`LoadLibraryW` 加载真实的 `System32\dbghelp.dll`，再用 `GetProcAddress` 按名字把每个槽指过去。这样：

- KOOK 里任何对 `SymInitialize`、`MiniDumpWriteDump` 的调用都会原封不动地落回真实的 dbghelp，**功能零影响**；
- 万一某个符号在系统里找不到，槽会被指向 `fwd_ret_stub`（一条 `ret`），调用即安全返回，不会崩溃；
- 跳板统一走 `FWD_SLOTS` 槽表而非直接硬编码目标地址，天然与 ASLR 兼容（加载时填槽，地址不写死在代码段）。

如果 `build.rs` 解析导出表失败（例如非 Windows 环境、System32 里没有该文件），会自动回退到内置的完整符号清单（`FALLBACK_SYMBOLS`），保证始终能编译通过。

#### 2.3 为什么不手写转发器实现

dbghelp 的很多导出在内部会互相调用（例如符号解析路径里 `SymFromAddr` 会走到 `SymGetLineFromAddr64` 等）。如果只实现其中少数几个、其余导出直接报错，最深处的一条内部调用链就可能炸雷。空桩转发让"实现数量 = 真实导出数量"，任何一条内部调用链都走得通，这是最稳妥的"完全不动它"策略。

### 3. IAT Hook `UpdateLayeredWindow`

overlay 窗口是 `WS_EX_LAYERED`，KOOK 每次更新画面都会调用 `UpdateLayeredWindow`，Hook 住它即拿到每个画面的绘制时机。实现上手工解析 PE 导入表（DOS/PE/Import Descriptor），`VirtualProtect` 改指针后恢复保护。相比 inline hook，**IAT hook 只需改一个指针，稳定、无指令边界风险**。

### 4. 画进"源 DC" + Alpha 修复

`UpdateLayeredWindow` 的 `hdcSrc` 是待合成的位图 DC，detour 在合成前直接往上画。踩坑点：32bpp 位图用 GDI 绘制会把 Alpha 置为 0（合成时全透明），必须用 `GetDIBits/SetDIBits` 把非黑像素的 Alpha 刷成 `0xFF`（`fix_alpha_rect`）。

### 5. 主动触发帧

KOOK 只在内容变化时才调 `UpdateLayeredWindow`，静止画面不会刷新。worker 线程用保存的原函数指针绕过自己的 IAT patch，每 16ms 主动触发一次绘制。

## 可以学到什么

- Windows **分层窗口**（Layered Window）与逐像素 Alpha 合成
- Electron 多进程应用为什么会有"两个主进程"
- **导出表转发器**与 **IAT Hook** 的取舍
- 32bpp DIB 位图 **Alpha 通道陷阱** 与修复

## 免责声明

本项目仅供**学习与研究** Windows 图形编程与 Hook 技术使用。请在合法的环境（你自己的应用）中实践，请勿用于绕过任何软件的功能限制。

详细逆向过程见 [KOOK_OVERLAY_HOOK_ANALYSIS.md](./KOOK_OVERLAY_HOOK_ANALYSIS.md)。
