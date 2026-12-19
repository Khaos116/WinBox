//! 基础压缩与 Bandizip 风格智能解压缩（.zip 支持 AES-256 加密与带密码解压，其余格式由系统 tar.exe 处理）。
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use zip::result::ZipError;
use zip::write::FileOptions;
use zip::{AesMode, CompressionMethod, ZipArchive, ZipWriter};

use crate::sysutil::CREATE_NO_WINDOW;

pub enum SmartMode {
    SingleFolder(String),
    SingleFile(String),
    MultiIntoFolder,
}

#[derive(Debug)]
pub enum ExtractError {
    NeedPassword,
    WrongPassword,
    Other(String),
}

impl ExtractError {
    pub fn message(&self) -> String {
        match self {
            Self::NeedPassword => "该压缩包已加密，请输入密码后再解压".into(),
            Self::WrongPassword => "解压密码错误，请重新输入".into(),
            Self::Other(s) => s.clone(),
        }
    }
}

/// 去掉压缩包扩展名得到默认目录名（兼容 .tar.gz / .tar.bz2 / .tar.xz / .zip / .7z / .rar 等）。
pub fn archive_stem(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("archive");
    let lower = name.to_ascii_lowercase();
    for ext in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"] {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("archive")
        .to_string()
}

fn decide_smart_target<'a, I>(archive: &Path, entries: I) -> (PathBuf, SmartMode)
where
    I: Iterator<Item = (String, bool)>,
{
    let mut top_items: HashSet<String> = HashSet::new();
    let mut has_nested = false;
    let mut single_is_dir = false;

    for (raw_line, explicit_dir) in entries {
        let line = raw_line.trim().replace('\\', "/");
        let trimmed = line.trim_start_matches("./").trim_start_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        let is_dir_entry = explicit_dir || trimmed.ends_with('/');
        let clean = trimmed.trim_end_matches('/');
        if clean.is_empty() {
            continue;
        }
        let mut parts = clean.splitn(2, '/');
        let top = parts.next().unwrap_or("");
        if !top.is_empty() {
            top_items.insert(top.to_string());
        }
        if parts.next().is_some() {
            has_nested = true;
        } else if is_dir_entry {
            single_is_dir = true;
        }
    }

    let parent = archive
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    if top_items.len() == 1 {
        let only = top_items.into_iter().next().unwrap();
        if has_nested || single_is_dir {
            (parent, SmartMode::SingleFolder(only))
        } else {
            (parent, SmartMode::SingleFile(only))
        }
    } else {
        let stem = archive_stem(archive);
        let mut target = parent.join(&stem);
        let mut idx = 1usize;
        while target.exists() {
            target = parent.join(format!("{stem}_{idx}"));
            idx += 1;
        }
        (target, SmartMode::MultiIntoFolder)
    }
}

