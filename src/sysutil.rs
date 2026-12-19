//! 权限、进程启动、开机自启等系统杂项。
use std::os::windows::process::CommandExt;
use std::process::Command;

use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, S_OK};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows_sys::Win32::UI::Shell::ShellExecuteW;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "WinBox";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 当前进程是否以管理员身份运行。
pub fn is_elevated() -> bool {
    unsafe {
        let mut token: HANDLE = INVALID_HANDLE_VALUE;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut size = std::mem::size_of::<TOKEN_ELEVATION>() as u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as *mut _,
            size,
            &mut size,
        ) != 0;
        CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// 以管理员身份重启本程序；成功后调用方应退出。
pub fn restart_as_admin() -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    // ShellExecuteW 返回值 > 32 表示成功
    r as isize > 32
}

/// 运行一条控制台命令并取回输出，不弹黑框。
pub fn run_hidden(program: &str, args: &[&str]) -> std::io::Result<String> {
    let out = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    if s.trim().is_empty() {
        s = String::from_utf8_lossy(&out.stderr).into_owned();
    }
    Ok(s)
}

fn open_run_key(write: bool) -> Option<HKEY> {
    let path = wide(RUN_KEY);
    let mut key: HKEY = std::ptr::null_mut();
    let access = if write { KEY_READ | KEY_WRITE } else { KEY_READ };
    let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, access, &mut key) };
    if r == 0 {
        Some(key)
    } else {
        None
    }
}

pub fn autostart_enabled() -> bool {
    let Some(key) = open_run_key(false) else {
        return false;
    };
    let name = wide(RUN_VALUE);
    let mut size = 0u32;
    let r = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    unsafe { RegCloseKey(key) };
    r == 0
}

pub fn set_autostart(on: bool) -> bool {
    let Some(key) = open_run_key(true) else {
        return false;
    };
    let name = wide(RUN_VALUE);
    let ok = if on {
        let exe = std::env::current_exe().unwrap_or_default();
        let val = wide(&format!("\"{}\"", exe.to_string_lossy()));
        let bytes = (val.len() * 2) as u32;
        unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                val.as_ptr() as *const u8,
                bytes,
            ) == 0
        }
    } else {
        unsafe { RegDeleteValueW(key, name.as_ptr()) == 0 }
    };
    unsafe { RegCloseKey(key) };
    ok
}

/// 查询 Windows 系统是否开启应用深色模式（AppsUseLightTheme == 0）。
pub fn system_dark_mode() -> bool {
    let path = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let mut key: HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return false;
    }
    let name = wide("AppsUseLightTheme");
    let mut val = 1u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let r = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut val as *mut u32 as *mut u8,
            &mut size,
        )
    };
    unsafe { RegCloseKey(key) };
    r == 0 && val == 0
}

#[repr(C)]
struct ComObj {
    vtbl: *const *const usize,
}

const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xDC1C5A9C_E88A_4DDE_A5A1_60F82A20AEF7);
const CLSID_FILE_SAVE_DIALOG: GUID = GUID::from_u128(0xC0B4E2F3_BA21_4773_8DBA_335EC946EB8B);
const IID_I_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xD57C7288_D4AD_4768_BE02_9D969532D960);
const IID_I_FILE_SAVE_DIALOG: GUID = GUID::from_u128(0x84BCCD23_5FDE_4CDB_AEA4_AF64B83D78AB);

const FOS_OVERWRITEPROMPT: u32 = 0x0000_0002;
const FOS_NOCHANGEDIR: u32 = 0x0000_0008;
const FOS_PICKFOLDERS: u32 = 0x0000_0020;
const FOS_FORCEFILESYSTEM: u32 = 0x0000_0040;
const FOS_PATHMUSTEXIST: u32 = 0x0000_0800;
const FOS_FILEMUSTEXIST: u32 = 0x0000_1000;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

unsafe fn com_release(obj: *mut ComObj) {
    if !obj.is_null() {
        let release: unsafe extern "system" fn(*mut ComObj) -> u32 =
            std::mem::transmute(*(*obj).vtbl.add(2));
        release(obj);
    }
}

