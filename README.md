# vk-display · VK03M 监控工具

面向 Windows 10 / 11 x64 的 VK03 6.2 寸副屏协议原型。M1 协议原型和 M2 常驻监控已有实现，实体屏统一验收留到后续。无需 Web、账号、HTTP 服务或遥测。

## 模拟模式（默认不写 USB）

- 在终端运行 `vk-daemon serve --demo`，使用确定性模拟传感器和模拟屏；不传 `--demo` 会采集当前主机的基础指标，但仍用模拟屏。
- `vk-daemon ctl status` 查看后台、采集和设备状态；`ctl pause`、`ctl resume`、`ctl black`、`ctl quit` 控制后台；`serve --usb` 才会选真实传输，留待统一验收。
- [M2 常驻端、数据边界与测试](evidence/M2.md)。

## 已交付

- `vk-core`：VK03 面板识别、分阶段 HID 初始化、帧格式、90°/270°旋转、定点 BT.601 RGBA → UYVY422；编码用调用者预分配的缓冲。Mock Transport 与真机入口解耦。
- `vk-daemon`：离线导出、Windows 只读枚举及显式短时写屏测试。Windows 写屏路径要求只存在一个目标 USB 父设备和唯一的 MI_00/MI_03，MI_03 已使用 libusb0。先通过 Flash 识别型号与分辨率，再做初始化；检查官方进程、不抢占、不改驱动，不调用 USB Reset。部分写立即停止，不续写；错误时立即释放传输句柄，等待至少 2.5 秒后才退出测试，本版不会循环重连。
- `vk-studio`：使用同一离线图源的 CLI 预览占位，非原生 GUI 编辑器。
- `evidence/`：验证报告、960×360 预览和独立校验脚本。原始样本由下列命令生成。

## 安全试用入口

在 PowerShell 从仓库目录（已本地构建）执行：

```powershell
.\target\release\vk-daemon.exe render .\sample.bmp .\frame.bin 90
.\target\release\vk-daemon.exe probe
```

第一条完全离线，只生成两个新文件；不会覆盖原文件。第二条只读枚举 PnP 与进程，不访问设备协议。当前设备身份检查不是对同 VID/PID 所有衍生型号的支持。不能仅从 `VID_0000&PID_0005` 判断是这块屏。遇到描述符故障不要软件复位。

有实体面板、已确认官方软件退出及 MI_03 绑定正确后，才考虑手动执行 `vk-daemon.exe light-test 5`。它会写设备，正常结束发送一帧黑色；异常、官方进程抢占、拔线、强杀或系统结束时不保证清黑。官方进程扫描是防护，不是与其他软件的系统级互斥；不要同时开官方软件。不要在复合父设备或 MI_00 上更换驱动。本包不安装驱动、不注册自启。

## 从源码构建

```text
cargo test --workspace --locked
cargo build --workspace --release
```

仓库包含源码和锁文件，依赖在构建时按锁文件获取。使用系统已有 Rust 与目标平台编译工具链。Windows 原生构建需可用 C 工具链以构建静态 libusb；本次 Windows PE 用 GNU 目标交叉构建。第三方依赖各自遵循原许可。CI 配置随源码提供，未在 GitHub 上运行。协议行为依据 [Libre Panel 同型号公开实机记录](https://github.com/syntensa/libre-panel/issues/75)，未复用其项目代码，也未在本次替代该设备验证。

## 复验双旋向的离线帧
用 release 构建产物运行下列命令（Windows 版可替换为同名的 `.exe`），最后用 Python 校验。请在新建的 `sample` 目录生成，避免覆盖现有文件。

```sh
mkdir sample
target/release/vk-daemon render sample/preview-90.bmp sample/wire-90.bin 90
target/release/vk-daemon render sample/preview-270.bmp sample/wire-270.bin 270
target/release/vk-studio sample/studio.bmp
python3 evidence/check_wire.py sample
```
