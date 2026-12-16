# vk-display · VK03M 监控工具

[路线图与交付状态](ROADMAP.md)

面向 Windows 10 / 11 x64 的 VK03 6.2 寸副屏协议原型。已实现协议原型、常驻监控和原生 Studio 编辑器；实体屏与 Windows 实际桌面体验留待统一验收。无需 Web、账号、HTTP 服务或遥测。

## 模拟模式（默认不写 USB）

- 在终端运行 `vk-daemon serve --demo`，使用确定性模拟传感器和模拟屏；不传 `--demo` 会采集当前主机的基础指标，但仍用模拟屏。
- `vk-daemon ctl status` 查看后台、采集和设备状态；`ctl pause`、`ctl resume`、`ctl black`、`ctl quit` 控制后台；`serve --usb` 才会选真实传输，留待统一验收。
- 启动同目录的 `vk-studio` 即可查看和修改后台配置；也可以在 Studio 里启动模拟后台。如果运行了自定义路径的后台，两边都传同一个 `--config PATH`。
- [常驻端与数据边界](evidence/M2.md) · [Studio 编辑器与联调](evidence/M3.md)。

## 已交付

- `vk-core`：VK03 面板识别、分阶段 HID 初始化、帧格式、90°/270°旋转、定点 BT.601 RGBA → UYVY422；编码用调用者预分配的缓冲。Mock Transport 与真机入口解耦。
- `vk-daemon`：离线导出、Windows 只读枚举及显式短时写屏测试。Windows 写屏路径要求只存在一个目标 USB 父设备和唯一的 MI_00/MI_03，MI_03 已使用 libusb0。先通过 Flash 识别型号与分辨率，再做初始化；检查官方进程、不抢占、不改驱动，不调用 USB Reset。部分写立即停止，不续写；错误时立即释放传输句柄，短测等待至少 2.5 秒后才退出；常驻 USB 模式按 2.5 秒冷却安全重连。
- `vk-studio`：原生界面编辑布局、背景和设备设置，从后台共享内存读取实时预览。在「卡片与布局」页，把预览中的卡片拖到另一张卡片上即可移动；也可用提前、后移按钮。`--export-chart` 保留 M1 离线图，`--snapshot` 从后台取当前帧。
- 选中「组件图层」中的卡片后，打开「图层选项」或右键图层可隐藏、锁定或置顶。隐藏从实时预览和副屏输出移除卡片，但保留原布局槽；锁定防止直接拖拽、改尺寸或编辑。仍可在图层列表选中隐藏或锁定的卡片。图层设置随预设保存，并支持撤销/重做。
- 组件栏可添加[本地 PNG 或 GIF](evidence/PNG_COMPONENT.md)，调整缩放和不透明度；GIF 按文件的节奏在实时画布播放。原地换图后点「重新导入图片」刷新。[分享主题](evidence/VK_THEME_PACKAGE.md)时，`.vktheme` 可带背景壁纸；两种格式均不包含组件原图或本地路径。
- Studio 的「背景 → 副屏底色」可设置纯色或线性／径向双色渐变。渐变进入实时预览和输出，可调颜色与方向或范围；壁纸可用时仍优先。旧配置默认不启用渐变。
- 新存的视觉预设保存卡片与配色、图层状态、壁纸裁切、双色渐变、动效和画面方向，从 Studio 或托盘均可恢复。旧布局预设仍只恢复卡片；预设不会修改传感器、自启或设备保护设置。
- 卡片的边框、进度条和数值高亮可分别设置 RGBA，也可恢复原有配色。没有新颜色字段的旧配置保持原样。
- CPU／GPU 卡片的属性检查器可选「副屏高温边框」，默认关闭。显示温度达到阈值时使用所选边框颜色，可选每四秒柔和呼吸一次；低于阈值或缺测恢复常色并停止动画。该设置保存到预设，只影响副屏和预览，不改变采样或系统温度告警。
- `evidence/`：验证报告、960×360 预览和独立校验脚本。原始样本由下列命令生成。

## 安全试用入口

在 PowerShell 从仓库目录（已本地构建）执行：

```powershell
.\target\release\vk-daemon.exe render .\sample.bmp .\frame.bin 90
.\target\release\vk-daemon.exe probe
```

