//! 右键菜单项管理：全部写在 HKCU 下，随时可逆，无需管理员权限。
use windows_sys::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

use crate::sysutil::wide;

const BG: &str = r"Software\Classes\Directory\Background\shell";
/// Win11 新版右键菜单的屏蔽键
const WIN10_MENU_KEY: &str =
    r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32";

pub struct Item {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub command: &'static str,
}

pub fn items() -> &'static [Item] {
    &[
        Item {
            id: "WinBoxCmd",
            label: "在此打开命令提示符",
            icon: "cmd.exe",
            command: "cmd.exe /s /k pushd \"%V\"",
        },
        Item {
            id: "WinBoxTerminal",
            label: "在此打开 Windows 终端",
            icon: "wt.exe",
            command: "wt.exe -d \"%V\"",
        },
        Item {
            id: "WinBoxPowerShell",
            label: "在此打开 PowerShell",
            icon: "powershell.exe",
            command: "powershell.exe -NoExit -Command Set-Location -LiteralPath '%V'",
        },
        Item {
            id: "WinBoxCalc",
            label: "计算器",
            icon: "calc.exe",
            command: "calc.exe",
        },
        Item {
            id: "WinBoxRestartExplorer",
            label: "重启资源管理器",
            icon: "explorer.exe",
            command: "cmd.exe /c taskkill /f /im explorer.exe & start explorer.exe",
        },
    ]
}

fn create_key(path: &str) -> Option<HKEY> {
    let w = wide(path);
    let mut key: HKEY = std::ptr::null_mut();
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    (rc == ERROR_SUCCESS).then_some(key)
}

fn set_string(key: HKEY, name: Option<&str>, value: &str) -> bool {
    let n = name.map(wide);
    let v = wide(value);
    let bytes = (v.len() * 2) as u32;
    unsafe {
        RegSetValueExW(
            key,
            n.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()),
            0,
            REG_SZ,
            v.as_ptr() as *const u8,
            bytes,
        ) == ERROR_SUCCESS
    }
}

fn key_exists(path: &str) -> bool {
    let w = wide(path);
    let mut key: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w.as_ptr(), 0, KEY_READ, &mut key) };
    if rc == ERROR_SUCCESS {
        unsafe { RegCloseKey(key) };
        true
    } else {
        false
    }
}

fn delete_tree(path: &str) -> bool {
    let w = wide(path);
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, w.as_ptr()) == ERROR_SUCCESS }
}

pub fn is_enabled(item: &Item) -> bool {
    key_exists(&format!(r"{BG}\{}", item.id))
}

pub fn set_enabled(item: &Item, on: bool) -> bool {
    let base = format!(r"{BG}\{}", item.id);
    if !on {
        return delete_tree(&base);
    }
    let Some(key) = create_key(&base) else {
        return false;
    };
    let ok = set_string(key, None, item.label) && set_string(key, Some("Icon"), item.icon);
    unsafe { RegCloseKey(key) };
    if !ok {
        return false;
    }
    let Some(cmd_key) = create_key(&format!(r"{base}\command")) else {
        return false;
    };
    let ok = set_string(cmd_key, None, item.command);
    unsafe { RegCloseKey(cmd_key) };
    ok
}

/// 是否已切换为 Win10 经典右键菜单。
pub fn classic_menu_enabled() -> bool {
    key_exists(WIN10_MENU_KEY)
}

pub fn set_classic_menu(on: bool) -> bool {
    if !on {
        return delete_tree(r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}");
    }
    let Some(key) = create_key(WIN10_MENU_KEY) else {
        return false;
    };
    // 默认值置空字符串即可屏蔽新版菜单
    let ok = set_string(key, None, "");
    unsafe { RegCloseKey(key) };
    ok
}

/// 重启资源管理器让右键菜单改动立即生效。
pub fn restart_explorer() {
    let _ = crate::sysutil::run_hidden("taskkill", &["/f", "/im", "explorer.exe"]);
    let _ = std::process::Command::new("explorer.exe").spawn();
}

