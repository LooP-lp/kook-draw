# KOOK 全屏置顶窗口 Hook 绘制可行性分析

> 环境：Windows 11 x64, KOOK v0.109.0 (Electron 36.7.4 / Chromium 136)
> 工具链：Rust 1.96, Python 3.14, powershell

---

## 1. KOOK 多进程架构总览

KOOK 是 **Electron** 桌面应用，基于多进程 Chromium 架构。本机当前运行以下进程：

| PID | 类型 | 命令行关键参数 | 窗口 | 关键模块 |
|-----|------|--------------|------|---------|
| **11624** | **Electron 主进程** | `--squirrel-firstrun` | `Chrome_WidgetWin_1` "KOOK" hwnd 1050618 (非全屏) | GDI, DWM |
| 3296 | GPU 进程 | `--type=gpu-process` | — | d3d11, libEGL, libGLESv2, dxgi, dcomp |
| 17512 | Renderer (主 UI) | `--type=renderer` | — | 监听端口 5988/8443 |
| 16600 | Renderer | `--type=renderer` | — | |
| 16008 | Renderer | `--type=renderer` | — | |
| 16268 | Network Service | `--type=utility --utility-sub-type=network` | — | |
| 11336 | Audio Service | `--type=utility --utility-sub-type=audio` | — | |
| 18744 | Video Capture | `--type=utility --utility-sub-type=video_capture` | — | d3d11, dxgi, Agora 采集 |
| **19064** | **Overlay 主进程** | `--overlay-main --squirrel-firstrun` | **`Kook_Off_Screen_Rending_Overlay`** hwnd 10093988 (置顶/透明/穿透) | libEGL, libGLESv2, vulkan-1, nvoglv64, dxgi, dcomp, windows_helper.node |
| 3932 | Overlay Renderer | `--type=renderer --disable-gpu-compositing` | `Chrome_WidgetWin_1` "Document" (隐藏) | swiftshader-webgl |
| 12744 | Overlay Network | `--type=utility --use-angle=swiftshader-webgl` | — | |
| 4768 | Crashpad | `--type=crashpad-handler` | — | |

**结论**：KOOK 有两个 Electron 主进程实例 — 普通主进程 (11624) 和 overlay 主进程 (19064)。Overlay 主进程专门管理游戏悬浮窗。

---

## 2. 目标窗口 — 全屏置顶窗口详细属性

### 窗口 `Kook_Off_Screen_Rending_Overlay` (hwnd 10093988)

```
类名:    Kook_Off_Screen_Rending_Overlay
标题:    Kook_Off_Screen_Rending_Window_Title
进程:    PID 19064 (overlay-main)
当前尺寸: 450 × 527 px (可扩展至全屏)
位置:    (0, 337) — 屏幕左侧

扩展样式: 0x08080028
  ├ 0x00000008  WS_EX_TOPMOST          — 永远置顶
  ├ 0x00000020  WS_EX_TRANSPARENT      — 鼠标穿透（点击传递到下方窗口）
  ├ 0x00080000  WS_EX_LAYERED          — 分层窗口（支持逐像素 alpha 或 color-key 透明）
  ├ 0x08000000  WS_EX_NOACTIVATE       — 不激活（不抢焦点）
  └ 无 WS_EX_NOREDIRECTIONBITMAP       — 使用标准 DWM 重定向表面

窗口样式: 0x94000000 (POPUP, CLIPCHILDREN, VISIBLE)
无子窗口
PrintWindow(PW_RENDERFULLCONTENT) → 成功（证明有可渲染内容）
```

此窗口即 **KOOK 内置游戏 overlays** — 在游戏/全屏应用中显示语音频道成员列表的悬浮窗。

---

## 3. 渲染管线分析

### 3.1 主 UI 窗口渲染 (hwnd 1050618, PID 11624)

```
HTML/CSS → Chromium Viz compositor
  → ANGLE (libEGL + libGLESv2) → D3D11 (d3d11.dll)
  → GPU 进程 (3296) IDXGISwapChain::Present
  → DWM 合成 → 屏幕
```

### 3.2 Overlay 窗口渲染 (hwnd 10093988, PID 19064)

```
游戏 overlay 配置 → Electron BrowserWindow (off-screen)
  → Renderer 进程 3932 (--disable-gpu-compositing, swiftshader-webgl)
  → 软件光栅化位图 → IPC 发送到 overlay 主进程 19064
  → overlay 主进程 19064 通过以下路径之一呈现到分层窗口：
     a) UpdateLayeredWindow + GDI DIB (有 GDI+ Hook Window Class)
     b) DirectComposition (加载了 dcomp.dll + dxgi.dll)
     c) ANGLE/Vulkan 离屏渲染 (加载了 libEGL/libGLESv2/vulkan-1/nvoglv64)
  → DWM 合成置顶层 → 屏幕
```

