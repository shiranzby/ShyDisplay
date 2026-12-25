# ShyDisplay

**A lightweight, native Windows display management utility for multi-monitor brightness, power control, HDR, and automation.**

**ShyDisplay（Shy 显示管家 / 多屏控制中心）** 使用 **Rust 与原生 Win32 / GDI+ / DWM** 编写：单文件 **~2.50 MB**、冷启动约 **114 ms**、静默常驻约 **2.2 MB** 私有内存。整合多屏独立/联动调光、HDR 自动 SDR 白级适配、DDC/CI VCP 缓存调参、定时/日照/应用自动化、局域网 UDP 与本机 CLI，并内建双轨一键熄屏与原值恢复保护。

[下载 v1.2.1](https://github.com/shiranzby/ShyDisplay/releases/tag/v1.2.1) · [更新记录](CHANGELOG.md) · [代码架构](docs/ARCHITECTURE.md) · [显示管理设计](docs/DISPLAY_CONTROL_DESIGN.md) · [验证与性能口径](docs/VALIDATION.md)

---

## 界面预览（v1.2.1 · WinUI 3 Fluent 2 浅色 / 深色）

全面采用 **Windows 11 Fluent 2（贴近 WinUI 3）** 视觉规范，支持 **纯色 / 亚克力 / 云母 / 云母 Alt** 四种 DWM 窗口材质与浅色 / 深色 / 跟随系统三主题（自动跟随 Windows 系统主题色并内置对比度保护），侧栏按 **6 + 1** 清晰分组，并在设置页顶部与托盘浮层均提供深浅模式一键切换（支持简体中文 / English 免重启实时切换）。

### 设置主面板（WinUI 3 6+1 侧栏 NavigationView + DWM 透底分层画布）

<table>
  <tr><th width="50%">概览 · 浅色</th><th width="50%">概览 · 深色</th></tr>
  <tr>
    <td><img src="docs/images/settings-v1.1-light.png" alt="ShyDisplay v1.1.0 浅色概览面板" width="100%"></td>
    <td><img src="docs/images/settings-v1.1-dark.png" alt="ShyDisplay v1.1.0 深色概览面板" width="100%"></td>
  </tr>
  <tr><th width="50%">外观与托盘（云母 / 亚克力 / 云母 Alt / 纯色）· 浅色</th><th width="50%">外观与托盘（云母 / 亚克力 / 云母 Alt / 纯色）· 深色</th></tr>
  <tr>
    <td><img src="docs/images/appearance-v1.1-light.png" alt="ShyDisplay v1.1.0 浅色外观与托盘设置" width="100%"></td>
    <td><img src="docs/images/appearance-v1.1-dark.png" alt="ShyDisplay v1.1.0 深色外观与托盘设置" width="100%"></td>
  </tr>
</table>

### 托盘快捷浮层（四键快捷条 + 一键 HDR + 逐屏内联 VCP / 输入源子页）

<table>
  <tr><th width="50%">托盘主视图 · 浅色</th><th width="50%">托盘主视图 · 深色</th></tr>
  <tr>
    <td align="center"><img src="docs/images/tray-v1.2-light.png" alt="ShyDisplay v1.2.0 浅色托盘主视图" width="76%"></td>
    <td align="center"><img src="docs/images/tray-v1.2-dark.png" alt="ShyDisplay v1.2.0 深色托盘主视图" width="76%"></td>
  </tr>
  <tr><th width="50%">逐屏内联子页（对比度 / 音量 / 输入源 / HDR）· 浅色</th><th width="50%">逐屏内联子页（对比度 / 音量 / 输入源 / HDR）· 深色</th></tr>
  <tr>
    <td align="center"><img src="docs/images/tray-detail-v1.2-light.png" alt="ShyDisplay v1.2.0 浅色托盘逐屏子页" width="76%"></td>
    <td align="center"><img src="docs/images/tray-detail-v1.2-dark.png" alt="ShyDisplay v1.2.0 深色托盘逐屏子页" width="76%"></td>
  </tr>
</table>

---

## 核心特性

### 1. 极致原生与低资源占用
- **Rust + windows-rs + 原生 Win32 API**：零 Electron / Chromium / WebView2 / .NET / Python 运行时依赖，单个绿色可执行文件（约 **2.50 MB**）开箱即用。
- **WinUI 3 Fluent 2 与原生 DWM 材质**：全面支持 Windows 11 原生 **云母（Mica）/ 亚克力（Acrylic）/ 云母 Alt（Mica Alt）/ 纯色** 透底背景材质、离屏单缓冲零闪烁合成、任务栏浅深色自适应托盘图标与平滑上滑淡入托盘浮层。
- **隐藏后自动释放面板资源（默认开启）**：设置窗口隐藏至托盘闲置 **3 分钟** 后自动销毁窗口并释放 GDI+ / 控件 / USER 对象（实测 USER 对象即时下降约 **70%**），再次打开时按需秒级重建并恢复上次停留页面。

### 2. 双轨一键熄屏与高可靠恢复保护
- **模拟熄屏（默认 `Ctrl + Alt + S` 双击）**：黑窗覆盖所选屏幕并保留桌面窗口布局，通过 **DDC/CI**（外接屏）与 **WMI**（内置屏，默认同时压暗）异屏并行压暗背光，支持点击穿透、屏幕捕获排除（远控友好）、多种光标策略与临时关闭 HDR。
- **物理熄屏（默认 `Ctrl + Alt + D` 双击）**：独立选屏与热键，支持 Windows 休眠全部显示器及兼容外接屏的 DDC/CI `0xD6` 电源/待机控制；首次触发模拟或物理熄屏时自动弹出 Fluent 2 安全引导，明确提示亮屏热键与恢复方式。
- **原值持久化与断电恢复**：任何硬件修改（背光、HDR、VCP、SDR 白级、Gamma 曲线）前均先原子持久化原始基线；默认写入完成即撤窗、后台精确回读确认；异常重启或显示器掉线重连后按完整 PnP/WMI 设备身份精确恢复，不串台、不回退误控其它屏幕。

### 3. 全功能多屏显示管理与自动化
- **多屏日常调光、校准与实时 OSD**：逐屏滑块、亮度联动、逐屏重命名/排序/隐藏、多点校准曲线、自定义主亮度 VCP 码（`DXVA2 / 0x10 / 0x13 / 0x6B / 0x12 / 自定义安全 VCP 码`）、Windows 屏幕编号识别；托盘滚轮调光时支持 **Fluent 2 实时亮度 OSD 提示**。
- **HDR 一键开关与逐屏内联 VCP 子页**：支持托盘全局与逐屏一键实时切换 Windows HDR，默认开启 **HDR 自动 SDR 白级路由**（`80–480 nit`，4 nit 步进，逐屏可选自动 / 强制 SDR / 强制硬件）；每屏右侧入口可直接在托盘内联调节对比度（`0x12`）、音量（`0x62`）与带二次确认防误触的输入源（`0x60`），并配合后台静默 VCP 预读与会话缓存实现秒开。
- **内置预设与自动化引擎**：预置 **`夜间（20%）`、`50%`、`75%`、`白天（100%）`** 四档开箱即用预设（支持全部屏幕与逐屏覆写 + Windows 深浅模式联动）；支持固定时间/时段、日出日落经纬度计算、时点间平滑渐变、前台应用亮度规则、空闲自动压暗（全屏/媒体播放自动暂停）以及开机/唤醒/重连自动恢复亮度。
- **触发方式与远程/脚本接口**：全局热键、桌面空白键鼠热键（含单双击、酷呆桌面避让）、托盘图标滚轮调光、调光档位/预设/VCP 快捷键；兼容 Twinkle Tray 本机 CLI（`--List`、`--MonitorNum`、`--MonitorID`、`--Set`、`--Offset`、`--VCP`、`--UseTime`）与局域网 **`--UDP` / `--UDP=<port>`** JSON 远程控制服务（LAN 模式强制非空密钥与常量时间鉴权）。
- **实验功能**：
  - **Gamma 软件压暗**：支持低于硬件 `0%` 继续软件压暗（`0–85%`），强制保留最低 `15%` 可读安全底线，持久化 `gamma-recovery.json` 并在关闭/退出时自动还原。
  - **环境光自动调光**：支持 Windows 内置环境光传感器（`ISensorManager` COM）与局域网 Yocto-Light VirtualHub HTTP/JSON，内置感知照度曲线、3 点平滑、滞回死区与手动调光 10 分钟让步。
- **迁移、诊断与安全更新**：
  - 支持一键预览并逐屏映射导入 Twinkle Tray 配置（`settings.json` + `known-displays.json`）。
  - 内置只读「逐屏能力诊断」与 JSON 导出（UU 私有 IPC 探测永久禁用）。
  - 支持正式版/预览版更新通道检查，并提供**可选「静默自动更新」**（默认关闭）：开启后仅从官方 GitHub Releases HTTPS 地址下载，强制校验 **SHA-256**（每跳重定向域名均白名单验证），通过后原子替换 EXE 并自动清理 `.old` 备份，失败自动回滚。

---

## 资源占用与 Twinkle Tray 优劣势对比

> 以下资源数据均为 **同机、同一时刻** 对本机运行中的 **Twinkle Tray `v1.17.2.0`** 与 **ShyDisplay** 的只读实测快照及隔离非活动桌面多情景压测结果。

### 1. 同机常驻资源实测对比

| 对比维度 | Twinkle Tray `v1.17.2.0`（Electron） | ShyDisplay `v1.2.1`（Rust + Win32） | 差异 / 倍率 |
| --- | ---: | ---: | --- |
| **磁盘占用 / 文件数** | **297.00 MB**（304 文件，另含 AppData 6.73 MB） | **~2.50 MB**（单文件绿色 EXE，1 文件） | 体积小约 **122 倍** |
| **常驻进程数** | **5 个**（主进程 + GPU + 网络 + 2 渲染/后台） | **1 个** | 少 **5 倍** |
| **总线程数** | **159** | **8** | 少约 **20 倍** |
| **内核句柄数（Handles）** | **2,925** | **154–284** | 少 **10–19 倍** |
| **私有提交内存（Private Commit）** | **349.02 MB**（峰值累计 435.78 MB） | **2.18–4.65 MB**（峰值 5.20 MB） | 省 **75–160 倍（>98%）** |
| **瞬时物理工作集（Working Set）** | 32.65 MB*（久置后被 Windows 换出至页面文件） | 12.20–25.34 MB（含系统共享 DLL） | 见下方说明 |
| **活跃峰值工作集（Peak WS）** | **单进程高达 219.85 MB**（5 进程峰值和 865.59 MB） | **12.20–26.61 MB** | 活跃期低约一个数量级 |
| **冷启动就绪耗时** | ~1,000–3,000 ms（拉起 Chromium 多进程） | **114.4 ms** | 启动快 **10 倍以上** |

*\*注：Electron 应用长时间后台闲置时，Windows 会把未访问的私有内存换出到 `pagefile.sys`，使瞬时工作集看似缩小，但 **Private Commit（349 MB）** 与呼出界面时的 **Peak WS（单进程 158–220 MB）** 反映了真实内存开销。*

### 2. `ShyDisplay` 分情景实测（三屏隔离环境）

| 使用情景 | Private Commit | Working Set | Handles | GDI | USER | 说明 |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **开机静默驻留托盘（未开窗）** | **2.18 MB** | **12.20 MB** | 154 | 10 | 7 | 冷启动就绪 **114.4 ms** |
| **呼出托盘亮度浮层** | **2.59 MB** | **14.18 MB** | 164 | 29 | 29 | 仅增加 `+0.41 MB` |
| **打开设置面板并遍历 5 页** | **6.14–11.72 MB** | **31.18–39.59 MB** | 416–500 | 108–125 | 184–220 | 连续开关窗 30 次零泄漏 |
| **隐藏闲置 3 分钟自动释放后** | **5.92 MB** | **31.16 MB** | 410 | **79**（↓25） | **54**（↓130 / **-70.7%**） | 再次打开按需秒级重建并恢复原页 |
| **全实验服务开启驻留（UDP+Gamma+ALS）** | **2.21 MB** | **12.23 MB** | 154 | 10 | 7 | 多服务常驻几乎零额外内存 |

### 3. 客观优劣势总结

| 维度 | `ShyDisplay` 优势 | `Twinkle Tray` 优势 |
| --- | --- | --- |
| **资源与续航** | 单文件 ~2.50 MB、无 GPU 进程、2–6 MB 级私有内存、114 ms 瞬启、隐藏闲置自动释放界面对象，对轻薄本与长期驻留极其友好。 | — |
| **熄屏与安全恢复** | 独有「模拟黑窗 + 背光压暗 + 光标/远控保护 + 物理熄屏」双轨设计；DDC/WMI/HDR/VCP/SDR/Gamma 全链路持久化原值与精确回读。 | — |
| **多屏并发与身份隔离** | 按完整 PnP/WMI 设备身份区分同名/同型号多屏，不同屏幕并行调光、同屏有序，断连不串台。 | — |
| **硬件兼容样本** | 已覆盖标准 DDC/CI、WMI、HDR SDR、自定义 VCP、Gamma 与 ALS，但 Studio Display USB 及小众固件实机样本仍在持续扩充。 | 开源多年且拥有庞大的全球社区用户基数，针对各类怪异 DDC/CI 固件与老旧显卡驱动的实机兼容反馈更丰富。 |
| **多语言与分发渠道** | 当前支持简体中文 / English 双语与 GitHub Releases 直链（支持可选 SHA-256 校验静默自动更新）。 | 提供 30+ 社区翻译语言，并已上架 Microsoft Store 与 Winget 官方仓库。 |
| **动效复杂度** | 原生 Win32 + GDI+/Direct2D 零闪烁绘制，响应直接跟手；复杂非线性过渡动画定制成本高于 Web CSS。 | 基于 Chromium/HTML/CSS，自带丰富的网页级过渡动效与样式灵活性（以更高内存和进程开销为代价）。 |

---

## 下载与使用

1. 前往 [GitHub Releases](https://github.com/shiranzby/ShyDisplay/releases/tag/v1.2.1) 下载 **`ShyDisplay-v1.2.1-windows-x64.exe`**（面向 Windows 10 / 11 x64）。
2. （推荐）使用同页发布的 `.sha256` / `SHA256SUMS.txt` 核验文件完整性：
   ```powershell
   Get-FileHash .\ShyDisplay-v1.2.1-windows-x64.exe -Algorithm SHA256
   ```
3. 直接双击运行即可打开设置面板；左键托盘图标呼出快速亮度与预设浮层，右键托盘图标访问菜单与退出。
4. 如需登录后静默常驻托盘，在「系统设置 → 启动与后台」开启 **开机静默启动**；也可命令行静默启动：
   ```powershell
   .\ShyDisplay-v1.2.1-windows-x64.exe --silent
   ```

### 常用命令行与远程控制

```powershell
# 查看当前显示器与亮度列表（兼容 Twinkle Tray CLI）
.\ShyDisplay-v1.2.1-windows-x64.exe --List

# 设置 2 号屏幕亮度为 35% / 相对调整 -10%
.\ShyDisplay-v1.2.1-windows-x64.exe --MonitorNum=2 --Set=35
.\ShyDisplay-v1.2.1-windows-x64.exe --MonitorNum=2 --Offset=-10

# 立即触发当前时段亮度规则
.\ShyDisplay-v1.2.1-windows-x64.exe --UseTime

# 启动时临时启用 UDP 远程控制服务（默认 14715，或指定端口）
.\ShyDisplay-v1.2.1-windows-x64.exe --UDP=14715

# 使用独立配置目录运行（须为绝对路径）
.\ShyDisplay-v1.2.1-windows-x64.exe --data-dir "C:\ShyDisplayProfile"
```

### 数据目录与恢复记录

默认配置目录为 `%APPDATA%\ShyDisplay\`：

| 文件 | 用途 |
| --- | --- |
| `settings.json` | 全部界面、热键、显示器、UDP、Gamma、ALS、更新与面板释放偏好 |
| `brightness-presets.json` | 亮度预设（首次自动预置 `夜间 / 50% / 75% / 白天`） |
| `automation-rules.json` / `app-profiles.json` | 定时/日照自动化规则与前台应用亮度规则 |
| `recovery.json` / `sdr-recovery.json` / `gamma-recovery.json` | 硬件修改前的原值恢复日志，成功恢复后自动清除（请勿在未恢复时手动删除） |

---

## 本地构建与离线验证

开发环境需要 Windows 10/11、Rust 稳定版（`x86_64-pc-windows-msvc`）及 Visual Studio C++ Build Tools。

```powershell
# 统一构建（依次执行 fmt、clippy -D warnings、342 项单测、release 编译并自动设置 Medium-IL）
.\build.bat
```

运行无窗口离线模拟与本机 CLI 回放（不接触真实显示器，不修改日用配置）：

```powershell
python -X utf8 checks/verify_replays.py artifacts/sog.exe --with-local-cli
python -X utf8 checks/verify_local_transport.py artifacts/sog.exe
python -X utf8 checks/verify_profile_simulation.py artifacts/sog.exe
```

---

## 常见问题

- **外接显示器亮度无明显变化？** 请先在显示器 OSD 菜单中开启 **DDC/CI**；部分特殊固件显示器可在「显示器 → 显示器设置 → 亮度接口」切换 `0x10 / 0x13 / 0x6B / 0x12` 或自定义 VCP 码。
- **关闭设置窗口后程序仍在运行？** 默认关闭动作为「隐藏到托盘」（且默认闲置 3 分钟后自动释放面板资源）；如需点击关闭即退出，可在「系统设置 → 启动与后台」修改。
- **静默自动更新安全吗？** 该选项默认关闭；开启后仅连接官方 `shiranzby/ShyDisplay` GitHub Releases HTTPS 域名，每跳重定向均校验域名白名单，强制验证官方 `.sha256` / `SHA256SUMS.txt` 一致后才执行原子替换，且仅在屏幕处于亮屏无未决恢复记录时重启。
- **修改热键提示已被占用？** 该组合键已被系统或其它软件注册，请更换其它组合键，或按 `Esc` 取消录入。

---

## 版本历史

| 版本 | 里程碑摘要 |
| --- | --- |
| **`v1.2.1`** | 修复 Windows 10 Build 19045 跨负坐标多屏黑窗 `SetWindowDisplayAffinity` `0x80070008`（改为逐屏独立矩形黑窗 + 分层先初始化 + 本地降级/远控强保护）、早期 60 B `recovery.json` 失败未回滚、`recovery_failed` 恢复死循环、冷启动恢复超时竞态，以及云母/亚克力透底模式滚动文字渗出残影。 |
| `v1.2.0` | 托盘四键快捷条（`高级属性 / SDR / HDR / 极暗`）与全开关 Accent 激活态、逐屏内联 VCP/输入源/HDR 子页与后台 VCP 静默预读、全局与逐屏一键实时 HDR 开关、内置屏 WMI 分步容错与自动重连、`GUID_SESSION_DISPLAY_STATUS` 亮屏唤醒刷新、繁忙态托盘缓存与滑块即时回弹，以及首次熄屏引导持久化修复。 |
| `v1.1.0` | 纯 Windows 11 Fluent 2 视觉体系与 **云母 / 亚克力 / 云母 Alt / 纯色** 原生 DWM 透底材质切换、6+1 侧栏架构与全量 11 个二级弹窗统一、HDR 默认自动 SDR 路由与 Win11 24H2 接口适配、托盘滚轮实时 Fluent 2 OSD、VCP 会话缓存（二次打开 0 ms）、首次熄屏安全引导、Win11 托盘上滑淡入动效、自适应任务栏浅深色托盘图标，以及默认 `Ctrl + Alt + S` / `Ctrl + Alt + D` 双击触发。 |
| `v1.0.0` | 正式定名 **ShyDisplay** 的首个全功能正式版本：WinUI 3 风格左侧 `NavigationView` 与抗锯齿矢量图标体系（自动跟随系统主题色）、Quick Settings 风格零闪烁单缓冲托盘与内联快捷条、内置四档预设、自定义主亮度 VCP 码、HDR SDR 白级、自动化与前台应用规则、局域网 `--UDP`、Gamma 软件压暗、环境光调光（ALS/Yocto）、可选 SHA-256 校验静默自动更新、隐藏设置窗闲置自动释放与按需重建、中英双语、Twinkle Tray 导入与逐屏诊断。 |
| `v0.4.0` | 逐屏选择、全局/桌面双轨键鼠单双击触发、黑屏手势亮屏及 HDR/WMI 恢复修复。 |
| `v0.3.0` | 写入完成提前撤窗、后台精确回读、浅深/系统主题与开机静默启动。 |
| `v0.2.0` | 完整 Rust/Win32 重构、多屏并行 DDC/WMI 与持久化恢复日志。 |
| `v0.1.0` | 首个 Rust 一键熄屏原型实现。 |

---

## 许可与致谢

- 作者：[shiranzby](https://github.com/shiranzby)，基于 [MIT License](LICENSE) 开源。
- 第三方许可原文内置于应用「关于 → 第三方许可」及 `licenses/` 目录：[Twinkle Tray (MIT)](licenses/TwinkleTray-MIT.txt)、[SunCalc (BSD-2-Clause)](licenses/SunCalc-BSD-2-Clause.txt)。