const ARCHIVE_EXTS: &[&str] = &[".zip", ".7z", ".rar", ".tar", ".gz", ".tgz", ".bz2", ".xz"];

fn write_shell_verb(base: &str, label: &str, icon: &str, cmd: &str) -> bool {
    let Some(key) = create_key(base) else {
        return false;
    };
    let ok = set_string(key, None, label) && set_string(key, Some("Icon"), icon);
    unsafe { RegCloseKey(key) };
    if !ok {
        return false;
    }
    let Some(cmd_key) = create_key(&format!(r"{base}\command")) else {
        return false;
    };
    let ok = set_string(cmd_key, None, cmd);
    unsafe { RegCloseKey(cmd_key) };
    ok
}

pub fn zip_menu_enabled() -> bool {
    key_exists(r"Software\Classes\*\shell\WinBoxZip")
        && key_exists(r"Software\Classes\Directory\shell\WinBoxZip")
}

pub fn set_zip_menu(on: bool) -> bool {
    let bases = [
        r"Software\Classes\*\shell\WinBoxZip",
        r"Software\Classes\Directory\shell\WinBoxZip",
    ];
    if !on {
        return bases.iter().all(|b| delete_tree(b));
    }
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let icon = format!("\"{exe}\",0");
    let cmd = format!("\"{exe}\" --zip \"%1\"");
    bases
        .iter()
        .all(|b| write_shell_verb(b, "用 WinBox 压缩为 ZIP", &icon, &cmd))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MenuHive {
    Hkcu,
    Hklm,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    ShellVerb,
    ShellExHandler,
}

#[derive(Clone)]
pub struct SysMenuItem {
    pub hive: MenuHive,
    pub subkey: String,
    pub name: String,
    pub display: String,
    pub scope: &'static str,
    pub kind: MenuKind,
    pub enabled: bool,
    /// 同一显示名称合并后的所有注册表目标（如 .zip/.7z/.rar/.tar/.gz），用于一键同时启用/禁用。
    pub targets: Vec<(MenuHive, String)>,
}

fn root_hkey(hive: MenuHive) -> HKEY {
    match hive {
        MenuHive::Hkcu => HKEY_CURRENT_USER,
        MenuHive::Hklm => HKEY_LOCAL_MACHINE,
    }
}

fn read_reg_str(root: HKEY, subkey: &str, value_name: Option<&str>) -> Option<String> {
    let wkey = wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(root, wkey.as_ptr(), 0, KEY_READ, &mut hkey) } != ERROR_SUCCESS {
        return None;
    }
    let wval = value_name.map(wide);
    let mut buf = vec![0u16; 512];
    let mut bytes = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wval.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            std::ptr::null(),
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut u8,
            &mut bytes,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if rc != ERROR_SUCCESS || bytes < 2 {
        return None;
    }
    let len = (bytes as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..len])
        .trim_end_matches('\0')
        .to_string();
    Some(s)
}

fn has_reg_value(root: HKEY, subkey: &str, value_name: &str) -> bool {
    let wkey = wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(root, wkey.as_ptr(), 0, KEY_READ, &mut hkey) } != ERROR_SUCCESS {
        return false;
    }
    let wval = wide(value_name);
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wval.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    unsafe { RegCloseKey(hkey) };
    rc == ERROR_SUCCESS
}

