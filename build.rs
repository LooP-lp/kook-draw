// build.rs — 空桩生成器
// 解析真实 C:\Windows\System32\dbghelp.dll 的导出表，生成：
//   1) .def 文件：声明全部导出符号
//   2) forwarders.rs：为每个导出生成一个 global_asm 空桩(经 FWD_SLOTS 转发)
// 解析失败时回退到内置的完整符号清单(cs2-radar 验证过的列表)。

use std::env;
use std::fs;
use std::io::Write;
use std::path::Path;

const REAL_DBGHELP: &str = r"C:\Windows\System32\dbghelp.dll";

/// 内置回退符号清单(cs2-radar 实测可用)
const FALLBACK_SYMBOLS: &[&str] = &[
    "DbgHelpCreateUserDump", "DbgHelpCreateUserDumpW",
    "EnumDirTree", "EnumDirTreeW",
    "EnumerateLoadedModules", "EnumerateLoadedModules64",
    "EnumerateLoadedModulesEx", "EnumerateLoadedModulesExW", "EnumerateLoadedModulesW64",
    "ExtensionApiVersion",
    "FindDebugInfoFile", "FindDebugInfoFileEx", "FindDebugInfoFileExW",
    "FindExecutableImage", "FindExecutableImageEx", "FindExecutableImageExW",
    "FindFileInPath", "FindFileInSearchPath",
    "GetTimestampForLoadedLibrary",
    "ImageDirectoryEntryToData", "ImageDirectoryEntryToDataEx",
    "ImageNtHeader", "ImageRvaToSection", "ImageRvaToVa",
    "ImagehlpApiVersion", "ImagehlpApiVersionEx",
    "MakeSureDirectoryPathExists",
    "MiniDumpReadDumpStream", "MiniDumpWriteDump",
    "SearchTreeForFile", "SearchTreeForFileW",
    "StackWalk", "StackWalk64",
    "SymAddSourceStream", "SymAddSourceStreamA", "SymAddSourceStreamW",
    "SymAddSymbol", "SymAddSymbolW",
    "SymCleanup",
    "SymDeleteSymbol", "SymDeleteSymbolW",
    "SymEnumLines", "SymEnumLinesW",
    "SymEnumProcesses",
    "SymEnumSourceFileTokens", "SymEnumSourceFiles", "SymEnumSourceFilesW",
    "SymEnumSourceLines", "SymEnumSourceLinesW",
    "SymEnumSym",
    "SymEnumSymbols", "SymEnumSymbolsForAddr", "SymEnumSymbolsForAddrW", "SymEnumSymbolsW",
    "SymEnumTypes", "SymEnumTypesByName", "SymEnumTypesByNameW", "SymEnumTypesW",
    "SymEnumerateModules", "SymEnumerateModules64", "SymEnumerateModulesW64",
    "SymEnumerateSymbols", "SymEnumerateSymbols64",
    "SymEnumerateSymbolsW", "SymEnumerateSymbolsW64",
    "SymFindDebugInfoFile", "SymFindDebugInfoFileW",
    "SymFindExecutableImage", "SymFindExecutableImageW",
    "SymFindFileInPath", "SymFindFileInPathW",
    "SymFromAddr", "SymFromAddrW",
    "SymFromIndex", "SymFromIndexW",
    "SymFromName", "SymFromNameW",
    "SymFromToken", "SymFromTokenW",
    "SymFunctionTableAccess", "SymFunctionTableAccess64",
    "SymGetFileLineOffsets64",
    "SymGetHomeDirectory", "SymGetHomeDirectoryW",
    "SymGetLineFromAddr", "SymGetLineFromAddr64", "SymGetLineFromAddrW64",
    "SymGetLineFromName", "SymGetLineFromName64", "SymGetLineFromNameW64",
    "SymGetLineNext", "SymGetLineNext64", "SymGetLineNextW64",
    "SymGetLinePrev", "SymGetLinePrev64", "SymGetLinePrevW64",
    "SymGetModuleBase", "SymGetModuleBase64",
    "SymGetModuleInfo", "SymGetModuleInfo64", "SymGetModuleInfoW", "SymGetModuleInfoW64",
    "SymGetOmaps",
    "SymGetOptions",
    "SymGetScope", "SymGetScopeW",
    "SymGetSearchPath", "SymGetSearchPathW",
    "SymGetSourceFile", "SymGetSourceFileFromToken", "SymGetSourceFileFromTokenW",
    "SymGetSourceFileToken", "SymGetSourceFileTokenW", "SymGetSourceFileW",
    "SymGetSourceVarFromToken", "SymGetSourceVarFromTokenW",
    "SymGetSymFromAddr", "SymGetSymFromAddr64",
    "SymGetSymFromName", "SymGetSymFromName64",
    "SymGetSymNext", "SymGetSymNext64",
    "SymGetSymPrev", "SymGetSymPrev64",
    "SymGetSymbolFile", "SymGetSymbolFileW",
    "SymGetTypeFromName", "SymGetTypeFromNameW",
    "SymGetTypeInfo", "SymGetTypeInfoEx",
    "SymGetUnwindInfo",
    "SymInitialize", "SymInitializeW",
    "SymLoadModule", "SymLoadModule64", "SymLoadModuleEx", "SymLoadModuleExW",
    "SymMatchFileName", "SymMatchFileNameW",
    "SymMatchString", "SymMatchStringA", "SymMatchStringW",
    "SymNext", "SymNextW",
    "SymPrev", "SymPrevW",
    "SymRefreshModuleList",
    "SymRegisterCallback", "SymRegisterCallback64", "SymRegisterCallbackW64",
    "SymRegisterFunctionEntryCallback", "SymRegisterFunctionEntryCallback64",
    "SymSearch", "SymSearchW",
    "SymSetContext",
    "SymSetHomeDirectory", "SymSetHomeDirectoryW",
    "SymSetOptions", "SymSetParentWindow",
    "SymSetScopeFromAddr", "SymSetScopeFromIndex",
    "SymSetSearchPath", "SymSetSearchPathW",
    "SymSrvDeltaName", "SymSrvDeltaNameW",
    "SymSrvGetFileIndexInfo", "SymSrvGetFileIndexInfoW",
    "SymSrvGetFileIndexString", "SymSrvGetFileIndexStringW",
    "SymSrvGetFileIndexes", "SymSrvGetFileIndexesW",
    "SymSrvGetSupplement", "SymSrvGetSupplementW",
    "SymSrvIsStore", "SymSrvIsStoreW",
    "SymSrvStoreFile", "SymSrvStoreFileW",
    "SymSrvStoreSupplement", "SymSrvStoreSupplementW",
    "SymUnDName", "SymUnDName64",
    "SymUnloadModule", "SymUnloadModule64",
    "UnDecorateSymbolName", "UnDecorateSymbolNameW",
    "WinDbgExtensionDllInit",
    "block", "chksym", "dbghelp", "dh", "fptr", "homedir", "itoldyouso",
    "lmi", "lminfo", "omap", "srcfiles",
    "stack_force_ebp", "stackdbg", "sym", "vc7fpo",
];

