//! egui 界面与各模块的粘合。
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, Timelike};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2,
    ViewportBuilder, ViewportCommand, ViewportId,
};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};

use crate::archive;
use crate::birthday::{self, BirthdayEntry};
use crate::cal_flyout;
use crate::crypto::{self, CoinConfig, CryptoShared};
use crate::dns::{self, Adapter, DnsEntry};
use crate::launcher;
use crate::launcher_win::{self, LauncherDock, LauncherEntry, LauncherEvent, LauncherSnapshot};
use crate::lunar::{self, DayMark, Holidays};
use crate::memory::{self, MemInfo};
use crate::snip::{self, AnnotTool, HotkeyBind, HotkeyHandle, SnipAnnotation};
use crate::sysmon::{self, CpuSampler, NetSampler};
use crate::sysutil;
use crate::taskbar_hook;
use crate::taskbar_mon;
use crate::topmost::{self, WindowEntry};
use crate::tray::{self, Tray};
use crate::webdav::{self, WebDavConfig};
use serde::{Deserialize, Serialize};

#[derive(PartialEq, Eq, Clone, Copy)]
enum Tab {
    Memory,
    Dns,
    Calendar,
    ContextMenu,
    Crypto,
    Capture,
    Launcher,
    Settings,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum SettingsSub {
    General,
    TopMost,
    Archive,
}

#[derive(Clone, Serialize, Deserialize)]
struct LauncherItemCfg {
    name: String,
    path: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum DockEdge {
    None,
    Top,
    Left,
    Right,
}

struct LauncherItem {
    id: u64,
    name: String,
    path: std::path::PathBuf,
    texture: Option<egui::TextureHandle>,
    icon_rgba: Option<(u32, u32, Vec<u8>)>,
    icon_loaded: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct WinBoxConfig {
    theme_mode: String,
    auto_clean: bool,
    auto_threshold: u32,
    float_mem_visible: bool,
    taskbar_mon_visible: bool,
    float_mem_color: [u8; 4],
    float_mem_fill_color: [u8; 4],
    float_cpu_color: [u8; 4],
    float_net_color: [u8; 4],
    float_mem_text_color: [u8; 4],
    float_cpu_text_color: [u8; 4],
    float_up_text_color: [u8; 4],
    float_dn_text_color: [u8; 4],
    tb_mem_color: [u8; 4],
    tb_cpu_color: [u8; 4],
    tb_up_color: [u8; 4],
    tb_dn_color: [u8; 4],
    cal_hook_enabled: bool,
    clock_hook_enabled: bool,
    crypto_enabled: bool,
    crypto_interval_secs: u64,
    crypto_coins: Vec<CoinConfig>,
    crypto_level: String,
    crypto_passthrough: bool,
    crypto_draggable: bool,
    crypto_keep_in_screen: bool,
    crypto_bg_alpha: u8,
    crypto_scale: f32,
    crypto_sym_color: [u8; 4],
    crypto_range_color: [u8; 4],
    crypto_up_color: [u8; 4],
    crypto_dn_color: [u8; 4],
    crypto_pos: Option<[f32; 2]>,
    main_pos: Option<[f32; 2]>,
    snip_hotkey: HotkeyBind,
    pin_hotkey: HotkeyBind,
    launcher_enabled: bool,
    launcher_auto_hide: bool,
    launcher_items: Vec<LauncherItemCfg>,
    launcher_pos: Option<[f32; 2]>,
    launcher_size: [f32; 2],
    launcher_icon_size: f32,
    launcher_dock: DockEdge,
    birthdays: Vec<BirthdayEntry>,
    last_birthday_reminded_date: String,
    webdav: WebDavConfig,
}

impl Default for WinBoxConfig {
    fn default() -> Self {
        let cs = CryptoShared::default();
        Self {
            theme_mode: "system".into(),
            auto_clean: true,
            auto_threshold: 80,
            float_mem_visible: false,
            taskbar_mon_visible: true,
            float_mem_color: [0x18, 0x9b, 0xd4, 0xff],
            float_mem_fill_color: [63, 91, 39, 210],
            float_cpu_color: [0x59, 0xab, 0x0d, 0xff],
            float_net_color: [0x08, 0x21, 0xe6, 0xff],
            float_mem_text_color: [255, 255, 255, 255],
            float_cpu_text_color: [255, 255, 255, 255],
            float_up_text_color: [255, 255, 255, 255],
            float_dn_text_color: [255, 255, 255, 255],
            tb_mem_color: [0x38, 0xbd, 0xf8, 0xff],
            tb_cpu_color: [0x22, 0xc5, 0x5e, 0xff],
            tb_up_color: [0xfa, 0xcc, 0x15, 0xff],
            tb_dn_color: [0x22, 0xd3, 0xee, 0xff],
            cal_hook_enabled: true,
            clock_hook_enabled: true,
            crypto_enabled: false,
            crypto_interval_secs: cs.interval_secs,
            crypto_coins: cs.configs.to_vec(),
            crypto_level: "top".into(),
            crypto_passthrough: false,
            crypto_draggable: true,
            crypto_keep_in_screen: true,
            crypto_bg_alpha: 0,
            crypto_scale: 1.0,
            crypto_sym_color: [0x00, 0x66, 0xcc, 0xff],
            crypto_range_color: [0x8b, 0x45, 0x13, 0xff],
            crypto_up_color: [0x00, 0xff, 0x7f, 0xff],
            crypto_dn_color: [0xdc, 0x14, 0x3c, 0xff],
            crypto_pos: None,
            main_pos: None,
            snip_hotkey: HotkeyBind::default_snip(),
            pin_hotkey: HotkeyBind::default_pin(),
            launcher_enabled: false,
            launcher_auto_hide: true,
            launcher_items: Vec::new(),
            launcher_pos: None,
            launcher_size: [360.0, 260.0],
            launcher_icon_size: 44.0,
            launcher_dock: DockEdge::None,
            birthdays: Vec::new(),
            last_birthday_reminded_date: String::new(),
            webdav: WebDavConfig::default(),
        }
    }
}

fn c2a(c: Color32) -> [u8; 4] {
    c.to_array()
}

fn default_crypto_pos(w: f32, ppp: f32) -> Pos2 {
    let (left, top, right, _) = taskbar_hook::work_area_logical(ppp);
    Pos2::new(left + ((right - left - w) * 0.5).max(0.0), top + 8.0)
}

/// 校验主窗口位置是否仍在有效显示器范围内；若超出（如副屏已断开）则居中到主屏幕。
fn resolve_main_pos(saved: Pos2, win_w: f32, win_h: f32, ppp: f32) -> Pos2 {
    let center_x = saved.x + win_w * 0.5;
    let title_y = saved.y + 20.0;
    if taskbar_hook::has_monitor_at_logical(center_x, title_y, ppp) {
        let (left, top, right, bottom) =
            taskbar_hook::monitor_work_area_at_logical(center_x, title_y, ppp);
        if saved.x + win_w >= left + 40.0
            && saved.x <= right - 40.0
            && saved.y >= top - 20.0
            && saved.y <= bottom - 40.0
        {
            return Pos2::new(saved.x, saved.y.max(top));
        }
    }
    let (left, top, right, bottom) = taskbar_hook::work_area_logical(ppp);
    Pos2::new(
        left + ((right - left - win_w) * 0.5).max(0.0),
        top + ((bottom - top - win_h) * 0.5).max(0.0),
    )
}

fn a2c(a: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(a[0], a[1], a[2], a[3])
}

fn default_config_path() -> std::path::PathBuf {
    sysutil::get_config_dir().join("config.json")
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum ThemeMode {
    System,
    Dark,
    Light,
}

impl ThemeMode {
    fn label(self) -> &'static str {
        match self {
            Self::System => "主题: 跟随系统",
            Self::Dark => "主题: 夜间",
            Self::Light => "主题: 日间",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::System => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::System,
        }
    }
}

type ProbeResults = Arc<Mutex<HashMap<String, Option<u32>>>>;

enum PendingDialog {
    ExportConfig,
    ImportConfig,
    PickConfigDir,
    SavePng(u32, u32, Vec<u8>),
    PickExtractArchive,
    PickCompressFile,
    PickCompressFolder,
    PickSaveZip,
    PickLauncherFile,
    PickLauncherFolder,
}

enum WebDavTaskResult {
    Test(Result<String, String>),
    Upload(Result<Vec<LauncherItemCfg>, String>),
    Download(Result<String, String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HotkeyTarget {
    Snip,
    Pin,
}

#[derive(Clone, Copy)]
enum SnipDragMode {
    New(Pos2),
    Move(Pos2, egui::Rect),
    Resize(usize, egui::Rect),
}

struct SnipSession {
    screen: snip::CapturedScreen,
    texture: egui::TextureHandle,
    sel: Option<egui::Rect>,
    drag_mode: Option<SnipDragMode>,
    tool: AnnotTool,
    ann_color: Color32,
    annotations: Vec<SnipAnnotation>,
    active_ann: Option<SnipAnnotation>,
    opened_at: Instant,
    ready_to_show: bool,
}

struct PinItem {
    id: u64,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    texture: egui::TextureHandle,
    pos: Pos2,
    scale: f32,
    drag_offset: Option<Vec2>,
    styled_px: Option<(i32, i32)>,
    ready_to_show: bool,
}

#[derive(Clone, Copy)]
enum SnipAction {
    Copy,
    Pin,
    Save,
}

pub struct App {
    tab: Tab,
    theme_mode: ThemeMode,
    elevated: bool,
    tray: Option<Tray>,
    visible: bool,
    quitting: bool,
    autostart: bool,
    status: String,

    mem: MemInfo,
    mem_tick: Instant,
    cpu_sampler: CpuSampler,
    net_sampler: NetSampler,
    cpu_pct: u32,
    net_up: f64,
    net_down: f64,
    auto_clean: bool,
    auto_threshold: u32,
    last_auto_clean: Instant,
    float_mem_visible: bool,
    taskbar_mon_visible: bool,
    float_init_pos: Option<Pos2>,
    float_styled_px: Option<(i32, i32)>,
    float_drag_offset: Option<Vec2>,
    float_clean_feedback: Option<(String, Instant)>,
    clean_anim_start: Option<Instant>,
    clean_anim_from_pct: f32,
    float_mem_color: Color32,
    float_mem_fill_color: Color32,
    float_cpu_color: Color32,
    float_net_color: Color32,
    float_mem_text_color: Color32,
    float_cpu_text_color: Color32,
    float_up_text_color: Color32,
    float_dn_text_color: Color32,
    tb_mem_color: Color32,
    tb_cpu_color: Color32,
    tb_up_color: Color32,
    tb_dn_color: Color32,

    adapters: Vec<Adapter>,
    adapter_idx: usize,
    dns_list: Vec<DnsEntry>,
    dns_idx: usize,
    probe: ProbeResults,
    pending: Arc<AtomicUsize>,

    view: NaiveDate,
    selected: NaiveDate,
    holidays: Holidays,
    cal_flyout_open: bool,
    cal_flyout_was_focused: bool,
    cal_flyout_opened_at: Instant,
    cal_flyout_height: f32,
    cal_hook_enabled: bool,
    clock_hook_enabled: bool,
    birthdays: Vec<BirthdayEntry>,
    bday_name_input: String,
    bday_is_lunar: bool,
    bday_month: u8,
    bday_day: u8,
    last_birthday_reminded_date: String,
    webdav: WebDavConfig,
    webdav_force_overwrite: bool,
    webdav_busy: bool,
    webdav_rx: Option<std::sync::mpsc::Receiver<WebDavTaskResult>>,

    ctx_flags: Vec<bool>,
    classic_menu: bool,
    zip_menu: bool,
    extract_menu: bool,
    sys_menus: Vec<crate::ctxmenu::SysMenuItem>,
    sys_menu_filter: String,
    sys_menu_archive_only: bool,

    crypto_shared: Arc<Mutex<CryptoShared>>,
    crypto_level: egui::WindowLevel,
    crypto_passthrough: bool,
    crypto_draggable: bool,
    crypto_keep_in_screen: bool,
    crypto_bg_alpha: u8,
    crypto_scale: f32,
    crypto_init_pos: Option<Pos2>,
    crypto_drag_offset: Option<Vec2>,
    crypto_styled_px: Option<(i32, i32)>,
    crypto_last_pt: Option<(bool, egui::WindowLevel)>,
    crypto_sym_color: Color32,
    crypto_range_color: Color32,
    crypto_up_color: Color32,
    crypto_dn_color: Color32,
    pending_dialog: Option<(
        PendingDialog,
        std::sync::mpsc::Receiver<Option<std::path::PathBuf>>,
    )>,
    main_pos: Option<Pos2>,
    main_pos_dirty: bool,
    main_pos_lock_until: Instant,
    snip_hotkey: HotkeyBind,
    pin_hotkey: HotkeyBind,
    recording_hotkey: Option<HotkeyTarget>,
    hotkeys: HotkeyHandle,
    snip_session: Option<SnipSession>,
    pins: Vec<PinItem>,
    next_pin_id: u64,
    windows_list: Vec<WindowEntry>,
    topmost_picking: bool,
    topmost_rx: Option<std::sync::mpsc::Receiver<Option<(String, bool)>>>,
    archive_sources: Vec<std::path::PathBuf>,
    archive_password: String,
    archive_show_pw: bool,
    archive_pending_extract: Option<std::path::PathBuf>,
    archive_busy: bool,
    archive_rx: Option<
        std::sync::mpsc::Receiver<(
            Option<std::path::PathBuf>,
            Result<String, archive::ExtractError>,
        )>,
    >,
    settings_sub: SettingsSub,
    launcher_enabled: bool,
    launcher_auto_hide: bool,
    launcher_items: Vec<LauncherItem>,
    next_launcher_id: u64,
    launcher_pos: Option<Pos2>,
    launcher_size: Vec2,
    launcher_icon_size: f32,
    launcher_dock: DockEdge,
    launcher_expanded: bool,
    launcher_leave_at: Option<Instant>,
    launcher_drag_offset: Option<Vec2>,
    launcher_resizing: Option<(Pos2, Vec2)>,
    launcher_styled_px: Option<(i32, i32)>,
    launcher_scan_open: bool,
    launcher_scan_filter: String,
    launcher_scanned: Vec<launcher::ScannedShortcut>,
    launcher_rename_id: Option<u64>,
    launcher_rename_buf: String,
    launcher_rev: u64,
    launcher_sig: u64,
    last_saved_cfg_json: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        taskbar_hook::start(cc.egui_ctx.clone());
        let today = Local::now().date_naive();
        let autostart = sysutil::autostart_enabled();
        let crypto_shared = Arc::new(Mutex::new(CryptoShared::default()));
        crypto::start_poller(cc.egui_ctx.clone(), Arc::clone(&crypto_shared));
        let ctx_flags = crate::ctxmenu::items()
            .iter()
            .map(crate::ctxmenu::is_enabled)
            .collect();
        let hotkeys = HotkeyHandle::start(
            cc.egui_ctx.clone(),
            HotkeyBind::default_snip(),
            HotkeyBind::default_pin(),
        );
        let mut app = Self {
            tab: Tab::Memory,
            theme_mode: ThemeMode::System,
            elevated: sysutil::is_elevated(),
            tray: Tray::new(autostart, false, true, false),
            visible: true,
            quitting: false,
            autostart,
            status: String::new(),
            mem: memory::query(),
            mem_tick: Instant::now() - Duration::from_millis(850),
            cpu_sampler: CpuSampler::new(),
            net_sampler: NetSampler::new(),
            cpu_pct: 0,
            net_up: 0.0,
            net_down: 0.0,
            auto_clean: true,
            auto_threshold: 80,
            last_auto_clean: Instant::now() - Duration::from_secs(600),
            float_mem_visible: false,
            taskbar_mon_visible: true,
            float_init_pos: None,
            float_styled_px: None,
            float_drag_offset: None,
            float_clean_feedback: None,
            clean_anim_start: None,
            clean_anim_from_pct: 0.0,
            float_mem_color: Color32::from_rgb(0x18, 0x9b, 0xd4),
            float_mem_fill_color: Color32::from_rgba_unmultiplied(63, 91, 39, 210),
            float_cpu_color: Color32::from_rgb(0x59, 0xab, 0x0d),
            float_net_color: Color32::from_rgb(0x08, 0x21, 0xe6),
            float_mem_text_color: Color32::WHITE,
            float_cpu_text_color: Color32::WHITE,
            float_up_text_color: Color32::WHITE,
            float_dn_text_color: Color32::WHITE,
            tb_mem_color: Color32::from_rgb(0x38, 0xbd, 0xf8),
            tb_cpu_color: Color32::from_rgb(0x22, 0xc5, 0x5e),
            tb_up_color: Color32::from_rgb(0xfa, 0xcc, 0x15),
            tb_dn_color: Color32::from_rgb(0x22, 0xd3, 0xee),
            adapters: dns::list_adapters(),
            adapter_idx: 0,
            dns_list: dns::load_dns_list(),
            dns_idx: 0,
            probe: Arc::new(Mutex::new(HashMap::new())),
            pending: Arc::new(AtomicUsize::new(0)),
            view: today,
            selected: today,
            holidays: Holidays::load(),
            cal_flyout_open: false,
            cal_flyout_was_focused: false,
            cal_flyout_opened_at: Instant::now(),
            cal_flyout_height: 506.0,
            cal_hook_enabled: true,
            clock_hook_enabled: true,
            birthdays: Vec::new(),
            bday_name_input: String::new(),
            bday_is_lunar: false,
            bday_month: 1,
            bday_day: 1,
            last_birthday_reminded_date: String::new(),
            webdav: WebDavConfig::default(),
            webdav_force_overwrite: false,
            webdav_busy: false,
            webdav_rx: None,
            ctx_flags,
            classic_menu: crate::ctxmenu::classic_menu_enabled(),
            zip_menu: crate::ctxmenu::zip_menu_enabled(),
            extract_menu: crate::ctxmenu::extract_menu_enabled(),
            sys_menus: Vec::new(),
            sys_menu_filter: String::new(),
            sys_menu_archive_only: true,
            crypto_shared,
            crypto_level: egui::WindowLevel::AlwaysOnTop,
            crypto_passthrough: false,
            crypto_draggable: true,
            crypto_keep_in_screen: true,
            crypto_bg_alpha: 0,
            crypto_scale: 1.0,
            crypto_init_pos: None,
            crypto_drag_offset: None,
            crypto_styled_px: None,
            crypto_last_pt: None,
            crypto_sym_color: Color32::from_rgb(0x00, 0x66, 0xcc),
            crypto_range_color: Color32::from_rgb(0x8b, 0x45, 0x13),
            crypto_up_color: Color32::from_rgb(0x00, 0xff, 0x7f),
            crypto_dn_color: Color32::from_rgb(0xdc, 0x14, 0x3c),
            pending_dialog: None,
            main_pos: None,
            main_pos_dirty: false,
            main_pos_lock_until: Instant::now(),
            snip_hotkey: HotkeyBind::default_snip(),
            pin_hotkey: HotkeyBind::default_pin(),
            recording_hotkey: None,
            hotkeys,
            snip_session: None,
            pins: Vec::new(),
            next_pin_id: 1,
            windows_list: Vec::new(),
            topmost_picking: false,
            topmost_rx: None,
            archive_sources: Vec::new(),
            archive_password: String::new(),
            archive_show_pw: false,
            archive_pending_extract: None,
            archive_busy: false,
            archive_rx: None,
            settings_sub: SettingsSub::General,
            launcher_enabled: false,
            launcher_auto_hide: true,
            launcher_items: Vec::new(),
            next_launcher_id: 1,
            launcher_pos: None,
            launcher_size: Vec2::new(360.0, 260.0),
            launcher_icon_size: 44.0,
            launcher_dock: DockEdge::None,
            launcher_expanded: true,
            launcher_leave_at: None,
            launcher_drag_offset: None,
            launcher_resizing: None,
            launcher_styled_px: None,
            launcher_scan_open: false,
            launcher_scan_filter: String::new(),
            launcher_scanned: Vec::new(),
            launcher_rename_id: None,
            launcher_rename_buf: String::new(),
            launcher_rev: 0,
            launcher_sig: 0,
            last_saved_cfg_json: String::new(),
        };
        if let Some(cfg) = std::fs::read_to_string(default_config_path())
            .ok()
            .and_then(|s| serde_json::from_str::<WinBoxConfig>(&s).ok())
        {
            app.apply_config(cfg, &cc.egui_ctx);
        } else {
            apply_theme(&cc.egui_ctx, app.theme_mode);
        }
        if app.main_pos.is_none() {
            let ppp = cc.egui_ctx.pixels_per_point();
            let center = resolve_main_pos(Pos2::new(-99999.0, -99999.0), 620.0, 520.0, ppp);
            app.main_pos = Some(center);
            app.main_pos_lock_until = Instant::now() + Duration::from_millis(350);
            cc.egui_ctx
                .send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::OuterPosition(center));
        }
        if let Ok(json) = serde_json::to_string_pretty(&app.to_config()) {
            app.last_saved_cfg_json = json;
        }
        taskbar_mon::start(cc.egui_ctx.clone(), app.taskbar_mon_visible);
        taskbar_mon::update_colors(
            app.tb_mem_color,
            app.tb_cpu_color,
            app.tb_up_color,
            app.tb_dn_color,
        );
        taskbar_hook::set_enabled(app.cal_hook_enabled);
        if app.clock_hook_enabled {
            app.clock_hook_enabled = taskbar_hook::install_clock_hook();
        }
        app
    }

    fn to_config(&self) -> WinBoxConfig {
        let cs = self.crypto_shared.lock().unwrap();
        WinBoxConfig {
            theme_mode: match self.theme_mode {
                ThemeMode::System => "system",
                ThemeMode::Dark => "dark",
                ThemeMode::Light => "light",
            }
            .into(),
            auto_clean: self.auto_clean,
            auto_threshold: self.auto_threshold,
            float_mem_visible: self.float_mem_visible,
            taskbar_mon_visible: self.taskbar_mon_visible,
            float_mem_color: c2a(self.float_mem_color),
            float_mem_fill_color: c2a(self.float_mem_fill_color),
            float_cpu_color: c2a(self.float_cpu_color),
            float_net_color: c2a(self.float_net_color),
            float_mem_text_color: c2a(self.float_mem_text_color),
            float_cpu_text_color: c2a(self.float_cpu_text_color),
            float_up_text_color: c2a(self.float_up_text_color),
            float_dn_text_color: c2a(self.float_dn_text_color),
            tb_mem_color: c2a(self.tb_mem_color),
            tb_cpu_color: c2a(self.tb_cpu_color),
            tb_up_color: c2a(self.tb_up_color),
            tb_dn_color: c2a(self.tb_dn_color),
            cal_hook_enabled: self.cal_hook_enabled,
            clock_hook_enabled: self.clock_hook_enabled,
            crypto_enabled: cs.enabled,
            crypto_interval_secs: cs.interval_secs,
            crypto_coins: cs.configs.to_vec(),
            crypto_level: match self.crypto_level {
                egui::WindowLevel::AlwaysOnTop => "top",
                egui::WindowLevel::Normal => "normal",
                egui::WindowLevel::AlwaysOnBottom => "bottom",
            }
            .into(),
            crypto_passthrough: self.crypto_passthrough,
            crypto_draggable: self.crypto_draggable,
            crypto_keep_in_screen: self.crypto_keep_in_screen,
            crypto_bg_alpha: self.crypto_bg_alpha,
            crypto_scale: self.crypto_scale,
            crypto_sym_color: c2a(self.crypto_sym_color),
            crypto_range_color: c2a(self.crypto_range_color),
            crypto_up_color: c2a(self.crypto_up_color),
            crypto_dn_color: c2a(self.crypto_dn_color),
            crypto_pos: self.crypto_init_pos.map(|p| [p.x, p.y]),
            main_pos: self.main_pos.map(|p| [p.x, p.y]),
            snip_hotkey: self.snip_hotkey,
            pin_hotkey: self.pin_hotkey,
            launcher_enabled: self.launcher_enabled,
            launcher_auto_hide: self.launcher_auto_hide,
            launcher_items: self
                .launcher_items
                .iter()
                .map(|it| LauncherItemCfg {
                    name: it.name.clone(),
                    path: it.path.to_string_lossy().into_owned(),
                })
                .collect(),
            launcher_pos: self.launcher_pos.map(|p| [p.x, p.y]),
            launcher_size: [self.launcher_size.x, self.launcher_size.y],
            launcher_icon_size: self.launcher_icon_size,
            launcher_dock: self.launcher_dock,
            birthdays: self.birthdays.clone(),
            last_birthday_reminded_date: self.last_birthday_reminded_date.clone(),
            webdav: self.webdav.clone(),
        }
    }

