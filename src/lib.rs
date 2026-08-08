// dbghelp 劫持 DLL —— 空桩转发真实 dbghelp + KOOK overlay 自寻址绘制
//
// 原理：
//   - 本 DLL 命名为 dbghelp.dll 放在 KOOK 的 app-*/ 目录，被 Electron 主程序
//     静态导入，所有 KOOK 进程启动即自动加载（应用目录优先于 System32）。
//   - DllMain 先把全部 dbghelp 导出槽(FWD_SLOTS)指向真实 System32\dbghelp.dll，
//     保证 KOOK 的功能不受影响。
//   - 仅当本进程是 overlay 主进程(命令行含 --overlay-main)时，启动 worker 线程：
//     定期自寻找 KOOK 的悬浮窗，并 Hook UpdateLayeredWindow + 主动触发帧绘制。
#![allow(unsafe_op_in_unsafe_fn)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

mod forwarders_mod;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Environment::GetCommandLineW;
use windows::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
use windows::Win32::System::Memory::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const OVERLAY_TITLE: PCWSTR = w!("Kook_Off_Screen_Rending_Window_Title");

const IMAGE_ORDINAL_FLAG64: u64 = 0x8000000000000000;

// Manual PE definitions
#[repr(C)] struct IMAGE_DOS_HEADER { e_magic: u16, _pad: [u16; 29], e_lfanew: i32 }
#[repr(C)] struct IMAGE_FILE_HEADER { _machine: u16, _nsections: u16, _timedate: u32, _symtab: u32, _nsyms: u32, _optheader_size: u16, _characteristics: u16 }
#[repr(C)] struct IMAGE_DATA_DIRECTORY { VirtualAddress: u32, Size: u32 }
#[repr(C)] struct IMAGE_OPTIONAL_HEADER64 { _std: [u8; 112], DataDirectory: [IMAGE_DATA_DIRECTORY; 16] }
#[repr(C)] struct IMAGE_NT_HEADERS64 { Signature: u32, _file: IMAGE_FILE_HEADER, OptionalHeader: IMAGE_OPTIONAL_HEADER64 }
#[repr(C)] union IMAGE_THUNK_U64 { Function: u64, AddressOfData: u64 }
#[repr(C)] struct IMAGE_THUNK_DATA64 { u1: IMAGE_THUNK_U64 }
#[repr(C)] struct IMAGE_IMPORT_BY_NAME { _hint: u16, Name: [u8; 1] }
#[repr(C)] struct IMAGE_IMPORT_DESCRIPTOR_ANON { OriginalFirstThunk: u32 }
#[repr(C)] struct IMAGE_IMPORT_DESCRIPTOR { _anon: IMAGE_IMPORT_DESCRIPTOR_ANON, _timedate: u32, _forwarder: u32, Name: u32, FirstThunk: u32 }

type UlwFn = unsafe extern "system" fn(HWND,HDC,*const POINT,*const SIZE,HDC,*const POINT,COLORREF,*const BLENDFUNCTION,u32) -> BOOL;
static ORIG_ULW: std::sync::Mutex<Option<UlwFn>> = std::sync::Mutex::new(None);
static FRAME: AtomicU64 = AtomicU64::new(0);
static EXIT_FLAG: AtomicBool = AtomicBool::new(false);
static LAST_FPS_TIME: AtomicU64 = AtomicU64::new(0);
static LAST_FPS_FRAME: AtomicU64 = AtomicU64::new(0);
static FPS_VALUE: std::sync::Mutex<f64> = std::sync::Mutex::new(0.0);

fn hgdi(p: *mut core::ffi::c_void) -> HGDIOBJ { HGDIOBJ(p) }

/// 判断本进程是否为 KOOK overlay 主进程
fn is_overlay_process() -> bool {
    unsafe {
        let cmd = GetCommandLineW();
        let mut p = cmd.0;
        if p.is_null() { return false; }
        // 逐 UTF-16 匹配子串 "--overlay-main"
        const NEEDLE: &[u16] = &[0x2d, 0x2d, 0x6f, 0x76, 0x65, 0x72, 0x6c, 0x61, 0x79, 0x2d, 0x6d, 0x61, 0x69, 0x6e]; // "--overlay-main"
        let mut i: usize = 0;
        loop {
            let c = *p;
            if c == 0 { return false; }
            if c == NEEDLE[i] {
                i += 1;
                if i == NEEDLE.len() { return true; }
            } else {
                i = if c == NEEDLE[0] { 1 } else { 0 };
            }
            p = p.add(1);
        }
    }
}