### 3.3 Overlay 渲染路径判断

进程 19064 加载的 GPU 相关模块：
- `libegl.dll` + `libglesv2.dll` — ANGLE (OpenGL ES → 后端)
- `nvoglv64.dll` — NVIDIA 原生 OpenGL 驱动
- `vulkan-1.dll` + `vk_swiftshader.dll` — Vulkan 运行时
- `dxgi.dll` + `dcomp.dll` — DirectX 交换链 + DirectComposition
- `D3DCompiler_47.dll` — HLSL 着色器编译
- `windows_helper.node` — KOOK 自研原生模块

**关键发现**：19064 未加载 `d3d11.dll`。ANGLE 的实际后端可能是 **Vulkan** 或 **原生 OpenGL**，而非 D3D11。同时 `dcomp.dll` 和 `dxgi.dll` 表明 DirectComposition 参与窗口合成。

---

## 4. Hook / 绘制策略分析

用户目标：在 KOOK 的全屏置顶窗口（`Kook_Off_Screen_Rending_Overlay`）中绘制自己的逻辑画面。

### 策略 A：外部透明置顶叠加窗口 ⭐ 推荐（零风险）

```
创建 WS_EX_LAYERED|WS_EX_TRANSPARENT|WS_EX_TOPMOST|WS_EX_NOACTIVATE 窗口
  → 覆盖在目标窗口上方
  → GDI/Direct2D/Direct3D 绘制
  → LWA_COLORKEY 或 UpdateLayeredWindow 实现透明
```

| 维度 | 评价 |
|------|------|
| 安全性 | ★★★★★ 完全不碰 KOOK 进程，无崩溃/检测风险 |
| 稳定性 | ★★★★★ KOOK 版本升级不受影响 |
| 实现难度 | ★☆☆☆☆ 简单（本文档已提供 Rust 实现） |
| 局限性 | 全屏独占游戏中可能被遮挡；需维护 z-order |

**当前仓库未包含此路线**（早期验证过，见 5.3；最终落地为下面的策略 B）。

### 策略 B：注入 Hook — 子类化 + GDI 定时直绘 ⭐ 可行（本文已验证）

```
DLL 注入 → overlay 主进程 (19064)
  → FindWindowW 定位 overlay 窗口
  → SetWindowLongPtr(GWLP_WNDPROC) 子类化
  → WM_TIMER + WM_PAINT handler 内 GDI 绘制
  + 后台线程每 33ms GetWindowDC 直绘（互补保障）
```

| 维度 | 评价 |
|------|------|
| 安全性 | ★★★☆☆ KOOK 本身无反注入；注入不当可能导致崩溃 |
| 稳定性 | ★★★☆☆ GDI 绘制在分层窗口上可能被 KOOK 的 UpdateLayeredWindow 覆盖 |
| 实现难度 | ★★★☆☆ 中等 |
| 已验证 | ✅ 注入成功 (PID 19064)，HOOK DLL 加载并运行（见下文） |

**已实现（当前仓库）**：编译 `dbghelp.dll` 放入 KOOK `app-*/` 目录 → 随所有 KOOK 进程自动加载 → 在 overlay 主进程（命令行含 `--overlay-main`）内 IAT Hook `UpdateLayeredWindow` + GDI 绘制。

### 策略 C：注入 Hook — 拦截 GPU 渲染管线

```
DLL 注入 → overlay 主进程 (19064)
  → 寻找 libEGL.dll 的 eglSwapBuffers
  → Inline hook (12 字节 x64 jmp trampoline)
  → Detour 中 push GL state → glViewport/glOrtho → 画 GL 内容 → pop → 调用原始 eglSwapBuffers
```

| 维度 | 评价 |
|------|------|
| 安全性 | ★★☆☆☆ Inline hook 需要精确指令边界分析，否则崩溃 |
| 稳定性 | ★★★★☆ 在 swap 时机画入 GL framebuffer，不会闪烁 |
| 实现难度 | ★★★★☆ 需要 x64 inline hook + GLES state management |
| 额外注意 | 进程 19064 可能使用 Vulkan 而非 EGL 作为 ANGLE 后端 |

### 策略 D：Chromium DevTools Protocol（CDP）注入