    /// 仅合并 WebDAV 需要同步的字段（内存开关/配色、日历与生日、数字货币、快速启动），
    /// 保留本地截屏贴图热键、窗口位置、主题与 WebDAV 凭据；`force_overwrite` 为 false 时快速启动按路径去重合并，为 true 时强制覆盖。
    fn merge_webdav_config(&self, pulled: WinBoxConfig, force_overwrite: bool) -> WinBoxConfig {
        let mut merged = self.to_config();

        // 1. 内存开关与监控配色
        merged.auto_clean = pulled.auto_clean;
        merged.auto_threshold = pulled.auto_threshold;
        merged.float_mem_visible = pulled.float_mem_visible;
        merged.taskbar_mon_visible = pulled.taskbar_mon_visible;
        merged.float_mem_color = pulled.float_mem_color;
        merged.float_mem_fill_color = pulled.float_mem_fill_color;
        merged.float_cpu_color = pulled.float_cpu_color;
        merged.float_net_color = pulled.float_net_color;
        merged.float_mem_text_color = pulled.float_mem_text_color;
        merged.float_cpu_text_color = pulled.float_cpu_text_color;
        merged.float_up_text_color = pulled.float_up_text_color;
        merged.float_dn_text_color = pulled.float_dn_text_color;
        merged.tb_mem_color = pulled.tb_mem_color;
        merged.tb_cpu_color = pulled.tb_cpu_color;
        merged.tb_up_color = pulled.tb_up_color;
        merged.tb_dn_color = pulled.tb_dn_color;

        // 2. 日历配置与生日信息
        merged.cal_hook_enabled = pulled.cal_hook_enabled;
        merged.clock_hook_enabled = pulled.clock_hook_enabled;
        merged.birthdays = pulled.birthdays;

        // 3. 数字货币
        merged.crypto_enabled = pulled.crypto_enabled;
        merged.crypto_interval_secs = pulled.crypto_interval_secs;
        merged.crypto_coins = pulled.crypto_coins;
        merged.crypto_level = pulled.crypto_level;
        merged.crypto_passthrough = pulled.crypto_passthrough;
        merged.crypto_draggable = pulled.crypto_draggable;
        merged.crypto_keep_in_screen = pulled.crypto_keep_in_screen;
        merged.crypto_bg_alpha = pulled.crypto_bg_alpha;
        merged.crypto_scale = pulled.crypto_scale;
        merged.crypto_sym_color = pulled.crypto_sym_color;
        merged.crypto_range_color = pulled.crypto_range_color;
        merged.crypto_up_color = pulled.crypto_up_color;
        merged.crypto_dn_color = pulled.crypto_dn_color;

        // 4. 快速启动（配置 + 按路径去重合并条目）
        merged.launcher_enabled = pulled.launcher_enabled;
        merged.launcher_auto_hide = pulled.launcher_auto_hide;
        merged.launcher_size = pulled.launcher_size;
        merged.launcher_icon_size = pulled.launcher_icon_size;
        merged.launcher_dock = pulled.launcher_dock;

        if force_overwrite {
            merged.launcher_items = pulled.launcher_items;
        } else {
            merge_launcher_items(&mut merged.launcher_items, pulled.launcher_items);
        }

        merged
    }

    fn apply_config(&mut self, cfg: WinBoxConfig, ctx: &egui::Context) {
        self.theme_mode = match cfg.theme_mode.as_str() {
            "dark" => ThemeMode::Dark,
            "light" => ThemeMode::Light,
            _ => ThemeMode::System,
        };
        apply_theme(ctx, self.theme_mode);
        self.auto_clean = cfg.auto_clean;
        self.auto_threshold = cfg.auto_threshold.clamp(50, 95);
        self.set_float_mem(cfg.float_mem_visible);
        self.set_taskbar_mon(cfg.taskbar_mon_visible);
        self.float_mem_color = a2c(cfg.float_mem_color);
        self.float_mem_fill_color = a2c(cfg.float_mem_fill_color);
        self.float_cpu_color = a2c(cfg.float_cpu_color);
        self.float_net_color = a2c(cfg.float_net_color);
        self.float_mem_text_color = a2c(cfg.float_mem_text_color);
        self.float_cpu_text_color = a2c(cfg.float_cpu_text_color);
        self.float_up_text_color = a2c(cfg.float_up_text_color);
        self.float_dn_text_color = a2c(cfg.float_dn_text_color);
        self.tb_mem_color = a2c(cfg.tb_mem_color);
        self.tb_cpu_color = a2c(cfg.tb_cpu_color);
        self.tb_up_color = a2c(cfg.tb_up_color);
        self.tb_dn_color = a2c(cfg.tb_dn_color);
        taskbar_mon::update_colors(
            self.tb_mem_color,
            self.tb_cpu_color,
            self.tb_up_color,
            self.tb_dn_color,
        );
        self.cal_hook_enabled = cfg.cal_hook_enabled;
        taskbar_hook::set_enabled(self.cal_hook_enabled);
        self.clock_hook_enabled = cfg.clock_hook_enabled;
        if self.clock_hook_enabled {
            self.clock_hook_enabled = taskbar_hook::install_clock_hook();
        } else {
            taskbar_hook::uninstall_clock_hook();
        }
        {
            let mut cs = self.crypto_shared.lock().unwrap();
            cs.interval_secs = cfg.crypto_interval_secs.clamp(1, 30);
            for (i, c) in cfg.crypto_coins.into_iter().take(4).enumerate() {
                cs.configs[i] = c;
            }
        }
        self.set_crypto(cfg.crypto_enabled);
        self.crypto_level = match cfg.crypto_level.as_str() {
            "normal" => egui::WindowLevel::Normal,
            "bottom" => egui::WindowLevel::AlwaysOnBottom,
            _ => egui::WindowLevel::AlwaysOnTop,
        };
        self.crypto_passthrough = cfg.crypto_passthrough;
        self.crypto_draggable = cfg.crypto_draggable;
        self.crypto_keep_in_screen = cfg.crypto_keep_in_screen;
        self.crypto_bg_alpha = cfg.crypto_bg_alpha;
        self.crypto_scale = cfg.crypto_scale.clamp(0.6, 1.8);
        self.crypto_sym_color = a2c(cfg.crypto_sym_color);
        self.crypto_range_color = a2c(cfg.crypto_range_color);
        self.crypto_up_color = a2c(cfg.crypto_up_color);
        self.crypto_dn_color = a2c(cfg.crypto_dn_color);
        self.crypto_init_pos = cfg.crypto_pos.map(|[x, y]| Pos2::new(x, y));
        let crypto_w = (152.0 * 4.0 + 12.0 * 3.0 + 16.0) * self.crypto_scale;
        let crypto_pos = self
            .crypto_init_pos
            .unwrap_or_else(|| default_crypto_pos(crypto_w, ctx.pixels_per_point()));
        ctx.send_viewport_cmd_to(
            ViewportId::from_hash_of("winbox_crypto"),
            ViewportCommand::OuterPosition(crypto_pos),
        );
        self.snip_hotkey = cfg.snip_hotkey;
        self.pin_hotkey = cfg.pin_hotkey;
        self.hotkeys.update(self.snip_hotkey, self.pin_hotkey);
        self.launcher_enabled = cfg.launcher_enabled;
        self.launcher_auto_hide = cfg.launcher_auto_hide;
        self.launcher_pos = cfg.launcher_pos.map(|[x, y]| Pos2::new(x, y));
        self.launcher_size = Vec2::new(
            cfg.launcher_size[0].clamp(220.0, 800.0),
            cfg.launcher_size[1].clamp(140.0, 640.0),
        );
        self.launcher_icon_size = cfg.launcher_icon_size.clamp(28.0, 72.0);
        self.launcher_dock = cfg.launcher_dock;
        self.birthdays = cfg.birthdays;
        self.last_birthday_reminded_date = cfg.last_birthday_reminded_date;
        self.webdav = cfg.webdav;
        self.launcher_expanded = self.launcher_dock == DockEdge::None;
        self.launcher_items.clear();
        for it in cfg.launcher_items {
            self.add_launcher_item(std::path::PathBuf::from(it.path), Some(it.name));
        }
        if let Some([x, y]) = cfg.main_pos {
            let ppp = ctx.pixels_per_point();
            let resolved = resolve_main_pos(Pos2::new(x, y), 620.0, 520.0, ppp);
            self.main_pos = Some(resolved);
            self.main_pos_dirty = false;
            self.main_pos_lock_until = Instant::now() + Duration::from_millis(350);
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::OuterPosition(resolved));
        }
    }

    fn save_default_config(&mut self) {
        if self.quitting {
            return;
        }
        let path = default_config_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.to_config()) {
            if json != self.last_saved_cfg_json {
                if std::fs::write(&path, &json).is_ok() {
                    self.last_saved_cfg_json = json;
                }
            }
        }
    }

    fn sync_config_if_changed(&mut self) {
        if self.quitting || taskbar_hook::is_left_mouse_down() {
            return;
        }
        self.save_default_config();
    }