第一条完全离线，只生成两个新文件；不会覆盖原文件。第二条只读枚举 PnP 与进程，不访问设备协议。当前设备身份检查不是对同 VID/PID 所有衍生型号的支持。不能仅从 `VID_0000&PID_0005` 判断是这块屏。遇到描述符故障不要软件复位。

有实体面板、已确认官方软件退出及 MI_03 绑定正确后，才考虑手动执行 `vk-daemon.exe light-test 5`。它会写设备，正常结束发送一帧黑色；异常、官方进程抢占、拔线、强杀或系统结束时不保证清黑。官方进程扫描是防护，不是与其他软件的系统级互斥；不要同时开官方软件。不要在复合父设备或 MI_00 上更换驱动。短测不安装驱动，也不注册自启；计划任务只通过 Studio 的明确确认开启。

## 可选的 Windows 开机启动
通常仍用 Studio 的当前用户登录自启，不提升权限。若确需在任何用户登录前启动，可以由管理员使用 [隔离开机安装脚本](evidence/BOOT.md)；它使用受保护的独立目录、不接 Studio，默认不写 USB。

## Windows 磁盘吞吐量

「设备与自检 → 实时传感器读数」的「物理磁盘合计」显示 Windows PDH 采集的读和写速率（B/s），与 CPU／GPU 来源选项无关。也可从 `vk-daemon ctl status` 的 `reading.disk_read_bps`、`reading.disk_write_bps` 读取。首次采样、计数器不可用或者样本过期时对应项显示 `--`（状态中不发送该字段），真实零速率仍显示 `0`。演示模式只用模拟读数；非 Windows 不调用 PDH。采集无需启用真实 USB 输出。

## 可选的本机传感器备援

Windows 的「设备与自检」页选择「自动」并填写自己的 LibreHardwareMonitor 本机服务端口，`0` 为关闭。当 HWiNFO 未提供任何 CPU 温度／功耗，或者 HWiNFO 与 NVML 都未提供 GPU 数据时，读取 IPv4 回环地址 `127.0.0.1` 的 `/data.json`；不安装或启动 LibreHardwareMonitor，不需要开启远程访问。使用支持 `HardwareId`、`SensorId`、`RawValue` 的版本，请把上游服务限制在本机。

CPU 只读取单个可识别的 AMD 或 Intel 封装温度／功耗；多 CPU 封装不猜，也不会用备援补齐另一个来源的单项缺值。如果出现多张显卡，按提示填写一个完整 ID（例如 `/gpu-amd/0`）。这只选择 LibreHardwareMonitor 备援的显卡，不改变上游采集顺序。没有可核实的值时显示 `--`，不会从另一张卡补数。演示模式不会连接该服务。

需要直接读 AMD 显卡时，在 Windows「设备与自检」选「AMD ADLX（直连）」。只加载系统目录中的现有驱动库，不安装驱动，也不改功耗或风扇设置。只有一张 AMD 卡时自动选中；多卡时填写界面提示的 ADLX 数字 ID。该模式不会改动原有「自动」来源的优先级，也不会在指定 AMD 卡无数据时自动改读另一张卡。详见 [ADLX 验证与限制](evidence/ADLX.md)。

在 Windows 可另选「NVIDIA NVML（直连）」。单卡自动显示，多卡在下拉列表按型号和 UUID 选择。配置只保存硬件 UUID，不保存可能变动的枚举序号；指定显卡不可用时显示 `--`，不会换卡。直连模式仍可经 HWiNFO 读取 CPU 温度和功耗，但 GPU 只由所选来源负责；「自动」模式的兼容顺序不变。

## 自定义文本卡

在 Studio 组件栏选择「自定义文本」，在属性检查器直接输入或用「追加指标」插入占位符。例如 `CPU #{cpu_pct}% · GPU #{gpu_temp}°C · 风扇 #{fan_rpm} RPM`。同一指标可重复使用。模板限单行 180 字；画面会按卡片宽度缩小字号，仍放不下时显示省略号。

