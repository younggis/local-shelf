//! Shell integration: open a document with its default handler and reveal it in
//! Explorer. Both run under the current user's token.

use std::path::Path;

use search_core::error::{CoreError, Result};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::UI::Shell::{
    ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems, ShellExecuteW,
};

use crate::known_folders::{to_extended_path, wide};

const SW_SHOWNORMAL: i32 = 1;
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

/// Runs `body` with COM initialized as single-threaded apartment.
///
/// Shell extensions require an initialized apartment. If the thread is already
/// initialized in a different mode we still run, because both calls fall back to
/// the normal shell path.
fn with_com<T>(body: impl FnOnce() -> T) -> T {
    unsafe {
        let hr = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED as u32);
        let initialized = hr == 0 || hr == 1;
        let result = body();
        if initialized {
            CoUninitialize();
        }
        let _ = RPC_E_CHANGED_MODE;
        result
    }
}

pub fn open_path(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(CoreError::not_found(format!(
            "文件已不在原路径：{}",
            path.display()
        )));
    }
    let operation = wide("open");
    let extended = to_extended_path(path);
    let directory = std::ptr::null();
    let result = with_com(|| unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            extended.as_ptr(),
            std::ptr::null(),
            directory,
            SW_SHOWNORMAL,
        )
    });
    let code = result as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(CoreError::unavailable("系统无法打开该文件")
            .with_detail(format!("ShellExecuteW returned {code}")))
    }
}

/// Open Explorer with the file selected.
pub fn reveal_path(path: &Path) -> Result<()> {
    if !path.exists() {
        return Err(CoreError::not_found(format!(
            "文件已不在原路径：{}",
            path.display()
        )));
    }
    let extended = to_extended_path(path);
    let result = with_com(|| unsafe {
        let pidl = ILCreateFromPathW(extended.as_ptr());
        if pidl.is_null() {
            return -1;
        }
        let hr = SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0);
        ILFree(pidl);
        hr
    });
    if result >= 0 {
        Ok(())
    } else {
        // Fall back to opening the containing folder when selection fails.
        let parent = path.parent().unwrap_or(path);
        let operation = wide("open");
        let directory = to_extended_path(parent);
        let code = with_com(|| unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                directory.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        }) as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(CoreError::unavailable("无法在资源管理器中定位该文件")
                .with_detail(format!("HRESULT {result:#x}, ShellExecuteW {code}")))
        }
    }
}