    fn set_visible(&mut self, ctx: &egui::Context, visible: bool) {
        self.visible = visible;
        if visible {
            if let Some(pos) = self.main_pos {
                let ppp = ctx.pixels_per_point();
                let (win_w, win_h) = ctx
                    .input(|i| i.viewport().inner_rect.map(|r| (r.width(), r.height())))
                    .unwrap_or((620.0, 520.0));
                let resolved = resolve_main_pos(pos, win_w.max(520.0), win_h.max(420.0), ppp);
                if (resolved.x - pos.x).abs() > 0.5 || (resolved.y - pos.y).abs() > 0.5 {
                    self.main_pos = Some(resolved);
                    self.main_pos_dirty = true;
                }
                self.main_pos_lock_until = Instant::now() + Duration::from_millis(250);
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::OuterPosition(resolved));
            }
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(true));
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
        } else {
            if self.main_pos_dirty {
                self.main_pos_dirty = false;
                self.save_default_config();
            }
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(false));
            memory::trim_self();
        }
    }

    fn need_admin(&mut self) -> bool {
        if self.elevated {
            return false;
        }
        self.status = "该操作需要管理员权限，请点击右上角「以管理员身份重启」。".into();
        true
    }

    fn set_float_mem(&mut self, on: bool) {
        self.float_mem_visible = on;
        if let Some(t) = &self.tray {
            t.float_mem_item.set_checked(on);
        }
    }

    fn set_taskbar_mon(&mut self, on: bool) {
        self.taskbar_mon_visible = on;
        taskbar_mon::set_visible(on);
        if let Some(t) = &self.tray {
            t.taskbar_mon_item.set_checked(on);
        }
    }

    fn set_crypto(&mut self, on: bool) {
        self.crypto_shared.lock().unwrap().enabled = on;
        if !on {
            self.crypto_styled_px = None;
            self.crypto_last_pt = None;
        }
        if let Some(t) = &self.tray {
            t.crypto_item.set_checked(on);
        }
    }

    fn toggle_cal_flyout(&mut self) {
        cal_flyout::toggle(
            Arc::new(self.holidays.clone()),
            Arc::new(self.birthdays.clone()),
        );
    }

    fn clean_memory(&mut self, deep: bool) {
        let before_pct = self.mem.load_percent as f32;
        let (count, delta) = memory::empty_working_sets();
        let mut total_delta = delta;
        let mut msg = format!("已清理 {count} 个进程的工作集，释放 {}", memory::fmt_delta(delta));
        if deep {
            if self.elevated {
                let (ok, d2) = memory::purge_standby_list();
                total_delta += d2;
                msg.push_str(&if ok {
                    format!("；备用内存列表释放 {}", memory::fmt_delta(d2))
                } else {
                    "；备用内存列表清理失败".into()
                });
            } else {
                msg.push_str("；深度清理需要管理员权限");
            }
        }
        self.mem = memory::query();
        self.clean_anim_from_pct = before_pct;
        self.clean_anim_start = Some(Instant::now());
        self.float_clean_feedback = Some((memory::fmt_delta(total_delta), Instant::now()));
        self.status = msg;
    }

    fn start_probe(&mut self, ctx: &egui::Context) {
        if self.pending.load(Ordering::Relaxed) > 0 {
            return;
        }
        self.probe.lock().unwrap().clear();
        let targets: Vec<String> = self
            .dns_list
            .iter()
            .filter(|e| !e.is_dhcp())
            .map(|e| e.primary.clone())
            .collect();
        self.pending.store(targets.len(), Ordering::Relaxed);
        for ip in targets {
            let results = Arc::clone(&self.probe);
            let pending = Arc::clone(&self.pending);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let rtt = dns::probe(&ip, 1500);
                results.lock().unwrap().insert(ip, rtt);
                pending.fetch_sub(1, Ordering::Relaxed);
                ctx.request_repaint();
            });
        }
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                let v = !self.visible;
                self.set_visible(ctx, v);
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            match ev.id.0.as_str() {
                tray::ID_SHOW => self.set_visible(ctx, true),
                tray::ID_CALENDAR => self.toggle_cal_flyout(),
                tray::ID_FLOAT_MEM => {
                    let next = !self.float_mem_visible;
                    self.set_float_mem(next);
                }
                tray::ID_TASKBAR_MON => {
                    let next = !self.taskbar_mon_visible;
                    self.set_taskbar_mon(next);
                }
                tray::ID_CRYPTO => {
                    let next = !self.crypto_shared.lock().unwrap().enabled;
                    self.set_crypto(next);
                }
                tray::ID_CLEAN => {
                    self.clean_memory(self.elevated);
                }
                tray::ID_SNIP => {
                    self.start_snip(ctx);
                }
                tray::ID_PIN => {
                    self.pin_from_clipboard(ctx);
                }
                tray::ID_TOPMOST_PICK => {
                    self.start_topmost_pick(ctx);
                }
                tray::ID_FLUSH => {
                    self.status = dns::flush_cache();
                    self.set_visible(ctx, true);
                }
                tray::ID_AUTOSTART => {
                    let want = !self.autostart;
                    if sysutil::set_autostart(want) {
                        self.autostart = want;
                    }
                    if let Some(t) = &self.tray {
                        t.autostart_item.set_checked(self.autostart);
                    }
                }
                tray::ID_QUIT => {
                    self.save_default_config();
                    self.quitting = true;
                    self.float_mem_visible = false;
                    self.taskbar_mon_visible = false;
                    self.cal_flyout_open = false;
                    cal_flyout::close();
                    birthday::close_reminder_popup();
                    self.launcher_enabled = false;
                    launcher_win::close();
                    self.snip_session = None;
                    self.pins.clear();
                    self.crypto_shared.lock().unwrap().enabled = false;
                    taskbar_mon::set_visible(false);
                    taskbar_hook::uninstall_clock_hook();
                    ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
                }
                _ => {}
            }
        }
    }

    fn ui_memory(&mut self, ui: &mut egui::Ui) {
        let m = self.mem;
        ui.heading("内存");
        ui.add_space(4.0);
        ui.label(format!(
            "物理内存：{} / {}（已用 {}%）",
            memory::fmt_bytes(m.used()),
            memory::fmt_bytes(m.total),
            m.load_percent
        ));
        ui.add(
            egui::ProgressBar::new(m.load_percent as f32 / 100.0)
                .text(format!("可用 {}", memory::fmt_bytes(m.avail))),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("普通清理（工作集）").clicked() {
                self.clean_memory(false);
            }
            let deep = ui.add_enabled(self.elevated, egui::Button::new("深度清理（备用列表）"));
            if deep.clicked() {
                self.clean_memory(true);
            }
            if !self.elevated {
                deep.on_hover_text("需要管理员权限");
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.auto_clean, "超过阈值自动清理");
            ui.add_enabled(
                self.auto_clean,
                egui::Slider::new(&mut self.auto_threshold, 50..=95).suffix(" %"),
            );
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let mut float_on = self.float_mem_visible;
            if ui.checkbox(&mut float_on, "显示桌面悬浮窗").changed() {
                self.set_float_mem(float_on);
            }
            let mut tb_on = self.taskbar_mon_visible;
            if ui.checkbox(&mut tb_on, "显示任务栏监控（通知栏左侧）").changed() {
                self.set_taskbar_mon(tb_on);
            }
        });
        if self.float_mem_visible {
            ui.horizontal_wrapped(|ui| {
                ui.label("悬浮窗背景：");
                ui.color_edit_button_srgba(&mut self.float_mem_color);
                ui.label("内存");
                ui.color_edit_button_srgba(&mut self.float_mem_fill_color);
                ui.label("内存占用");
                ui.color_edit_button_srgba(&mut self.float_cpu_color);
                ui.label("CPU");
                ui.color_edit_button_srgba(&mut self.float_net_color);
                ui.label("网速");
                if ui.small_button("恢复默认").clicked() {
                    self.float_mem_color = Color32::from_rgb(0x18, 0x9b, 0xd4);
                    self.float_mem_fill_color = Color32::from_rgba_unmultiplied(138, 195, 84, 210);
                    self.float_cpu_color = Color32::from_rgb(0x59, 0xab, 0x0d);
                    self.float_net_color = Color32::from_rgb(0x08, 0x21, 0xe6);
                    self.float_mem_text_color = Color32::WHITE;
                    self.float_cpu_text_color = Color32::WHITE;
                    self.float_up_text_color = Color32::WHITE;
                    self.float_dn_text_color = Color32::WHITE;
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("悬浮窗文字：");
                ui.color_edit_button_srgba(&mut self.float_mem_text_color);
                ui.label("内存");
                ui.color_edit_button_srgba(&mut self.float_cpu_text_color);
                ui.label("CPU");
                ui.color_edit_button_srgba(&mut self.float_up_text_color);
                ui.label("上传");
                ui.color_edit_button_srgba(&mut self.float_dn_text_color);
                ui.label("下载");
            });
        }
        if self.taskbar_mon_visible {
            ui.horizontal_wrapped(|ui| {
                ui.label("任务栏文字配色：");
                ui.color_edit_button_srgba(&mut self.tb_mem_color);
                ui.label("内存");
                ui.color_edit_button_srgba(&mut self.tb_cpu_color);
                ui.label("CPU");
                ui.color_edit_button_srgba(&mut self.tb_up_color);
                ui.label("上传");
                ui.color_edit_button_srgba(&mut self.tb_dn_color);
                ui.label("下载");
                if ui.small_button("恢复默认").clicked() {
                    self.tb_mem_color = Color32::from_rgb(0x38, 0xbd, 0xf8);
                    self.tb_cpu_color = Color32::from_rgb(0x22, 0xc5, 0x5e);
                    self.tb_up_color = Color32::from_rgb(0xfa, 0xcc, 0x15);
                    self.tb_dn_color = Color32::from_rgb(0x22, 0xd3, 0xee);
                }
            });
        }
    }

    fn ui_dns(&mut self, ui: &mut egui::Ui) {
        ui.heading("DNS");
        ui.add_space(4.0);
        if self.adapters.is_empty() {
            ui.label("未找到已连接的网卡。");
        }
        ui.horizontal(|ui| {
            ui.label("网卡：");
            let current = self
                .adapters
                .get(self.adapter_idx)
                .map(|a| a.friendly_name.clone())
                .unwrap_or_else(|| "（无）".into());
            egui::ComboBox::from_id_salt("adapter")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (i, a) in self.adapters.iter().enumerate() {
                        ui.selectable_value(&mut self.adapter_idx, i, a.friendly_name.as_str());
                    }
                });
            if ui.button("刷新网卡").clicked() {
                self.adapters = dns::list_adapters();
                self.adapter_idx = 0;
            }
        });
        if let Some(a) = self.adapters.get(self.adapter_idx) {
            let dns = if a.dns.is_empty() {
                "（无）".to_string()
            } else {
                a.dns.join("、")
            };
            ui.label(format!("当前 DNS：{dns}"));
            ui.label(RichText::new(a.description.as_str()).weak());
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let testing = self.pending.load(Ordering::Relaxed) > 0;
            if ui
                .add_enabled(!testing, egui::Button::new("一键测速"))
                .clicked()
            {
                let ctx = ui.ctx().clone();
                self.start_probe(&ctx);
            }
            if testing {
                ui.spinner();
            }
            if ui.button("刷新 DNS 缓存").clicked() {
                self.status = dns::flush_cache();
            }
        });

        ui.add_space(4.0);
        let results = self.probe.lock().unwrap().clone();
        let mut order: Vec<usize> = (0..self.dns_list.len()).collect();
        order.sort_by_key(|&i| {
            let e = &self.dns_list[i];
            if e.is_dhcp() {
                return (0u8, 0u32);
            }
            match results.get(&e.primary) {
                Some(Some(ms)) => (1, *ms),
                Some(None) => (3, 0),
                None => (2, 0),
            }
        });
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .show(ui, |ui| {
                for i in order {
                    let e = &self.dns_list[i];
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.dns_idx, i, e.name.as_str());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let text = match results.get(&e.primary) {
                                Some(Some(ms)) => {
                                    let c = if *ms < 50 {
                                        Color32::from_rgb(0x2e, 0xa0, 0x43)
                                    } else if *ms < 150 {
                                        Color32::from_rgb(0xbf, 0x87, 0x00)
                                    } else {
                                        Color32::from_rgb(0xd1, 0x24, 0x2f)
                                    };
                                    RichText::new(format!("{ms} ms")).color(c)
                                }
                                Some(None) => RichText::new("超时").color(Color32::GRAY),
                                None if e.is_dhcp() => RichText::new("—").weak(),
                                None => RichText::new("未测").weak(),
                            };
                            ui.label(text);
                            if !e.is_dhcp() {
                                let addr = if e.secondary.is_empty() {
                                    e.primary.clone()
                                } else {
                                    format!("{} / {}", e.primary, e.secondary)
                                };
                                ui.label(RichText::new(addr).weak());
                            }
                        });
                    });
                }
            });

        ui.add_space(8.0);
        let can_apply = self.elevated && !self.adapters.is_empty();
        let btn = ui.add_enabled(!self.adapters.is_empty(), egui::Button::new("应用到所选网卡"));
        if btn.clicked() {
            if !self.need_admin() {
                let iface = self.adapters[self.adapter_idx].friendly_name.clone();
                let entry = self.dns_list[self.dns_idx].clone();
                self.status = match dns::apply_dns(&iface, &entry) {
                    Ok(s) => format!("已切换到 {}：{}", entry.name, s),
                    Err(e) => format!("切换失败：{e}"),
                };
                self.adapters = dns::list_adapters();
            }
        }
        if !can_apply && !self.adapters.is_empty() {
            ui.label(RichText::new("切换 DNS 需要管理员权限").weak());
        }
    }

    fn ui_calendar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut self.clock_hook_enabled, "接管任务栏时间展示（DLL Hook）")
                .changed()
            {
                if self.clock_hook_enabled {
                    self.clock_hook_enabled = taskbar_hook::install_clock_hook();
                    if self.clock_hook_enabled {
                        std::thread::sleep(Duration::from_millis(120));
                        let st = taskbar_hook::last_hook_status();
                        if !st.is_empty() {
                            self.status = format!("时钟 Hook: {st}");
                        }
                    } else {
                        self.status = "注入 explorer.exe 失败，可能被安全软件拦截".into();
                    }
                } else {
                    taskbar_hook::uninstall_clock_hook();
                    self.status = "已恢复系统原生时间显示".into();
                }
            }
            if ui
                .checkbox(&mut self.cal_hook_enabled, "接管系统时间点击")
                .changed()
            {
                taskbar_hook::set_enabled(self.cal_hook_enabled);
            }
            if ui.button("弹出日历").clicked() {
                self.toggle_cal_flyout();
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("cal_tab_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.ui_calendar_body(ui);
            });
    }

    fn ui_calendar_body(&mut self, ui: &mut egui::Ui) {
        let today = Local::now().date_naive();
        ui.horizontal(|ui| {
            if ui.button("← 上月").clicked() {
                self.view = add_months(self.view, -1);
            }
            ui.heading(format!("{} 年 {} 月", self.view.year(), self.view.month()));
            if ui.button("下月 →").clicked() {
                self.view = add_months(self.view, 1);
            }
            if ui.button("今天").clicked() {
                self.view = today;
                self.selected = today;
            }
        });
        ui.add_space(4.0);

        let first = NaiveDate::from_ymd_opt(self.view.year(), self.view.month(), 1).unwrap();
        let lead = first.weekday().num_days_from_monday() as i64;
        let start = first - chrono::Duration::days(lead);

        egui::Grid::new("cal")
            .num_columns(7)
            .spacing([2.0, 2.0])
            .show(ui, |ui| {
                for w in ["一", "二", "三", "四", "五", "六", "日"] {
                    ui.vertical_centered(|ui| ui.label(RichText::new(w).strong()));
                }
                ui.end_row();
                for i in 0..42i64 {
                    let d = start + chrono::Duration::days(i);
                    self.day_cell(ui, d, today);
                    if i % 7 == 6 {
                        ui.end_row();
                    }
                }
            });

        ui.separator();
        self.day_detail(ui);
        ui.separator();
        self.ui_birthday_section(ui);
    }

    fn day_cell(&mut self, ui: &mut egui::Ui, d: NaiveDate, today: NaiveDate) {
        let in_month = d.month() == self.view.month();
        let mark = self.holidays.mark(d);
        let sub = lunar::solar_term(d)
            .or_else(|| lunar::lunar_festival(d))
            .or_else(|| lunar::solar_festival(d))
            .map(|s| s.to_string())
            .or_else(|| {
                lunar::lunar_of(d).map(|l| if l.is_first_day { l.month } else { l.day })
            })
            .unwrap_or_default();

        let has_bday = !birthday::birthdays_on_date(&self.birthdays, d).is_empty();
        let mut day_text = RichText::new(if has_bday {
            format!("{}🎂", d.day())
        } else {
            d.day().to_string()
        });
        if !in_month {
            day_text = day_text.weak();
        } else if d.weekday().num_days_from_monday() >= 5 || mark == DayMark::Off {
            day_text = day_text.color(Color32::from_rgb(0xd1, 0x24, 0x2f));
        }
        if d == today {
            day_text = day_text.strong().underline();
        }

        let resp = ui
            .vertical_centered(|ui| {
                ui.label(day_text);
                let badge = match mark {
                    DayMark::Off => RichText::new(format!("休 {sub}"))
                        .small()
                        .color(Color32::from_rgb(0xd1, 0x24, 0x2f)),
                    DayMark::Work => RichText::new(format!("班 {sub}"))
                        .small()
                        .color(Color32::from_rgb(0x2e, 0xa0, 0x43)),
                    DayMark::None => {
                        let t = RichText::new(sub).small();
                        if in_month {
                            t
                        } else {
                            t.weak()
                        }
                    }
                };
                ui.label(badge);
            })
            .response
            .interact(egui::Sense::click());
        if resp.clicked() {
            self.selected = d;
            if !in_month {
                self.view = d;
            }
        }
    }

    fn day_detail(&mut self, ui: &mut egui::Ui) {
        let d = self.selected;
        let week = ["一", "二", "三", "四", "五", "六", "日"]
            [d.weekday().num_days_from_monday() as usize];
        let mut parts = vec![format!(
            "{} 年 {} 月 {} 日　星期{week}",
            d.year(),
            d.month(),
            d.day()
        )];
        if let Some(l) = lunar::lunar_of(d) {
            parts.push(format!("{}年 {}{}", l.year_text, l.month, l.day));
        }
        if let Some(t) = lunar::solar_term(d) {
            parts.push(t.to_string());
        }
        if let Some(f) = lunar::lunar_festival(d) {
            parts.push(f.to_string());
        }
        if let Some(f) = lunar::solar_festival(d) {
            parts.push(f.to_string());
        }
        match self.holidays.mark(d) {
            DayMark::Off => parts.push("放假".into()),
            DayMark::Work => parts.push("调休上班".into()),
            DayMark::None => {}
        }
        let bdays = birthday::birthdays_on_date(&self.birthdays, d);
        if !bdays.is_empty() {
            let names: Vec<String> = bdays
                .iter()
                .map(|b| format!("{}({})", b.name, if b.is_lunar { "农历" } else { "公历" }))
                .collect();
            parts.push(format!("🎂 {}", names.join("、")));
        }
        ui.label(parts.join("　·　"));
        if !self.holidays.from_file {
            ui.label(
                RichText::new("未找到 holidays.json，当前仅按法定节日推算，不含调休安排。")
                    .small()
                    .weak(),
            );
        }
    }

    fn ui_birthday_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("生日配置与提醒");
        ui.label(
            RichText::new("生日前 7 天至当天，每天 10:00 右下角弹窗提醒，并在任务栏日历中展示。")
                .small()
                .weak(),
        );
        ui.add_space(4.0);

        ui.horizontal_wrapped(|ui| {
            ui.label("姓名/昵称:");
            ui.add(
                egui::TextEdit::singleline(&mut self.bday_name_input)
                    .hint_text("输入姓名或昵称")
                    .desired_width(110.0),
            );
            if ui
                .selectable_value(&mut self.bday_is_lunar, false, "公历")
                .changed()
            {
                let max_d = solar_days_in_month(self.bday_month);
                self.bday_day = self.bday_day.clamp(1, max_d);
            }
            if ui
                .selectable_value(&mut self.bday_is_lunar, true, "农历")
                .changed()
            {
                self.bday_day = self.bday_day.clamp(1, 30);
            }

            let m_label = if self.bday_is_lunar {
                birthday::LUNAR_MONTHS
                    .get((self.bday_month.saturating_sub(1)) as usize)
                    .copied()
                    .unwrap_or("正月")
                    .to_string()
            } else {
                format!("{}月", self.bday_month)
            };
            egui::ComboBox::from_id_salt("bday_month_cb")
                .selected_text(m_label)
                .width(68.0)
                .show_ui(ui, |ui| {
                    for m in 1..=12u8 {
                        let txt = if self.bday_is_lunar {
                            birthday::LUNAR_MONTHS[(m - 1) as usize].to_string()
                        } else {
                            format!("{m}月")
                        };
                        if ui.selectable_value(&mut self.bday_month, m, txt).clicked()
                            && !self.bday_is_lunar
                        {
                            let max_d = solar_days_in_month(self.bday_month);
                            self.bday_day = self.bday_day.clamp(1, max_d);
                        }
                    }
                });

            let max_day = if self.bday_is_lunar {
                30
            } else {
                solar_days_in_month(self.bday_month)
            };
            self.bday_day = self.bday_day.clamp(1, max_day);
            let d_label = if self.bday_is_lunar {
                birthday::LUNAR_DAYS
                    .get((self.bday_day.saturating_sub(1)) as usize)
                    .copied()
                    .unwrap_or("初一")
                    .to_string()
            } else {
                format!("{}日", self.bday_day)
            };
            egui::ComboBox::from_id_salt("bday_day_cb")
                .selected_text(d_label)
                .width(68.0)
                .show_ui(ui, |ui| {
                    for day in 1..=max_day {
                        let txt = if self.bday_is_lunar {
                            birthday::LUNAR_DAYS[(day - 1) as usize].to_string()
                        } else {
                            format!("{day}日")
                        };
                        ui.selectable_value(&mut self.bday_day, day, txt);
                    }
                });

            if ui.button("添加生日").clicked() {
                let name = self.bday_name_input.trim().to_string();
                if name.is_empty() {
                    self.status = "请输入姓名或昵称".into();
                } else {
                    self.birthdays.push(BirthdayEntry {
                        name: name.clone(),
                        is_lunar: self.bday_is_lunar,
                        month: self.bday_month,
                        day: self.bday_day,
                    });
                    self.bday_name_input.clear();
                    self.status = format!("已添加 {name} 的生日");
                }
            }
            if ui.button("测试提醒弹窗").clicked() {
                let today = Local::now().date_naive();
                let up = birthday::upcoming_birthdays(&self.birthdays, today);
                if up.is_empty() {
                    self.status = "未来 7 天内暂无生日，无可提醒内容".into();
                } else {
                    birthday::show_reminder_popup(up);
                }
            }
        });

        if !self.birthdays.is_empty() {
            ui.add_space(4.0);
            let mut remove_idx: Option<usize> = None;
            egui::ScrollArea::vertical()
                .id_salt("bday_list_scroll")
                .max_height(140.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (idx, b) in self.birthdays.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!(
                                "🎂 {}　·　{}",
                                b.name,
                                birthday::format_birthday_date(b)
                            ));
                            if ui.small_button("删除").clicked() {
                                remove_idx = Some(idx);
                            }
                        });
                    }
                });
            if let Some(idx) = remove_idx {
                self.birthdays.remove(idx);
                self.status = "已删除生日记录".into();
            }
        }
    }

    fn ui_ctxmenu(&mut self, ui: &mut egui::Ui) {
        ui.heading("右键菜单");
        ui.label(RichText::new("改动写入 HKCU，无需管理员权限，可随时还原。").weak());
        ui.add_space(6.0);
        let items = crate::ctxmenu::items();
        for (i, item) in items.iter().enumerate() {
            let mut on = self.ctx_flags[i];
            if ui.checkbox(&mut on, item.label).changed() {
                if crate::ctxmenu::set_enabled(item, on) {
                    self.ctx_flags[i] = on;
                    self.status = format!("{} 已{}", item.label, if on { "启用" } else { "关闭" });
                } else {
                    self.status = format!("{} 修改失败", item.label);
                }
            }
        }
        let mut zip_on = self.zip_menu;
        if ui
            .checkbox(&mut zip_on, "用 WinBox 压缩为 ZIP（文件/文件夹右键）")
            .changed()
        {
            if crate::ctxmenu::set_zip_menu(zip_on) {
                self.zip_menu = zip_on;
                self.status = format!("压缩右键菜单已{}", if zip_on { "启用" } else { "关闭" });
            } else {
                self.status = "压缩右键菜单修改失败".into();
            }
        }
        let mut ext_on = self.extract_menu;
        if ui
            .checkbox(&mut ext_on, "用 WinBox 智能解压（压缩包右键）")
            .changed()
        {
            if crate::ctxmenu::set_extract_menu(ext_on) {
                self.extract_menu = ext_on;
                self.status = format!("智能解压右键菜单已{}", if ext_on { "启用" } else { "关闭" });
            } else {
                self.status = "智能解压右键菜单修改失败".into();
            }
        }
        ui.add_space(8.0);
        let mut classic = self.classic_menu;
        if ui
            .checkbox(&mut classic, "恢复 Win10 经典右键菜单")
            .changed()
        {
            if crate::ctxmenu::set_classic_menu(classic) {
                self.classic_menu = classic;
                self.status = "右键菜单已切换，需重启资源管理器生效。".into();
            } else {
                self.status = "切换失败".into();
            }
        }
        if ui.button("重启资源管理器").clicked() {
            crate::ctxmenu::restart_explorer();
            self.status = "资源管理器已重启".into();
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(6.0);
        ui.heading("系统右键菜单管理（无损禁用/恢复多余项）");
        if self.sys_menus.is_empty() {
            self.sys_menus = crate::ctxmenu::scan_sys_menus();
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("扫描/刷新").clicked() {
                self.sys_menus = crate::ctxmenu::scan_sys_menus();
                self.status = format!("已扫描到 {} 个系统右键菜单项", self.sys_menus.len());
            }
            ui.checkbox(&mut self.sys_menu_archive_only, "仅看压缩包与文件");
            ui.label("筛选：");
            ui.add(
                egui::TextEdit::singleline(&mut self.sys_menu_filter)
                    .hint_text("输入名称或关键字")
                    .desired_width(140.0),
            );
        });
        ui.add_space(6.0);

        let kw = self.sys_menu_filter.trim().to_ascii_lowercase();
        let archive_only = self.sys_menu_archive_only;
        let mut toggle_idx: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, item) in self.sys_menus.iter().enumerate() {
                    if archive_only
                        && !matches!(
                            item.scope,
                            "压缩包" | "压缩包扩展" | "压缩包关联" | "压缩包关联扩展" | "所有文件" | "所有文件扩展" | "所有对象扩展"
                        )
                    {
                        continue;
                    }
                    if !kw.is_empty()
                        && !item.display.to_ascii_lowercase().contains(&kw)
                        && !item.name.to_ascii_lowercase().contains(&kw)
                        && !item.scope.to_ascii_lowercase().contains(&kw)
                    {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        let btn_txt = if item.enabled {
                            RichText::new("已启用").color(Color32::from_rgb(0x22, 0xc5, 0x5e))
                        } else {
                            RichText::new("已禁用").color(Color32::from_rgb(0x9c, 0xa3, 0xaf))
                        };
                        if ui.add_sized([58.0, 22.0], egui::Button::new(btn_txt)).clicked() {
                            toggle_idx = Some(i);
                        }
                        let hive_tag = match item.hive {
                            crate::ctxmenu::MenuHive::Hkcu => "用户",
                            crate::ctxmenu::MenuHive::Hklm => "系统",
                        };
                        let scope_tag = if item.targets.len() > 1 {
                            format!("[{}·{} ×{}]", item.scope, hive_tag, item.targets.len())
                        } else {
                            format!("[{}·{}]", item.scope, hive_tag)
                        };
                        ui.label(RichText::new(scope_tag).small().weak());
                        ui.add(
                            egui::Label::new(item.display.as_str())
                                .truncate()
                                .selectable(false),
                        );
                    });
                    ui.add_space(2.0);
                }
            });
        if let Some(i) = toggle_idx {
            let want = !self.sys_menus[i].enabled;
            match crate::ctxmenu::set_sys_menu_enabled(&self.sys_menus[i], want) {
                Ok(()) => {
                    self.sys_menus[i].enabled = want;
                    self.status = format!(
                        "{} 已{}（立即生效，若个别项未更新可点击上方重启资源管理器）",
                        self.sys_menus[i].display,
                        if want { "启用" } else { "禁用" }
                    );
                }
                Err(e) => self.status = e,
            }
        }
    }

    fn ui_crypto(&mut self, ui: &mut egui::Ui) {
        ui.heading("数字货币（桌面行情）");
        ui.horizontal_wrapped(|ui| {
            let mut enabled = self.crypto_shared.lock().unwrap().enabled;
            if ui.checkbox(&mut enabled, "显示桌面数字货币行情（4币种）").changed() {
                self.set_crypto(enabled);
            }
            if ui.button("屏幕左右居中").clicked() {
                let ppp = ui.ctx().pixels_per_point();
                let scale = self.crypto_scale.clamp(0.6, 1.8);
                let w = (152.0 * 4.0 + 12.0 * 3.0 + 16.0) * scale;
                let cur = self
                    .crypto_init_pos
                    .unwrap_or_else(|| default_crypto_pos(w, ppp));
                let (left, top, right, _) =
                    taskbar_hook::monitor_work_area_at_logical(cur.x + w * 0.5, cur.y + 40.0, ppp);
                let new_pos = Pos2::new(
                    left + ((right - left - w) * 0.5).max(0.0),
                    cur.y.max(top),
                );
                self.crypto_init_pos = Some(new_pos);
                ui.ctx().send_viewport_cmd_to(
                    ViewportId::from_hash_of("winbox_crypto"),
                    ViewportCommand::OuterPosition(new_pos),
                );
                self.status = "已将数字货币挂件水平居中".into();
            }
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("位置：");
            let level_text = match self.crypto_level {
                egui::WindowLevel::AlwaysOnTop => "总在顶层",
                egui::WindowLevel::Normal => "普通",
                egui::WindowLevel::AlwaysOnBottom => "置底桌面",
            };
            egui::ComboBox::from_id_salt("crypto_level")
                .selected_text(level_text)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.crypto_level, egui::WindowLevel::AlwaysOnTop, "总在顶层");
                    ui.selectable_value(&mut self.crypto_level, egui::WindowLevel::Normal, "普通");
                    ui.selectable_value(&mut self.crypto_level, egui::WindowLevel::AlwaysOnBottom, "置底桌面");
                });
            ui.checkbox(&mut self.crypto_passthrough, "点击穿透");
            ui.checkbox(&mut self.crypto_draggable, "允许拖动");
            ui.checkbox(&mut self.crypto_keep_in_screen, "屏幕以内");
        });

        ui.horizontal_wrapped(|ui| {
            ui.label("背景透明：");
            ui.add(egui::Slider::new(&mut self.crypto_bg_alpha, 0..=240));
            ui.label("缩放：");
            ui.add(egui::Slider::new(&mut self.crypto_scale, 0.6..=1.8).fixed_decimals(2));
        });

        ui.horizontal_wrapped(|ui| {
            ui.label("配色：");
            ui.color_edit_button_srgba(&mut self.crypto_sym_color);
            ui.label("币种");
            ui.color_edit_button_srgba(&mut self.crypto_range_color);
            ui.label("24h范围");
            ui.color_edit_button_srgba(&mut self.crypto_up_color);
            ui.label("涨");
            ui.color_edit_button_srgba(&mut self.crypto_dn_color);
            ui.label("跌");
        });

        ui.separator();
        let mut s = self.crypto_shared.lock().unwrap();
        ui.horizontal(|ui| {
            ui.label("刷新间隔（秒）：");
            ui.add(egui::Slider::new(&mut s.interval_secs, 1..=30));
        });
        for i in 0..4 {
            ui.horizontal(|ui| {
                ui.label(format!("币种 {}：", i + 1));
                ui.add(
                    egui::TextEdit::singleline(&mut s.configs[i].symbol)
                        .desired_width(95.0),
                );
                ui.checkbox(&mut s.configs[i].futures, "合约(fapi)");
                ui.label("小数位：");
                let mut dec = s.configs[i].decimals as u32;
                if ui.add(egui::DragValue::new(&mut dec).range(0..=6)).changed() {
                    s.configs[i].decimals = dec as u8;
                }
            });
        }
        if !s.last_err.is_empty() {
            ui.label(RichText::new(format!("最近错误：{}", s.last_err)).small().color(Color32::from_rgb(0xd1, 0x24, 0x2f)));
        }
    }

    fn ui_settings(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.settings_sub, SettingsSub::General, "常规设置");
            if ui
                .selectable_value(&mut self.settings_sub, SettingsSub::TopMost, "窗口置顶")
                .clicked()
            {
                self.windows_list = topmost::list_windows();
            }
            ui.selectable_value(&mut self.settings_sub, SettingsSub::Archive, "压缩解压");
        });
        ui.separator();
        ui.add_space(4.0);

        match self.settings_sub {
            SettingsSub::TopMost => {
                self.ui_topmost(ui);
                return;
            }
            SettingsSub::Archive => {
                self.ui_archive(ui);
                return;
            }
            SettingsSub::General => {}
        }

        ui.heading("常规设置");
        ui.add_space(6.0);
        ui.checkbox(&mut self.webdav_force_overwrite, "是否强制覆盖（勾选后上传/拉取将直接覆盖快速启动，不进行合并）");
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("界面主题：");
            if ui
                .selectable_value(&mut self.theme_mode, ThemeMode::System, "跟随系统")
                .clicked()
            {
                apply_theme(ui.ctx(), self.theme_mode);
            }
            if ui
                .selectable_value(&mut self.theme_mode, ThemeMode::Dark, "夜间")
                .clicked()
            {
                apply_theme(ui.ctx(), self.theme_mode);
            }
            if ui
                .selectable_value(&mut self.theme_mode, ThemeMode::Light, "日间")
                .clicked()
            {
                apply_theme(ui.ctx(), self.theme_mode);
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if ui.checkbox(&mut self.autostart, "开机自启").changed() {
                if sysutil::set_autostart(self.autostart) {
                    if let Some(t) = &self.tray {
                        t.autostart_item.set_checked(self.autostart);
                    }
                } else {
                    self.autostart = !self.autostart;
                    self.status = "写入自启项失败".into();
                }
            }
            if self.elevated {
                ui.label(RichText::new("当前已以管理员身份运行").color(Color32::from_rgb(0x2e, 0xa0, 0x43)));
            } else if ui.button("以管理员身份重启").clicked() {
                if sysutil::restart_as_admin() {
                    self.save_default_config();
                    self.quitting = true;
                    self.float_mem_visible = false;
                    self.taskbar_mon_visible = false;
                    self.cal_flyout_open = false;
                    cal_flyout::close();
                    birthday::close_reminder_popup();
                    self.launcher_enabled = false;
                    launcher_win::close();
                    self.snip_session = None;
                    self.pins.clear();
                    self.crypto_shared.lock().unwrap().enabled = false;
                    taskbar_mon::set_visible(false);
                    taskbar_hook::uninstall_clock_hook();
                    ui.ctx()
                        .send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
                } else {
                    self.status = "提权被取消".into();
                }
            }
        });

        ui.separator();
        ui.heading("配置导入与导出");
        ui.label(RichText::new("支持将配色、悬浮窗、任务栏监控、数字货币与主题等设置导出为 JSON 文件或从文件恢复。").weak());
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            let busy = self.pending_dialog.is_some();
            if ui
                .add_enabled(!busy, egui::Button::new("导出配置..."))
                .clicked()
            {
                self.start_dialog(PendingDialog::ExportConfig, ui.ctx());
            }
            if ui
                .add_enabled(!busy, egui::Button::new("导入配置..."))
                .clicked()
            {
                self.start_dialog(PendingDialog::ImportConfig, ui.ctx());
            }
            if ui.button("保存当前配置").clicked() {
                self.save_default_config();
                self.status = format!("已保存到 {}", default_config_path().display());
            }
            if ui.button("恢复全部默认").clicked() {
                let ctx = ui.ctx().clone();
                self.apply_config(WinBoxConfig::default(), &ctx);
                self.save_default_config();
                self.status = "已恢复全部默认配置".into();
            }
        });
        ui.add_space(8.0);
        let cfg_dir = sysutil::get_config_dir();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("配置目录：{}", cfg_dir.display())).small());
            if ui
                .add_enabled(!self.pending_dialog.is_some(), egui::Button::new("选择目录...").small())
                .clicked()
            {
                self.start_dialog(PendingDialog::PickConfigDir, ui.ctx());
            }
            if ui.small_button("打开目录").clicked() {
                sysutil::open_folder(&cfg_dir);
            }
        });

        ui.separator();
        ui.heading("WebDAV 配置同步");
        ui.label(
            RichText::new("仅同步内存配置、日历与生日、数字货币及快速启动（上传与拉取时快速启动均自动按路径合并，不直接覆盖；不同步右键菜单、DNS 与截屏贴图）。")
                .weak(),
        );
        ui.add_space(6.0);
        egui::Grid::new("webdav_cfg_grid")
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label("服务器地址：");
                ui.add(
                    egui::TextEdit::singleline(&mut self.webdav.url)
                        .hint_text("https://dav.example.com/dav/winbox/config.json")
                        .desired_width(340.0),
                );
                ui.end_row();
                ui.label("用户名：");
                ui.add(
                    egui::TextEdit::singleline(&mut self.webdav.username).desired_width(220.0),
                );
                ui.end_row();
                ui.label("密码：");
                ui.add(
                    egui::TextEdit::singleline(&mut self.webdav.password)
                        .password(true)
                        .desired_width(220.0),
                );
                ui.end_row();
            });
        ui.add_space(6.0);
        ui.checkbox(&mut self.webdav_force_overwrite, "是否强制覆盖（勾选后上传/拉取将直接覆盖快速启动，不进行合并）");
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.webdav_busy, egui::Button::new("测试连接"))
                .clicked()
            {
                let cfg = self.webdav.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                let ctx = ui.ctx().clone();
                self.webdav_busy = true;
                self.webdav_rx = Some(rx);
                self.status = "正在测试 WebDAV 连接...".into();
                std::thread::spawn(move || {
                    let res = webdav::test_connection(&cfg);
                    let _ = tx.send(WebDavTaskResult::Test(res));
                    ctx.request_repaint();
                });
            }
            if ui
                .add_enabled(!self.webdav_busy, egui::Button::new("同步配置覆盖网络"))
                .clicked()
            {
                let mut local_cfg = self.to_config();
                let cfg = self.webdav.clone();
                let force = self.webdav_force_overwrite;
                let (tx, rx) = std::sync::mpsc::channel();
                let ctx = ui.ctx().clone();
                self.webdav_busy = true;
                self.webdav_rx = Some(rx);
                self.status = if force {
                    "正在强制上传配置覆盖 WebDAV...".into()
                } else {
                    "正在合并快速启动并上传配置到 WebDAV...".into()
                };
                std::thread::spawn(move || {
                    let res = (|| -> Result<Vec<LauncherItemCfg>, String> {
                        if !force {
                            match webdav::download_config(&cfg) {
                                Ok(remote_json) => {
                                    if let Ok(remote_cfg) =
                                        serde_json::from_str::<WinBoxConfig>(&remote_json)
                                    {
                                        merge_launcher_items(
                                            &mut local_cfg.launcher_items,
                                            remote_cfg.launcher_items,
                                        );
                                    }
                                }
                                Err(e) if e.contains("404") => {}
                                Err(e) => return Err(e),
                            }
                        }
                        let json = serde_json::to_string_pretty(&local_cfg)
                            .map_err(|e| format!("序列化配置失败：{e}"))?;
                        webdav::upload_config(&cfg, &json)?;
                        Ok(local_cfg.launcher_items)
                    })();
                    let _ = tx.send(WebDavTaskResult::Upload(res));
                    ctx.request_repaint();
                });
            }
            if ui
                .add_enabled(!self.webdav_busy, egui::Button::new("拉取配置覆盖本地"))
                .clicked()
            {
                let cfg = self.webdav.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                let ctx = ui.ctx().clone();
                self.webdav_busy = true;
                self.webdav_rx = Some(rx);
                self.status = "正在从 WebDAV 拉取配置...".into();
                std::thread::spawn(move || {
                    let res = webdav::download_config(&cfg);
                    let _ = tx.send(WebDavTaskResult::Download(res));
                    ctx.request_repaint();
                });
            }
        });
    }

    fn start_dialog(&mut self, kind: PendingDialog, ctx: &egui::Context) {
        if self.pending_dialog.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx_clone = ctx.clone();
        let kind_tag: u8 = match &kind {
            PendingDialog::ExportConfig => 0,
            PendingDialog::ImportConfig => 1,
            PendingDialog::PickConfigDir => 2,
            PendingDialog::SavePng(..) => 3,
            PendingDialog::PickExtractArchive => 4,
            PendingDialog::PickCompressFile => 5,
            PendingDialog::PickCompressFolder => 6,
            PendingDialog::PickSaveZip => 7,
            PendingDialog::PickLauncherFile => 8,
            PendingDialog::PickLauncherFolder => 9,
        };
        let default_zip_name = self
            .archive_sources
            .first()
            .and_then(|p| p.file_stem().and_then(|s| s.to_str()))
            .map(|s| format!("{s}.zip"))
            .unwrap_or_else(|| "archive.zip".into());
        self.pending_dialog = Some((kind, rx));
        std::thread::spawn(move || {
            let res = match kind_tag {
                0 => sysutil::pick_json_file(true),
                1 => sysutil::pick_json_file(false),
                2 => sysutil::pick_folder("选择 WinBox 配置目录"),
                3 => {
                    let ts = Local::now().format("%Y%m%d_%H%M%S");
                    sysutil::pick_save_png(&format!("winbox_{ts}.png"))
                }
                4 => sysutil::pick_archive_file(),
                5 => sysutil::pick_any_file(),
                6 => sysutil::pick_folder("选择要压缩的文件夹"),
                7 => sysutil::pick_save_zip(&default_zip_name),
                8 => sysutil::pick_launcher_file(),
                _ => sysutil::pick_folder("选择要添加的文件夹"),
            };
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }

    fn poll_dialog(&mut self, ctx: &egui::Context) {
        let Some((kind, rx)) = self.pending_dialog.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Some(path)) => match kind {
                PendingDialog::ExportConfig => {
                    match serde_json::to_string_pretty(&self.to_config())
                        .map_err(|e| e.to_string())
                        .and_then(|s| std::fs::write(&path, s).map_err(|e| e.to_string()))
                    {
                        Ok(()) => self.status = format!("配置已导出到 {}", path.display()),
                        Err(e) => self.status = format!("导出失败：{e}"),
                    }
                }
                PendingDialog::ImportConfig => {
                    match std::fs::read_to_string(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|s| {
                            serde_json::from_str::<WinBoxConfig>(&s).map_err(|e| e.to_string())
                        }) {
                        Ok(cfg) => {
                            self.apply_config(cfg, ctx);
                            self.save_default_config();
                            self.status = format!("已导入配置：{}", path.display());
                        }
                        Err(e) => self.status = format!("导入失败：{e}"),
                    }
                }
                PendingDialog::PickConfigDir => {
                    if sysutil::set_config_dir(&path) {
                        let target = path.join("config.json");
                        if let Some(cfg) = std::fs::read_to_string(&target)
                            .ok()
                            .and_then(|s| serde_json::from_str::<WinBoxConfig>(&s).ok())
                        {
                            self.apply_config(cfg, ctx);
                            self.status = format!("已切换配置目录并加载：{}", target.display());
                        } else {
                            self.last_saved_cfg_json.clear();
                            self.save_default_config();
                            self.status = format!(
                                "配置目录已设为 {} 并保存当前配置",
                                path.display()
                            );
                        }
                    } else {
                        self.status = "保存配置目录失败".into();
                    }
                }
                PendingDialog::SavePng(w, h, rgba) => {
                    let png = snip::encode_png_rgba(w, h, &rgba);
                    match std::fs::write(&path, png) {
                        Ok(()) => self.status = format!("截图已保存到 {}", path.display()),
                        Err(e) => self.status = format!("保存截图失败：{e}"),
                    }
                }
                PendingDialog::PickExtractArchive => {
                    self.start_smart_extract(path, ctx);
                }
                PendingDialog::PickCompressFile | PendingDialog::PickCompressFolder => {
                    if !self.archive_sources.contains(&path) {
                        self.archive_sources.push(path);
                    }
                }
                PendingDialog::PickSaveZip => {
                    self.start_compress_zip(path, ctx);
                }
                PendingDialog::PickLauncherFile | PendingDialog::PickLauncherFolder => {
                    self.add_launcher_item(path, None);
                    self.save_default_config();
                }
            },
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.pending_dialog = Some((kind, rx));
            }
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::TRANSPARENT.to_array()
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_tray(ctx);
        self.poll_dialog(ctx);
        self.poll_topmost_pick();
        self.poll_archive();

        if self.hotkeys.snip_triggered.swap(false, Ordering::AcqRel) {
            if self.recording_hotkey.is_none() {
                self.start_snip(ctx);
            }
        }
        if self.hotkeys.pin_triggered.swap(false, Ordering::AcqRel) {
            if self.recording_hotkey.is_none() {
                self.pin_from_clipboard(ctx);
            }
        }

        if taskbar_hook::take_toggle_request() {
            self.toggle_cal_flyout();
        }
        if cal_flyout::take_show_main_request() {
            self.set_visible(ctx, true);
        }
        let (mon_clean, mon_show, mon_hide) = taskbar_mon::take_requests();
        if mon_clean {
            self.clean_memory(self.elevated);
        }
        if mon_show {
            self.set_visible(ctx, true);
        }
        if mon_hide {
            self.set_taskbar_mon(false);
        }

        if self.mem_tick.elapsed() >= Duration::from_millis(1000) {
            self.mem_tick = Instant::now();
            if self.theme_mode == ThemeMode::System {
                apply_theme(ctx, self.theme_mode);
            }
            self.mem = memory::query();
            self.cpu_pct = self.cpu_sampler.sample();
            let (up, down) = self.net_sampler.sample();
            self.net_up = up;
            self.net_down = down;
            taskbar_mon::update_data(self.mem.load_percent, self.cpu_pct, self.net_up, self.net_down);
            taskbar_mon::update_colors(
                self.tb_mem_color,
                self.tb_cpu_color,
                self.tb_up_color,
                self.tb_dn_color,
            );
            if self.auto_clean
                && self.mem.load_percent >= self.auto_threshold
                && self.last_auto_clean.elapsed() >= Duration::from_secs(60)
            {
                self.last_auto_clean = Instant::now();
                self.clean_memory(self.elevated);
            }

            let now_dt = Local::now();
            let today_str = now_dt.date_naive().format("%Y-%m-%d").to_string();
            if now_dt.hour() >= 10 && self.last_birthday_reminded_date != today_str {
                let up = birthday::upcoming_birthdays(&self.birthdays, now_dt.date_naive());
                if !up.is_empty() {
                    self.last_birthday_reminded_date = today_str;
                    birthday::show_reminder_popup(up);
                }
            }
        }

        if let Some(rx) = &self.webdav_rx {
            if let Ok(res) = rx.try_recv() {
                self.webdav_rx = None;
                self.webdav_busy = false;
                match res {
                    WebDavTaskResult::Test(Ok(msg)) => {
                        self.status = msg;
                    }
                    WebDavTaskResult::Test(Err(e)) => {
                        self.status = format!("WebDAV 测试失败：{e}");
                    }
                    WebDavTaskResult::Upload(Ok(merged_items)) => {
                        if !self.webdav_force_overwrite {
                            self.launcher_items.clear();
                            for it in merged_items {
                                self.add_launcher_item(
                                    std::path::PathBuf::from(it.path),
                                    Some(it.name),
                                );
                            }
                            self.save_default_config();
                        }
                        self.status = if self.webdav_force_overwrite {
                            "WebDAV 强制覆盖网络配置成功".into()
                        } else {
                            "WebDAV 合并快速启动并同步覆盖网络成功".into()
                        };
                    }
                    WebDavTaskResult::Upload(Err(e)) => {
                        self.status = format!("WebDAV 上传失败：{e}");
                    }
                    WebDavTaskResult::Download(Ok(json)) => {
                        match serde_json::from_str::<WinBoxConfig>(&json) {
                            Ok(pulled) => {
                                let force = self.webdav_force_overwrite;
                                let merged = self.merge_webdav_config(pulled, force);
                                self.apply_config(merged, ctx);
                                self.save_default_config();
                                self.status = if force {
                                    "WebDAV 强制拉取覆盖本地配置成功".into()
                                } else {
                                    "WebDAV 拉取并合并配置成功".into()
                                };
                            }
                            Err(e) => {
                                self.status = format!("远端配置解析失败：{e}");
                            }
                        }
                    }
                    WebDavTaskResult::Download(Err(e)) => {
                        self.status = format!("WebDAV 拉取失败：{e}");
                    }
                }
            }
        }

        // 关闭窗口时缩回托盘而不是退出（除非主动点击退出或提权重启）。
        if ctx.input(|i| i.viewport().close_requested()) && self.tray.is_some() && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.set_visible(ctx, false);
        }

        ctx.request_repaint_after(Duration::from_millis(1000));

        if self.float_mem_visible {
            self.show_float_mem_viewport(ctx);
        }
        if self.crypto_shared.lock().unwrap().enabled {
            self.show_crypto_viewport(ctx);
        }
        if self.launcher_enabled {
            self.sync_launcher_win(ctx);
        } else if self.launcher_sig != 0 {
            self.launcher_sig = 0;
            launcher_win::close();
        }
        self.handle_launcher_events(ctx);
        if !self.pins.is_empty() {
            self.show_pin_viewports(ctx);
        }
        if !self.snip_session.is_some() {
            taskbar_mon::set_snip_active(false);
        } else {
            taskbar_mon::set_snip_active(true);
            self.show_snip_viewport(ctx);
        }
        self.sync_config_if_changed();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.visible && Instant::now() >= self.main_pos_lock_until {
            let (minimized, outer) =
                ctx.input(|i| (i.viewport().minimized.unwrap_or(false), i.viewport().outer_rect));
            if !minimized {
                if let Some(r) = outer {
                    if r.min.x > -10000.0 && r.min.y > -10000.0 {
                        let moved = self
                            .main_pos
                            .map_or(true, |p| (p.x - r.min.x).abs() > 1.0 || (p.y - r.min.y).abs() > 1.0);
                        if moved {
                            self.main_pos = Some(r.min);
                            self.main_pos_dirty = true;
                        }
                    }
                }
            }
            if self.main_pos_dirty && !taskbar_hook::is_left_mouse_down() {
                self.main_pos_dirty = false;
                self.save_default_config();
            }
        }
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Memory, "内存");
                ui.selectable_value(&mut self.tab, Tab::Dns, "DNS");
                ui.selectable_value(&mut self.tab, Tab::Calendar, "日历");
                ui.selectable_value(&mut self.tab, Tab::ContextMenu, "右键菜单");
                ui.selectable_value(&mut self.tab, Tab::Crypto, "数字货币");
                ui.selectable_value(&mut self.tab, Tab::Capture, "截屏贴图");
                ui.selectable_value(&mut self.tab, Tab::Launcher, "快速启动");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.selectable_value(&mut self.tab, Tab::Settings, "设置");
                    if self.elevated {
                        ui.label(RichText::new("管理员").small().color(Color32::from_rgb(0x2e, 0xa0, 0x43)));
                    }
                });
            });
        });

        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(self.status.as_str()).small());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                            .small()
                            .weak(),
                    );
                });
            });
        });

        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Memory => self.ui_memory(ui),
            Tab::Dns => self.ui_dns(ui),
            Tab::Calendar => self.ui_calendar(ui),
            Tab::ContextMenu => self.ui_ctxmenu(ui),
            Tab::Crypto => self.ui_crypto(ui),
            Tab::Capture => self.ui_capture(ui),
            Tab::Launcher => self.ui_launcher(ui),
            Tab::Settings => self.ui_settings(ui),
        });
    }
}

