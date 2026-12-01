# AMD ADLX 直连：验证及边界

- 仅 Windows；在设备页手动选择 AMD ADLX，原有自动模式不变。采集线程每两秒至多读取一次当前快照。驱动缺失或初始化失败时保留基础系统读数，不擅自切换显卡或安装组件。
- 只从 Windows 系统目录解析 AMD 驱动库 `amdadlx64.dll`（32 位为 `amdadlx32.dll`），不在 PATH、当前目录或便携包内找 DLL。仅调用查询接口，优先用总板卡功耗；若驱动仅提供 GPU 功耗则显示该项。缺失或越界值保持空白。
- 指标关联 AMD 的 `UniqueId`，不把列表下标当作 ID；未指定且多卡时提示选择，不跨卡补数。
- 单测使用两张假卡和独立的函数表；核对支持位、精确 ID、同卡调用与引用释放。初始化、DLL 安装路径、真实 AMD 卡数据、睡眠恢复及 Win10/11 工作集仍需在目标机器验收。
- 本项目不包含 AMD 驱动、SDK C 头文件或 SDK 样例。最小 ABI 声明参照 AMD 单独提供的 [MIT Rust bindings](https://github.com/GPUOpen-LibrariesAndSDKs/ADLX/tree/32b5a740d42295c5dfe9026b9f52683da0f3af91/Samples/rust/amd-adlx)，保留相应许可。根据 [AMD 官方采集接口说明](https://gpuopen.com/manuals/adlx/adlx-sdk-references/adlx-interfaces/performance-monitoring/iadlxgpumetrics/) 识别指标。
- `adlx_abi.c` 只用于与 AMD SDK 头文件独立编译比对，不参与产品构建。已用 Windows x64 MinGW C11 编译检查函数签名和槽位；Linux 上如需编译，在临时包含目录中提供仅含 `#include <windows.h>` 的 `Windows.h` 大小写转接，并用 `-Wno-unused-function` 忽略 SDK 内部未使用的帮助函数。头文件来源为 AMD ADLX `32b5a740d42295c5dfe9026b9f52683da0f3af91`。
