# Twinkle Tray 的 Rust 迁移

本次以 [Twinkle Tray v1.17.2](https://github.com/xanderfrangos/twinkle-tray/releases/tag/v1.17.2) 为行为基线。该版使用 Electron 39、React 18 和 Windows C++ 扩展。设置面板样图采用 screen-toggle 自己的布局与 Windows 11 常见控件风格。设备层优先使用已在现行 Rust 版工作的 Win32 接口。

## 固定版本与当前结果

| 项目 | 提交 |
| --- | --- |
| [Rust Anything 3.4.0](https://github.com/erkamyaman/rust-anything/tree/0b0a87bffb3768088944b74945dc8c01a583361e) | `0b0a87bffb3768088944b74945dc8c01a583361e` |
| [Twinkle Tray v1.17.2](https://github.com/xanderfrangos/twinkle-tray/tree/0ffa0ac5aa5af31affee69dd18796d6897646a07) | `0ffa0ac5aa5af31affee69dd18796d6897646a07` |
| screen-toggle v0.4.0 | `adbd518bd0fc5b07fd1e607783f59ac8f30eff6d` |

| 功能 | Rust Anything 差分 | 当前范围 |
| --- | ---: | --- |
| 亮度校准 | 910 / 910 | 正反插值、端点、重复点、错误值。独立应用回放 20 / 20，另检查原版钳制校准点造成的对象变更。 |
| CLI 参数解析 | 443 / 443 | 屏幕选项、亮度参数、参数优先顺序、大小写和 JS 数值转换。真实命令执行仍待接入。 |
| DDC/CI 能力解析 | 296 / 296 | MCCS/VCP 文本、缩短的能力字符串、重复码、嵌套选项。有一条损坏 UTF-16 键超出当前录制工具的 JSON 支持。 |
| 默认设置和旧配置升级 | 242 / 242 | 使用固定版本、可重复 UUID 和合成配置记录旧时刻、旧热键、闲置、HDR 等升级行为。生产文件保存和真实设备映射待验。 |
| 调光请求节流 | 157 / 157 | 对照受控时钟下的立即写入、待发尾值、多屏交错及通知顺序。真实设备写入与确认仍待验。 |
| 多屏联动 | 125 / 125 | 对照绝对值、偏移、零亮度、SDR 当前值及广播顺序。原版把联动首值 `0` 当成未设置，已留反例。 |
| 设备亮度写入路由 | 120 / 120 | 对照工作进程选择高层 DDC、VCP、WMI、旧 WMI 和 Studio Display 的映射及失败状态。调用已用记录器替代。 |

七个单元均通过 `gate`，合计 2293 个样本一致，并以同一组录制数据通过纯 Rust 调用回归。亮度校准验证程序完成 `app lift`，可独立运行。应用层对照验证了接管模式 0/20 回退和强制回退模式 20/20，移除回退路径后又通过 20/20。单元通过率也不能用来估计整套桌面覆盖率。

CLI、DDC 能力、设置、节流四组通过 N-API 分别测得原版吞吐的 0.39、0.49、0.19 和 0.10 倍。校准桥首次基准没有得到可比较结果。桥接测试包含 JSON 或二进制参数编解码，产品应直接连接原生 Rust 实现。完整链路的时延和内存等同设备版本对照。

## 采用 Rust Anything 的方式

[上游工作流](https://github.com/erkamyaman/rust-anything/blob/0b0a87bffb3768088944b74945dc8c01a583361e/skills/rust-anything/whole-app.md) 要求先分解入口、依赖和可观察行为，再从原版录制返回值、错误及副作用。`bridge` 给出 Rust 和运行时之间的对照入口，迁移代码由开发者编写。`record`、`diff` 和 `gate` 确认每个单元，`app replay` 分别报告一致率和回退率。所有入口具备成熟证据后再 `lift` 去掉测试时过渡依赖。

分析工具识别了 Twinkle Tray 的 Electron 外壳，并将应用大类归入 `server`。其生成入口支持 CLI、HTTP 和库。Win32 通知区、窗口焦点、混合 DPI、WMI 和显示器路径，需要原生事件轨迹以及独立的硬件验收。纯函数直接执行固定原码，C++ 插件入口用 Windows API 或已有实现重新接上，React 交互转换为原生控件行为。上游 [设计决策](https://github.com/erkamyaman/rust-anything/blob/0b0a87bffb3768088944b74945dc8c01a583361e/DECISIONS.md) 和 [案例](https://github.com/erkamyaman/rust-anything/blob/0b0a87bffb3768088944b74945dc8c01a583361e/docs/real-world.md) 提供阶段方法，特别是原版噪声和回退率的处理。

本地历史工作目录已于 2026-12-04 集中归档至 `.local/archive/parent-workspace/.local/twinkle-rust-migration/`，保存固定源码、工具原始分析、单元输入、门禁结果、迁移地图和交接清单。该目录中的 `twinkle-tray-v1.17.2/` 是固定源码及 Rust 单元迁移工作树，Git worktree 指针已随移动修复；[输入清单](TWINKLE_TRAY_MIGRATION_INPUTS.json)中的 `rust/...` 路径以这个上游工作树为根。HTML 样图另见 [screen-toggle v0.5 交互样图](screen-toggle-v0.5-样图.html)。

## 主进程调光轨迹与回退基线

[输入清单](TWINKLE_TRAY_MIGRATION_INPUTS.json)记录七组夹具、Rust 源码和门禁报告的哈希，许可证存于 [TwinkleTray-MIT.txt](../licenses/TwinkleTray-MIT.txt)。

```powershell
node checks/record_twinkle_brightness.cjs <Twinkle-Tray-源码目录> <输出-JSON>
```

记录器直接读取固定提交的 Git 对象，再执行 `updateBrightness`、`updateBrightnessThrottle`、`updateAllBrightness` 及其实际校准和规则函数。18 组场景覆盖查找、范围、零值、各设备路由、活跃 HDR、隐藏显示器、规则、延迟和尾值。记录项包括工作进程消息、托盘提示、广播、过渡取消、定时器和持久化调用。硬件和外部接口均使用确定性替身，实际磁盘持久化与工作进程内的 API 调用由对应单元验证。

原版允许以 ID 前缀选择首个匹配设备，节流队列按设备覆盖且可能重复发出首值，联动偏移中首值为 `0` 会让后续屏采用其他值。screen-toggle 接入这些功能时沿用完整 ID、按设备与属性保留尾值，以及把 `0` 作为有效联动值。复现证据见[主进程轨迹](../.local/migration-baseline-142948/upstream-main-process.json)。

[回退记录](../.local/migration-baseline-142948/receipt.json)包含 `development-build` 候选、当前工作源码和桌面稳定入口的校验值。[模拟熄亮记录](../.local/migration-baseline-142948/simulation-baseline.json)对同一候选记录了模拟黑窗／光标同次提交、写入、精确回读、原值回退与恢复记录清除。覆盖窗保持不可见，系统光标与真实设备未改动。

「设置 → 导入 Twinkle Tray」读取 `settings.json` 与可选的同目录 `known-displays.json`。预览列出逐屏设置、预设、规则、热键、时点和兼容的空闲及恢复选项。按完整设备身份一对一映射，逐屏 SDR 主亮度只应用显式开关。提交时保留首份原始配置备份并正常退出，下次启动统一加载。

普通 `brightness` 支持 `set`、带符号的 `offset` 和 `cycle`，通过目标和范围校验的多动作可保存为序列。单外接屏的对比度、音量 `set`／`offset` 可映射为高级热键。显式 `target: "sdr"`、其他 VCP 动作、刷新、物理熄屏和范围冲突保留原始动作及原因。

## 合并次序与验收

| 阶段 | 实现 | 验收 |
| --- | --- | --- |
| 逐屏调光 | 复用显示器身份、DDC/CI、WMI 和原生恢复事务。区分用户目标、确认值、熄屏前基线。合并同一屏拖动间的待发值，并保留最终值。 | 先记录原调度行为，再用假设备验证同设备写入有序、不同设备并行、错误回读与掉线。真实测试只对允许的 Type-C 屏限域。 |
| 托盘与快捷操作 | 左键打开亮度浮层，保留逐屏滑块、联动、亮度提示、滚轮、热键与设置入口。 | 真实窗口验证焦点、系统主题、任务栏重建、混合 DPI、负坐标及键盘操作。 |
| 自动化 | 固定时刻、日出日落、空闲、全屏/媒体抑制、应用配置、启动及唤醒。 | 固定时钟和生成的会话事件，核对跨午夜、DST、相同时间、零亮度，以及用户手动操作后的决策。 |
| 高级硬件 | 逐屏自定义 VCP、对比度、音量、输入源、电源、SDR 白级与 Apple Studio Display。 | 对比原版能力枚举，区分只读发现与显式写入，按设备和通道验证。 |
| 兼容与运维 | 配置导入、CLI 命令、可选 IPC、更新、国际化和诊断。 | 以独立配置验证升级失败、旧协议、错误退出码和可回退。 |
| 合并 | 原生桌面全路径通过后接入 screen-toggle。 | 同一屏同一初值比较资源、首帧和硬件确认，核对黑窗和光标同步、HDR 顺序、部分恢复及重启。 |

稳定版的日程、VCP 和 SDR 白级属于此基线；环境光与 Gamma 分别用相应 Beta 建立验证。Twinkle Tray 原创文件复用时保留 [MIT 许可证及 Xander Frangos 署名](https://github.com/xanderfrangos/twinkle-tray/blob/0ffa0ac5aa5af31affee69dd18796d6897646a07/LICENSE)。第三方模块、字体和图标按各自许可核查。现有方案、功能表和固定源码导航见 [Twinkle Tray 功能对比](TWINKLE_TRAY_COMPARISON.md)。