impl App {
    fn show_float_mem_viewport(&mut self, main_ctx: &egui::Context) {
        const W_MEM: f32 = 48.0;
        const W_CPU: f32 = 48.0;
        const W_NET_MAX: f32 = 124.0;
        const W_MAX: f32 = W_MEM + W_CPU + W_NET_MAX;
        const H: f32 = 44.0;

        let up_str = sysmon::fmt_speed(self.net_up);
        let dn_str = sysmon::fmt_speed(self.net_down);
        let net_font = egui::FontId::proportional(12.5);
        let net_text_w = main_ctx.fonts_mut(|f| {
            let wu = f.layout_no_wrap(up_str.clone(), net_font.clone(), Color32::WHITE).size().x;
            let wd = f.layout_no_wrap(dn_str.clone(), net_font.clone(), Color32::WHITE).size().x;
            wu.max(wd)
        });
        let w_net = (net_text_w + 26.0).clamp(72.0, W_NET_MAX);
        let total_w = W_MEM + W_CPU + w_net;

        let ppp = main_ctx.pixels_per_point();
        let init_pos = *self.float_init_pos.get_or_insert_with(|| {
            let (_, top, right, _) = taskbar_hook::work_area_logical(ppp);
            Pos2::new((right - total_w - 24.0).max(0.0), top + 28.0)
        });

        let builder = ViewportBuilder::default()
            .with_title("WinBox 内存悬浮球")
            .with_inner_size([W_MAX, H])
            .with_position(init_pos)
            .with_decorations(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false);

        main_ctx.show_viewport_immediate(
            ViewportId::from_hash_of("winbox_float_mem"),
            builder,
            |ui, _class| {
                let ctx = ui.ctx().clone();
                let vp_ppp = ctx.pixels_per_point();
                let outer_opt = ctx.input(|i| i.viewport().outer_rect);
                let primary_down = taskbar_hook::is_left_mouse_down();
                if !primary_down {
                    self.float_drag_offset = None;
                }
                if let Some(outer) = outer_opt {
                    if !primary_down {
                        let (cx, cy) = taskbar_hook::clamp_float_pos_logical(
                            outer.min.x,
                            outer.min.y,
                            total_w,
                            H,
                            vp_ppp,
                        );
                        if (cx - outer.min.x).abs() > 0.5 || (cy - outer.min.y).abs() > 0.5 {
                            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(cx, cy)));
                        }
                    }
                }
                let px_size = ((total_w * vp_ppp).round() as i32, (H * vp_ppp).round() as i32);
                if self.float_styled_px != Some(px_size) {
                    taskbar_hook::style_overlay_window("WinBox 内存悬浮球", px_size, false);
                    self.float_styled_px = Some(px_size);
                }
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(total_w, H), Sense::click_and_drag());