/// 更新 FPS 计数器（每帧调用）
fn update_fps(fc: u64) -> f64 {
    unsafe {
        let now = GetTickCount64();
        let last_time = LAST_FPS_TIME.load(Ordering::Relaxed);
        let elapsed = now.saturating_sub(last_time);
        if elapsed >= 500 {
            LAST_FPS_TIME.store(now, Ordering::Relaxed);
            let prev_fc = LAST_FPS_FRAME.swap(fc, Ordering::Relaxed);
            if fc > prev_fc {
                let fps = (fc - prev_fc) as f64 * 1000.0 / elapsed as f64;
                if let Ok(mut v) = FPS_VALUE.lock() { *v = fps; }
            }
        }
        if let Ok(v) = FPS_VALUE.lock() { *v } else { 0.0 }
    }
}

/// 在 hdc 上绘制图形 + FPS，返回脏矩形
unsafe fn draw_shapes(hdc: HDC, w: i32, h: i32) -> (i32, i32, i32, i32) {
    if w < 64 || h < 64 { return (0, 0, 0, 0); }
    let fc = FRAME.fetch_add(1, Ordering::Relaxed);
    let fps = update_fps(fc);
    let t = (fc as i32 % 360) as f32;

    let saved = SaveDC(hdc);

    // 1) cyan filled rect (top-left)
    let br = CreateSolidBrush(COLORREF(0x00FFFF80));
    let _ = FillRect(hdc, &RECT{left:4,top:4,right:134,bottom:68}, br);
    let _ = DeleteObject(hgdi(br.0));

    // 2) red hollow border
    let p1 = CreatePen(PS_SOLID, 3, COLORREF(0x000000FF));
    let b0 = CreateSolidBrush(COLORREF(0));
    let op = SelectObject(hdc, hgdi(p1.0));
    let ob = SelectObject(hdc, hgdi(b0.0));
    let _ = Rectangle(hdc, 4, 4, w-4, h-4);
    let _ = SelectObject(hdc, ob); let _ = SelectObject(hdc, op);
    let _ = DeleteObject(hgdi(p1.0)); let _ = DeleteObject(hgdi(b0.0));

    // 3) blue pulsing ellipse (center)
    let sc = 1.0 + (t.to_radians().sin() * 0.25).abs();
    let rx = ((w/5) as f32 * sc) as i32;
    let ry = ((h/5) as f32 * sc) as i32;
    let p2 = CreatePen(PS_SOLID, 2, COLORREF(0x00FF8000));
    let b00 = CreateSolidBrush(COLORREF(0));
    let op2 = SelectObject(hdc, hgdi(p2.0));
    let ob2 = SelectObject(hdc, hgdi(b00.0));
    let _ = Ellipse(hdc, w/2-rx, h/2-ry, w/2+rx, h/2+ry);
    let _ = SelectObject(hdc, ob2); let _ = SelectObject(hdc, op2);
    let _ = DeleteObject(hgdi(p2.0)); let _ = DeleteObject(hgdi(b00.0));

    // 4) green solid circle (top-right)
    let bg = CreateSolidBrush(COLORREF(0x0000FF00));
    let ob3 = SelectObject(hdc, hgdi(bg.0));
    let _ = Ellipse(hdc, w-32, 4, w-4, 32);
    let _ = SelectObject(hdc, ob3);
    let _ = DeleteObject(hgdi(bg.0));

    // 5) yellow text - frame + dimensions
    let _ = SetBkMode(hdc, TRANSPARENT);
    let _ = SetTextColor(hdc, COLORREF(0x0055FFFF));
    let l1: Vec<u16> = format!("IAT#{}  {}x{}", fc, w, h).encode_utf16().collect();
    let _ = TextOutW(hdc, 10, 72, &l1);

    // 6) purple crosshair
    let p3 = CreatePen(PS_SOLID, 1, COLORREF(0x00FF00FF));
    let op3 = SelectObject(hdc, hgdi(p3.0));
    let _ = MoveToEx(hdc, w/2, 0, None); let _ = LineTo(hdc, w/2, h);
    let _ = MoveToEx(hdc, 0, h/2, None); let _ = LineTo(hdc, w, h/2);
    let _ = SelectObject(hdc, op3);
    let _ = DeleteObject(hgdi(p3.0));

    // 7) FPS + frame count (white, top-center)
    let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
    let fps_str: Vec<u16> = format!("{:.1}fps #{}", fps, fc).encode_utf16().collect();
    let fps_x: i32 = w/2 - 35;
    let _ = TextOutW(hdc, fps_x, 72, &fps_str);

    let _ = RestoreDC(hdc, saved);

    (0, 0, w, h)
}

