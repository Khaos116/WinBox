//! 系统托盘图标与菜单。
use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

pub const ID_CLEAN: &str = "winbox.clean";
pub const ID_FLUSH: &str = "winbox.flush";
pub const ID_SNIP: &str = "winbox.snip";
pub const ID_PIN: &str = "winbox.pin";
pub const ID_TOPMOST_PICK: &str = "winbox.topmost_pick";
pub const ID_SHOW: &str = "winbox.show";
pub const ID_CALENDAR: &str = "winbox.calendar";
pub const ID_FLOAT_MEM: &str = "winbox.float_mem";
pub const ID_TASKBAR_MON: &str = "winbox.taskbar_mon";
pub const ID_CRYPTO: &str = "winbox.crypto";
pub const ID_AUTOSTART: &str = "winbox.autostart";
pub const ID_QUIT: &str = "winbox.quit";

pub struct Tray {
    _icon: TrayIcon,
    pub autostart_item: CheckMenuItem,
    pub float_mem_item: CheckMenuItem,
    pub taskbar_mon_item: CheckMenuItem,
    pub crypto_item: CheckMenuItem,
}

/// 生成 32×32 的现代渐变托盘图标。
fn icon() -> Icon {
    const S: u32 = 32;
    let rgba = crate::icon::render_rgba(S);
    Icon::from_rgba(rgba, S, S).expect("图标数据长度固定，不会失败")
}

impl Tray {
    pub fn new(autostart: bool, float_mem: bool, taskbar_mon: bool, crypto: bool) -> Option<Self> {
        let menu = Menu::new();
        let autostart_item =
            CheckMenuItem::with_id(ID_AUTOSTART, "开机自启", true, autostart, None);
        let float_mem_item =
            CheckMenuItem::with_id(ID_FLOAT_MEM, "桌面悬浮窗", true, float_mem, None);
        let taskbar_mon_item =
            CheckMenuItem::with_id(ID_TASKBAR_MON, "任务栏监控", true, taskbar_mon, None);
        let crypto_item =
            CheckMenuItem::with_id(ID_CRYPTO, "桌面数字货币", true, crypto, None);
        menu.append_items(&[
            &MenuItem::with_id(ID_SHOW, "打开主界面", true, None),
            &MenuItem::with_id(ID_CALENDAR, "打开日历弹窗", true, None),
            &MenuItem::with_id(ID_SNIP, "截屏", true, None),
            &MenuItem::with_id(ID_PIN, "剪贴板贴图", true, None),
            &MenuItem::with_id(ID_TOPMOST_PICK, "点选窗口置顶", true, None),
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(ID_CLEAN, "一键清理内存", true, None),
            &float_mem_item,
            &taskbar_mon_item,
            &crypto_item,
            &MenuItem::with_id(ID_FLUSH, "刷新 DNS 缓存", true, None),
            &autostart_item,
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(ID_QUIT, "退出", true, None),
        ])
        .ok()?;

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("WinBox 系统小工具箱")
            .with_icon(icon())
            .with_menu_on_left_click(false)
            .build()
            .ok()?;

        Some(Self {
            _icon: tray,
            autostart_item,
            float_mem_item,
            taskbar_mon_item,
            crypto_item,
        })
    }
}