                        if primary_down && resp.drag_started_by(egui::PointerButton::Primary) {
                            self.float_drag_offset =
                                ctx.input(|i| i.pointer.interact_pos()).map(|p| p.to_vec2());
                        } else if primary_down && resp.dragged_by(egui::PointerButton::Primary) {
                            if let (Some(off), Some(outer), Some(lp)) = (
                                self.float_drag_offset,
                                outer_opt,
                                ctx.input(|i| i.pointer.interact_pos()),
                            ) {
                                let target = outer.min + lp.to_vec2() - off;
                                let (cx, cy) = taskbar_hook::clamp_float_pos_logical(
                                    target.x, target.y, total_w, H, vp_ppp,
                                );
                                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(
                                    cx, cy,
                                )));
                            }
                        } else if resp.clicked() {
                            if let Some(pos) = resp.interact_pointer_pos() {
                                if pos.x < rect.left() + W_MEM {
                                    self.clean_memory(self.elevated);
                                }
                            }
                        }

                        if resp.secondary_clicked() {
                            match taskbar_hook::show_float_context_menu(
                                "WinBox 内存悬浮球",
                                "隐藏桌面悬浮窗",
                            ) {
                                Some(1) => self.clean_memory(self.elevated),
                                Some(2) => self.set_visible(main_ctx, true),
                                Some(3) => self.set_float_mem(false),
                                _ => {}
                            }
                        }

                        self.paint_monitor_bar(
                            &ctx,
                            ui.painter(),
                            rect,
                            W_MEM,
                            W_CPU,
                            w_net,
                            &up_str,
                            &dn_str,
                            &net_font,
                        );
                    });
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_monitor_bar(
        &self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        w_mem: f32,
        w_cpu: f32,
        w_net: f32,
        up_str: &str,
        dn_str: &str,
        net_font: &egui::FontId,
    ) {
        let h = rect.height();
        let anim_t = self.clean_anim_start.and_then(|t| {
            let secs = t.elapsed().as_secs_f32();
            if secs < 1.2 {
                Some(secs / 1.2)
            } else {
                None
            }
        });
        if anim_t.is_some() {
            ctx.request_repaint();
        }

        let mem_rect = egui::Rect::from_min_size(rect.min, Vec2::new(w_mem, h));
        let cpu_rect = egui::Rect::from_min_size(
            Pos2::new(rect.left() + w_mem, rect.top()),
            Vec2::new(w_cpu, h),
        );
        let net_rect = egui::Rect::from_min_size(
            Pos2::new(rect.left() + w_mem + w_cpu, rect.top()),
            Vec2::new(w_net, h),
        );

        let target_pct = self.mem.load_percent.min(100) as f32;
        let display_pct = if let Some(t) = anim_t {
            let ease = 1.0 - (1.0 - t).powi(3);
            (self.clean_anim_from_pct + (target_pct - self.clean_anim_from_pct) * ease)
                .round()
                .clamp(0.0, 100.0) as u32
        } else {
            target_pct as u32
        };

        if let Some(t) = anim_t {
            painter.rect_filled(mem_rect, CornerRadius::ZERO, Color32::from_rgb(0x22, 0x24, 0x28));
            let c = mem_rect.center();
            let r = 13.5;
            let base_a = t * std::f32::consts::TAU * 2.4;
            for offset in [0.0_f32, std::f32::consts::PI] {
                let pts: Vec<Pos2> = (0..=14)
                    .map(|i| {
                        let a = base_a + offset + 2.2 * (i as f32 / 14.0);
                        Pos2::new(c.x + r * a.cos(), c.y + r * a.sin())
                    })
                    .collect();
                painter.add(egui::Shape::line(
                    pts,
                    Stroke::new(1.8, Color32::from_rgb(0xe5, 0xe7, 0xeb)),
                ));
            }
            let bolt = vec![
                Pos2::new(c.x + 2.0, c.y - 7.5),
                Pos2::new(c.x - 4.5, c.y + 0.8),
                Pos2::new(c.x + 0.2, c.y + 0.8),
                Pos2::new(c.x - 2.0, c.y + 7.5),
                Pos2::new(c.x + 4.5, c.y - 0.8),
                Pos2::new(c.x - 0.2, c.y - 0.8),
            ];
            painter.add(egui::Shape::convex_polygon(bolt, Color32::WHITE, Stroke::NONE));
        } else {
            painter.rect_filled(mem_rect, CornerRadius::ZERO, self.float_mem_color);
            let fill_h = (h * (display_pct as f32 / 100.0)).clamp(0.0, h);
            if fill_h > 0.5 {
                let fill_rect = egui::Rect::from_min_max(
                    Pos2::new(mem_rect.left(), mem_rect.bottom() - fill_h),
                    mem_rect.max,
                );
                painter.rect_filled(
                    fill_rect,
                    CornerRadius::ZERO,
                    self.float_mem_fill_color,
                );
            }
            let feedback = self
                .float_clean_feedback
                .as_ref()
                .filter(|(_, t)| t.elapsed() < Duration::from_millis(2200))
                .map(|(s, _)| s.as_str());
            let (top_txt, bot_txt) = if let Some(d) = feedback {
                ("已清理", d)
            } else {
                ("内存", "")
            };
            painter.text(
                Pos2::new(mem_rect.center().x, mem_rect.center().y - 9.0),
                egui::Align2::CENTER_CENTER,
                top_txt,
                egui::FontId::proportional(11.5),
                self.float_mem_text_color,
            );
            painter.text(
                Pos2::new(mem_rect.center().x, mem_rect.center().y + 9.0),
                egui::Align2::CENTER_CENTER,
                if bot_txt.is_empty() {
                    format!("{display_pct}%")
                } else {
                    bot_txt.to_string()
                },
                egui::FontId::proportional(12.5),
                self.float_mem_text_color,
            );
        }

        painter.rect_filled(cpu_rect, CornerRadius::ZERO, self.float_cpu_color);
        let cpu_fill_h = (h * (self.cpu_pct.min(100) as f32 / 100.0)).clamp(0.0, h);
        if cpu_fill_h > 0.5 {
            let fill_rect = egui::Rect::from_min_max(
                Pos2::new(cpu_rect.left(), cpu_rect.bottom() - cpu_fill_h),
                cpu_rect.max,
            );
            painter.rect_filled(
                fill_rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(255, 255, 255, 42),
            );
        }
        painter.text(
            Pos2::new(cpu_rect.center().x, cpu_rect.center().y - 9.0),
            egui::Align2::CENTER_CENTER,
            "CPU",
            egui::FontId::proportional(11.5),
            self.float_cpu_text_color,
        );
        painter.text(
            Pos2::new(cpu_rect.center().x, cpu_rect.center().y + 9.0),
            egui::Align2::CENTER_CENTER,
            format!("{}%", self.cpu_pct),
            egui::FontId::proportional(12.5),
            self.float_cpu_text_color,
        );

        painter.rect_filled(net_rect, CornerRadius::ZERO, self.float_net_color);
        let ax = net_rect.left() + 6.0;
        let tx = net_rect.left() + 19.0;
        let up_y = net_rect.center().y - 9.5;
        let dn_y = net_rect.center().y + 9.5;
        painter.text(
            Pos2::new(ax, up_y),
            egui::Align2::LEFT_CENTER,
            "↑",
            net_font.clone(),
            self.float_up_text_color,
        );
        painter.text(
            Pos2::new(ax, dn_y),
            egui::Align2::LEFT_CENTER,
            "↓",
            net_font.clone(),
            self.float_dn_text_color,
        );
        painter.text(
            Pos2::new(tx, up_y),
            egui::Align2::LEFT_CENTER,
            up_str,
            net_font.clone(),
            self.float_up_text_color,
        );
        painter.text(
            Pos2::new(tx, dn_y),
            egui::Align2::LEFT_CENTER,
            dn_str,
            net_font.clone(),
            self.float_dn_text_color,
        );
    }

    fn show_crypto_viewport(&mut self, main_ctx: &egui::Context) {
        let scale = self.crypto_scale.clamp(0.6, 1.8);
        let col_w = 152.0 * scale;
        let gap = 12.0 * scale;
        let w = col_w * 4.0 + gap * 3.0 + 16.0 * scale;
        let h = 104.0 * scale;

        let init_pos = *self
            .crypto_init_pos
            .get_or_insert_with(|| default_crypto_pos(w, main_ctx.pixels_per_point()));

        let builder = ViewportBuilder::default()
            .with_title("WinBox 数字货币")
            .with_inner_size([w, h])
            .with_position(init_pos)
            .with_decorations(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_window_level(self.crypto_level)
            .with_mouse_passthrough(self.crypto_passthrough)
            .with_taskbar(false)
            .with_resizable(false);

        let (configs, quotes) = {
            let s = self.crypto_shared.lock().unwrap();
            (s.configs.clone(), s.quotes.clone())
        };

        main_ctx.show_viewport_immediate(
            ViewportId::from_hash_of("winbox_crypto"),
            builder,
            |ui, _class| {
                let ctx = ui.ctx().clone();
                let vp_ppp = ctx.pixels_per_point();
                let cur_pt = (self.crypto_passthrough, self.crypto_level);
                if self.crypto_last_pt != Some(cur_pt) {
                    ctx.send_viewport_cmd(ViewportCommand::WindowLevel(self.crypto_level));
                    ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(self.crypto_passthrough));
                    self.crypto_last_pt = Some(cur_pt);
                    self.crypto_styled_px = None;
                }

                let px_size = ((w * vp_ppp).round() as i32, (h * vp_ppp).round() as i32);
                if self.crypto_styled_px != Some(px_size) {
                    taskbar_hook::style_overlay_window("WinBox 数字货币", px_size, false);
                    self.crypto_styled_px = Some(px_size);
                }

                let outer_opt = ctx.input(|i| i.viewport().outer_rect);
                let primary_down = taskbar_hook::is_left_mouse_down();
                let mut drag_finished = false;
                if !primary_down {
                    if self.crypto_drag_offset.is_some() {
                        self.crypto_drag_offset = None;
                        drag_finished = true;
                    }
                }
                if self.crypto_keep_in_screen && !primary_down {
                    if let Some(outer) = outer_opt {
                        let (cx, cy) = taskbar_hook::clamp_float_pos_logical(
                            outer.min.x,
                            outer.min.y,
                            w,
                            h,
                            vp_ppp,
                        );
                        if (cx - outer.min.x).abs() > 0.5 || (cy - outer.min.y).abs() > 0.5 {
                            let new_pos = Pos2::new(cx, cy);
                            self.crypto_init_pos = Some(new_pos);
                            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(new_pos));
                        }
                    }
                }

                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(w, h), Sense::click_and_drag());

                        if self.crypto_draggable
                            && !self.crypto_passthrough
                            && primary_down
                            && resp.drag_started_by(egui::PointerButton::Primary)
                        {
                            self.crypto_drag_offset =
                                ctx.input(|i| i.pointer.interact_pos()).map(|p| p.to_vec2());
                        } else if self.crypto_draggable
                            && !self.crypto_passthrough
                            && primary_down
                            && resp.dragged_by(egui::PointerButton::Primary)
                        {
                            if let (Some(off), Some(outer), Some(lp)) = (
                                self.crypto_drag_offset,
                                outer_opt,
                                ctx.input(|i| i.pointer.interact_pos()),
                            ) {
                                let target = outer.min + lp.to_vec2() - off;
                                let (cx, cy) = if self.crypto_keep_in_screen {
                                    taskbar_hook::clamp_float_pos_logical(
                                        target.x, target.y, w, h, vp_ppp,
                                    )
                                } else {
                                    (target.x, target.y)
                                };
                                let new_pos = Pos2::new(cx, cy);
                                self.crypto_init_pos = Some(new_pos);
                                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(new_pos));
                            }
                        }

                        if resp.secondary_clicked() {
                            match taskbar_hook::show_float_context_menu(
                                "WinBox 数字货币",
                                "隐藏数字货币",
                            ) {
                                Some(1) => self.clean_memory(self.elevated),
                                Some(2) => self.set_visible(main_ctx, true),
                                Some(3) => self.set_crypto(false),
                                _ => {}
                            }
                        }

                        let painter = ui.painter();
                        if self.crypto_bg_alpha > 0 {
                            painter.rect_filled(
                                rect,
                                CornerRadius::same(8),
                                Color32::from_rgba_unmultiplied(15, 18, 25, self.crypto_bg_alpha),
                            );
                        }

                        let pad_x = 8.0 * scale;
                        let pad_y = 6.0 * scale;
                        for i in 0..4 {
                            let x0 = rect.left() + pad_x + i as f32 * (col_w + gap);
                            let cfg = &configs[i];
                            let q = &quotes[i];

                            painter.text(
                                Pos2::new(x0, rect.top() + pad_y + 11.0 * scale),
                                egui::Align2::LEFT_CENTER,
                                cfg.symbol.trim().to_uppercase(),
                                egui::FontId::proportional(20.0 * scale),
                                self.crypto_sym_color,
                            );

                            let price_txt = if q.ok {
                                crypto::fmt_price(q.last_price, cfg.decimals)
                            } else {
                                "--".into()
                            };
                            let price_col = match q.prev_price {
                                Some(p) if q.last_price > p => self.crypto_up_color,
                                Some(p) if q.last_price < p => self.crypto_dn_color,
                                _ => Color32::WHITE,
                            };
                            painter.text(
                                Pos2::new(x0, rect.top() + pad_y + 34.0 * scale),
                                egui::Align2::LEFT_CENTER,
                                price_txt,
                                egui::FontId::new(
                                    22.0 * scale,
                                    egui::FontFamily::Name("bold".into()),
                                ),
                                price_col,
                            );

                            let pct_col = if q.change_pct < 0.0 {
                                self.crypto_dn_color
                            } else {
                                self.crypto_up_color
                            };
                            let pct_txt = if q.ok {
                                format!("{:+.2}%", q.change_pct)
                            } else {
                                "--".into()
                            };
                            painter.text(
                                Pos2::new(x0 + 2.0 * scale, rect.top() + pad_y + 56.0 * scale),
                                egui::Align2::LEFT_CENTER,
                                "24hr:",
                                egui::FontId::proportional(12.0 * scale),
                                self.crypto_sym_color,
                            );
                            painter.text(
                                Pos2::new(x0 + 36.0 * scale, rect.top() + pad_y + 56.0 * scale),
                                egui::Align2::LEFT_CENTER,
                                pct_txt,
                                egui::FontId::proportional(12.0 * scale),
                                pct_col,
                            );

                            painter.text(
                                Pos2::new(x0 + 2.0 * scale, rect.top() + pad_y + 74.0 * scale),
                                egui::Align2::LEFT_CENTER,
                                "24hr价格范围",
                                egui::FontId::proportional(10.5 * scale),
                                self.crypto_sym_color,
                            );
                            let range_txt = if q.ok {
                                format!(
                                    "{} — {}",
                                    crypto::fmt_price(q.low, cfg.decimals),
                                    crypto::fmt_price(q.high, cfg.decimals)
                                )
                            } else {
                                "-- — --".into()
                            };
                            painter.text(
                                Pos2::new(x0 + 2.0 * scale, rect.top() + pad_y + 90.0 * scale),
                                egui::Align2::LEFT_CENTER,
                                range_txt,
                                egui::FontId::proportional(10.0 * scale),
                                self.crypto_range_color,
                            );
                        }
                    });
                if drag_finished {
                    self.save_default_config();
                }
            },
        );
    }

    fn show_cal_flyout_viewport(&mut self, main_ctx: &egui::Context) {
        const W: f32 = 444.0;
        const H: f32 = 496.0;
        let ppp = main_ctx.pixels_per_point();
        let snap = |v: f32, s: f32| (v * s).round() / s;
        let (_, _, right, bottom) = taskbar_hook::work_area_logical(ppp);
        let pos = Pos2::new(
            snap((right - W - 10.0).max(0.0), ppp),
            snap((bottom - H - 10.0).max(0.0), ppp),
        );

        let builder = ViewportBuilder::default()
            .with_title("WinBox 日历")
            .with_inner_size([W, H])
            .with_position(pos)
            .with_decorations(false)
            .with_transparent(false)
            .with_has_shadow(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false);

        main_ctx.show_viewport_immediate(
            ViewportId::from_hash_of("winbox_cal_flyout"),
            builder,
            |ui, _class| {
                let ctx = ui.ctx().clone();
                if self.cal_flyout_opened_at.elapsed() < Duration::from_millis(80) {
                    taskbar_hook::enable_win11_round_corners("WinBox 日历");
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }

                let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
                if focused {
                    self.cal_flyout_was_focused = true;
                } else if self.cal_flyout_was_focused
                    || self.cal_flyout_opened_at.elapsed() > Duration::from_millis(450)
                {
                    self.cal_flyout_open = false;
                }
                if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.cal_flyout_open = false;
                }

                ctx.request_repaint_after(Duration::from_millis(500));

                let frame = egui::Frame::NONE
                    .fill(Color32::from_rgb(0x1f, 0x26, 0x33))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 28),
                    ))
                    .corner_radius(CornerRadius::ZERO)
                    .inner_margin(egui::Margin::same(19));

                egui::CentralPanel::default()
                    .frame(frame)
                    .show(ui, |ui| {
                        ui.style_mut().visuals = egui::Visuals::dark();
                        let vp_ppp = ui.ctx().pixels_per_point();
                        let _content = ui.vertical(|ui| {
                            let now = Local::now();
                            let today = now.date_naive();

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(now.format("%H:%M:%S").to_string())
                                        .size(40.0)
                                        .strong()
                                        .color(Color32::from_rgb(0xf3, 0xf4, 0xf6)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                    if ui.button("主界面").clicked() {
                                        self.cal_flyout_open = false;
                                        self.set_visible(main_ctx, true);
                                    }
                                    if ui.button("今天").clicked() {
                                        self.view = today;
                                        self.selected = today;
                                    }
                                });
                            });
                            let lunar_sub = lunar::lunar_of(today)
                                .map(|l| format!(" {}{}", compact_lunar_month(&l.month), l.day))
                                .unwrap_or_default();
                            ui.label(
                                RichText::new(format!(
                                    "{}年{}月{}日{}",
                                    today.year(),
                                    today.month(),
                                    today.day(),
                                    lunar_sub
                                ))
                                .size(15.5)
                                .color(Color32::from_rgb(0x9c, 0xa3, 0xaf)),
                            );

                            ui.add_space(8.0);
                            let div = ui.available_rect_before_wrap();
                            ui.painter().line_segment(
                                [
                                    Pos2::new(div.left(), div.top()),
                                    Pos2::new(div.right(), div.top()),
                                ],
                                Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 20)),
                            );
                            ui.add_space(10.0);

                            // 月份导航栏
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{}年{}月",
                                        self.view.year(),
                                        self.view.month()
                                    ))
                                    .size(18.0)
                                    .color(Color32::from_rgb(0xe5, 0xe7, 0xeb)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.button(RichText::new("→").size(17.0)).clicked() {
                                        self.view = add_months(self.view, 1);
                                    }
                                    if ui.button(RichText::new("←").size(17.0)).clicked() {
                                        self.view = add_months(self.view, -1);
                                    }
                                });
                            });
                            ui.add_space(8.0);

                            // 星期表头 + 42 格月历（每列精确整数宽度 58px，避免半像素模糊）
                            let cell_w = ((ui.available_width() / 7.0) * vp_ppp).floor() / vp_ppp;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                for w_str in ["一", "二", "三", "四", "五", "六", "日"] {
                                    let (r, _) = ui.allocate_exact_size(
                                        Vec2::new(cell_w, 24.0),
                                        Sense::hover(),
                                    );
                                    let rc = r.center();
                                    ui.painter().text(
                                        Pos2::new(
                                            (rc.x * vp_ppp).round() / vp_ppp,
                                            (rc.y * vp_ppp).round() / vp_ppp,
                                        ),
                                        egui::Align2::CENTER_CENTER,
                                        w_str,
                                        egui::FontId::proportional(15.0),
                                        Color32::from_rgb(0xb4, 0xbc, 0xc8),
                                    );
                                }
                            });

                            let first = NaiveDate::from_ymd_opt(
                                self.view.year(),
                                self.view.month(),
                                1,
                            )
                            .unwrap();
                            let lead = first.weekday().num_days_from_monday() as i64;
                            let start = first - chrono::Duration::days(lead);

                            for row in 0..6 {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    for col in 0..7 {
                                        let d = start + chrono::Duration::days(row * 7 + col);
                                        self.flyout_day_cell(
                                            ui,
                                            d,
                                            today,
                                            Vec2::new(cell_w, 50.0),
                                        );
                                    }
                                });
                            }
                        });
                    });
            },
        );
    }

    fn flyout_day_cell(
        &mut self,
        ui: &mut egui::Ui,
        d: NaiveDate,
        today: NaiveDate,
        size: Vec2,
    ) {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        if resp.clicked() {
            self.selected = d;
            if d.month() != self.view.month() {
                self.view = d;
            }
        }

        let in_month = d.month() == self.view.month();
        let is_today = d == today;
        let is_selected = d == self.selected && !is_today;
        let mark = self.holidays.mark(d);
        let is_weekend = d.weekday().num_days_from_monday() >= 5;

        let vp_ppp = ui.ctx().pixels_per_point();
        let snap = |v: f32| (v * vp_ppp).round() / vp_ppp;
        let painter = ui.painter();
        let raw_c = rect.center();
        let c = Pos2::new(snap(raw_c.x), snap(raw_c.y));
        let radius = (size.x.min(size.y) * 0.46).max(20.0);

        if is_today {
            painter.circle_filled(c, radius, Color32::from_rgb(0x4a, 0x89, 0xf3));
        } else if is_selected {
            painter.circle_stroke(c, radius, Stroke::new(1.5, Color32::from_rgb(0x4a, 0x89, 0xf3)));
        } else if resp.hovered() {
            painter.circle_filled(c, radius, Color32::from_rgba_unmultiplied(255, 255, 255, 20));
        }

        let day_color = if is_today {
            Color32::WHITE
        } else if !in_month {
            Color32::from_rgb(0x6b, 0x72, 0x80)
        } else if is_weekend || mark == DayMark::Off {
            Color32::from_rgb(0xe0, 0x52, 0x52)
        } else {
            Color32::from_rgb(0xf3, 0xf4, 0xf6)
        };

        painter.text(
            Pos2::new(c.x, snap(c.y - 8.0)),
            egui::Align2::CENTER_CENTER,
            d.day().to_string(),
            egui::FontId::new(17.5, egui::FontFamily::Name("bold".into())),
            day_color,
        );

        let special = lunar::solar_term(d)
            .or_else(|| lunar::lunar_festival(d))
            .or_else(|| lunar::solar_festival(d));
        let sub = special
            .map(|s| s.to_string())
            .or_else(|| {
                lunar::lunar_of(d).map(|l| {
                    if l.is_first_day {
                        compact_lunar_month(&l.month).to_string()
                    } else {
                        l.day
                    }
                })
            })
            .unwrap_or_default();

        let sub_color = if is_today {
            Color32::from_rgb(0xe0, 0xf2, 0xfe)
        } else if !in_month {
            Color32::from_rgb(0x7c, 0x85, 0x94)
        } else if special.is_some() {
            Color32::from_rgb(0x58, 0xa6, 0xff)
        } else {
            Color32::from_rgb(0xb4, 0xbc, 0xc8)
        };

        painter.text(
            Pos2::new(c.x, snap(c.y + 11.0)),
            egui::Align2::CENTER_CENTER,
            sub,
            egui::FontId::proportional(12.5),
            sub_color,
        );

        match mark {
            DayMark::Off => {
                painter.text(
                    Pos2::new(rect.right() - 5.0, rect.top() + 8.5),
                    egui::Align2::RIGHT_CENTER,
                    "休",
                    egui::FontId::proportional(11.5),
                    if is_today {
                        Color32::WHITE
                    } else {
                        Color32::from_rgb(0x3b, 0x82, 0xf6)
                    },
                );
            }
            DayMark::Work => {
                painter.text(
                    Pos2::new(rect.right() - 5.0, rect.top() + 8.5),
                    egui::Align2::RIGHT_CENTER,
                    "班",
                    egui::FontId::proportional(11.5),
                    Color32::from_rgb(0x3f, 0xb9, 0x50),
                );
            }
            DayMark::None => {}
        }
    }

    fn start_topmost_pick(&mut self, ctx: &egui::Context) {
        if self.topmost_picking {
            return;
        }
        self.topmost_picking = true;
        self.status = "请点击任意桌面窗口以切换置顶（右键或 Esc 取消）".into();
        let (tx, rx) = std::sync::mpsc::channel();
        self.topmost_rx = Some(rx);
        let ctx_clone = ctx.clone();
        topmost::pick_and_toggle(move |res| {
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }

    fn poll_topmost_pick(&mut self) {
        let Some(rx) = self.topmost_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Some((title, on))) => {
                self.topmost_picking = false;
                self.windows_list = topmost::list_windows();
                self.status = if on {
                    format!("已置顶：{title}")
                } else {
                    format!("已取消置顶：{title}")
                };
            }
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.topmost_picking = false;
                self.status = "已取消点选置顶".into();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.topmost_rx = Some(rx);
            }
        }
    }

    fn start_smart_extract(&mut self, archive_path: std::path::PathBuf, ctx: &egui::Context) {
        if self.archive_busy {
            return;
        }
        self.archive_busy = true;
        self.archive_pending_extract = None;
        self.status = format!("正在智能解压 {}...", archive_path.display());
        let pw = if self.archive_password.is_empty() {
            None
        } else {
            Some(self.archive_password.clone())
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.archive_rx = Some(rx);
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let res = archive::smart_extract(&archive_path, pw.as_deref());
            let _ = tx.send((Some(archive_path), res));
            ctx_clone.request_repaint();
        });
    }

    fn start_compress_zip(&mut self, out_zip: std::path::PathBuf, ctx: &egui::Context) {
        if self.archive_busy || self.archive_sources.is_empty() {
            return;
        }
        self.archive_busy = true;
        self.status = format!("正在压缩保存到 {}...", out_zip.display());
        let sources = self.archive_sources.clone();
        let pw = if self.archive_password.is_empty() {
            None
        } else {
            Some(self.archive_password.clone())
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.archive_rx = Some(rx);
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let res = archive::compress_to_zip(&sources, &out_zip, pw.as_deref())
                .map_err(archive::ExtractError::Other);
            let _ = tx.send((None, res));
            ctx_clone.request_repaint();
        });
    }

    fn poll_archive(&mut self) {
        let Some(rx) = self.archive_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok((_, Ok(msg))) => {
                self.archive_busy = false;
                self.archive_pending_extract = None;
                self.status = msg;
            }
            Ok((path_opt, Err(e))) => {
                self.archive_busy = false;
                match &e {
                    archive::ExtractError::NeedPassword | archive::ExtractError::WrongPassword => {
                        self.archive_pending_extract = path_opt;
                    }
                    archive::ExtractError::Other(_) => {}
                }
                self.status = e.message();
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.archive_busy = false;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.archive_rx = Some(rx);
            }
        }
    }

    fn ui_archive(&mut self, ui: &mut egui::Ui) {
        // 支持把文件/文件夹/压缩包直接拖入当前窗口
        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() && !self.archive_busy {
            let is_archive = |p: &std::path::Path| -> bool {
                let ext = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                matches!(
                    ext.as_str(),
                    "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz"
                )
            };
            if dropped.len() == 1 && is_archive(&dropped[0]) {
                let ctx = ui.ctx().clone();
                self.start_smart_extract(dropped[0].clone(), &ctx);
            } else {
                for p in dropped {
                    if !self.archive_sources.contains(&p) {
                        self.archive_sources.push(p);
                    }
                }
                self.status = format!("已添加待压缩项目，共 {} 项", self.archive_sources.len());
            }
        }

        let busy = self.archive_busy || self.pending_dialog.is_some();

        ui.heading("智能解压缩（Bandizip 风格）");
        ui.label(
            RichText::new(
                "压缩包内只有一个文件夹时直接解压出该文件夹；若为多个零散文件/目录，则自动新建同名文件夹存放（支持 .zip / .7z / .rar / .tar / .gz）。",
            )
            .weak(),
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("选择压缩包并智能解压..."))
                .clicked()
            {
                self.start_dialog(PendingDialog::PickExtractArchive, ui.ctx());
            }
            ui.label(RichText::new("也可直接把压缩包拖入本窗口").small().weak());
        });

        ui.add_space(6.0);
        ui.checkbox(&mut self.webdav_force_overwrite, "是否强制覆盖（勾选后上传/拉取将直接覆盖快速启动，不进行合并）");
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("密码（可选）：");
            ui.add(
                egui::TextEdit::singleline(&mut self.archive_password)
                    .password(!self.archive_show_pw)
                    .hint_text("留空不加密 / 解压密码")
                    .desired_width(180.0),
            );
            ui.checkbox(&mut self.archive_show_pw, "显示");
            if let Some(pending) = self.archive_pending_extract.clone() {
                if ui
                    .add_enabled(
                        !busy && !self.archive_password.is_empty(),
                        egui::Button::new(
                            RichText::new("用此密码继续解压")
                                .color(Color32::from_rgb(0x38, 0xbd, 0xf8))
                                .strong(),
                        ),
                    )
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.start_smart_extract(pending, &ctx);
                }
            }
        });

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);

        ui.heading("打包压缩为 ZIP");
        ui.label(RichText::new("可添加文件/文件夹或直接拖入窗口，一键打包为标准 .zip 压缩包。").weak());
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("添加文件..."))
                .clicked()
            {
                self.start_dialog(PendingDialog::PickCompressFile, ui.ctx());
            }
            if ui
                .add_enabled(!busy, egui::Button::new("添加文件夹..."))
                .clicked()
            {
                self.start_dialog(PendingDialog::PickCompressFolder, ui.ctx());
            }
            if ui
                .add_enabled(!busy && !self.archive_sources.is_empty(), egui::Button::new("清空列表"))
                .clicked()
            {
                self.archive_sources.clear();
            }
            if ui
                .add_enabled(
                    !busy && !self.archive_sources.is_empty(),
                    egui::Button::new(RichText::new("压缩为 ZIP...").strong()),
                )
                .clicked()
            {
                self.start_dialog(PendingDialog::PickSaveZip, ui.ctx());
            }
        });

        ui.add_space(8.0);
        let mut remove_idx: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.archive_sources.is_empty() {
                    ui.label(RichText::new("待压缩列表为空").weak().small());
                } else {
                    for (i, p) in self.archive_sources.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.small_button("移除").clicked() {
                                remove_idx = Some(i);
                            }
                            let tag = if p.is_dir() { "[目录]" } else { "[文件]" };
                            ui.label(RichText::new(tag).weak().small());
                            ui.add(
                                egui::Label::new(p.to_string_lossy().as_ref())
                                    .truncate()
                                    .selectable(false),
                            );
                        });
                    }
                }
            });
        if let Some(i) = remove_idx {
            self.archive_sources.remove(i);
        }
    }

    fn ui_topmost(&mut self, ui: &mut egui::Ui) {
        if self.windows_list.is_empty() {
            self.windows_list = topmost::list_windows();
        }
        ui.heading("窗口置顶");
        ui.label(
            RichText::new("参考 DeskPins / TopMost：支持点选任意窗口快速置顶，或在下方列表一键开关置顶。")
                .weak(),
        );
        ui.add_space(10.0);

        ui.horizontal_wrapped(|ui| {
            let pick_label = if self.topmost_picking {
                "等待点击目标窗口... (右键/Esc 取消)"
            } else {
                "点选窗口置顶"
            };
            if ui
                .add_enabled(!self.topmost_picking, egui::Button::new(pick_label))
                .clicked()
            {
                let ctx = ui.ctx().clone();
                self.start_topmost_pick(&ctx);
            }
            if ui.button("刷新列表").clicked() {
                self.windows_list = topmost::list_windows();
            }
            if ui.button("全部取消置顶").clicked() {
                let mut count = 0usize;
                for w in &mut self.windows_list {
                    if w.topmost && topmost::set_topmost(w.hwnd, false) {
                        w.topmost = false;
                        count += 1;
                    }
                }
                self.status = format!("已取消 {count} 个窗口的置顶");
            }
        });

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for w in &mut self.windows_list {
                    ui.horizontal(|ui| {
                        let btn_text = if w.topmost {
                            RichText::new("已置顶").color(Color32::from_rgb(0x38, 0xbd, 0xf8)).strong()
                        } else {
                            RichText::new("置顶")
                        };
                        if ui.add_sized([68.0, 24.0], egui::Button::new(btn_text)).clicked() {
                            let want = !w.topmost;
                            if topmost::set_topmost(w.hwnd, want) {
                                w.topmost = want;
                                self.status = if want {
                                    format!("已置顶：{}", w.title)
                                } else {
                                    format!("已取消置顶：{}", w.title)
                                };
                            } else {
                                self.status = format!("操作失败（可能需要管理员权限）：{}", w.title);
                            }
                        }
                        ui.add(
                            egui::Label::new(w.title.as_str())
                                .truncate()
                                .selectable(false),
                        );
                    });
                    ui.add_space(3.0);
                }
            });
    }

    fn add_launcher_item(&mut self, path: std::path::PathBuf, custom_name: Option<String>) {
        if self.launcher_items.iter().any(|it| it.path == path) {
            return;
        }
        let id = self.next_launcher_id;
        self.next_launcher_id += 1;
        let name = custom_name.unwrap_or_else(|| launcher::friendly_name(&path));
        self.launcher_items.push(LauncherItem {
            id,
            name,
            path,
            texture: None,
            icon_rgba: None,
            icon_loaded: false,
        });
    }

    fn ui_launcher(&mut self, ui: &mut egui::Ui) {
        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            for p in dropped {
                self.add_launcher_item(p, None);
            }
            self.save_default_config();
            self.status = format!("已添加到快速启动，共 {} 项", self.launcher_items.len());
        }

        ui.heading("快速启动（Rolan / Lucy 极简整理面板）");
        ui.label(
            RichText::new("可把桌面/开始菜单/任务栏图标、程序、快捷方式或文件夹拖入面板，或通过下方按钮添加；拖到屏幕顶/左/右边缘自动收起。")
                .weak(),
        );
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut self.launcher_enabled, "显示桌面快速启动面板")
                .changed()
            {
                if self.launcher_enabled {
                    self.launcher_expanded = true;
                }
                self.save_default_config();
            }
            if ui
                .checkbox(&mut self.launcher_auto_hide, "贴边自动收起")
                .changed()
            {
                if !self.launcher_auto_hide {
                    self.launcher_dock = DockEdge::None;
                    self.launcher_expanded = true;
                }
                self.save_default_config();
            }
            if ui.button("展开/归位到顶部").clicked() {
                self.launcher_enabled = true;
                self.launcher_dock = DockEdge::Top;
                self.launcher_expanded = true;
                self.launcher_pos = None;
                self.save_default_config();
            }
        });

        ui.add_space(6.0);
        ui.checkbox(&mut self.webdav_force_overwrite, "是否强制覆盖（勾选后上传/拉取将直接覆盖快速启动，不进行合并）");
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let busy = self.pending_dialog.is_some();
            if ui
                .add_enabled(!busy, egui::Button::new("添加程序/文件..."))
                .clicked()
            {
                self.start_dialog(PendingDialog::PickLauncherFile, ui.ctx());
            }
            if ui
                .add_enabled(!busy, egui::Button::new("添加文件夹..."))
                .clicked()
            {
                self.start_dialog(PendingDialog::PickLauncherFolder, ui.ctx());
            }
            let scan_label = if self.launcher_scan_open {
                "收起应用列表"
            } else {
                "从开始菜单/任务栏导入"
            };
            if ui.button(scan_label).clicked() {
                self.launcher_scan_open = !self.launcher_scan_open;
                if self.launcher_scan_open && self.launcher_scanned.is_empty() {
                    self.launcher_scanned = launcher::scan_launch_shortcuts();
                }
            }
            if ui
                .add_enabled(!self.launcher_items.is_empty(), egui::Button::new("清空图标"))
                .clicked()
            {
                self.launcher_items.clear();
                self.save_default_config();
            }
        });

        if self.launcher_scan_open {
            ui.add_space(6.0);
            ui.group(|ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("筛选：");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.launcher_scan_filter)
                            .hint_text("输入应用名")
                            .desired_width(150.0),
                    );
                    if ui.button("刷新").clicked() {
                        self.launcher_scanned = launcher::scan_launch_shortcuts();
                    }
                    ui.label(
                        RichText::new(format!("共 {} 项", self.launcher_scanned.len()))
                            .small()
                            .weak(),
                    );
                });
                ui.add_space(4.0);
                let kw = self.launcher_scan_filter.trim().to_ascii_lowercase();
                let mut add_target: Option<(std::path::PathBuf, String)> = None;
                egui::ScrollArea::vertical()
                    .id_salt("launcher_scan_scroll")
                    .max_height(180.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for sc in &self.launcher_scanned {
                            if !kw.is_empty()
                                && !sc.name.to_ascii_lowercase().contains(&kw)
                                && !sc.source.to_ascii_lowercase().contains(&kw)
                            {
                                continue;
                            }
                            let exists = self.launcher_items.iter().any(|it| it.path == sc.path);
                            ui.horizontal(|ui| {
                                if exists {
                                    ui.add_enabled(false, egui::Button::new("已添加"));
                                } else if ui.button("添加").clicked() {
                                    add_target = Some((sc.path.clone(), sc.name.clone()));
                                }
                                ui.label(
                                    RichText::new(format!("[{}]", sc.source)).small().weak(),
                                );
                                ui.add(
                                    egui::Label::new(sc.name.as_str())
                                        .truncate()
                                        .selectable(false),
                                );
                            });
                        }
                    });
                if let Some((p, name)) = add_target {
                    self.add_launcher_item(p, Some(name));
                    self.save_default_config();
                    self.status = format!("已添加到快速启动，共 {} 项", self.launcher_items.len());
                }
            });
        }

        ui.add_space(6.0);
        let mut size_changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("图标大小：");
            size_changed |= ui
                .add(egui::Slider::new(&mut self.launcher_icon_size, 28.0..=72.0).suffix("px"))
                .changed();
            ui.label("面板宽：");
            size_changed |= ui
                .add(egui::Slider::new(&mut self.launcher_size.x, 220.0..=800.0).suffix("px"))
                .changed();
            ui.label("高：");
            size_changed |= ui
                .add(egui::Slider::new(&mut self.launcher_size.y, 140.0..=640.0).suffix("px"))
                .changed();
        });
        if size_changed {
            self.launcher_styled_px = None;
            self.save_default_config();
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);

        let mut remove_id: Option<u64> = None;
        let mut commit_rename: Option<(u64, String)> = None;
        let mut cancel_rename = false;
        let mut start_rename: Option<(u64, String)> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.launcher_items.is_empty() {
                    ui.label(
                        RichText::new("暂无图标，可点击上方按钮添加或直接将桌面图标拖入此处。")
                            .weak()
                            .small(),
                    );
                } else {
                    for it in &self.launcher_items {
                        ui.horizontal(|ui| {
                            if self.launcher_rename_id == Some(it.id) {
                                let te = ui.add(
                                    egui::TextEdit::singleline(&mut self.launcher_rename_buf)
                                        .desired_width(180.0),
                                );
                                te.request_focus();
                                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                if ui.small_button("确定").clicked() || enter {
                                    let trimmed = self.launcher_rename_buf.trim().to_string();
                                    if !trimmed.is_empty() {
                                        commit_rename = Some((it.id, trimmed));
                                    } else {
                                        cancel_rename = true;
                                    }
                                }
                                if ui.small_button("取消").clicked() || esc {
                                    cancel_rename = true;
                                }
                            } else {
                                if ui.small_button("启动").clicked() {
                                    launcher::launch_path(&it.path);
                                }
                                if ui.small_button("重命名").clicked() {
                                    start_rename = Some((it.id, it.name.clone()));
                                }
                                if ui.small_button("移除").clicked() {
                                    remove_id = Some(it.id);
                                }
                                ui.label(RichText::new(&it.name).strong());
                                if !it.path.exists() {
                                    ui.label(
                                        RichText::new("(未找到，快速启动中已隐藏)")
                                            .small()
                                            .weak(),
                                    );
                                }
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(it.path.to_string_lossy().as_ref())
                                            .small()
                                            .weak(),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            }
                        });
                    }
                }
            });
        if let Some((id, name)) = start_rename {
            self.launcher_rename_id = Some(id);
            self.launcher_rename_buf = name;
        }
        if let Some((id, new_name)) = commit_rename {
            if let Some(it) = self.launcher_items.iter_mut().find(|it| it.id == id) {
                it.name = new_name;
            }
            self.launcher_rename_id = None;
            self.launcher_rename_buf.clear();
            self.save_default_config();
        } else if cancel_rename {
            self.launcher_rename_id = None;
            self.launcher_rename_buf.clear();
        }
        if let Some(id) = remove_id {
            self.launcher_items.retain(|it| it.id != id);
            if self.launcher_rename_id == Some(id) {
                self.launcher_rename_id = None;
                self.launcher_rename_buf.clear();
            }
            self.save_default_config();
        }
    }

    fn sync_launcher_win(&mut self, _ctx: &egui::Context) {
        use std::hash::{Hash, Hasher};
        let dark = match self.theme_mode {
            ThemeMode::System => sysutil::system_dark_mode(),
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.launcher_enabled.hash(&mut h);
        dark.hash(&mut h);
        self.launcher_auto_hide.hash(&mut h);
        (self.launcher_dock as u8).hash(&mut h);
        self.launcher_pos.map(|p| (p.x.to_bits(), p.y.to_bits())).hash(&mut h);
        (self.launcher_size.x.to_bits(), self.launcher_size.y.to_bits()).hash(&mut h);
        self.launcher_icon_size.to_bits().hash(&mut h);
        for it in &mut self.launcher_items {
            let exists = it.path.exists();
            if exists && !it.icon_loaded {
                it.icon_loaded = true;
                it.icon_rgba = launcher::extract_icon_rgba(&it.path);
            }
            exists.hash(&mut h);
            if exists {
                it.id.hash(&mut h);
                it.name.hash(&mut h);
            }
        }
        let sig = h.finish().max(1);
        if sig == self.launcher_sig {
            return;
        }
        self.launcher_sig = sig;
        self.launcher_rev += 1;
        let dock = match self.launcher_dock {
            DockEdge::None => LauncherDock::None,
            DockEdge::Top => LauncherDock::Top,
            DockEdge::Left => LauncherDock::Left,
            DockEdge::Right => LauncherDock::Right,
        };
        let items = self
            .launcher_items
            .iter()
            .filter(|it| it.path.exists())
            .map(|it| LauncherEntry {
                id: it.id,
                name: it.name.clone(),
                path: it.path.clone(),
                icon_rgba: it.icon_rgba.clone(),
            })
            .collect();
        launcher_win::sync(LauncherSnapshot {
            enabled: true,
            dark,
            auto_hide: self.launcher_auto_hide,
            dock,
            pos: self.launcher_pos.map(|p| (p.x, p.y)),
            size: (self.launcher_size.x, self.launcher_size.y),
            icon_size: self.launcher_icon_size,
            items,
            revision: self.launcher_rev,
        });
    }

    fn handle_launcher_events(&mut self, main_ctx: &egui::Context) {
        let evs = launcher_win::take_events();
        if evs.is_empty() {
            return;
        }
        let mut save_needed = false;
        for ev in evs {
            match ev {
                LauncherEvent::AddPaths(paths) => {
                    for p in paths {
                        self.add_launcher_item(p, None);
                    }
                    save_needed = true;
                }
                LauncherEvent::RemoveId(id) => {
                    self.launcher_items.retain(|it| it.id != id);
                    save_needed = true;
                }
                LauncherEvent::RenameId(id) => {
                    if let Some(it) = self.launcher_items.iter().find(|it| it.id == id) {
                        self.launcher_rename_id = Some(id);
                        self.launcher_rename_buf = it.name.clone();
                        self.tab = Tab::Launcher;
                        self.set_visible(main_ctx, true);
                    }
                }
                LauncherEvent::AddFileDialog => {
                    self.start_dialog(PendingDialog::PickLauncherFile, main_ctx);
                }
                LauncherEvent::AddFolderDialog => {
                    self.start_dialog(PendingDialog::PickLauncherFolder, main_ctx);
                }
                LauncherEvent::ShowMain => {
                    self.set_visible(main_ctx, true);
                }
                LauncherEvent::HideLauncher => {
                    self.launcher_enabled = false;
                    self.launcher_sig = 0;
                    launcher_win::close();
                    save_needed = true;
                }
                LauncherEvent::GeometryChanged { pos, size, dock } => {
                    self.launcher_pos = Some(Pos2::new(pos.0, pos.1));
                    self.launcher_size = Vec2::new(size.0, size.1);
                    self.launcher_dock = match dock {
                        LauncherDock::None => DockEdge::None,
                        LauncherDock::Top => DockEdge::Top,
                        LauncherDock::Left => DockEdge::Left,
                        LauncherDock::Right => DockEdge::Right,
                    };
                    save_needed = true;
                }
            }
        }
        if save_needed {
            self.save_default_config();
        }
    }

    #[allow(dead_code)]
    fn show_launcher_viewport(&mut self, main_ctx: &egui::Context) {
        // 懒加载尚未提取的图标纹理
        for it in &mut self.launcher_items {
            if !it.icon_loaded {
                it.icon_loaded = true;
                if let Some((w, h, rgba)) = launcher::extract_icon_rgba(&it.path) {
                    let img =
                        egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    it.texture = Some(main_ctx.load_texture(
                        format!("winbox_launch_{}", it.id),
                        img,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
        }

        let ppp = main_ctx.pixels_per_point();
        let (wa_l, wa_t, wa_r, _wa_b) = taskbar_hook::work_area_logical(ppp);
        let full_w = self.launcher_size.x.clamp(220.0, 800.0);
        let full_h = self.launcher_size.y.clamp(140.0, 640.0);

        let anchor = *self.launcher_pos.get_or_insert_with(|| {
            Pos2::new(wa_l + ((wa_r - wa_l - full_w) * 0.5).max(0.0), wa_t)
        });
        let (ml, mt, mr, mb) = taskbar_hook::monitor_work_area_at_logical(
            anchor.x + full_w * 0.5,
            anchor.y + 20.0,
            ppp,
        );

        let collapsed = self.launcher_auto_hide
            && self.launcher_dock != DockEdge::None
            && !self.launcher_expanded
            && self.launcher_drag_offset.is_none()
            && self.launcher_resizing.is_none();

        let (vp_pos, vp_size) = if collapsed {
            match self.launcher_dock {
                DockEdge::Top => {
                    let tab_w = 140.0_f32.min(full_w);
                    let tx = (anchor.x + (full_w - tab_w) * 0.5).clamp(ml, (mr - tab_w).max(ml));
                    (Pos2::new(tx, mt), Vec2::new(tab_w, 7.0))
                }
                DockEdge::Left => {
                    let tab_h = 120.0_f32.min(full_h);
                    let ty = (anchor.y + (full_h - tab_h) * 0.5).clamp(mt, (mb - tab_h).max(mt));
                    (Pos2::new(ml, ty), Vec2::new(7.0, tab_h))
                }
                DockEdge::Right => {
                    let tab_h = 120.0_f32.min(full_h);
                    let ty = (anchor.y + (full_h - tab_h) * 0.5).clamp(mt, (mb - tab_h).max(mt));
                    (Pos2::new((mr - 7.0).max(ml), ty), Vec2::new(7.0, tab_h))
                }
                DockEdge::None => (anchor, Vec2::new(full_w, full_h)),
            }
        } else {
            let p = match self.launcher_dock {
                DockEdge::Top => Pos2::new(anchor.x.clamp(ml, (mr - full_w).max(ml)), mt),
                DockEdge::Left => Pos2::new(ml, anchor.y.clamp(mt, (mb - full_h).max(mt))),
                DockEdge::Right => {
                    Pos2::new((mr - full_w).max(ml), anchor.y.clamp(mt, (mb - full_h).max(mt)))
                }
                DockEdge::None => anchor,
            };
            (p, Vec2::new(full_w, full_h))
        };

        let builder = ViewportBuilder::default()
            .with_title("WinBox 快速启动")
            .with_position(vp_pos)
            .with_inner_size(vp_size)
            .with_decorations(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false);

        let mut launch_target: Option<std::path::PathBuf> = None;
        let mut remove_id: Option<u64> = None;
        let mut open_parent_target: Option<std::path::PathBuf> = None;
        let mut add_file_req = false;
        let mut add_folder_req = false;
        let mut show_main_req = false;
        let mut hide_launcher_req = false;
        let mut dropped_paths: Vec<std::path::PathBuf> = Vec::new();
        let mut save_needed = false;

        main_ctx.show_viewport_immediate(
            ViewportId::from_hash_of("winbox_launcher"),
            builder,
            |ui, _class| {
                let ctx = ui.ctx().clone();
                let vp_ppp = ctx.pixels_per_point();
                let px_size = (
                    (vp_size.x * vp_ppp).round() as i32,
                    (vp_size.y * vp_ppp).round() as i32,
                );
                if self.launcher_styled_px != Some(px_size) {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(vp_pos));
                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(vp_size));
                    taskbar_hook::style_overlay_window("WinBox 快速启动", px_size, false);
                    self.launcher_styled_px = Some(px_size);
                }

                // 全局鼠标位置检测：实现贴边滑出展开与离开自动收起
                if self.launcher_auto_hide && self.launcher_dock != DockEdge::None {
                    if let Some((cx, cy)) = taskbar_hook::cursor_pos_logical(vp_ppp) {
                        let in_rect = cx >= vp_pos.x - 4.0
                            && cx <= vp_pos.x + vp_size.x + 4.0
                            && cy >= vp_pos.y - 4.0
                            && cy <= vp_pos.y + vp_size.y + 4.0;
                        if collapsed {
                            if in_rect {
                                self.launcher_expanded = true;
                                self.launcher_leave_at = None;
                                self.launcher_styled_px = None;
                                ctx.request_repaint();
                            }
                        } else if self.launcher_drag_offset.is_none()
                            && self.launcher_resizing.is_none()
                        {
                            if in_rect {
                                self.launcher_leave_at = None;
                            } else {
                                let t = self.launcher_leave_at.get_or_insert_with(Instant::now);
                                if t.elapsed() >= Duration::from_millis(320) {
                                    self.launcher_expanded = false;
                                    self.launcher_leave_at = None;
                                    self.launcher_styled_px = None;
                                    ctx.request_repaint();
                                } else {
                                    ctx.request_repaint_after(Duration::from_millis(120));
                                }
                            }
                        }
                    }
                }

                if collapsed {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            let r = Rect::from_min_size(Pos2::ZERO, vp_size);
                            let resp = ui.allocate_rect(r, Sense::hover());
                            ui.painter().rect_filled(
                                r,
                                CornerRadius::same(3),
                                Color32::from_rgba_unmultiplied(56, 189, 248, 210),
                            );
                            if resp.hovered() {
                                self.launcher_expanded = true;
                                self.launcher_styled_px = None;
                            }
                        });
                    return;
                }

                dropped_paths = ctx.input(|i| {
                    i.raw
                        .dropped_files
                        .iter()
                        .map(|f| f.path().to_path_buf())
                        .collect()
                });

                let primary_down = taskbar_hook::is_left_mouse_down();
                if !primary_down {
                    if self.launcher_drag_offset.is_some() {
                        self.launcher_drag_offset = None;
                        if self.launcher_auto_hide {
                            let cur = self.launcher_pos.unwrap_or(vp_pos);
                            let (l, t, r, _) = taskbar_hook::monitor_work_area_at_logical(
                                cur.x + full_w * 0.5,
                                cur.y + 20.0,
                                vp_ppp,
                            );
                            self.launcher_dock = if cur.y <= t + 8.0 {
                                DockEdge::Top
                            } else if cur.x <= l + 8.0 {
                                DockEdge::Left
                            } else if cur.x + full_w >= r - 8.0 {
                                DockEdge::Right
                            } else {
                                DockEdge::None
                            };
                            self.launcher_styled_px = None;
                        }
                        save_needed = true;
                    }
                    if self.launcher_resizing.is_some() {
                        self.launcher_resizing = None;
                        save_needed = true;
                    }
                }

                let frame = egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(24, 30, 41, 232))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 34),
                    ))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(10));

                egui::CentralPanel::default().frame(frame).show(ui, |ui| {
                    ui.style_mut().visuals = egui::Visuals::dark();

                    // 顶部极简标题栏（支持拖动移动位置）
                    let (hdr_rect, hdr_resp) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 22.0),
                        Sense::click_and_drag(),
                    );
                    ui.painter().text(
                        Pos2::new(hdr_rect.left() + 2.0, hdr_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        format!("快速启动 ({})", self.launcher_items.len()),
                        egui::FontId::proportional(12.0),
                        Color32::from_rgb(0xcb, 0xd5, 0xe1),
                    );
                    if primary_down && hdr_resp.drag_started_by(egui::PointerButton::Primary) {
                        self.launcher_drag_offset =
                            ctx.input(|i| i.pointer.interact_pos()).map(|p| p.to_vec2());
                    } else if primary_down && hdr_resp.dragged_by(egui::PointerButton::Primary) {
                        if let (Some(off), Some(outer), Some(lp)) = (
                            self.launcher_drag_offset,
                            ctx.input(|i| i.viewport().outer_rect),
                            ctx.input(|i| i.pointer.interact_pos()),
                        ) {
                            let target = outer.min + lp.to_vec2() - off;
                            self.launcher_dock = DockEdge::None;
                            self.launcher_pos = Some(target);
                            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(target));
                        }
                    }
                    if hdr_resp.secondary_clicked() {
                        match taskbar_hook::show_popup_menu(
                            "WinBox 快速启动",
                            &[
                                (1, "添加程序/文件..."),
                                (2, "添加文件夹..."),
                                (3, "打开主界面"),
                                (0, ""),
                                (4, "隐藏快速启动"),
                            ],
                        ) {
                            Some(1) => add_file_req = true,
                            Some(2) => add_folder_req = true,
                            Some(3) => show_main_req = true,
                            Some(4) => hide_launcher_req = true,
                            _ => {}
                        }
                    }

                    ui.add_space(4.0);
                    let icon_sz = self.launcher_icon_size.clamp(28.0, 72.0);
                    let cell_w = icon_sz + 32.0;
                    let cell_h = icon_sz + 38.0;
                    let avail_w = ui.available_width();
                    let cols = ((avail_w / cell_w).floor() as usize).max(2);

                    egui::ScrollArea::vertical()
                        .max_height((ui.available_height() - 14.0).max(40.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if self.launcher_items.is_empty() {
                                ui.add_space(16.0);
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        RichText::new("把桌面图标/文件夹拖到这里")
                                            .small()
                                            .color(Color32::from_rgb(0x94, 0xa3, 0xb8)),
                                    );
                                });
                            } else {
                                for chunk in self.launcher_items.chunks(cols) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        for it in chunk {
                                            let (rect, resp) = ui.allocate_exact_size(
                                                Vec2::new(cell_w, cell_h),
                                                Sense::click(),
                                            );
                                            if resp.hovered() {
                                                ui.painter().rect_filled(
                                                    rect,
                                                    CornerRadius::same(6),
                                                    Color32::from_rgba_unmultiplied(
                                                        255, 255, 255, 24,
                                                    ),
                                                );
                                            }
                                            let icon_rect = Rect::from_center_size(
                                                Pos2::new(
                                                    rect.center().x,
                                                    rect.top() + 4.0 + icon_sz * 0.5,
                                                ),
                                                Vec2::splat(icon_sz),
                                            );
                                            if let Some(tex) = &it.texture {
                                                ui.painter().image(
                                                    tex.id(),
                                                    icon_rect,
                                                    Rect::from_min_max(
                                                        Pos2::ZERO,
                                                        Pos2::new(1.0, 1.0),
                                                    ),
                                                    Color32::WHITE,
                                                );
                                            } else {
                                                ui.painter().rect_filled(
                                                    icon_rect,
                                                    CornerRadius::same(6),
                                                    Color32::from_rgb(0x38, 0xbd, 0xf8),
                                                );
                                            }
                                            let font_sz = (icon_sz * 0.25).clamp(11.0, 14.0);
                                            let mut job = egui::text::LayoutJob::simple(
                                                it.name.clone(),
                                                egui::FontId::proportional(font_sz),
                                                Color32::from_rgb(0xf1, 0xf5, 0xf9),
                                                cell_w - 6.0,
                                            );
                                            job.halign = Align::Center;
                                            job.wrap.max_rows = 2;
                                            job.wrap.break_anywhere = true;
                                            let galley = ctx.fonts_mut(|f| f.layout_job(job));
                                            ui.painter().galley(
                                                Pos2::new(rect.center().x, icon_rect.bottom() + 4.0),
                                                galley,
                                                Color32::WHITE,
                                            );
                                            if resp.clicked() {
                                                launch_target = Some(it.path.clone());
                                            }
                                            if resp.secondary_clicked() {
                                                match taskbar_hook::show_popup_menu(
                                                    "WinBox 快速启动",
                                                    &[
                                                        (1, "打开"),
                                                        (2, "打开所在文件夹"),
                                                        (0, ""),
                                                        (3, "从快速启动移除"),
                                                    ],
                                                ) {
                                                    Some(1) => launch_target = Some(it.path.clone()),
                                                    Some(2) => {
                                                        open_parent_target = Some(it.path.clone())
                                                    }
                                                    Some(3) => remove_id = Some(it.id),
                                                    _ => {}
                                                }
                                            }
                                        }
                                    });
                                    ui.add_space(4.0);
                                }
                            }
                        });

                    // 右下角拖拽缩放手柄
                    let corner_rect = Rect::from_min_size(
                        Pos2::new(vp_size.x - 16.0, vp_size.y - 16.0),
                        Vec2::splat(16.0),
                    );
                    let c_resp = ui.interact(
                        corner_rect,
                        ui.make_persistent_id("launcher_resize"),
                        Sense::drag(),
                    );
                    if c_resp.hovered() || self.launcher_resizing.is_some() {
                        ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                    }
                    let p_painter = ui.painter();
                    p_painter.line_segment(
                        [
                            Pos2::new(vp_size.x - 12.0, vp_size.y - 4.0),
                            Pos2::new(vp_size.x - 4.0, vp_size.y - 12.0),
                        ],
                        Stroke::new(1.2, Color32::from_rgba_unmultiplied(255, 255, 255, 90)),
                    );
                    p_painter.line_segment(
                        [
                            Pos2::new(vp_size.x - 8.0, vp_size.y - 4.0),
                            Pos2::new(vp_size.x - 4.0, vp_size.y - 8.0),
                        ],
                        Stroke::new(1.2, Color32::from_rgba_unmultiplied(255, 255, 255, 90)),
                    );

                    if primary_down && c_resp.drag_started_by(egui::PointerButton::Primary) {
                        if let Some((cx, cy)) = taskbar_hook::cursor_pos_logical(vp_ppp) {
                            self.launcher_resizing = Some((Pos2::new(cx, cy), self.launcher_size));
                        }
                    } else if primary_down && c_resp.dragged_by(egui::PointerButton::Primary) {
                        if let (Some((start_p, start_sz)), Some((cx, cy))) =
                            (self.launcher_resizing, taskbar_hook::cursor_pos_logical(vp_ppp))
                        {
                            let nw = (start_sz.x + cx - start_p.x).clamp(220.0, 800.0);
                            let nh = (start_sz.y + cy - start_p.y).clamp(140.0, 640.0);
                            self.launcher_size = Vec2::new(nw, nh);
                            self.launcher_styled_px = None;
                            ctx.send_viewport_cmd(ViewportCommand::InnerSize(self.launcher_size));
                        }
                    }
                });
            },
        );

        if !dropped_paths.is_empty() {
            for p in dropped_paths {
                self.add_launcher_item(p, None);
            }
            save_needed = true;
        }
        if let Some(p) = launch_target {
            launcher::launch_path(&p);
        }
        if let Some(p) = open_parent_target {
            if let Some(dir) = p.parent() {
                sysutil::open_folder(dir);
            }
        }
        if let Some(id) = remove_id {
            self.launcher_items.retain(|it| it.id != id);
            save_needed = true;
        }
        if add_file_req {
            self.start_dialog(PendingDialog::PickLauncherFile, main_ctx);
        }
        if add_folder_req {
            self.start_dialog(PendingDialog::PickLauncherFolder, main_ctx);
        }
        if show_main_req {
            self.set_visible(main_ctx, true);
        }
        if hide_launcher_req {
            self.launcher_enabled = false;
            save_needed = true;
        }
        if save_needed {
            self.save_default_config();
        }
    }

    fn ui_capture(&mut self, ui: &mut egui::Ui) {
        ui.heading("截屏与桌面贴图");
        ui.label(
            RichText::new("类似 Snipaste：全屏框选截图、矩形/箭头/画笔标注、复制剪贴板、保存 PNG，以及将截图或剪贴板图片置顶贴在桌面上。")
                .weak(),
        );
        ui.add_space(10.0);

        ui.horizontal_wrapped(|ui| {
            if ui.button("立即截屏").clicked() {
                let ctx = ui.ctx().clone();
                self.start_snip(&ctx);
            }
            if ui.button("从剪贴板贴图").clicked() {
                let ctx = ui.ctx().clone();
                self.pin_from_clipboard(&ctx);
            }
            if ui
                .add_enabled(!self.pins.is_empty(), egui::Button::new("关闭全部贴图"))
                .clicked()
            {
                self.pins.clear();
                self.status = "已关闭全部桌面贴图".into();
            }
            ui.label(RichText::new(format!("当前桌面贴图：{} 张", self.pins.len())).weak());
        });

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        ui.heading("全局快捷键（点击录制后直接按下新组合键）");
        ui.add_space(6.0);

        if let Some(target) = self.recording_hotkey {
            let mut captured: Option<HotkeyBind> = None;
            let mut cancelled = false;
            ui.ctx().input(|i| {
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = ev
                    {
                        if *key == egui::Key::Escape
                            && !modifiers.ctrl
                            && !modifiers.alt
                            && !modifiers.shift
                        {
                            cancelled = true;
                            break;
                        }
                        if let Some(vk) = snip::egui_key_to_vk(*key) {
                            captured = Some(HotkeyBind {
                                enabled: true,
                                ctrl: modifiers.ctrl,
                                alt: modifiers.alt,
                                shift: modifiers.shift,
                                vk,
                            });
                            break;
                        }
                    }
                }
            });
            if cancelled {
                self.recording_hotkey = None;
                self.hotkeys.update(self.snip_hotkey, self.pin_hotkey);
                self.status = "已取消快捷键录制".into();
            } else if let Some(bind) = captured {
                let conflict = match target {
                    HotkeyTarget::Snip => self.pin_hotkey.enabled && self.pin_hotkey == bind,
                    HotkeyTarget::Pin => self.snip_hotkey.enabled && self.snip_hotkey == bind,
                };
                if conflict {
                    self.status = format!("快捷键 {} 与另一功能冲突，请换一个组合键", bind.label());
                } else {
                    match target {
                        HotkeyTarget::Snip => self.snip_hotkey = bind,
                        HotkeyTarget::Pin => self.pin_hotkey = bind,
                    }
                    self.recording_hotkey = None;
                    self.hotkeys.update(self.snip_hotkey, self.pin_hotkey);
                    self.save_default_config();
                    self.status = format!("已更新快捷键：{}", bind.label());
                }
            }
        }

        let mut changed = false;
        let mut toggle_record: Option<HotkeyTarget> = None;
        let mut hotkey_row = |ui: &mut egui::Ui,
                              label: &str,
                              target: HotkeyTarget,
                              bind: &mut HotkeyBind,
                              default_bind: HotkeyBind| {
            ui.horizontal_wrapped(|ui| {
                ui.add_sized([76.0, 22.0], egui::Label::new(label));
                let is_rec = self.recording_hotkey == Some(target);
                let btn_txt = if is_rec {
                    RichText::new("请按下快捷键... (Esc 取消)")
                        .color(Color32::from_rgb(0x38, 0xbd, 0xf8))
                        .strong()
                } else {
                    RichText::new(bind.label()).strong()
                };
                if ui.add_sized([180.0, 24.0], egui::Button::new(btn_txt)).clicked() {
                    toggle_record = Some(target);
                }
                if ui.checkbox(&mut bind.enabled, "启用").changed() {
                    changed = true;
                }
                if ui.small_button("恢复默认").clicked() {
                    *bind = default_bind;
                    self.recording_hotkey = None;
                    changed = true;
                }
            });
        };
        hotkey_row(
            ui,
            "截图快捷键：",
            HotkeyTarget::Snip,
            &mut self.snip_hotkey,
            HotkeyBind::default_snip(),
        );
        ui.add_space(4.0);
        hotkey_row(
            ui,
            "贴图快捷键：",
            HotkeyTarget::Pin,
            &mut self.pin_hotkey,
            HotkeyBind::default_pin(),
        );
        if let Some(target) = toggle_record {
            if self.recording_hotkey == Some(target) {
                self.recording_hotkey = None;
                self.hotkeys.update(self.snip_hotkey, self.pin_hotkey);
            } else {
                self.recording_hotkey = Some(target);
                let off = HotkeyBind {
                    enabled: false,
                    ..HotkeyBind::default_snip()
                };
                self.hotkeys.update(off, off);
            }
        }
        if changed {
            self.hotkeys.update(self.snip_hotkey, self.pin_hotkey);
            self.save_default_config();
        }
        if let Some(err) = self.hotkeys.reg_error.lock().unwrap().as_ref() {
            ui.add_space(4.0);
            ui.label(
                RichText::new(err.as_str())
                    .small()
                    .color(Color32::from_rgb(0xef, 0x44, 0x44)),
            );
        }

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        ui.heading("操作说明");
        ui.label(RichText::new("• 截屏：左键框选区域，可拖拽边框微调或使用矩形/箭头/画笔标注。").small());
        ui.label(RichText::new("• 完成：双击选区、按 Enter 或点击「复制」写入剪贴板；点击「贴图」或按 F3 直接贴到桌面；Esc 或右键取消。").small());
        ui.label(RichText::new("• 贴图：左键拖动位置，鼠标滚轮缩放大小，双击关闭，右键可复制/另存为 PNG/还原 1:1 大小。").small());
    }

    fn start_snip(&mut self, ctx: &egui::Context) {
        if self.snip_session.is_some() {
            return;
        }
        let Some(screen) = snip::capture_virtual_screen() else {
            self.status = "截屏失败：无法读取桌面图像".into();
            return;
        };
        let img = egui::ColorImage::from_rgba_unmultiplied(
            [screen.width as usize, screen.height as usize],
            &screen.rgba,
        );
        let texture = ctx.load_texture("winbox_snip_bg", img, egui::TextureOptions::LINEAR);
        self.snip_session = Some(SnipSession {
            screen,
            texture,
            sel: None,
            drag_mode: None,
            tool: AnnotTool::None,
            ann_color: Color32::from_rgb(0xef, 0x44, 0x44),
            annotations: Vec::new(),
            active_ann: None,
            opened_at: Instant::now(),
            ready_to_show: false,
        });
        ctx.request_repaint();
    }

    fn pin_from_clipboard(&mut self, ctx: &egui::Context) {
        if let Some((w, h, rgba)) = snip::read_clipboard_image() {
            self.add_pin(ctx, w, h, rgba, None);
            self.status = format!("已从剪贴板贴图（{w}×{h}）");
        } else {
            self.status = "剪贴板中没有可用的图片".into();
        }
    }

    fn add_pin(
        &mut self,
        ctx: &egui::Context,
        w: u32,
        h: u32,
        rgba: Vec<u8>,
        pos: Option<Pos2>,
    ) {
        let id = self.next_pin_id;
        self.next_pin_id += 1;
        let ppp = ctx.pixels_per_point();
        let (left, top, right, bottom) = taskbar_hook::work_area_logical(ppp);
        let lw = (w as f32 / ppp).max(24.0);
        let lh = (h as f32 / ppp).max(24.0);
        let scale = if pos.is_some() {
            1.0
        } else {
            let max_w = (right - left) * 0.9;
            let max_h = (bottom - top) * 0.9;
            (max_w / lw).min(max_h / lh).min(1.0).max(0.2)
        };
        let disp_w = lw * scale;
        let disp_h = lh * scale;
        let init_pos = pos.unwrap_or_else(|| {
            Pos2::new(
                left + ((right - left - disp_w) * 0.5).max(0.0),
                top + ((bottom - top - disp_h) * 0.5).max(0.0),
            )
        });
        let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        let texture =
            ctx.load_texture(format!("winbox_pin_{id}"), img, egui::TextureOptions::LINEAR);
        self.pins.push(PinItem {
            id,
            width: w,
            height: h,
            rgba,
            texture,
            pos: init_pos,
            scale,
            drag_offset: None,
            styled_px: None,
            ready_to_show: false,
        });
    }

    fn finalize_snip(&mut self, ctx: &egui::Context, action: SnipAction) {
        let Some(sess) = self.snip_session.take() else {
            return;
        };
        let Some(sel) = sess.sel else {
            return;
        };
        let ppp = ctx.pixels_per_point();
        let sw = sess.screen.width;
        let sh = sess.screen.height;
        let x0 = ((sel.left() * ppp).round() as i32).clamp(0, sw as i32 - 1) as u32;
        let y0 = ((sel.top() * ppp).round() as i32).clamp(0, sh as i32 - 1) as u32;
        let x1 = ((sel.right() * ppp).round() as i32).clamp(x0 as i32 + 1, sw as i32) as u32;
        let y1 = ((sel.bottom() * ppp).round() as i32).clamp(y0 as i32 + 1, sh as i32) as u32;
        let cw = x1 - x0;
        let ch = y1 - y0;
        let mut cropped = snip::crop_rgba(&sess.screen.rgba, sw, x0, y0, cw, ch);
        snip::bake_annotations(&mut cropped, cw, ch, sel, ppp, &sess.annotations);

        match action {
            SnipAction::Copy => {
                if snip::copy_rgba_to_clipboard(cw, ch, &cropped) {
                    self.status = format!("已复制截图（{cw}×{ch}）到剪贴板");
                } else {
                    self.status = "写入剪贴板失败".into();
                }
            }
            SnipAction::Pin => {
                let _ = snip::copy_rgba_to_clipboard(cw, ch, &cropped);
                let pin_pos = Pos2::new(
                    sess.screen.origin_x as f32 / ppp + sel.left(),
                    sess.screen.origin_y as f32 / ppp + sel.top(),
                );
                self.add_pin(ctx, cw, ch, cropped, Some(pin_pos));
                self.status = format!("已贴图到桌面（{cw}×{ch}）");
            }
            SnipAction::Save => {
                self.start_dialog(PendingDialog::SavePng(cw, ch, cropped), ctx);
            }
        }
    }

    fn show_snip_viewport(&mut self, main_ctx: &egui::Context) {
        let Some(sess) = self.snip_session.as_mut() else {
            return;
        };
        let ppp = main_ctx.pixels_per_point();
        let vp_pos = Pos2::new(
            sess.screen.origin_x as f32 / ppp,
            sess.screen.origin_y as f32 / ppp,
        );
        let vp_size = Vec2::new(
            sess.screen.width as f32 / ppp,
            sess.screen.height as f32 / ppp,
        );

        let builder = ViewportBuilder::default()
            .with_title("WinBox 截屏")
            .with_position(vp_pos)
            .with_inner_size(vp_size)
            .with_decorations(false)
            .with_has_shadow(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_visible(sess.ready_to_show);

        let mut finish_action: Option<SnipAction> = None;
        let mut cancel_snip = false;
        let mut copied_color: Option<String> = None;

        main_ctx.show_viewport_immediate(
            ViewportId::from_hash_of("winbox_snip"),
            builder,
            |ui, _class| {
                let ctx = ui.ctx().clone();
                if !sess.ready_to_show {
                    taskbar_hook::disable_window_transitions("WinBox 截屏");
                    taskbar_mon::set_snip_active(true);
                    sess.ready_to_show = true;
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                    ctx.send_viewport_cmd(ViewportCommand::WindowLevel(
                        egui::WindowLevel::AlwaysOnTop,
                    ));
                    ctx.request_repaint();
                } else if sess.opened_at.elapsed() < Duration::from_millis(80) {
                    taskbar_hook::disable_window_transitions("WinBox 截屏");
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancel_snip = true;
                }
                if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z)) {
                    if sess.active_ann.is_some() {
                        sess.active_ann = None;
                    } else {
                        sess.annotations.pop();
                    }
                }
                if ctx.input(|i| i.key_pressed(egui::Key::Enter)) && sess.sel.is_some() {
                    finish_action = Some(SnipAction::Copy);
                }
                if ctx.input(|i| i.key_pressed(egui::Key::F3)) && sess.sel.is_some() {
                    finish_action = Some(SnipAction::Pin);
                }

                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        let full_rect = Rect::from_min_size(Pos2::ZERO, vp_size);
                        let resp = ui.allocate_rect(full_rect, Sense::click_and_drag());
                        let painter = ui.painter();

                        painter.image(
                            sess.texture.id(),
                            full_rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );

                        let shade = Color32::from_rgba_unmultiplied(0, 0, 0, 115);
                        let hover_win = if sess.sel.is_none() {
                            ctx.input(|i| i.pointer.hover_pos())
                                .and_then(|hp| {
                                    let px = (hp.x * ppp).round() as i32;
                                    let py = (hp.y * ppp).round() as i32;
                                    sess.screen
                                        .window_rects
                                        .iter()
                                        .find(|r| {
                                            px >= r[0] && px < r[2] && py >= r[1] && py < r[3]
                                        })
                                        .map(|r| {
                                            Rect::from_min_max(
                                                Pos2::new(r[0] as f32 / ppp, r[1] as f32 / ppp),
                                                Pos2::new(r[2] as f32 / ppp, r[3] as f32 / ppp),
                                            )
                                        })
                                })
                                .or(Some(full_rect))
                        } else {
                            None
                        };

                        let active_rect = sess.sel.or(hover_win);
                        if let Some(sel) = active_rect {
                            // 四周暗色遮罩
                            painter.rect_filled(
                                Rect::from_min_max(
                                    full_rect.min,
                                    Pos2::new(full_rect.max.x, sel.min.y),
                                ),
                                0.0,
                                shade,
                            );
                            painter.rect_filled(
                                Rect::from_min_max(
                                    Pos2::new(full_rect.min.x, sel.max.y),
                                    full_rect.max,
                                ),
                                0.0,
                                shade,
                            );
                            painter.rect_filled(
                                Rect::from_min_max(
                                    Pos2::new(full_rect.min.x, sel.min.y),
                                    Pos2::new(sel.min.x, sel.max.y),
                                ),
                                0.0,
                                shade,
                            );
                            painter.rect_filled(
                                Rect::from_min_max(
                                    Pos2::new(sel.max.x, sel.min.y),
                                    Pos2::new(full_rect.max.x, sel.max.y),
                                ),
                                0.0,
                                shade,
                            );

                            // 绘制已有和正在画的标注
                            let draw_ann = |ann: &SnipAnnotation| match ann {
                                SnipAnnotation::Rect { a, b, color, stroke } => {
                                    painter.rect_stroke(
                                        Rect::from_two_pos(*a, *b),
                                        0.0,
                                        Stroke::new(*stroke, *color),
                                        egui::StrokeKind::Middle,
                                    );
                                }
                                SnipAnnotation::Arrow { a, b, color, stroke } => {
                                    let st = Stroke::new(*stroke, *color);
                                    painter.line_segment([*a, *b], st);
                                    let d = *b - *a;
                                    let len = d.length();
                                    if len > 2.0 {
                                        let u = d / len;
                                        let head = 12.0_f32.min(len * 0.45);
                                        let wing = head * 0.55;
                                        let base = *b - u * head;
                                        painter.line_segment(
                                            [*b, Pos2::new(base.x - u.y * wing, base.y + u.x * wing)],
                                            st,
                                        );
                                        painter.line_segment(
                                            [*b, Pos2::new(base.x + u.y * wing, base.y - u.x * wing)],
                                            st,
                                        );
                                    }
                                }
                                SnipAnnotation::Brush { pts, color, stroke } => {
                                    if pts.len() >= 2 {
                                        painter.add(egui::Shape::line(
                                            pts.clone(),
                                            Stroke::new(*stroke, *color),
                                        ));
                                    }
                                }
                            };
                            for ann in &sess.annotations {
                                draw_ann(ann);
                            }
                            if let Some(ann) = &sess.active_ann {
                                draw_ann(ann);
                            }

                            // 选区边框：探测模式画粗蓝框，已确认选区画蓝框 + 8 个拖拽手柄
                            painter.rect_stroke(
                                sel,
                                0.0,
                                Stroke::new(
                                    if sess.sel.is_some() { 1.5 } else { 2.5 },
                                    Color32::from_rgb(0x38, 0xbd, 0xf8),
                                ),
                                egui::StrokeKind::Outside,
                            );
                            if sess.sel.is_some() {
                                for hp in snip_handles(sel) {
                                    let hr = Rect::from_center_size(hp, Vec2::splat(7.0));
                                    painter.rect_filled(hr, 1.0, Color32::WHITE);
                                    painter.rect_stroke(
                                        hr,
                                        1.0,
                                        Stroke::new(1.2, Color32::from_rgb(0x02, 0x84, 0xc7)),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                            }

                            // 实时尺寸标签
                            let px_w = (sel.width() * ppp).round().max(1.0) as i32;
                            let px_h = (sel.height() * ppp).round().max(1.0) as i32;
                            let tag_y = if sel.min.y >= 26.0 {
                                sel.min.y - 22.0
                            } else {
                                sel.min.y + 4.0
                            };
                            let tag_rect = Rect::from_min_size(
                                Pos2::new(sel.min.x, tag_y),
                                Vec2::new(92.0, 20.0),
                            );
                            painter.rect_filled(
                                tag_rect,
                                3.0,
                                Color32::from_rgba_unmultiplied(15, 23, 42, 215),
                            );
                            painter.text(
                                tag_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                format!("{px_w} × {px_h}"),
                                egui::FontId::proportional(12.0),
                                Color32::WHITE,
                            );
                        } else {
                            painter.rect_filled(full_rect, 0.0, shade);
                            painter.text(
                                Pos2::new(full_rect.center().x, 28.0),
                                egui::Align2::CENTER_CENTER,
                                "按住鼠标左键框选截图区域 · 按 C 复制颜色 · 方向键微调像素 · Esc 或右键取消",
                                egui::FontId::proportional(14.0),
                                Color32::from_rgba_unmultiplied(255, 255, 255, 220),
                            );
                        }

                        // 选区或标注交互
                        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
                        let hover_cursor_pos = ctx.input(|i| i.pointer.hover_pos()).or(pointer_pos);
                        let primary_down = taskbar_hook::is_left_mouse_down();

                        if let (Some(sel), Some(hp)) = (sess.sel, hover_cursor_pos) {
                            let icon = if sess.tool != AnnotTool::None {
                                if sel.contains(hp) {
                                    egui::CursorIcon::Crosshair
                                } else {
                                    egui::CursorIcon::Default
                                }
                            } else if let Some(hi) = snip_hit_test(sel, hp) {
                                match hi {
                                    0 | 4 => egui::CursorIcon::ResizeNwSe,
                                    2 | 6 => egui::CursorIcon::ResizeNeSw,
                                    1 | 5 => egui::CursorIcon::ResizeVertical,
                                    3 | 7 => egui::CursorIcon::ResizeHorizontal,
                                    _ => egui::CursorIcon::Default,
                                }
                            } else if sel.contains(hp) {
                                egui::CursorIcon::AllScroll
                            } else {
                                egui::CursorIcon::Default
                            };
                            ctx.set_cursor_icon(icon);
                        }

                        if resp.secondary_clicked() {
                            cancel_snip = true;
                        }
                        if resp.clicked() && sess.sel.is_none() {
                            sess.sel = Some(hover_win.unwrap_or(full_rect));
                        }
                        if resp.double_clicked() && sess.sel.is_some() {
                            finish_action = Some(SnipAction::Copy);
                        }

                        if sess.tool != AnnotTool::None {
                            if let (Some(sel), Some(p)) = (sess.sel, pointer_pos) {
                                if resp.drag_started_by(egui::PointerButton::Primary) {
                                    let start_p = ctx
                                        .input(|i| i.pointer.press_origin())
                                        .unwrap_or(p);
                                    if sel.contains(start_p) {
                                        let start_p = Pos2::new(
                                            start_p.x.clamp(sel.min.x, sel.max.x),
                                            start_p.y.clamp(sel.min.y, sel.max.y),
                                        );
                                        sess.active_ann = Some(match sess.tool {
                                            AnnotTool::Rect => SnipAnnotation::Rect {
                                                a: start_p,
                                                b: p,
                                                color: sess.ann_color,
                                                stroke: 2.5,
                                            },
                                            AnnotTool::Arrow => SnipAnnotation::Arrow {
                                                a: start_p,
                                                b: p,
                                                color: sess.ann_color,
                                                stroke: 2.5,
                                            },
                                            AnnotTool::Brush => SnipAnnotation::Brush {
                                                pts: vec![start_p, p],
                                                color: sess.ann_color,
                                                stroke: 3.0,
                                            },
                                            AnnotTool::None => unreachable!(),
                                        });
                                    }
                                } else if primary_down
                                    && resp.dragged_by(egui::PointerButton::Primary)
                                {
                                    let clamped = Pos2::new(
                                        p.x.clamp(sel.min.x, sel.max.x),
                                        p.y.clamp(sel.min.y, sel.max.y),
                                    );
                                    if let Some(ann) = &mut sess.active_ann {
                                        match ann {
                                            SnipAnnotation::Rect { b, .. }
                                            | SnipAnnotation::Arrow { b, .. } => *b = clamped,
                                            SnipAnnotation::Brush { pts, .. } => {
                                                if pts.last().map_or(true, |last| {
                                                    last.distance(clamped) >= 2.0
                                                }) {
                                                    pts.push(clamped);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            if !primary_down {
                                if let Some(ann) = sess.active_ann.take() {
                                    sess.annotations.push(ann);
                                }
                            }
                        } else {
                            if resp.drag_started_by(egui::PointerButton::Primary) {
                                let press_pos = ctx
                                    .input(|i| i.pointer.press_origin())
                                    .or(pointer_pos);
                                if let Some(p) = press_pos {
                                    if let Some(sel) = sess.sel {
                                        if let Some(hi) = snip_hit_test(sel, p) {
                                            sess.drag_mode = Some(SnipDragMode::Resize(hi, sel));
                                        } else if sel.contains(p) {
                                            sess.drag_mode = Some(SnipDragMode::Move(p, sel));
                                        } else {
                                            sess.drag_mode = Some(SnipDragMode::New(p));
                                            sess.sel = Some(Rect::from_two_pos(p, p));
                                            sess.annotations.clear();
                                        }
                                    } else {
                                        sess.drag_mode = Some(SnipDragMode::New(p));
                                    }
                                }
                            } else if primary_down && resp.dragged_by(egui::PointerButton::Primary) {
                                if let (Some(mode), Some(p)) = (sess.drag_mode, pointer_pos) {
                                    let p = Pos2::new(
                                        p.x.clamp(0.0, vp_size.x),
                                        p.y.clamp(0.0, vp_size.y),
                                    );
                                    match mode {
                                        SnipDragMode::New(start) => {
                                            if start.distance(p) >= 4.0 {
                                                sess.sel = Some(Rect::from_two_pos(start, p));
                                            }
                                        }
                                        SnipDragMode::Move(start, orig) => {
                                            let delta = p - start;
                                            let w = orig.width();
                                            let h = orig.height();
                                            let nx = (orig.min.x + delta.x)
                                                .clamp(0.0, (vp_size.x - w).max(0.0));
                                            let ny = (orig.min.y + delta.y)
                                                .clamp(0.0, (vp_size.y - h).max(0.0));
                                            sess.sel = Some(Rect::from_min_size(
                                                Pos2::new(nx, ny),
                                                Vec2::new(w, h),
                                            ));
                                        }
                                        SnipDragMode::Resize(hi, orig) => {
                                            let mut l = orig.min.x;
                                            let mut t = orig.min.y;
                                            let mut r = orig.max.x;
                                            let mut b = orig.max.y;
                                            match hi {
                                                0 => { l = p.x; t = p.y; }
                                                1 => { t = p.y; }
                                                2 => { r = p.x; t = p.y; }
                                                3 => { r = p.x; }
                                                4 => { r = p.x; b = p.y; }
                                                5 => { b = p.y; }
                                                6 => { l = p.x; b = p.y; }
                                                7 => { l = p.x; }
                                                _ => {}
                                            }
                                            sess.sel = Some(Rect::from_two_pos(
                                                Pos2::new(l, t),
                                                Pos2::new(r, b),
                                            ));
                                        }
                                    }
                                }
                            }
                            if !primary_down {
                                let was_new_tiny = matches!(sess.drag_mode, Some(SnipDragMode::New(_)))
                                    && sess.sel.map_or(false, |s| s.width() < 4.0 || s.height() < 4.0);
                                sess.drag_mode = None;
                                if was_new_tiny {
                                    sess.sel = hover_win;
                                } else if let Some(s) = sess.sel {
                                    if s.width() < 4.0 || s.height() < 4.0 {
                                        sess.sel = None;
                                    }
                                }
                            }
                        }

                        // Snipaste 风格取色器：鼠标移动时展示 5×5 像素放大镜与 #RRGGBB 颜色值，按 C 复制
                        if sess.drag_mode.is_none() && sess.tool == AnnotTool::None {
                            if let Some(hp) = hover_cursor_pos {
                                let sw = sess.screen.width as i32;
                                let sh = sess.screen.height as i32;
                                if sw > 0 && sh > 0 {
                                    let px = ((hp.x * ppp).floor() as i32).clamp(0, sw - 1);
                                    let py = ((hp.y * ppp).floor() as i32).clamp(0, sh - 1);
                                    let idx = (py as usize * sw as usize + px as usize) * 4;
                                    let (cr, cg, cb) = (
                                        sess.screen.rgba[idx],
                                        sess.screen.rgba[idx + 1],
                                        sess.screen.rgba[idx + 2],
                                    );
                                    let hex = format!("#{cr:02X}{cg:02X}{cb:02X}");

                                    if ctx.input(|i| !i.modifiers.command && i.key_pressed(egui::Key::C))
                                    {
                                        copied_color = Some(hex.clone());
                                    }
                                    let (ndx, ndy) = ctx.input(|i| {
                                        let mut dx = 0;
                                        let mut dy = 0;
                                        if i.key_pressed(egui::Key::ArrowLeft) {
                                            dx -= 1;
                                        }
                                        if i.key_pressed(egui::Key::ArrowRight) {
                                            dx += 1;
                                        }
                                        if i.key_pressed(egui::Key::ArrowUp) {
                                            dy -= 1;
                                        }
                                        if i.key_pressed(egui::Key::ArrowDown) {
                                            dy += 1;
                                        }
                                        (dx, dy)
                                    });
                                    if ndx != 0 || ndy != 0 {
                                        snip::nudge_cursor(ndx, ndy);
                                        ctx.request_repaint();
                                    }

                                    let (m_left, m_top, m_right, m_bottom) =
                                        taskbar_hook::monitor_work_area_at_logical(
                                            vp_pos.x + hp.x,
                                            vp_pos.y + hp.y,
                                            ppp,
                                        );
                                    let mon_min_x = (m_left - vp_pos.x).max(0.0);
                                    let mon_min_y = (m_top - vp_pos.y).max(0.0);
                                    let mon_max_x = (m_right - vp_pos.x).min(vp_size.x);
                                    let mon_max_y = (m_bottom - vp_pos.y).min(vp_size.y);

                                    let hud_w = 138.0_f32;
                                    let hud_h = 44.0_f32;
                                    let hx = if hp.x + 18.0 + hud_w <= mon_max_x - 6.0 {
                                        hp.x + 18.0
                                    } else {
                                        (hp.x - 18.0 - hud_w).max(mon_min_x + 6.0)
                                    };
                                    let hy = if hp.y + 18.0 + hud_h <= mon_max_y - 6.0 {
                                        hp.y + 18.0
                                    } else {
                                        (hp.y - 18.0 - hud_h).max(mon_min_y + 6.0)
                                    };
                                    let hud_rect =
                                        Rect::from_min_size(Pos2::new(hx, hy), Vec2::new(hud_w, hud_h));
                                    painter.rect_filled(
                                        hud_rect,
                                        5.0,
                                        Color32::from_rgba_unmultiplied(15, 23, 42, 230),
                                    );
                                    painter.rect_stroke(
                                        hud_rect,
                                        5.0,
                                        Stroke::new(
                                            1.0,
                                            Color32::from_rgba_unmultiplied(255, 255, 255, 45),
                                        ),
                                        egui::StrokeKind::Inside,
                                    );

                                    // 5×5 像素放大镜（每格 6×6）
                                    let grid_orig = Pos2::new(hx + 7.0, hy + 7.0);
                                    let cell = 6.0_f32;
                                    for dy in -2..=2i32 {
                                        for dx in -2..=2i32 {
                                            let sx = (px + dx).clamp(0, sw - 1) as usize;
                                            let sy = (py + dy).clamp(0, sh - 1) as usize;
                                            let si = (sy * sw as usize + sx) * 4;
                                            let pc = Color32::from_rgb(
                                                sess.screen.rgba[si],
                                                sess.screen.rgba[si + 1],
                                                sess.screen.rgba[si + 2],
                                            );
                                            let cr = Rect::from_min_size(
                                                Pos2::new(
                                                    grid_orig.x + (dx + 2) as f32 * cell,
                                                    grid_orig.y + (dy + 2) as f32 * cell,
                                                ),
                                                Vec2::splat(cell),
                                            );
                                            painter.rect_filled(cr, 0.0, pc);
                                        }
                                    }
                                    let center_cell = Rect::from_min_size(
                                        Pos2::new(
                                            grid_orig.x + 2.0 * cell,
                                            grid_orig.y + 2.0 * cell,
                                        ),
                                        Vec2::splat(cell),
                                    );
                                    painter.rect_stroke(
                                        center_cell,
                                        0.0,
                                        Stroke::new(1.2, Color32::from_rgb(0x38, 0xbd, 0xf8)),
                                        egui::StrokeKind::Outside,
                                    );

                                    painter.text(
                                        Pos2::new(hx + 44.0, hy + 14.0),
                                        egui::Align2::LEFT_CENTER,
                                        &hex,
                                        egui::FontId::monospace(13.0),
                                        Color32::WHITE,
                                    );
                                    painter.text(
                                        Pos2::new(hx + 44.0, hy + 31.0),
                                        egui::Align2::LEFT_CENTER,
                                        "按 C 复制",
                                        egui::FontId::proportional(11.0),
                                        Color32::from_rgb(0x94, 0xa3, 0xb8),
                                    );
                                }
                            }
                        }

                        // 选区浮动工具栏
                        if let Some(sel) = sess.sel {
                            if sess.drag_mode.is_none() && sel.width() >= 8.0 && sel.height() >= 8.0 {
                                let bar_id = ui.make_persistent_id("winbox_snip_bar");
                                let bar_size = ctx
                                    .data(|d| d.get_temp::<Vec2>(bar_id))
                                    .unwrap_or(Vec2::new(520.0, 34.0));
                                let bar_w = bar_size.x;
                                let bar_h = bar_size.y;

                                let (m_left, m_top, m_right, m_bottom) =
                                    taskbar_hook::monitor_work_area_at_logical(
                                        vp_pos.x + sel.center().x,
                                        vp_pos.y + sel.center().y,
                                        ppp,
                                    );
                                let mon_min_x = (m_left - vp_pos.x).max(0.0);
                                let mon_min_y = (m_top - vp_pos.y).max(0.0);
                                let mon_max_x = (m_right - vp_pos.x).min(vp_size.x);
                                let mon_max_y = (m_bottom - vp_pos.y).min(vp_size.y);

                                let min_bx = mon_min_x + 8.0;
                                let max_bx = (mon_max_x - bar_w - 8.0).max(min_bx);
                                let raw_bx = if sel.max.x - bar_w >= min_bx {
                                    sel.max.x - bar_w
                                } else {
                                    sel.min.x
                                };
                                let bx = raw_bx.clamp(min_bx, max_bx);

                                let min_by = mon_min_y + 8.0;
                                let max_by = (mon_max_y - bar_h - 8.0).max(min_by);
                                let by = if sel.max.y + bar_h + 10.0 <= mon_max_y {
                                    sel.max.y + 6.0
                                } else if sel.min.y - bar_h - 6.0 >= min_by {
                                    sel.min.y - bar_h - 6.0
                                } else {
                                    (sel.max.y - bar_h - 8.0).clamp(min_by, max_by)
                                };

                                let mon_rect = Rect::from_min_max(
                                    Pos2::new(mon_min_x, mon_min_y),
                                    Pos2::new(mon_max_x, mon_max_y),
                                );
                                let area_resp = egui::Area::new(bar_id)
                                    .fixed_pos(Pos2::new(bx, by))
                                    .constrain_to(mon_rect)
                                    .order(egui::Order::Foreground)
                                    .show(&ctx, |ui| {
                                        egui::Frame::NONE
                                            .fill(Color32::from_rgba_unmultiplied(24, 30, 41, 240))
                                            .stroke(Stroke::new(
                                                1.0,
                                                Color32::from_rgba_unmultiplied(255, 255, 255, 35),
                                            ))
                                            .corner_radius(6.0)
                                            .inner_margin(egui::Margin::symmetric(8, 4))
                                            .show(ui, |ui| {
                                                ui.style_mut().visuals = egui::Visuals::dark();
                                                ui.horizontal(|ui| {
                                                    let t_btn = |ui: &mut egui::Ui,
                                                                 cur: &mut AnnotTool,
                                                                 target: AnnotTool,
                                                                 label: &str| {
                                                        let on = *cur == target;
                                                        if ui.selectable_label(on, label).clicked() {
                                                            *cur = if on {
                                                                AnnotTool::None
                                                            } else {
                                                                target
                                                            };
                                                        }
                                                    };
                                                    t_btn(ui, &mut sess.tool, AnnotTool::Rect, "矩形");
                                                    t_btn(ui, &mut sess.tool, AnnotTool::Arrow, "箭头");
                                                    t_btn(ui, &mut sess.tool, AnnotTool::Brush, "画笔");
                                                    for c in [
                                                        Color32::from_rgb(0xef, 0x44, 0x44),
                                                        Color32::from_rgb(0x3b, 0x82, 0xf6),
                                                        Color32::from_rgb(0x22, 0xc5, 0x5e),
                                                        Color32::from_rgb(0xfa, 0xcc, 0x15),
                                                    ] {
                                                        let (r, resp) = ui.allocate_exact_size(
                                                            Vec2::splat(14.0),
                                                            Sense::click(),
                                                        );
                                                        ui.painter().circle_filled(r.center(), 5.5, c);
                                                        if sess.ann_color == c {
                                                            ui.painter().circle_stroke(
                                                                r.center(),
                                                                6.5,
                                                                Stroke::new(1.5, Color32::WHITE),
                                                            );
                                                        }
                                                        if resp.clicked() {
                                                            sess.ann_color = c;
                                                        }
                                                    }
                                                    if ui
                                                        .add_enabled(
                                                            !sess.annotations.is_empty(),
                                                            egui::Button::new("撤销"),
                                                        )
                                                        .clicked()
                                                    {
                                                        sess.annotations.pop();
                                                    }
                                                    ui.separator();
                                                    if ui.button("贴图").clicked() {
                                                        finish_action = Some(SnipAction::Pin);
                                                    }
                                                    if ui.button("保存").clicked() {
                                                        finish_action = Some(SnipAction::Save);
                                                    }
                                                    if ui.button("取消").clicked() {
                                                        cancel_snip = true;
                                                    }
                                                    if ui
                                                        .button(
                                                            RichText::new("复制")
                                                                .color(Color32::from_rgb(
                                                                    0x38, 0xbd, 0xf8,
                                                                ))
                                                                .strong(),
                                                        )
                                                        .clicked()
                                                    {
                                                        finish_action = Some(SnipAction::Copy);
                                                    }
                                                });
                                            });
                                    });
                                ctx.data_mut(|d| {
                                    d.insert_temp(bar_id, area_resp.response.rect.size());
                                });
                            }
                        }
                    });
            },
        );

        if let Some(hex) = copied_color {
            if snip::copy_text_to_clipboard(&hex) {
                self.status = format!("已复制颜色 {hex} 到剪贴板");
            } else {
                self.status = "复制颜色失败".into();
            }
            self.snip_session = None;
        } else if cancel_snip {
            self.snip_session = None;
        } else if let Some(act) = finish_action {
            self.finalize_snip(main_ctx, act);
        }
    }

    fn show_pin_viewports(&mut self, main_ctx: &egui::Context) {
        let mut pins = std::mem::take(&mut self.pins);
        let mut close_all = false;
        let mut close_id: Option<u64> = None;
        let mut copy_idx: Option<usize> = None;
        let mut save_idx: Option<usize> = None;

        for (idx, pin) in pins.iter_mut().enumerate() {
            let title = format!("WinBox 贴图 #{}", pin.id);
            let vp_id = ViewportId::from_hash_of(("winbox_pin", pin.id));
            let ppp_main = main_ctx.pixels_per_point();
            let disp_w = ((pin.width as f32 / ppp_main) * pin.scale).max(24.0);
            let disp_h = ((pin.height as f32 / ppp_main) * pin.scale).max(24.0);

            let builder = ViewportBuilder::default()
                .with_title(title.clone())
                .with_inner_size([disp_w, disp_h])
                .with_position(pin.pos)
                .with_decorations(false)
                .with_transparent(true)
                .with_has_shadow(false)
                .with_always_on_top()
                .with_taskbar(false)
                .with_resizable(false)
                .with_visible(pin.ready_to_show);

            main_ctx.show_viewport_immediate(vp_id, builder, |ui, _class| {
                let ctx = ui.ctx().clone();
                let vp_ppp = ctx.pixels_per_point();
                let w = ((pin.width as f32 / vp_ppp) * pin.scale).max(24.0);
                let h = ((pin.height as f32 / vp_ppp) * pin.scale).max(24.0);
                let px_size = ((w * vp_ppp).round() as i32, (h * vp_ppp).round() as i32);
                if !pin.ready_to_show {
                    taskbar_hook::style_overlay_window(&title, px_size, false);
                    pin.styled_px = Some(px_size);
                    pin.ready_to_show = true;
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.request_repaint();
                } else if pin.styled_px != Some(px_size) {
                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(w, h)));
                    taskbar_hook::style_overlay_window(&title, px_size, false);
                    pin.styled_px = Some(px_size);
                }

                let outer_opt = ctx.input(|i| i.viewport().outer_rect);
                let primary_down = taskbar_hook::is_left_mouse_down();
                if !primary_down {
                    pin.drag_offset = None;
                }

                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ui, |ui| {
                        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
                        let resp = ui.allocate_rect(rect, Sense::click_and_drag());

                        if primary_down && resp.drag_started_by(egui::PointerButton::Primary) {
                            pin.drag_offset =
                                ctx.input(|i| i.pointer.interact_pos()).map(|p| p.to_vec2());
                        } else if primary_down && resp.dragged_by(egui::PointerButton::Primary) {
                            if let (Some(off), Some(outer), Some(lp)) = (
                                pin.drag_offset,
                                outer_opt,
                                ctx.input(|i| i.pointer.interact_pos()),
                            ) {
                                pin.pos = outer.min + lp.to_vec2() - off;
                                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pin.pos));
                            }
                        }

                        if resp.hovered() {
                            let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y);
                            if scroll_y.abs() > 0.5 {
                                let factor = if scroll_y > 0.0 { 1.08 } else { 1.0 / 1.08 };
                                pin.scale = (pin.scale * factor).clamp(0.2, 4.0);
                                pin.styled_px = None;
                            }
                        }

                        if resp.double_clicked() {
                            close_id = Some(pin.id);
                        }

                        if resp.secondary_clicked() {
                            match taskbar_hook::show_pin_context_menu(&title) {
                                Some(1) => copy_idx = Some(idx),
                                Some(2) => save_idx = Some(idx),
                                Some(3) => {
                                    pin.scale = 1.0;
                                    pin.styled_px = None;
                                }
                                Some(4) => close_id = Some(pin.id),
                                Some(5) => close_all = true,
                                _ => {}
                            }
                        }

                        let painter = ui.painter();
                        painter.image(
                            pin.texture.id(),
                            rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                        painter.rect_stroke(
                            rect,
                            0.0,
                            Stroke::new(1.5, Color32::from_rgb(0x38, 0xbd, 0xf8)),
                            egui::StrokeKind::Inside,
                        );
                    });
            });
        }

        if let Some(i) = copy_idx {
            let p = &pins[i];
            if snip::copy_rgba_to_clipboard(p.width, p.height, &p.rgba) {
                self.status = format!("已复制贴图（{}×{}）到剪贴板", p.width, p.height);
            }
        }
        if let Some(i) = save_idx {
            let p = &pins[i];
            self.start_dialog(
                PendingDialog::SavePng(p.width, p.height, p.rgba.clone()),
                main_ctx,
            );
        }
        if close_all {
            pins.clear();
        } else if let Some(cid) = close_id {
            pins.retain(|p| p.id != cid);
        }
        self.pins = pins;
    }
}