fn enum_subkeys(root: HKEY, subkey: &str) -> Vec<String> {
    let wkey = wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(root, wkey.as_ptr(), 0, KEY_READ, &mut hkey) } != ERROR_SUCCESS {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut idx = 0u32;
    loop {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                hkey,
                idx,
                buf.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc == ERROR_SUCCESS && len > 0 {
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        idx += 1;
    }
    unsafe { RegCloseKey(hkey) };
    out
}

/// 扫描常见位置（文件、压缩包关联、文件夹、空白处）的静态右键项和 ShellEx 扩展插件。
pub fn scan_sys_menus() -> Vec<SysMenuItem> {
    let mut items: Vec<SysMenuItem> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut archive_groups: std::collections::HashMap<(MenuHive, u8, String), usize> =
        std::collections::HashMap::new();

    let mut scan_targets: Vec<(&'static str, String, MenuKind)> = vec![
        ("所有文件", r"*\shell".into(), MenuKind::ShellVerb),
        ("所有文件扩展", r"*\shellex\ContextMenuHandlers".into(), MenuKind::ShellExHandler),
        ("所有对象扩展", r"AllFilesystemObjects\shellex\ContextMenuHandlers".into(), MenuKind::ShellExHandler),
        ("文件夹", r"Directory\shell".into(), MenuKind::ShellVerb),
        ("文件夹扩展", r"Directory\shellex\ContextMenuHandlers".into(), MenuKind::ShellExHandler),
        ("空白处", r"Directory\Background\shell".into(), MenuKind::ShellVerb),
        ("空白处扩展", r"Directory\Background\shellex\ContextMenuHandlers".into(), MenuKind::ShellExHandler),
    ];

    for ext in [".zip", ".7z", ".rar", ".tar", ".gz"] {
        scan_targets.push((
            "压缩包",
            format!(r"SystemFileAssociations\{ext}\shell"),
            MenuKind::ShellVerb,
        ));
        scan_targets.push((
            "压缩包扩展",
            format!(r"SystemFileAssociations\{ext}\shellex\ContextMenuHandlers"),
            MenuKind::ShellExHandler,
        ));
        if let Some(prog_id) = read_reg_str(HKEY_CLASSES_ROOT, ext, None) {
            let pid = prog_id.trim();
            if !pid.is_empty() && !pid.starts_with('.') {
                scan_targets.push((
                    "压缩包关联",
                    format!(r"{pid}\shell"),
                    MenuKind::ShellVerb,
                ));
                scan_targets.push((
                    "压缩包关联扩展",
                    format!(r"{pid}\shellex\ContextMenuHandlers"),
                    MenuKind::ShellExHandler,
                ));
            }
        }
    }

    for (scope, rel_path, kind) in scan_targets {
        for (hive, prefix) in [
            (MenuHive::Hkcu, r"Software\Classes"),
            (MenuHive::Hklm, r"SOFTWARE\Classes"),
        ] {
            let root = root_hkey(hive);
            let parent_key = format!(r"{prefix}\{rel_path}");
            for child in enum_subkeys(root, &parent_key) {
                let full_sub = format!(r"{parent_key}\{child}");
                let dedup = format!("{:?}:{}", hive, full_sub.to_ascii_lowercase());
                if !seen.insert(dedup) {
                    continue;
                }
                let (name, display, enabled) = match kind {
                    MenuKind::ShellVerb => {
                        let mui = read_reg_str(root, &full_sub, Some("MUIVerb"))
                            .filter(|s| !s.is_empty() && !s.starts_with('@'));
                        let def = read_reg_str(root, &full_sub, None)
                            .filter(|s| !s.is_empty() && !s.starts_with('@'));
                        let display = mui.or(def).unwrap_or_else(|| child.clone());
                        let enabled = !has_reg_value(root, &full_sub, "LegacyDisable");
                        (child, display, enabled)
                    }
                    MenuKind::ShellExHandler => {
                        let def = read_reg_str(root, &full_sub, None).unwrap_or_default();
                        let enabled = !def.trim_start().starts_with('-')
                            && !has_reg_value(root, &full_sub, "LegacyDisable");
                        (child.clone(), child, enabled)
                    }
                };

                let is_archive_scope = matches!(
                    scope,
                    "压缩包" | "压缩包扩展" | "压缩包关联" | "压缩包关联扩展"
                );
                if is_archive_scope {
                    let kind_tag = match kind {
                        MenuKind::ShellVerb => 0u8,
                        MenuKind::ShellExHandler => 1u8,
                    };
                    let gkey = (hive, kind_tag, display.to_ascii_lowercase());
                    if let Some(&idx) = archive_groups.get(&gkey) {
                        items[idx].targets.push((hive, full_sub));
                        if enabled {
                            items[idx].enabled = true;
                        }
                        continue;
                    }
                    archive_groups.insert(gkey, items.len());
                }

                let targets = vec![(hive, full_sub.clone())];
                items.push(SysMenuItem {
                    hive,
                    subkey: full_sub,
                    name,
                    display,
                    scope,
                    kind,
                    enabled,
                    targets,
                });
            }
        }
    }
    items
}

fn set_one_sys_menu_enabled(
    hive: MenuHive,
    subkey: &str,
    kind: MenuKind,
    on: bool,
) -> Result<(), String> {
    let root = root_hkey(hive);
    let wkey = wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(root, wkey.as_ptr(), 0, KEY_READ | KEY_WRITE, &mut hkey) };
    if rc != ERROR_SUCCESS {
        return Err(if hive == MenuHive::Hklm {
            "修改失败：系统级右键项需要点击右上角「以管理员身份重启」后修改".into()
        } else {
            format!("打开注册表项失败（错误码 {rc}）")
        });
    }

    let res = match kind {
        MenuKind::ShellVerb => {
            let wname = wide("LegacyDisable");
            if on {
                let rc = unsafe { RegDeleteValueW(hkey, wname.as_ptr()) };
                if rc == ERROR_SUCCESS || rc == 2 {
                    Ok(())
                } else {
                    Err(format!("启用失败（错误码 {rc}）"))
                }
            } else if set_string(hkey, Some("LegacyDisable"), "") {
                Ok(())
            } else {
                Err("写入 LegacyDisable 失败".into())
            }
        }
        MenuKind::ShellExHandler => {
            let cur = read_reg_str(root, subkey, None).unwrap_or_default();
            let trimmed = cur.trim();
            if on {
                let clean = trimmed.trim_start_matches('-');
                let ok = if clean != trimmed {
                    set_string(hkey, None, clean)
                } else {
                    true
                };
                let wname = wide("LegacyDisable");
                unsafe {
                    let _ = RegDeleteValueW(hkey, wname.as_ptr());
                }
                if ok {
                    Ok(())
                } else {
                    Err("恢复 ShellEx 失败".into())
                }
            } else if trimmed.starts_with('{') {
                if set_string(hkey, None, &format!("-{trimmed}")) {
                    Ok(())
                } else {
                    Err("禁用 ShellEx 失败".into())
                }
            } else if set_string(hkey, Some("LegacyDisable"), "") {
                Ok(())
            } else {
                Err("禁用 ShellEx 失败".into())
            }
        }
    };

    unsafe { RegCloseKey(hkey) };
    res
}

