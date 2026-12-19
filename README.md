# WinBox

极简单文件绿色 Windows 11 系统小工具箱：内存清理、DNS 测速/切换、农历日历、右键菜单管理、数字货币行情、截屏贴图与快速启动。

![WinBox 主界面](assets/preview.png)

## 构建

```
cargo build --release
```

产物：`target/release/winbox.exe`，单文件绿色，无需安装。

## 同目录可选配置

| 文件 | 作用 |
| --- | --- |
| `dns.json` | 自定义 DNS 列表，格式见仓库内 `dns.json`。`primary` 为空字符串表示“自动获取 (DHCP)”。 |
| `holidays.json` | 放假与调休数据，格式见 `holidays.example.json`：`off` 为放假日（红色“休”角标），`work` 为调休上班日（绿色“班”角标）。 |

`holidays.json` 不存在时，程序仅按法定节日（元旦、除夕至正月初三、清明、劳动节、端午、中秋、国庆）推算角标，**不含**每年国务院发布的调休安排；需要准确调休请自行填写该文件。

## 权限

- 普通内存清理、右键菜单管理、开机自启：普通权限即可（右键菜单只写 `HKCU`，随时可逆）。
- 深度内存清理（清空 Standby / Modified 列表）、切换网卡 DNS：需要管理员权限。未提权时相应按钮会禁用或提示，可点击标题栏右侧「以管理员身份重启」。

## 实现要点

- GUI：`eframe`/`egui`（glow 后端），启动时加载系统自带 `msyh.ttc` / `simhei.ttf`，不内嵌字体。
- 托盘：`tray-icon`，左键切换主窗口显示/隐藏，右键菜单含清理内存、刷新 DNS 缓存、打开主界面、开机自启、退出；关闭窗口缩回托盘而非退出。
- 内存：`GlobalMemoryStatusEx` + `EmptyWorkingSet`；深度清理经 `ntdll!NtSetSystemInformation(SystemMemoryListInformation)`。
- DNS：`GetAdaptersAddresses` 枚举网卡，标准库 `UdpSocket` 自行构造 DNS A 查询包测 RTT（后台线程并发），切换与刷新走 `netsh` / `ipconfig`，均带 `CREATE_NO_WINDOW`。
- 日历：农历用 `chinese-lunisolar-calendar`，二十四节气用 Meeus 低精度太阳视黄经公式按日计算，无需节气表。