- CPU、GPU：`cpu_pct`、`cpu_temp`、`cpu_watts`、`cpu_mhz`；GPU 对应字段把 `cpu_` 改为 `gpu_`。整机功耗用 `system_watts`。
- 内存和显存：`ram_pct`、`ram_used_gib`、`ram_total_gib`、`vram_used_gib`、`vram_total_gib`。
- 网络与全机磁盘速率（KiB/s）：`up_kib_s`、`down_kib_s`、`disk_read_kib_s`、`disk_write_kib_s`。
- `fan_rpm` 和 `fan_pwm`（%）只在有唯一可识别的风扇通道时取值，不猜测多风扇归属。

指标只替换为数字，单位由模板指定。零值正常显示，未知字段或缺测显示 `--`。不执行公式、脚本或网络请求。

## 磁盘容量卡

Studio 的组件栏选择「磁盘容量」，在检查器选择现有盘符。自动模式显示第一个本地卷；指定卷不可用时显示 `--`，不会自动改成另一盘。容量和可用空间来自 Windows 当前账户，受磁盘配额影响；已满的 0 是有效值。只读取带盘符的固定或可移动本地卷，不探测网络盘、不读取文件或卷标签。卡上的读写速率标明「全机」，来自所有物理磁盘合计，不代表所选卷。模拟模式显示示例数据。

## 可选传感器校准

在 Studio 的「设备与自检 → 传感器校准」可分别设置 CPU/GPU 温度与功耗的 `k` 和 `b`（显示值 = k × 原始值 + b）。默认不修改读数；系数保留三位小数，结果按通道的原单位取整。缺失或无法表示的结果仍显示 `--`。校准只改副屏和归一化读数，不改驱动、原始数据或安全告警；点该行「重置」可恢复原始读数。

同页可启用「平滑显示 CPU/GPU 温度与功耗」，默认关闭。按通道先校准再做指数平滑：每个新读数占三分之一、上次平滑值占三分之二。缺测不沿用旧读数；切换采集来源或实际传感器通道、调整对应系数或重新启用时从当前有效读数开始。只影响副屏和归一化读数，不改变采样周期、原始温度告警或磁盘读数。

「设备与自检 → 实时传感器读数」下的「本次运行极值」显示 CPU/GPU 温度及功耗的最低和最高有效采样。口径为校准后、平滑前；缺测不更新，零值有效。切换来源、设备或传感器口径、修改相关校准系数会重新统计。峰值不落盘，仅从后台进程启动起统计，重启后台后清空，不等同于从 Windows 开机起统计。

## 手动切换画布页

在 Studio「画布」工具栏打开「画布页」，给当前画布输入名称后点「另存当前画布为页」。这些页与主题库共用预设，不需要新文件。可直接选择已保存的页或内置示例。换页会替换卡片与已保存的背景；只有布局的旧预设会保留当前背景。画面方向、采样设置、媒体播放、设备模式和自启不变。

换页可撤销，保存后重新启动仍会恢复实际显示的画布。切页前若要留住尚未另存的布局，可先存为新页。本版只支持手动切换。

## 从源码构建

```text
cargo test --workspace --locked
cargo build --workspace --release
```

仓库包含源码和锁文件，依赖在构建时按锁文件获取。使用系统已有 Rust 与目标平台编译工具链。Windows 原生构建需可用 C 工具链以构建静态 libusb；本次 Windows PE 用 GNU 目标交叉构建。第三方依赖各自遵循原许可。[GitHub Actions](https://github.com/h3xwave/vk-display/actions) 运行两平台构建、单测与模拟联调；它不能替代[统一真机验收](evidence/ACCEPTANCE.md)。协议行为依据 [Libre Panel 同型号公开实机记录](https://github.com/syntensa/libre-panel/issues/75)，未复用其项目代码，也未在本次替代该设备验证。

## 复验双旋向的离线帧
用 release 构建产物运行下列命令（Windows 版可替换为同名的 `.exe`），最后用 Python 校验。请在新建的 `sample` 目录生成，避免覆盖现有文件。

```sh
mkdir sample
target/release/vk-daemon render sample/preview-90.bmp sample/wire-90.bin 90
target/release/vk-daemon render sample/preview-270.bmp sample/wire-270.bin 270
target/release/vk-studio --export-chart sample/studio.bmp
python3 evidence/check_wire.py sample
```