/// 无损启用或禁用指定的系统右键菜单项（ShellVerb 使用 LegacyDisable，ShellEx 在 CLSID 前加减号 `-`）。
pub fn set_sys_menu_enabled(item: &SysMenuItem, on: bool) -> Result<(), String> {
    if item.targets.is_empty() {
        return set_one_sys_menu_enabled(item.hive, &item.subkey, item.kind, on);
    }
    for (hive, subkey) in &item.targets {
        set_one_sys_menu_enabled(*hive, subkey, item.kind, on)?;
    }
    Ok(())
}

pub fn extract_menu_enabled() -> bool {
    key_exists(r"Software\Classes\SystemFileAssociations\.zip\shell\WinBoxExtract")
}

pub fn set_extract_menu(on: bool) -> bool {
    if !on {
        let mut ok = true;
        for ext in ARCHIVE_EXTS {
            let base = format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\WinBoxExtract");
            if key_exists(&base) {
                ok &= delete_tree(&base);
            }
        }
        return ok;
    }
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let icon = format!("\"{exe}\",0");
    let cmd = format!("\"{exe}\" --extract \"%1\"");
    let mut ok = true;
    for ext in ARCHIVE_EXTS {
        let base = format!(r"Software\Classes\SystemFileAssociations\{ext}\shell\WinBoxExtract");
        ok &= write_shell_verb(&base, "用 WinBox 智能解压", &icon, &cmd);
    }
    ok
}
