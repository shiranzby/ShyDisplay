# Changelog

## 1.2.1 · 2026-12-25

专项修复 **Windows 10 Build 19045 迁移实机「内存资源不足（`0x80070008`）」/ 恢复死锁** 与 **云母/亚克力滚动区玻璃文字渗出残影**：

- **Windows 10 多屏覆盖黑窗与 `0x80070008` 修复**：
  - 将跨越负坐标多屏的巨型单窗 + `SetWindowRgn` 重构为按选定显示器逐屏创建的独立矩形黑窗（`overlays: Vec<HWND>`），同步更新 `desktop_mouse` 命中检测同时兼容矩形窗与自定义 Region。
  - 修正 Win32 初始化时序为先 `SetLayeredWindowAttributes` 再 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`，必要时借助 `DWMWA_CLOAK` 隐藏实例化后重试且不泄露黑帧；纯本地桌面遇驱动不支持时平滑降级放行黑窗，并在 `WTS_REMOTE_CONNECT` 与周期巡检 `remote_active()`（覆盖 RDP/RustDesk/ToDesk/UU）检测到远控接入时自动亮屏，远控已激活时严格 fail-closed。
- **60 字节 `recovery.json` 回滚与 `recovery_failed` 死循环修复**：
  - 修复 `Engine::dark` 在 `present(true, hide)` 失败、展示前取消或展示后扫描/校验失败时遗留早期空条目 `recovery.json (60 B)` 锁死全部亮度/熄屏通道的问题（完整保留既有二次硬件基线落盘失败恢复契约）。
  - 新增 `toggle_should_restore` 统一 6 处用户入口，处于 `recovery_failed` 状态点击恢复/触发热键时一律派发 `Operation::Light` 重试恢复，彻底打破死循环，并补齐托盘双语提示一致性。
  - 将启动 `hardware` 工作线程延后至进入 `GetMessageW` 消息循环之前，消除冷启动 5 秒启动恢复超时竞态。
- **云母 / 亚克力透底模式滚动文字防残影**：
  - 修复 `DrawThemeTextEx(DTT_COMPOSITED)` 在带 `OffsetViewportOrgEx` 的双缓冲 DIB 上绕过 `IntersectClipRect` 导致贴近视口底边/顶边的标题文字（如「空闲压暗」）渗出到状态栏分隔线下方并在滚动后滞留的问题：贴近或跨过裁剪框的玻璃文字改由零初始化 32 位 DIB + `GdiAlphaBlend(AC_SRC_ALPHA)` 按精确交集裁剪合成。
- **质量验证**：
  - 全部 **342 项** Rust 单测/集成测试（含早期日志回滚、`recovery_failed` 恢复分发及像素级玻璃文字防渗出回归单测）、`clippy --all-targets --all-features -- -D warnings` 与三套离线回放/传输/应用规则模拟全部通过。

## 1.2.0 · 2026-12-24

聚焦 **托盘浮层高阶控制升级、一键 HDR 实时开关** 与 **内置屏 WMI / 熄屏唤醒稳定性加固**：

- **托盘浮层全新布局与逐屏内联属性子页**：
  - 托盘快捷条升级为四按钮等宽布局（**`高级属性 / SDR / HDR / 极暗`**），全量可开关按钮（`联动 / HDR / 极暗 / 自动化 / 模拟熄屏 / 深色模式`）激活时呈现清晰 Accent 填充态。
  - 每台显示器行右侧新增独立属性入口（滑块与箭头矢量图标），点击直接原地切换至该屏的内联子页：免弹窗直接调节 **对比度（`0x12`）、音量（`0x62`）**、带 5 秒二次确认保护的 **输入源（`0x60`）** 胶囊按钮，以及逐屏 **HDR 开关、SDR 白级、刷新 / 恢复与完整属性跳转**。
  - 启动与显示刷新后自动后台静默预读外接屏 VCP 能力并写入按设备归一化的会话缓存，进入托盘子页几乎零等待；同时确保拓扑变化、写入失败与恢复记录变动时严格校验与失效旧缓存，避免跨屏串包或读数陈旧。
- **全局与逐屏实时 HDR 开关**：
  - 接入 Windows 11 24H2 `SET_HDR_STATE` 与旧版回退路径，支持托盘全局一键切换与子页逐屏切换 HDR。
  - 增加自有 HDR 切换防抖窗口（覆盖排队与完成后稳定期）、逐屏拓扑实时重验、`--restrict-id` 通道身份隔离、代际取消检查，以及未恢复 SDR 白级记录保护（防止关闭 HDR 阻断 SDR 原值恢复）。
- **内置屏 WMI 枚举超时、唤醒恢复与托盘繁忙态体验修复**：
  - **WMI 容错与自动重连**：将单次 500 ms 枚举升级为 4000 ms 总预算（首次上限 2000 ms、250 ms 分步轮询并按剩余时间裁剪 `Next` 等待）、容忍 `WBEM_S_TIMEDOUT (0x40004)`，遇到失效代理、RPC 临时错误或方法准备失败时自动释放旧代理并重连，同时响应命令代际取消且失败时保留已读取亮度并置空失效绑定。
  - **熄屏亮屏与系统唤醒快照刷新**：监听 `GUID_SESSION_DISPLAY_STATUS` 显示电源状态通知，仅在显示器从关闭或压暗切回点亮（`0/2 -> 1`）以及系统唤醒、模拟/物理恢复完成时递增快照版本并刷新显示列表，避免 Windows `SC_MONITORPOWER` 熄屏瞬间误扫与睡眠前旧快照覆盖。
  - **繁忙态托盘缓存与滑块防漂移**：亮度同步、属性读写或恢复阶段打开托盘浮层保留已缓存显示器列表（不再空白），非可调光阶段被拒绝的滑块操作即时回弹至已确认值并提示状态。
  - **首次熄屏引导持久化修复**：修复首次点击「不再提示」后因提前同步 `saved` 导致配置未落盘、重启再次弹出的问题。
- **质量验证**：
  - 全部 **339 项** Rust 单测/集成测试、`clippy --all-targets --all-features -- -D warnings`、离线回放与本机 CLI（18/18）、真机只读 WMI 探针以及独立跨模型代码复审全部通过。

## 1.1.0 · 2026-12-10

全面升级 **Windows 11 Fluent 2（WinUI 3）** 视觉材质、侧栏架构、HDR 调光适配与高频交互体验：

- **纯 Windows 11 Fluent 2 视觉体系与窗口背景材质**：
  - 统一保留 **Windows 11 Fluent** 风格并移除旧经典风格切换项（旧配置自动向下兼容归一化），避免双套皮肤割裂。
  - 新增设置面板 **纯色 / 亚克力（Acrylic）/ 云母（Mica，默认）/ 云母 Alt（Mica Alt）** 四种窗口材质切换：接入 Windows 11 原生 `DWMWA_SYSTEMBACKDROP_TYPE` 与 `DwmExtendFrameIntoClientArea` 透底合成，右侧内容画布与卡片层同步透明叠加并统一改用 `DrawThemeTextEx(DTT_COMPOSITED)` 清晰绘制文字，支持免重启实时切换。
  - 重制 Windows 11 风格 6 齿平滑设置齿轮图标，并新增按任务栏浅/深色自动适配的高对比度 **品牌图标 / 亮度图标**（支持多 DPI 与系统主题变化实时刷新）。
- **全新 6 + 1 侧栏导航与全部二级弹窗 WinUI 3 统一**：
  - 左侧 `NavigationView` 重组为 **`概览 / 显示器 / 一键熄屏 / 快捷键与触发 / 自动化 / 外观与托盘`** 六大业务页 + 底部固定 **`系统设置`**，按需显隐相关高级项（条件展开），大幅降低单页信息密度。
  - 全部 11 个二级设置与硬件编辑器弹窗（亮度预设、自动化规则、应用亮度规则、显示器设置、SDR 白级、VCP 画质、VCP/预设快捷键、逐屏诊断、Twinkle Tray 导入、显示器选择与关于窗口）全面统一至 WinUI 3 Fluent 2 控件体系，补齐 DPI 自适应、MCCS 标准输入源名称与交互式 SDR 白级滑块。
- **HDR 显示器深度适配与稳定性提升**：
  - 默认开启 **HDR 自动路由至 SDR 白级**（`hdr_auto_sdr`），提供逐屏三态模式选择（自动 / 强制 SDR 白级 / 强制硬件亮度），自动模式在非 HDR 或不支持时安全回退硬件通道，显式 SDR 模式保持 fail-closed 保护。
  - 接入 Windows 11 24H2 `GET_ADVANCED_COLOR_INFO_2` / `SET_HDR_STATE` API（保留旧系统回退），支持量化回读容差、自有 HDR 切换防抖窗口、HDR 退出后自动重扫 DDC、定时规则 `@all` / `hdr:` 目标及本地化 nit 读数展示。
- **高频交互、性能缓存与安全引导优化**：
  - **托盘滚轮实时 Fluent 2 亮度提示（OSD）**：滚动托盘图标调光时不再等待硬件写完才弹窗，而是实时以圆角卡片 + 渐变进度条反馈目标亮度并平滑淡出。
  - **VCP 高级属性会话缓存**：首次读取显示器 DDC/CI 能力与数值后自动缓存在内存，再次打开「画质 / VCP」几乎零等待（`0 ms` 命中缓存），点击「刷新」可按需重新读取。
  - **首次一键熄屏防误触引导**：首次通过按钮、热键或托盘触发「模拟熄屏」或「物理熄屏」前，弹出 Fluent 2 引导对话框清晰告知当前唤醒热键与退出方式，防止首次误触找不到恢复方法。
  - **托盘浮层弹出动效与焦点细节**：升级为更贴近 Windows 11 原生的平滑上滑 + 淡入过渡（26 dp / 220 ms 四次缓出），并修复「联动」与底部按钮聚焦时底部强调色边框缺失的问题。
  - **默认热键与安全策略**：模拟熄屏默认热键调整为 **`Ctrl + Alt + S`**，物理熄屏默认热键调整为 **`Ctrl + Alt + D`**，两者均默认启用 **双击触发**（兼容旧配置且防冲突）；默认「写入完成即撤窗」与「同时压暗内置屏」保持开箱即用。
- **关键缺陷修复与质量验证**：
  - 修复隐藏 `EDIT` 控件在跨页更新文本时因 `WM_SETREDRAW(1)` 导致的幽灵控件穿透显示问题，以及模态弹窗关闭后父窗口未正确恢复焦点与重绘的问题；同步加固发布构建脚本的 `artifacts/` Medium-IL 权限标记，防止沙箱 Low-IL 继承导致保存设置/写入自启报 `0x80070005`。
  - 全部 **317 项** Rust 单测/集成测试、`clippy --all-targets --all-features -- -D warnings`、离线回放（18/18）、本机传输、应用规则模拟及隔离桌面浅/深色 UI 回归检查全部通过。

## 1.0.0 · 2026-12-05

正式定名 **ShyDisplay**（仓库 `shiranzby/ShyDisplay`，默认配置目录 `%APPDATA%\ShyDisplay\`）的首个全功能正式版本，定位为轻量原生 Windows 多显示器管理与控制中心，完整融合一键熄屏守护与多屏显示控制：

- **界面与交互（WinUI 3 Fluent 2 主题与抗锯齿矢量图标）**：
  - 按 Windows 11 / WinUI 3 标准打造 **Windows 11 Fluent** 与 **经典** 双界面风格：左侧响应式 `NavigationView`（含 `3 dp` 竖向 Accent 指示条与底部固定「设置」）、左上角圆角抬升内容画布、自动跟随 Windows 系统主题色（带 WCAG 对比度保护）、顶部与托盘深浅模式快捷切换。
  - 全套原生 WinUI 3 控件质感：实心圆环留白单选框（Donut Radio）、悬停缩放/按压拉伸开关与滑块、底部聚焦 Accent 下划线输入框、`ControlElevationBorderBrush` 立体微描边按钮、右侧纤细圆角滚动条与 Windows 11 Quick Settings 风格分层托盘浮层（含亮度滑块太阳图标、状态高亮磁贴与带立体边框的底部快捷按钮栏）。
  - 全面消除图标锯齿：全量替换为 GDI+ 高质量抗锯齿圆头矢量图标（含标题栏品牌标、窗口 `— □ ×`、5 个导航图标、17 个分区语义图标、太阳/月亮/链接与复选框勾号），并以 8× 超采样重新生成 9 档分辨率 `icon.ico`。
  - 全链路零闪烁与精细排版：主面板非聚焦输入框同步离屏合成、视口与脏区裁剪、局部滑块更新（托盘拖动期间设置面板外部 0 像素闪烁）、托盘 `DWMWA_CLOAK` 首帧防白闪、点击控件后滚动零回弹、全页面右侧 `176 dp` 统一等宽对齐，并支持简体中文 / English 免重启实时切换。
- **多屏显示与高级控制**：
  - 托盘浮层支持三屏及以上同步调光、亮度联动、可选内联快捷控制条（`画质 / VCP`、`SDR 白级`、`软件压暗`）与内置四档默认预设（`夜间 20% / 50% / 75% / 白天 100%`）。
  - 支持自定义主亮度滑块 VCP 码（`DXVA2 / 0x10 / 0x13 / 0x6B / 0x12 / 自定义安全 VCP 码`）、DDC/CI 对比度/音量/输入源/自定义 VCP、HDR 下 SDR 白级（80–480 nit，4 nit 步进，支持替换主滑块）及逐屏校准曲线。
  - 补齐实验特性：**Gamma 软件压暗**（0–85%，15% 安全底线 + `gamma-recovery.json` 恢复）、**环境光自动调光**（Windows `ISensorManager` COM / Yocto-Light HTTP，平滑+滞回+10 分钟手动让步）与 **局域网 `--UDP` 远程控制服务**（兼容 Twinkle Tray JSON 协议，LAN 强制密钥鉴权）。
- **自动化、迁移与运维**：
  - 完整定时/时段/日照规则、时点间平滑渐变、前台应用亮度规则、空闲压暗与多动作序列。
  - 兼容本机 CLI（`--List / --Set / --Offset / --VCP / --UseTime`）、Twinkle Tray 配置逐屏映射导入与只读逐屏能力诊断导出（UU 私有 IPC 永久禁用）。
  - 新增**静默自动更新可选项**（默认关闭）：仅允许官方 GitHub Releases HTTPS 域名与重定向白名单，强制 SHA-256 校验，亮屏无恢复任务时原子替换重启，失败自动回滚并清理 `.old` 备份。
  - 新增**隐藏设置窗闲置自动释放与按需重建**（默认开启）：隐藏至托盘闲置 3 分钟后自动销毁设置窗并释放 GDI+ / 控件 / USER 对象（USER 对象下降约 70%），再次打开按需秒级重建并恢复上次页面。
- **质量与验证**：285 项 Rust 单测与严格 Clippy 零告警，离线模拟、静默更新回滚、闲置释放重建、滚动/等宽、托盘首帧与本机 CLI 回放验收全通过。

## 0.4.0 · 2026-11-04

- 逐屏保存熄屏范围，黑窗、背光和 HDR 一起限定；断连不回退至其它屏幕，恢复按原始记录进行。
- 全局／桌面两套独立键盘或鼠标热键与单双击开关，支持中键、侧键及修饰键。
- 桌面空白改用 MSAA 单点命中，容许侧键自然小位移；酷呆接管或未知桌面继续暂停。
- 黑屏状态可用同一桌面手势亮屏，只接受实际黑窗区域，拒绝未选屏和区域空隙。
- 内外屏背光开关合并为一行，部分屏幕熄屏时保留指针。
- 修复 HDR 重试依赖、资源重绑、WMI 投影空路径和可选返回参数引起的恢复问题；保留持久化基线、精确回读与写入 ACK。
- “关于”显示当前版本、作者 shiranzby 和可打开的仓库地址；统一 EXE 元数据。
- 添加与 Twinkle Tray 的完整比较和扩展路线图；规划能力与当前功能分开说明。

## 0.3.0

- Add write-ack presentation for normal Ready recovery.
- Restore the overlay and cursor as soon as all requested writes succeed while exact read-back continues.
- Keep HDR as a barrier and retain recovery records for failed or superseded devices.
- Merge startup settings into “launch silently at login”.
- Add light/dark/system themes, silent About window, hidden scrollbar and resize repaint fixes.

## 0.2.0

- Complete Rust/Win32 reconstruction of the screen-off utility.
- Parallelize independent DDC/WMI hardware lanes.
- Add durable per-device recovery records, generation cancellation and precise read-back.
- Add Fluent settings UI, scheduling and theme support.

## 0.1.0

- First Rust implementation based on the original screen-off workflow.
