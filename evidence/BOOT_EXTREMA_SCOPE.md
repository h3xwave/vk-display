# 本次开机极值：跨后台重启的核查

当前[极值](../vk-daemon/src/sensor_extrema.rs)只属于一次 daemon 运行；[采样入口](../vk-daemon/src/service.rs)接纳样本后才记录 CPU/GPU 温度与功耗，使用校准后、未平滑的数值，保留真零与缺测的区别。更换提供者、实际设备／通道或校准时不混用旧值；[现有状态字段](../vk-core/src/monitor.rs)也明确不是开机极值。

- **本项目尚未确认可复用的启动身份。** [取证工具](../tools/vk-evidence/src/sample_soak.rs)调用的 [QueryUnbiasedInterruptTime](https://learn.microsoft.com/en-us/windows/win32/api/realtimeapiset/nf-realtimeapiset-queryunbiasedinterrupttime) 是排除睡眠／休眠的运行计量，不是开机标识；[LastBootUpTime](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-operatingsystem#lastbootuptime) 是重启时间，不能用来证明启动身份。[快速启动](https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/distinguishing-fast-startup-from-wake-from-hibernation) 会注销用户并休眠、恢复内核；用户会话、日期、日志或推算 uptime 都不作替代。公开的 [NtQuerySystemInformation](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntquerysysteminformation) 未给此用途承诺稳定的 BootIdentifier 合约，也不新增 WMI、注册表探针、驱动或后台服务。
- **现有文件机制不是即插即用。** [配置写入](../vk-core/src/config.rs)会暂存、同步再重命名，但不能单凭它证明 Windows 私有本地目录和记录所有权。[本机同配置侧车](../vk-core/src/local_file/windows.rs)能在同一受限句柄验证归属后写入或清除，但现有更新是原地覆盖，不是原子替换。两者都不能替代启动身份。这里不新增文件、目录、共享能力或周期 I/O。

**复开条件：** 先找到受支持、无需额外权限且能区分同次启动与新启动的只读身份，明确睡眠、休眠和快速启动边界；任何不确定一律从本次进程开始。再验证同配置槽内的小记录可安全本机更新与清除。只在用户开启后保存选定指标的上下界，以同次启动、同配置、确切设备／通道和同校准匹配，不保存原路径或向主题、共享状态或 IPC 加入启动／设备标记。每次启动至多读取一次，写入仅在界值变化时合并并限频；损坏、过期、错配、未启用或清除后只走现有逻辑。先用合成重启、恢复、错配、撤销、真零和缺值校验；本轮没有运行这些新增路径、访问 Windows 或传感器。