```
重新启动 KOOK 加参数: --remote-debugging-port=9222
  → WebSocket 连接 http://127.0.0.1:9222
  → target: "game-overlay" 页面的 WebContents
  → Runtime.evaluate → 注入 JS 在 overlay 页面内创建全屏 canvas overlay
```

| 维度 | 评价 |
|------|------|
| 安全性 | ★★★★★ CDP 是 Chromium 标准调试协议 |
| 稳定性 | ★★★★★ DOM/Canvas 绘制不会闪烁或被覆盖 |
| 实现难度 | ★★☆☆☆ 简单，纯 JS |
| 局限性 | KOOK 当前实例未开启 CDP 端口（5988 是私有 WS 协议）；需修改启动参数 |

---

## 5. Rust 验证结果

> 以下 5.1-5.3 为早期 CLI 工具（枚举/注入/外部 overlay）的实测记录，用于验证注入链路与窗口特征。最终落地实现改为 **`dbghelp.dll` drop-in + IAT Hook**（见仓库 `README.md`），不再需要注入器。

### 5.1 进程/窗口枚举

```
KOOK process ids: [11624, 4768, 3296, 16268, 17512, 11336, 18744, 16600, 16008, 19064, 12744, 3932]
  pid=11624  hwnd=1050618    class=Chrome_WidgetWin_1                 topmost=false
  pid=19064  hwnd=10093988   class=Kook_Off_Screen_Rending_Overlay    topmost=true
```

### 5.2 Hook DLL 注入验证 (`kook-draw inject 19064 hookdll.dll`)

```
inject pid=19064 dll=E:\Code\Rust\kook-draw\hookdll\target\debug\kook_hookdll.dll
inject done, LoadLibraryW returned module base = 0xD1B40000
```

- ✅ `OpenProcess` 成功（KOOK 以 `--no-sandbox` 运行）
- ✅ `VirtualAllocEx` + `WriteProcessMemory` 写入 DLL 路径
- ✅ `CreateRemoteThread` → `kernel32!LoadLibraryW` 返回非零 HMODULE
- ✅ 模块确认已加载在进程 19064 的模块列表中
- ✅ KOOK 进程未崩溃，窗口仍然可见

Hook DLL 执行流程：
1. `DllMain(DLL_PROCESS_ATTACH)` → `CreateThread(setup_thread)`
2. `setup_thread`：Sleep 2 秒 → `FindWindowW("Kook_Off_Screen_Rending_Window_Title")` → `SetWindowLongPtr` 子类化 → `SetTimer(50ms)` → 启动后台直绘线程
3. WM_PAINT handler + 后台线程：GDI 绘制紫色填充 + 绿框 + 红十字 + 蓝圆 + 白字 "HOOKED"（每 50ms 刷新）

### 5.3 外部 Overlay 验证 (`kook-draw overlay`)

```
target hwnd=10093988 rect=(0,337,450,527)
overlay running, press Ctrl+C to stop
```

成功创建 transparent topmost click-through GDI 分层窗口覆盖在 KOOK overlay 之上。

---

## 6. 源码分析关键发现

### 6.1 KOOK 自研 Overlay 系统

从 `app.asar` 中提取的关键文件：

| 文件 | 作用 |
|------|------|
| `src\overlayProcess.js` | Overlay 主进程入口（`--overlay-main` 启动） |
| `src\browser_native\preload\overlay-bootstrap.js` | Overlay 窗口 IPC 接口 |
| `src\browser_native\preload\game-overlay.js` | 游戏 overlay 创建/销毁 |
| `src\browser_native\preload\check-fullscreen.js` | 全屏检测 |
| `src\renderer\game-overlay\index.js` | Overlay HTML 渲染（语音成员列表） |
| `src\browser_native\native\overlay-window.bytecode` | V8 bytecode（混淆后的 overlay 窗口管理） |

### 6.2 原生模块

