//! Driver-specific workarounds for the Windows WGL backend.

use std::ptr::null_mut;
use windows_sys::{
    Win32::{
        Storage::FileSystem::{
            GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
        },
        System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW},
    },
    core::w,
};

// Called after Frames::new has initialized OpenGL. Inspect the loaded driver,
// so an inactive adapter or a different driver version is unaffected.
fn nvidia_version() -> Option<[u16; 4]> {
    let mut path = vec![0u16; 32768];
    // SAFETY: the module belongs to the live renderer. Each Win32 call receives
    // a buffer of the requested length. The version pointer is used only while
    // its backing buffer is live, after checking the returned size.
    unsafe {
        let module = GetModuleHandleW(w!("nvoglv64.dll"));
        if module.is_null() {
            return None;
        }
        let len = GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32);
        if len == 0 || len as usize >= path.len() {
            return None;
        }
        let size = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut info = null_mut();
        let mut bytes = 0;
        if VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut info, &mut bytes) == 0
            || info.is_null()
            || (bytes as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let version = info.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        let hi = version.dwFileVersionMS;
        let lo = version.dwFileVersionLS;
        Some([(hi >> 16) as u16, hi as u16, (lo >> 16) as u16, lo as u16])
    }
}

pub fn configure(prefs: &mut servo::Preferences) {
    // The local WebGL fixture and a public portal reproduce a native access violation
    // in 610.62. The built-in demo reproduces it in 617.14.
    let Some([a, b, c, d @ (1062 | 1714)]) = nvidia_version() else {
        return;
    };
    if [a, b, c] != [32, 0, 16] {
        return;
    }
    // Return the normal context-creation failure before calling the WGL driver.
    prefs.webgl_testing_context_creation_error = true;
    crate::diagnostics::record(
        "webgl_unavailable",
        format_args!("driver=nvoglv64 version={a}.{b}.{c}.{d}"),
    );
}