/// 修复 32bpp DIB 位图脏矩形内的 Alpha 通道（GDI 绘制会置 Alpha=0）
unsafe fn fix_alpha_rect(hdc: HDC, x: i32, y: i32, rw: i32, rh: i32, bmp_w: i32, bmp_h: i32) {
    let bmp = GetCurrentObject(hdc, OBJ_BITMAP);
    if bmp.0.is_null() { return; }
    if rw <= 0 || rh <= 0 { return; }

    let x = x.max(0);
    let y = y.max(0);
    let rw = rw.min(bmp_w - x);
    let rh = rh.min(bmp_h - y);
    if rw <= 0 || rh <= 0 { return; }

    let mut bi = BITMAPINFO::default();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = bmp_w;
    bi.bmiHeader.biHeight = bmp_h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB.0;
    bi.bmiHeader.biSizeImage = (bmp_w * bmp_h * 4) as u32;

    let row_bytes = (rw * 4) as usize;
    let mut row: Vec<u8> = vec![0u8; row_bytes];

    for row_y in 0..rh {
        let scan = (bmp_h - 1 - (y + row_y)) as u32;
        GetDIBits(hdc, HBITMAP(bmp.0), scan, 1, Some(row.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
        let mut modified = false;
        for px in 0..rw as usize {
            let off = px * 4;
            if row[off] != 0 || row[off+1] != 0 || row[off+2] != 0 {
                row[off+3] = 0xFF;
                modified = true;
            }
        }
        if modified {
            SetDIBits(Some(hdc), HBITMAP(bmp.0), scan, 1, row.as_ptr() as *const _, &bi, DIB_RGB_COLORS);
        }
    }
}

/// IAT detour：绘制后调用原始 UpdateLayeredWindow
unsafe extern "system" fn detour_ulw(
    hwnd: HWND, hdc_dst: HDC, ppt_dst: *const POINT, psize: *const SIZE,
    hdc_src: HDC, ppt_src: *const POINT, crkey: COLORREF,
    pblend: *const BLENDFUNCTION, flags: u32,
) -> BOOL {
    if !hdc_src.0.is_null() {
        let bmp = GetCurrentObject(hdc_src, OBJ_BITMAP);
        if !bmp.0.is_null() {
            let mut bm = BITMAP::default();
            GetObjectW(bmp, std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
            let (dx, dy, drw, drh) = draw_shapes(hdc_src, bm.bmWidth, bm.bmHeight);
            fix_alpha_rect(hdc_src, dx, dy, drw, drh, bm.bmWidth, bm.bmHeight);
        }
    } else if !hwnd.0.is_null() {
        // 触发帧路径：自建 32bpp 顶下 DIB 画图并作为 hdcSrc 交给真实 ULW。
        // GetDC(hwnd)+ULW(NULL-dc) 在分层窗口上不能可靠合成（只会残留部分脏区）。
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_ok() {
            let w = wr.right - wr.left;
            let h = wr.bottom - wr.top;
            if w > 0 && h > 0 && w < 16384 && h < 16384 {
                let mut bmi = BITMAPINFO::default();
                bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bmi.bmiHeader.biWidth = w;
                bmi.bmiHeader.biHeight = -h; // top-down
                bmi.bmiHeader.biPlanes = 1;
                bmi.bmiHeader.biBitCount = 32;
                bmi.bmiHeader.biCompression = BI_RGB.0;
                bmi.bmiHeader.biSizeImage = (w * h * 4) as u32;

                let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
                let dib = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, Some(HANDLE(std::ptr::null_mut())), 0).unwrap_or(HBITMAP(std::ptr::null_mut()));
                if !dib.0.is_null() && !bits.is_null() {
                    let memdc = CreateCompatibleDC(None);
                    if !memdc.0.is_null() {
                        let old = SelectObject(memdc, hgdi(dib.0));
                        // 先清空：全透明背景
                        std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize).fill(0);
                        draw_shapes(memdc, w, h);
                        // 直接对原始位图修 Alpha：非黑像素置 255
                        let raw = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
                        for px in raw.iter_mut() {
                            if *px & 0x00FFFFFF != 0 { *px |= 0xFF000000; }
                        }
                        let size = SIZE { cx: w, cy: h };
                        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
                        let orig = ORIG_ULW.lock().unwrap();
                        if let Some(o) = *orig {
                            let _ = o(hwnd, HDC(std::ptr::null_mut()), std::ptr::null(), &size, memdc,
                              std::ptr::null(), COLORREF(0), &blend, ULW_ALPHA.0);
                        }
                        let _ = SelectObject(memdc, old);
                        let _ = DeleteDC(memdc);
                    }
                    let _ = DeleteObject(hgdi(dib.0));
                }
            }
        }
    }

    let orig = ORIG_ULW.lock().unwrap();
    if let Some(o) = *orig {
        o(hwnd, hdc_dst, ppt_dst, psize, hdc_src, ppt_src, crkey, pblend, flags)
    } else {
        BOOL(0)
    }
}

/// Hook 所有模块 IAT 中指向 user32!UpdateLayeredWindow 的槽位
unsafe fn iat_hook_all_modules() -> bool {
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, 0).unwrap();
    let mut me = MODULEENTRY32W {
        dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
        ..Default::default()
    };

    if Module32FirstW(snap, &mut me).is_err() { let _ = CloseHandle(snap); return false; }

    loop {
        let mod_base = me.modBaseAddr as *const u8;
        if mod_base.is_null() { if Module32NextW(snap, &mut me).is_err() { break; } continue; }

        let dos = &*(mod_base as *const IMAGE_DOS_HEADER);
        if dos.e_magic != 0x5A4D { if Module32NextW(snap, &mut me).is_err() { break; } continue; }

        let nt = &*((mod_base.add(dos.e_lfanew as usize)) as *const IMAGE_NT_HEADERS64);
        if nt.Signature != 0x4550 { if Module32NextW(snap, &mut me).is_err() { break; } continue; }

        let import_rva = nt.OptionalHeader.DataDirectory[1].VirtualAddress;
        if import_rva == 0 { if Module32NextW(snap, &mut me).is_err() { break; } continue; }

        let mut desc = (mod_base.add(import_rva as usize)) as *const IMAGE_IMPORT_DESCRIPTOR;
        while (*desc).Name != 0 {
            let name_ptr = mod_base.add((*desc).Name as usize) as *const i8;
            let dll_name = std::ffi::CStr::from_ptr(name_ptr).to_str().unwrap_or("");
            let is_user32 = dll_name.eq_ignore_ascii_case("user32.dll");

            let mut thunk: *const IMAGE_THUNK_DATA64;
            let mut iat: *mut IMAGE_THUNK_DATA64;
            if (*desc)._anon.OriginalFirstThunk != 0 {
                thunk = (mod_base.add((*desc)._anon.OriginalFirstThunk as usize)) as *const IMAGE_THUNK_DATA64;
            } else {
                thunk = (mod_base.add((*desc).FirstThunk as usize)) as *const IMAGE_THUNK_DATA64;
            }
            iat = (mod_base.add((*desc).FirstThunk as usize)) as *mut IMAGE_THUNK_DATA64;

            loop {
                if (*thunk).u1.Function == 0 { break; }

                if (*thunk).u1.Function & IMAGE_ORDINAL_FLAG64 == 0 {
                    let by_name = &*((mod_base.add((*thunk).u1.AddressOfData as usize)) as *const IMAGE_IMPORT_BY_NAME);
                    let fn_name = std::ffi::CStr::from_ptr(by_name.Name.as_ptr() as *const i8).to_str().unwrap_or("");

                    if is_user32 && fn_name == "UpdateLayeredWindow" {
                        let orig_ptr = (*iat).u1.Function as *const ();
                        if ORIG_ULW.lock().unwrap().is_none() {
                            *ORIG_ULW.lock().unwrap() = Some(std::mem::transmute::<*const (), UlwFn>(orig_ptr));
                        }

                        let mut old = PAGE_PROTECTION_FLAGS(0);
                        let addr = iat as *const IMAGE_THUNK_DATA64 as *const core::ffi::c_void;
                        let _ = VirtualProtect(addr, std::mem::size_of::<IMAGE_THUNK_DATA64>(), PAGE_READWRITE, &mut old);

                        (*iat).u1.Function = detour_ulw as *const () as u64;

                        let _ = VirtualProtect(addr, std::mem::size_of::<IMAGE_THUNK_DATA64>(), old, &mut old);
                    }
                }
                thunk = thunk.add(1);
                iat = iat.add(1);
            }
            desc = desc.add(1);
        }

        if Module32NextW(snap, &mut me).is_err() { break; }
    }
    let _ = CloseHandle(snap);
    ORIG_ULW.lock().unwrap().is_some()
}

