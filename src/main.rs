#![windows_subsystem = "windows"]
//! WinBox：极简 Windows 系统小工具箱。

mod app;
mod archive;
mod birthday;
mod cal_flyout;
mod crypto;
mod ctxmenu;
mod dns;
mod icon;
mod launcher;
mod launcher_win;
mod lunar;
mod memory;
mod snip;
mod sysmon;
mod sysutil;
mod taskbar_hook;
mod taskbar_mon;
mod topmost;
mod tray;
mod webdav;

fn show_error_box(msg: &str) {
    let title = sysutil::wide("WinBox");
    let text = sysutil::wide(msg);
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            0x0000_0010, // MB_ICONERROR
        );
    }
}

struct ExtractPwApp {
    path: std::path::PathBuf,
    password: String,
    show_pw: bool,
    err: String,
}

impl eframe::App for ExtractPwApp {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        let mut submit = false;
        let mut cancel = false;
        eframe::egui::CentralPanel::default().show(ui, |ui| {
            let name = self
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("压缩包");
            ui.label(format!("请输入「{name}」的解压密码："));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let te = eframe::egui::TextEdit::singleline(&mut self.password)
                    .password(!self.show_pw)
                    .desired_width(220.0);
                let resp = ui.add(te);
                resp.request_focus();
                if resp.lost_focus() && ui.input(|i| i.key_pressed(eframe::egui::Key::Enter)) {
                    submit = true;
                }
                ui.checkbox(&mut self.show_pw, "显示");
            });
            if !self.err.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    eframe::egui::RichText::new(&self.err)
                        .small()
                        .color(eframe::egui::Color32::from_rgb(0xef, 0x44, 0x44)),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("确定解压").clicked() {
                    submit = true;
                }
                if ui.button("取消").clicked() {
                    cancel = true;
                }
            });
        });

        if cancel || ui.ctx().input(|i| i.key_pressed(eframe::egui::Key::Escape)) {
            ui.ctx().send_viewport_cmd(eframe::egui::ViewportCommand::Close);
            return;
        }
        if submit {
            match archive::smart_extract(&self.path, Some(&self.password)) {
                Ok(_) => ui.ctx().send_viewport_cmd(eframe::egui::ViewportCommand::Close),
                Err(archive::ExtractError::WrongPassword) => {
                    self.err = "密码错误，请重新输入".into();
                }
                Err(e) => {
                    self.err = e.message();
                }
            }
        }
    }
}

fn run_extract_password_prompt(path: std::path::PathBuf) -> eframe::Result<()> {
    let icon_data = std::sync::Arc::new(eframe::egui::IconData {
        rgba: icon::render_rgba(64),
        width: 64,
        height: 64,
    });
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([340.0, 145.0])
            .with_resizable(false)
            .with_icon(icon_data)
            .with_title("WinBox 输入解压密码"),
        ..Default::default()
    };
    eframe::run_native(
        "WinBoxPW",
        options,
        Box::new(|cc| {
            app::install_fonts_pub(&cc.egui_ctx);
            Ok(Box::new(ExtractPwApp {
                path,
                password: String::new(),
                show_pw: false,
                err: String::new(),
            }))
        }),
    )
}

fn main() -> eframe::Result<()> {
    let mut args = std::env::args_os();
    let _ = args.next();
    if let (Some(flag), Some(target)) = (args.next(), args.next()) {
        let f = flag.to_string_lossy();
        let path = std::path::PathBuf::from(target);
        if f == "--extract" {
            match archive::smart_extract(&path, None) {
                Ok(_) => {}
                Err(archive::ExtractError::NeedPassword) => {
                    let _ = run_extract_password_prompt(path);
                }
                Err(e) => show_error_box(&e.message()),
            }
            return Ok(());
        } else if f == "--zip" {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("archive");
            let mut out = parent.join(format!("{stem}.zip"));
            let mut idx = 1usize;
            while out.exists() {
                out = parent.join(format!("{stem}_{idx}.zip"));
                idx += 1;
            }
            if let Err(e) = archive::compress_to_zip(&[path], &out, None) {
                show_error_box(&e);
            }
            return Ok(());
        }
    }

    let icon_data = std::sync::Arc::new(eframe::egui::IconData {
        rgba: icon::render_rgba(64),
        width: 64,
        height: 64,
    });
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([620.0, 520.0])
            .with_min_inner_size([520.0, 420.0])
            .with_icon(icon_data)
            .with_transparent(true)
            .with_title("WinBox 系统小工具箱"),
        ..Default::default()
    };
    eframe::run_native(
        "WinBox",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
