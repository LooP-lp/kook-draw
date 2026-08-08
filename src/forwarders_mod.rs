// 空桩转发：将 FWD_SLOTS 填充为真实 System32 dbghelp.dll 的函数指针。
// 所有 dbghelp 导出都是 global_asm 生成的跳板，跳到 FWD_SLOTS[i]。

include!(concat!(env!("OUT_DIR"), "/forwarders.rs"));

use windows::core::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub fn init_forwarders() {
    unsafe {
        unsafe extern "C" {
            fn fwd_ret_stub();
        }
        let stub: usize = fwd_ret_stub as *const () as usize;

        let path: Vec<u16> = "C:\\Windows\\System32\\dbghelp.dll"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let real = LoadLibraryW(PCWSTR(path.as_ptr()));

        let slots = std::ptr::addr_of_mut!(FWD_SLOTS) as *mut usize;

        match real {
            Ok(h) => {
                for (i, name) in SYMBOLS.iter().enumerate() {
                    let mut ansi: Vec<u8> = name.bytes().collect();
                    ansi.push(0);
                    let fp = GetProcAddress(h, PCSTR(ansi.as_ptr()));
                    let addr = match fp {
                        Some(f) => f as usize,
                        None => stub,
                    };
                    slots.add(i).write(addr);
                }
            }
            Err(_) => {
                for i in 0..SYMBOLS.len() {
                    slots.add(i).write(stub);
                }
            }
        }
    }
}