| 模块 | 路径 | 作用 |
|------|------|------|
| `windows_helper.node` | `modules\node-windows-helper\` | 窗口创建辅助（`Kook_Off_Screen_Rending_Overlay` 类名由此模块创建） |
| `desktop_capture.node` | `modules\node-desktop-capture\` | 桌面/窗口采集 |
| `Fullscreen.node` | `modules\detect-fullscreen\` | 全屏检测 |
| `httpsvr.node` | `modules\httpsvr\` | 本地 HTTP 服务器（3.8MB，可能是内部 IPC 或采集服务） |
| `KaiHeiCaptureManager.dll` | `modules\node-desktop-capture\` | KOOK 采集引擎核心（13MB，AGORA 采集后端） |

### 6.3 内部通信

- 端口 **5988** (renderer 17512)：WebSocket 服务，回复 `0x0f \xa0`，非 CDP。是 KOOK 自定义二进制 IPC 协议。
- 端口 **5888** (main 11624)：HTTPS 连接被拒绝。可能是 httpsvr.node 的端口（需要 TLS 客户端证书）。
- 端口 **8443** (renderer 17512)：连接被目标强制关闭。可能是 WebRTC 或 AGORA SDK 的 UDP/QUIC 端点。

---

## 7. 推荐实施规划

### 阶段一：外部透明 Overlay（零风险，即插即用）

```
目标：在 KOOK 窗口之上显示自定义 UI overlay
方案：策略 A
工期：1-2 天
风险：极低
工具：早期 `kook-draw overlay` 已验证（当前仓库未包含；可进一步用 DirectComposition + D2D 提升画质）
```

### 阶段二：稳健进程内绘制（注入 Hook）

```
目标：在 KOOK overlay 窗口内部绘制（与 KOOK 渲染共处同一窗口）
方案：策略 B 或策略 C
工期：3-5 天
风险：中（需适配 KOOK 版本更新）

关键步骤（当前仓库采用策略 B 的 dbghelp drop-in 变体）：
1. 注入链路：dbghelp.dll drop-in 随 KOOK 自动加载（无需注入器，已验证 ✓）
2. Hook：overlay 主进程 IAT Hook UpdateLayeredWindow + GDI 绘制（已验证 ✓）
3. 进阶：用 D2D/DComp 替代 GDI 消除闪烁
4. 进阶：inline hook eglSwapBuffers 或 UpdateLayeredWindow 做到无闪烁渲染
```

### 阶段三：CDP 注入（最优雅）

```
目标：利用 Electron 自身渲染引擎绘制 overlay
方案：策略 D
工期：2-3 天
风险：低

关键步骤：
1. 修改 KOOK 启动快捷方式，添加 --remote-debugging-port=9222
2. 或者 patch app.asar 在启动时自动启用 CDP
3. 通过 WebSocket CDP 协议：
   - Target.getTargets → 找到 game-overlay 页面 (renderer 3932)
   - Runtime.evaluate → 注入 JS 创建 Canvas overlay
   - Page.addScriptToEvaluateOnNewDocument → 持久注入
4. 完全不碰 native 代码，使用 HTML Canvas/WebGL 绘制
```

### 阶段四：反工程 overlay 原生模块

```
目标：直接利用 KOOK 原生 overlay 创建 API 画自定义内容
方案：分析 windows_helper.node 的导出符号
工期：5-7 天
风险：中-高（需要逆向二进制 .node 文件）

可能入口：
- windows_helper.node 创建"Kook_Off_Screen_Rending_Overlay"窗口的 CreateWindowEx 调用
- KaiHeiCaptureManager.dll 中的 KL_* 系列采集接口
- httpsvr.node 可能暴露了内部 HTTP API
```

---

## 8. 技术要点总结

| 问题 | 结论 |
|------|------|
| KOOK 有"原生指令调用绘制"吗？ | **没有公开的绘制 API**。5988 端口是私有 WebSocket 协议（非 CDP）。httpsvr 可能提供内部 HTTP API 但需 TLS 认证。 |
| 可以 hook 绘制搭起自行的绘制吗？ | **可以**。已通过策略 B（子类化+GDI）验证注入链路和进程内绘制功能。策略 C（inline hook eglSwapBuffers）技术可行但待实现。 |
| 最推荐的方案？ | **策略 A（外部 overlay）**用于快速交付；**策略 D（CDP 注入）**用于高质量与 KOOK 原生渲染融合。 |
| 有额外注意事项吗？ | KOOK 以 `--no-sandbox` 运行，注入相对容易。overlay 主进程 (19064) 与主 UI 进程 (11624) 独立，注入 overlay 不会影响主窗口。 |

---

## 9. 项目文件结构

```
kook-draw/
  ├── Cargo.toml                  # cdylib crate，产物名为 dbghelp.dll
  ├── build.rs                    # 解析真实 dbghelp 导出表，生成 .def + 汇编空桩(forwarders.rs)
  ├── build.ps1                   # 构建并部署到 KOOK app-*/ 目录
  ├── src/
  │   ├── lib.rs                  # DllMain：导出转发 + IAT Hook UpdateLayeredWindow + GDI 绘制
  │   └── forwarders_mod.rs       # FWD_SLOTS 填充（GetProcAddress 指向真实 dbghelp）
  └── KOOK_OVERLAY_HOOK_ANALYSIS.md
```