/// 从真实 PE 导出表读取全部具名导出
fn parse_exports(path: &str) -> Option<Vec<String>> {
    let data = fs::read(path).ok()?;
    if data.len() < 0x40 || &data[0..2] != b"MZ" {
        return None;
    }
    let e_lfanew =
        u32::from_le_bytes([data[0x3c], data[0x3d], data[0x3e], data[0x3f]]) as usize;
    if e_lfanew + 0x18 > data.len() || &data[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return None;
    }
    let nsec = u16::from_le_bytes([data[e_lfanew + 6], data[e_lfanew + 7]]) as usize;
    let opt_size = u16::from_le_bytes([data[e_lfanew + 20], data[e_lfanew + 21]]) as usize;
    let opt_start = e_lfanew + 24;
    let magic = u16::from_le_bytes([data[opt_start], data[opt_start + 1]]);
    let dd_export = if magic == 0x20b {
        opt_start + 112
    } else {
        opt_start + 96
    };
    let exp_rva =
        u32::from_le_bytes([data[dd_export], data[dd_export + 1], data[dd_export + 2], data[dd_export + 3]]) as usize;
    if exp_rva == 0 {
        return None;
    }

    let mut secs: Vec<(u32, u32, u32, u32)> = Vec::new();
    for i in 0..nsec {
        let s = opt_start + opt_size + i * 40;
        if s + 40 > data.len() {
            break;
        }
        let vsz = u32::from_le_bytes([data[s + 8], data[s + 9], data[s + 10], data[s + 11]]);
        let va = u32::from_le_bytes([data[s + 12], data[s + 13], data[s + 14], data[s + 15]]);
        let raw = u32::from_le_bytes([data[s + 20], data[s + 21], data[s + 22], data[s + 23]]);
        let rsz = u32::from_le_bytes([data[s + 24], data[s + 25], data[s + 26], data[s + 27]]);
        secs.push((va, vsz, raw, rsz));
    }
    let r2o = |rva: usize| -> Option<usize> {
        for &(va, vsz, raw, rsz) in &secs {
            if rva >= va as usize && rva < va as usize + vsz.max(rsz) as usize {
                return Some(raw as usize + (rva - va as usize));
            }
        }
        None
    };
    let exp_off = r2o(exp_rva)?;
    let nnames =
        u32::from_le_bytes([data[exp_off + 24], data[exp_off + 25], data[exp_off + 26], data[exp_off + 27]]) as usize;
    let name_va =
        u32::from_le_bytes([data[exp_off + 32], data[exp_off + 33], data[exp_off + 34], data[exp_off + 35]]) as usize;
    let name_off = r2o(name_va)?;
    if name_off + nnames * 4 > data.len() {
        return None;
    }
    let mut names: Vec<String> = Vec::with_capacity(nnames);
    for i in 0..nnames {
        let off = name_off + i * 4;
        let nrva = u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) as usize;
        let Some(no) = r2o(nrva) else { continue };
        let mut end = no;
        while end < data.len() && data[end] != 0 {
            end += 1;
        }
        if let Ok(s) = std::str::from_utf8(&data[no..end])
            && !s.is_empty()
        {
            names.push(s.to_string());
        }
    }
    if names.is_empty() {
        None
    } else {
        Some(names)
    }
}

