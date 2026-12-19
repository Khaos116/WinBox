//! 编译期生成 WinBox 图标 (.ico) 并嵌入 Windows 可执行文件资源。
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "src/icon.rs"]
mod icon;

fn make_bmp_dib(size: u32) -> Vec<u8> {
    let rgba = icon::render_rgba(size);
    let mut dib = Vec::with_capacity(40 + (size * size * 4) as usize + (size * size / 8) as usize);
    // BITMAPINFOHEADER (40 bytes)
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (color + mask)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    dib.extend_from_slice(&((size * size * 4) as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&[0u8; 16]);

    // 32bpp BGRA 自底向上
    for y in (0..size).rev() {
        for x in 0..size {
            let idx = ((y * size + x) * 4) as usize;
            dib.push(rgba[idx + 2]);
            dib.push(rgba[idx + 1]);
            dib.push(rgba[idx]);
            dib.push(rgba[idx + 3]);
        }
    }
    // 1bpp AND mask (全 0，由 alpha 通道控制透明)
    let mask_row_bytes = ((size + 31) / 32) * 4;
    dib.resize(dib.len() + (mask_row_bytes * size) as usize, 0);
    dib
}

fn write_ico(path: &Path, sizes: &[u32]) {
    let images: Vec<(u32, Vec<u8>)> = sizes.iter().map(|&s| (s, make_bmp_dib(s))).collect();
    let count = images.len() as u16;
    let mut ico = Vec::new();
    // ICONDIR
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + (count as u32) * 16;
    for (s, data) in &images {
        ico.push(if *s >= 256 { 0 } else { *s as u8 });
        ico.push(if *s >= 256 { 0 } else { *s as u8 });
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in images {
        ico.extend_from_slice(&data);
    }
    let _ = std::fs::write(path, ico);
}

fn find_rc_exe() -> Option<PathBuf> {
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut candidates = Vec::new();
    if let Ok(entries) = std::fs::read_dir(kits) {
        for e in entries.flatten() {
            let p = e.path().join("x64").join("rc.exe");
            if p.exists() {
                candidates.push(p);
            }
        }
    }
    candidates.sort();
    candidates.pop()
}

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(rc) = find_rc_exe() else {
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico_path = out.join("winbox.ico");
    let rc_path = out.join("winbox.rc");
    let res_path = out.join("winbox.res");

    write_ico(&ico_path, &[16, 32, 48, 64]);
    let ico_escaped = ico_path.to_string_lossy().replace('\\', "\\\\");
    let major = std::env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_else(|_| "1".into());
    let minor = std::env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_else(|_| "0".into());
    let patch = std::env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_else(|_| "0".into());
    let ver_comma = format!("{major},{minor},{patch},0");
    let ver_str = format!("{major}.{minor}.{patch}.0");
    let rc_content = format!(
        r#"1 ICON "{ico_escaped}"
1 VERSIONINFO
FILEVERSION {ver_comma}
PRODUCTVERSION {ver_comma}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "080404b0"
        BEGIN
            VALUE "FileDescription", "WinBox"
            VALUE "FileVersion", "{ver_str}"
            VALUE "OriginalFilename", "winbox.exe"
            VALUE "ProductName", "WinBox"
            VALUE "ProductVersion", "{ver_str}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0804, 1200
    END
END
"#
    );
    let _ = std::fs::write(&rc_path, rc_content);

    let status = Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .status();
    if status.map(|s| s.success()).unwrap_or(false) {
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}