fn safe_join(base: &Path, rel: &str) -> Option<PathBuf> {
    let mut out = base.to_path_buf();
    for comp in Path::new(&rel.replace('\\', "/")).components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

fn format_extract_done(mode: SmartMode, target_dir: &Path) -> String {
    match mode {
        SmartMode::SingleFolder(name) => format!(
            "智能解压完成：压缩包内为单文件夹「{name}」，已直接解压到 {}",
            target_dir.join(&name).display()
        ),
        SmartMode::SingleFile(name) => format!(
            "智能解压完成：压缩包内为单文件「{name}」，已解压到 {}",
            target_dir.join(&name).display()
        ),
        SmartMode::MultiIntoFolder => format!(
            "智能解压完成：检测到多个零散文件/目录，已自动放入新建文件夹 {}",
            target_dir.display()
        ),
    }
}

fn smart_extract_zip(archive: &Path, password: Option<&str>) -> Result<String, ExtractError> {
    let file = File::open(archive).map_err(|e| ExtractError::Other(format!("打开文件失败：{e}")))?;
    let mut za = ZipArchive::new(file)
        .map_err(|e| ExtractError::Other(format!("读取 ZIP 失败：{e}")))?;

    let mut entries = Vec::with_capacity(za.len());
    for i in 0..za.len() {
        let name = za
            .name_for_index(i)
            .map(|s| s.to_string())
            .unwrap_or_default();
        let is_dir = name.ends_with('/');
        entries.push((name, is_dir));
    }
    let (target_dir, mode) = decide_smart_target(archive, entries.into_iter());
    let created_new_dir = matches!(mode, SmartMode::MultiIntoFolder) && !target_dir.exists();
    fs::create_dir_all(&target_dir)
        .map_err(|e| ExtractError::Other(format!("创建目标目录失败：{e}")))?;

    let pw_bytes = password.filter(|s| !s.is_empty()).map(|s| s.as_bytes());

    let run = (|| -> Result<(), ExtractError> {
        for i in 0..za.len() {
            let mut zf = match pw_bytes {
                Some(pw) => za.by_index_decrypt(i, pw),
                None => za.by_index(i),
            }
            .map_err(|e| match e {
                ZipError::InvalidPassword => {
                    if pw_bytes.is_some() {
                        ExtractError::WrongPassword
                    } else {
                        ExtractError::NeedPassword
                    }
                }
                ZipError::UnsupportedArchive(msg) if msg.contains("Password") => {
                    if pw_bytes.is_some() {
                        ExtractError::WrongPassword
                    } else {
                        ExtractError::NeedPassword
                    }
                }
                other => ExtractError::Other(format!("读取条目失败：{other}")),
            })?;

            let Some(out_path) = safe_join(&target_dir, zf.name()) else {
                continue;
            };
            if zf.is_dir() {
                fs::create_dir_all(&out_path)
                    .map_err(|e| ExtractError::Other(format!("创建目录失败：{e}")))?;
                continue;
            }
            if let Some(p) = out_path.parent() {
                fs::create_dir_all(p)
                    .map_err(|e| ExtractError::Other(format!("创建目录失败：{e}")))?;
            }
            let mut out_file = File::create(&out_path)
                .map_err(|e| ExtractError::Other(format!("写入文件失败：{e}")))?;
            io::copy(&mut zf, &mut out_file).map_err(|e| {
                let s = e.to_string();
                if s.contains("Invalid password") || s.contains("password") {
                    if pw_bytes.is_some() {
                        ExtractError::WrongPassword
                    } else {
                        ExtractError::NeedPassword
                    }
                } else {
                    ExtractError::Other(format!("解压写入失败：{e}"))
                }
            })?;
        }
        Ok(())
    })();

    if let Err(e) = run {
        if created_new_dir {
            let _ = fs::remove_dir_all(&target_dir);
        }
        return Err(e);
    }

    Ok(format_extract_done(mode, &target_dir))
}

/// 执行 Bandizip 风格智能解压（.zip 原生支持密码）。
pub fn smart_extract(archive: &Path, password: Option<&str>) -> Result<String, ExtractError> {
    let is_zip = archive
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("zip"))
        .unwrap_or(false);
    if is_zip {
        return smart_extract_zip(archive, password);
    }

    let out = Command::new("tar")
        .arg("-tf")
        .arg(archive)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| ExtractError::Other(format!("无法调用系统 tar.exe：{e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(ExtractError::Other(if err.is_empty() {
            "读取压缩包内容失败（可能是不支持的格式或已加密）".into()
        } else {
            format!("读取压缩包失败：{err}")
        }));
    }

    let listing = String::from_utf8_lossy(&out.stdout);
    let (target_dir, mode) = decide_smart_target(
        archive,
        listing.lines().map(|l| (l.to_string(), false)),
    );
    fs::create_dir_all(&target_dir)
        .map_err(|e| ExtractError::Other(format!("创建目标目录失败：{e}")))?;

    let out = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&target_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| ExtractError::Other(format!("执行解压失败：{e}")))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(ExtractError::Other(if err.is_empty() {
            "解压失败（可能是不支持的压缩算法或文件损坏）".into()
        } else {
            format!("解压失败：{err}")
        }));
    }

    Ok(format_extract_done(mode, &target_dir))
}

fn append_path_to_zip<'a>(
    zw: &mut ZipWriter<File>,
    src: &Path,
    rel_prefix: &str,
    opts: FileOptions<'a, ()>,
) -> Result<(), String> {
    if src.is_dir() {
        let dir_entry = if rel_prefix.ends_with('/') {
            rel_prefix.to_string()
        } else {
            format!("{rel_prefix}/")
        };
        zw.add_directory(&dir_entry, opts)
            .map_err(|e| format!("添加目录失败：{e}"))?;
        let entries = fs::read_dir(src).map_err(|e| format!("读取目录失败：{e}"))?;
        for ent in entries {
            let ent = ent.map_err(|e| format!("遍历目录失败：{e}"))?;
            let child = ent.path();
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = format!("{dir_entry}{name}");
            append_path_to_zip(zw, &child, &child_rel, opts)?;
        }
    } else {
        zw.start_file(rel_prefix, opts)
            .map_err(|e| format!("写入条目失败：{e}"))?;
        let mut f = File::open(src).map_err(|e| format!("打开源文件失败：{e}"))?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf).map_err(|e| format!("读取源文件失败：{e}"))?;
            if n == 0 {
                break;
            }
            zw.write_all(&buf[..n])
                .map_err(|e| format!("写入压缩包失败：{e}"))?;
        }
    }
    Ok(())
}

/// 将指定文件或文件夹打包为标准 ZIP 压缩包（可选 AES-256 密码加密）。
pub fn compress_to_zip(
    sources: &[PathBuf],
    out_zip: &Path,
    password: Option<&str>,
) -> Result<String, String> {
    if sources.is_empty() {
        return Err("请先选择要压缩的文件或文件夹".into());
    }
    let file = File::create(out_zip).map_err(|e| format!("创建目标文件失败：{e}"))?;
    let mut zw = ZipWriter::new(file);
    let mut opts = FileOptions::<()>::default().compression_method(CompressionMethod::Deflated);
    let pw_opt = password.filter(|s| !s.is_empty());
    if let Some(pw) = pw_opt {
        opts = opts.with_aes_encryption(AesMode::Aes256, pw);
    }

    for src in sources {
        let name = src
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| format!("无效路径：{}", src.display()))?;
        append_path_to_zip(&mut zw, src, name, opts)?;
    }

    zw.finish().map_err(|e| format!("完成压缩包写入失败：{e}"))?;
    let tag = if pw_opt.is_some() {
        "（已 AES-256 加密）"
    } else {
        ""
    };
    Ok(format!("已压缩保存到 {}{}", out_zip.display(), tag))
}