fn run_file_dialog(
    save: bool,
    pick_folder: bool,
    title: &str,
    default_name: Option<&str>,
    filter: Option<(&str, &str, &str)>,
) -> Option<std::path::PathBuf> {
    unsafe {
        let hr_init = CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        let need_uninit = hr_init == S_OK || hr_init == 1; // S_OK or S_FALSE

        let clsid = if save {
            &CLSID_FILE_SAVE_DIALOG
        } else {
            &CLSID_FILE_OPEN_DIALOG
        };
        let iid = if save {
            &IID_I_FILE_SAVE_DIALOG
        } else {
            &IID_I_FILE_OPEN_DIALOG
        };

        let mut dlg_raw: *mut std::ffi::c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            clsid,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            iid,
            &mut dlg_raw,
        );
        if hr < 0 || dlg_raw.is_null() {
            if need_uninit {
                CoUninitialize();
            }
            return None;
        }
        let dlg = dlg_raw as *mut ComObj;
        let vtbl = (*dlg).vtbl;

        let get_options: unsafe extern "system" fn(*mut ComObj, *mut u32) -> HRESULT =
            std::mem::transmute(*vtbl.add(10));
        let set_options: unsafe extern "system" fn(*mut ComObj, u32) -> HRESULT =
            std::mem::transmute(*vtbl.add(9));
        let mut opts: u32 = 0;
        let _ = get_options(dlg, &mut opts);
        opts |= FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | FOS_PATHMUSTEXIST;
        if pick_folder {
            opts |= FOS_PICKFOLDERS;
        } else if save {
            opts |= FOS_OVERWRITEPROMPT;
        } else {
            opts |= FOS_FILEMUSTEXIST;
        }
        let _ = set_options(dlg, opts);

        let title_w = wide(title);
        let set_title: unsafe extern "system" fn(*mut ComObj, PCWSTR) -> HRESULT =
            std::mem::transmute(*vtbl.add(17));
        let _ = set_title(dlg, title_w.as_ptr());

        // 保持生命周期直到 Show 结束
        let _filter_holders: Option<(Vec<u16>, Vec<u16>, Vec<u16>, Vec<u16>, Vec<u16>)>;
        if let (false, Some((fname, fpat, fext))) = (pick_folder, filter) {
            let n1 = wide(fname);
            let p1 = wide(fpat);
            let n2 = wide("所有文件 (*.*)");
            let p2 = wide("*.*");
            let ext = wide(fext);
            let specs = [
                COMDLG_FILTERSPEC {
                    pszName: n1.as_ptr(),
                    pszSpec: p1.as_ptr(),
                },
                COMDLG_FILTERSPEC {
                    pszName: n2.as_ptr(),
                    pszSpec: p2.as_ptr(),
                },
            ];
            let set_file_types: unsafe extern "system" fn(
                *mut ComObj,
                u32,
                *const COMDLG_FILTERSPEC,
            ) -> HRESULT = std::mem::transmute(*vtbl.add(4));
            let _ = set_file_types(dlg, specs.len() as u32, specs.as_ptr());
            let set_def_ext: unsafe extern "system" fn(*mut ComObj, PCWSTR) -> HRESULT =
                std::mem::transmute(*vtbl.add(22));
            let _ = set_def_ext(dlg, ext.as_ptr());
            _filter_holders = Some((n1, p1, n2, p2, ext));
        } else {
            _filter_holders = None;
        }

        let _name_holder = default_name.map(|n| {
            let nw = wide(n);
            let set_file_name: unsafe extern "system" fn(*mut ComObj, PCWSTR) -> HRESULT =
                std::mem::transmute(*vtbl.add(15));
            let _ = set_file_name(dlg, nw.as_ptr());
            nw
        });

        let show: unsafe extern "system" fn(*mut ComObj, HWND) -> HRESULT =
            std::mem::transmute(*vtbl.add(3));
        let hr_show = show(dlg, std::ptr::null_mut());

        let mut result_path = None;
        if hr_show == S_OK {
            let get_result: unsafe extern "system" fn(
                *mut ComObj,
                *mut *mut std::ffi::c_void,
            ) -> HRESULT = std::mem::transmute(*vtbl.add(20));
            let mut item_raw: *mut std::ffi::c_void = std::ptr::null_mut();
            if get_result(dlg, &mut item_raw) == S_OK && !item_raw.is_null() {
                let item = item_raw as *mut ComObj;
                let get_display_name: unsafe extern "system" fn(
                    *mut ComObj,
                    u32,
                    *mut PWSTR,
                ) -> HRESULT = std::mem::transmute(*(*item).vtbl.add(5));
                let mut psz: PWSTR = std::ptr::null_mut();
                if get_display_name(item, SIGDN_FILESYSPATH, &mut psz) == S_OK && !psz.is_null() {
                    let mut len = 0usize;
                    while *psz.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(psz, len);
                    result_path = Some(std::path::PathBuf::from(String::from_utf16_lossy(slice)));
                    CoTaskMemFree(psz as *const _);
                }
                com_release(item);
            }
        }

        com_release(dlg);
        if need_uninit {
            CoUninitialize();
        }
        result_path
    }
}