fn generate(symbols: &[String]) {
    let out_dir = env::var("OUT_DIR").unwrap();
    let def_path = Path::new(&out_dir).join("dbghelp_exports.def");
    let fwd_path = Path::new(&out_dir).join("forwarders.rs");

    let mut f = fs::File::create(&def_path).unwrap();
    writeln!(f, "EXPORTS").unwrap();
    for s in symbols {
        writeln!(f, "    {}", s).unwrap();
    }

    let mut g = fs::File::create(&fwd_path).unwrap();
    writeln!(g, "pub static SYMBOLS: [&str; {}] = [", symbols.len()).unwrap();
    for s in symbols {
        writeln!(g, "    {:?},", s).unwrap();
    }
    writeln!(g, "];").unwrap();
    writeln!(g, "#[unsafe(no_mangle)]").unwrap();
    writeln!(g, "static mut FWD_SLOTS: [usize; {}] = [0; {}];", symbols.len(), symbols.len()).unwrap();
    writeln!(g, "core::arch::global_asm!(\".globl fwd_ret_stub\", \"fwd_ret_stub:\", \"ret\");").unwrap();
    for (idx, s) in symbols.iter().enumerate() {
        writeln!(g, "core::arch::global_asm!(").unwrap();
        writeln!(g, "    \".globl {s}\",").unwrap();
        writeln!(g, "    \"{s}:\",").unwrap();
        writeln!(g, "    \"lea rax, [rip + FWD_SLOTS]\",").unwrap();
        writeln!(g, "    \"mov rax, qword ptr [rax + {} * 8]\",", idx).unwrap();
        writeln!(g, "    \"jmp rax\"").unwrap();
        writeln!(g, ");").unwrap();
    }

    println!("cargo:rustc-link-arg=/DEF:{}", def_path.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", REAL_DBGHELP);
}

fn main() {
    let symbols = match parse_exports(REAL_DBGHELP) {
        Some(names) => names,
        None => FALLBACK_SYMBOLS.iter().map(|s| s.to_string()).collect(),
    };
    generate(&symbols);
}
