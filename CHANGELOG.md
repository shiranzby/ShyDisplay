# Changelog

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