/// worker 线程：定期自寻找 KOOK overlay 窗口 + 主动触发帧绘制 (~60fps)
unsafe extern "system" fn worker_thread(_p: *mut core::ffi::c_void) -> u32 {
    Sleep(1500);

    let mut hooked = false;
    let mut hwnd = HWND(std::ptr::null_mut());
    let mut iter: u32 = 0;

    loop {
        if EXIT_FLAG.load(Ordering::Relaxed) { break; }
        iter = iter.wrapping_add(1);

        // 定期自寻找 KOOK 悬浮窗（窗口可能被 KOOK 反复创建/销毁）
        if hwnd.0.is_null() || !IsWindow(Some(hwnd)).as_bool() {
            hwnd = match FindWindowW(None, OVERLAY_TITLE) {
                Ok(h) if !h.0.is_null() => h,
                _ => HWND(std::ptr::null_mut()),
            };
        }

        // 定期(重)装 IAT hook，捕捉后加载模块的 ULW 导入
        if (!hooked || iter.is_multiple_of(500)) && iat_hook_all_modules() {
            hooked = true;
        }

        if !hwnd.0.is_null() {
            let _ = detour_ulw(hwnd, HDC(std::ptr::null_mut()), std::ptr::null(), std::ptr::null::<SIZE>(),
                HDC(std::ptr::null_mut()), std::ptr::null(), COLORREF(0),
                std::ptr::null(), ULW_ALPHA.0);
        }
        Sleep(16);
    }
    0
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
/// Windows DLL 入口点，由加载器以原始调用约定调用。
///
/// # Safety
///
/// 调用方必须是 Windows 加载器（DllMain 语义）：进程内单线程上下文，
/// 禁止执行会阻塞加载器的操作。
pub unsafe extern "system" fn DllMain(
    hinst: HINSTANCE,
    fdw_reason: u32,
    _lpv_reserved: *mut core::ffi::c_void,
) -> i32 {
    match fdw_reason {
        DLL_PROCESS_ATTACH => {
            unsafe { let _ = DisableThreadLibraryCalls(HMODULE(hinst.0)); }
            // 先把所有 dbghelp 导出槽指向真实 dbghelp
            forwarders_mod::init_forwarders();
            // 仅 overlay 主进程启动绘制 worker
            if is_overlay_process() {
                let _ = CreateThread(None, 0, Some(worker_thread), None, THREAD_CREATION_FLAGS(0), None);
            }
        }
        DLL_PROCESS_DETACH => {
            EXIT_FLAG.store(true, Ordering::Relaxed);
        }
        _ => {}
    }
    1
}