/// 弹出系统保存/打开 JSON 文件对话框。
pub fn pick_json_file(save: bool) -> Option<std::path::PathBuf> {
    let title = if save { "导出 WinBox 配置" } else { "导入 WinBox 配置" };
    let default_name = if save { Some("winbox-config.json") } else { None };
    run_file_dialog(
        save,
        false,
        title,
        default_name,
        Some(("JSON 配置文件 (*.json)", "*.json", "json")),
    )
}

/// 弹出系统保存 PNG 图片对话框。
pub fn pick_save_png(default_name: &str) -> Option<std::path::PathBuf> {
    run_file_dialog(
        true,
        false,
        "保存截图为 PNG",
        Some(default_name),
        Some(("PNG 图片 (*.png)", "*.png", "png")),
    )
}

/// 弹出系统选择压缩包对话框。
pub fn pick_archive_file() -> Option<std::path::PathBuf> {
    run_file_dialog(
        false,
        false,
        "选择要解压的压缩包",
        None,
        Some((
            "压缩包 (*.zip;*.7z;*.rar;*.tar;*.gz;*.tgz)",
            "*.zip;*.7z;*.rar;*.tar;*.gz;*.tgz;*.bz2;*.xz",
            "zip",
        )),
    )
}

/// 弹出系统选择任意文件对话框（用于压缩）。
pub fn pick_any_file() -> Option<std::path::PathBuf> {
    run_file_dialog(false, false, "选择要压缩的文件", None, None)
}

/// 弹出系统选择程序、快捷方式或文件对话框（用于快速启动）。
pub fn pick_launcher_file() -> Option<std::path::PathBuf> {
    run_file_dialog(false, false, "选择程序、快捷方式或文件", None, None)
}

/// 弹出系统保存 ZIP 文件对话框。
pub fn pick_save_zip(default_name: &str) -> Option<std::path::PathBuf> {
    run_file_dialog(
        true,
        false,
        "保存为 ZIP 压缩包",
        Some(default_name),
        Some(("ZIP 压缩包 (*.zip)", "*.zip", "zip")),
    )
}

/// 读取自定义配置目录（HKCU\Software\WinBox\ConfigDir），未设置则优先使用同目录或 %LOCALAPPDATA%\WinBox。
pub fn get_config_dir() -> std::path::PathBuf {
    let key_path = wide(r"Software\WinBox");
    let mut key: HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key_path.as_ptr(), 0, KEY_READ, &mut key) } == 0 {
        let name = wide("ConfigDir");
        let mut buf = vec![0u16; 520];
        let mut bytes = (buf.len() * 2) as u32;
        let r = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut u8,
                &mut bytes,
            )
        };
        unsafe { RegCloseKey(key) };
        if r == 0 && bytes >= 2 {
            let len = (bytes as usize / 2).min(buf.len());
            let s = String::from_utf16_lossy(&buf[..len])
                .trim_end_matches('\0')
                .trim()
                .to_string();
            if !s.is_empty() {
                return std::path::PathBuf::from(s);
            }
        }
    }
    let portable = exe_dir();
    if portable.join("config.json").exists() {
        return portable;
    }
    std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or(portable)
        .join("WinBox")
}

/// 保存自定义配置目录到 HKCU\Software\WinBox\ConfigDir。
pub fn set_config_dir(dir: &std::path::Path) -> bool {
    let key_path = wide(r"Software\WinBox");
    let mut key: HKEY = std::ptr::null_mut();
    let r = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key_path.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_WRITE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if r != 0 {
        return false;
    }
    let name = wide("ConfigDir");
    let val = wide(&dir.to_string_lossy());
    let ok = unsafe {
        RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_SZ,
            val.as_ptr() as *const u8,
            (val.len() * 2) as u32,
        ) == 0
    };
    unsafe { RegCloseKey(key) };
    ok
}

/// 弹出系统文件夹选择框。
pub fn pick_folder(title: &str) -> Option<std::path::PathBuf> {
    run_file_dialog(false, true, title, None, None)
}

/// 在资源管理器中打开目录。
pub fn open_folder(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let verb = wide("open");
    let path = wide(&dir.to_string_lossy());
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        );
    }
}

/// 可执行文件所在目录，用于查找同目录的 json 配置。
pub fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}