fn snip_hit_test(sel: egui::Rect, p: Pos2) -> Option<usize> {
    if let Some(hi) = snip_handles(sel).iter().position(|hp| hp.distance(p) <= 12.0) {
        return Some(hi);
    }
    let in_x = p.x >= sel.min.x - 8.0 && p.x <= sel.max.x + 8.0;
    let in_y = p.y >= sel.min.y - 8.0 && p.y <= sel.max.y + 8.0;
    if in_x && (p.y - sel.min.y).abs() <= 8.0 {
        return Some(1);
    }
    if in_x && (p.y - sel.max.y).abs() <= 8.0 {
        return Some(5);
    }
    if in_y && (p.x - sel.max.x).abs() <= 8.0 {
        return Some(3);
    }
    if in_y && (p.x - sel.min.x).abs() <= 8.0 {
        return Some(7);
    }
    None
}

fn snip_handles(r: egui::Rect) -> [Pos2; 8] {
    let cx = r.center().x;
    let cy = r.center().y;
    [
        Pos2::new(r.min.x, r.min.y),
        Pos2::new(cx, r.min.y),
        Pos2::new(r.max.x, r.min.y),
        Pos2::new(r.max.x, cy),
        Pos2::new(r.max.x, r.max.y),
        Pos2::new(cx, r.max.y),
        Pos2::new(r.min.x, r.max.y),
        Pos2::new(r.min.x, cy),
    ]
}

fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let dark = match mode {
        ThemeMode::System => sysutil::system_dark_mode(),
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
    };
    let want = if dark {
        egui::ThemePreference::Dark
    } else {
        egui::ThemePreference::Light
    };
    ctx.set_theme(want);
}

fn compact_lunar_month(m: &str) -> &str {
    match m {
        "十一月" => "冬月",
        "十二月" => "腊月",
        _ => m,
    }
}

fn merge_launcher_items(base: &mut Vec<LauncherItemCfg>, extra: Vec<LauncherItemCfg>) {
    let mut seen: std::collections::HashSet<String> = base
        .iter()
        .map(|it| it.path.trim().to_ascii_lowercase())
        .collect();
    for it in extra {
        let key = it.path.trim().to_ascii_lowercase();
        if !key.is_empty() && seen.insert(key) {
            base.push(it);
        }
    }
}

fn solar_days_in_month(month: u8) -> u8 {
    match month {
        2 => 29,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn add_months(d: NaiveDate, delta: i32) -> NaiveDate {
    let total = d.year() * 12 + d.month() as i32 - 1 + delta;
    let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
    NaiveDate::from_ymd_opt(y, m, 1).unwrap_or(d)
}

pub fn install_fonts_pub(ctx: &egui::Context) {
    install_fonts(ctx);
}

/// 加载系统自带中文字体，避免内嵌字体撑大体积。
fn install_fonts(ctx: &egui::Context) {
    const CANDIDATES: [&str; 4] = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        r"C:\Windows\Fonts\segoeui.ttf",
    ];
    let Some(data) = CANDIDATES.iter().find_map(|p| std::fs::read(p).ok()) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::empty();
    fonts.font_data.insert(
        "sys".to_owned(),
        std::sync::Arc::new(egui::FontData::from_owned(data)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("sys".into());
    }
    if let Ok(bold_data) = std::fs::read(r"C:\Windows\Fonts\msyhbd.ttc") {
        fonts.font_data.insert(
            "sys_bold".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bold_data)),
        );
        fonts
            .families
            .insert(egui::FontFamily::Name("bold".into()), vec!["sys_bold".into(), "sys".into()]);
    } else {
        fonts
            .families
            .insert(egui::FontFamily::Name("bold".into()), vec!["sys".into()]);
    }
    ctx.set_fonts(fonts);
}
