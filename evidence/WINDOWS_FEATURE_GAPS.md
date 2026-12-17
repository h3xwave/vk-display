# 三项尚未交付的软件功能

本页只说明阻塞原因和重启条件，不是验收记录。硬件仍按[统一验收表](ACCEPTANCE.md)记录；这里不新增实机观察。

## Caps Lock

[后台桌面监听](../vk-daemon/src/desktop.rs)有会话和电源状态，没有当前交互会话的 Caps Lock 开关。[GetKeyState](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getkeystate) 的切换位随调用线程的消息队列更新；[GetAsyncKeyState](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getasynckeystate) 不是逻辑开关，[窗口输入源](https://learn.microsoft.com/en-us/windows/windows-app-sdk/api/winrt/microsoft.ui.input.inputkeyboardsource)也未证明能在其它应用前台时可靠提供该值。不能用后台缓存或 Studio 有焦点时的局部值冒充全局状态。

重启条件：找到受支持、只读、只暴露一个开关位且适用于当前交互会话的来源。不加钩子、不记录按键或注入输入；先用合成序列验收：首次或恢复仅设基线，状态未知、锁屏、睡眠或输出暂停不补发；只为确认的变化发固定文字，手动横幅优先。

## 本机 HTTP

[旧 CLI](../vk-daemon/src/main.rs)是持有认证 IPC 凭据的客户端，会读取工作状态并取得当前授权代次。不能直接用 HTTP 包装它；loopback 不是客户端身份。[单值绑定](../vk-core/src/ipc/bound_number.rs)已能在同一认证请求复核槽、实例／修订和锁存授权，但不授予 HTTP 权限。已合入的[Windows 句柄隔离 fixture](../vk-core/tests/windows_handle_handoff.rs)只在同一个测试程序启动的受控子进程间传固定非秘密标记，验证指定读端、排除另一测试句柄及受控中止清理。未证明生产环境并发启动、凭据交接或 HTTP 已上线。

重启条件：先验证显式选定的可信本机脚本通过受控继承输入得到独立、临时随机的凭据，且生产启动不会把该读端交给无关子进程；用 [Windows 显式句柄允许列表](https://learn.microsoft.com/en-us/windows/win32/procthread/creating-processes)验证，不把普通管道当作秘密通道。仅锁存一个已授权指标和本次启动代次，不复用 IPC key；凭据不进入参数、环境、URL、文件、主题或日志，不默认授权已有进程、浏览器或其他本机账户。用假凭据与假时钟验过期、撤销、重启和不可续期；再单独评审默认关闭、仅 loopback、有请求大小与总时限的数值提交入口，不开放读状态、执行命令或横幅。

## 分应用音频

[现有输出横幅](../vk-daemon/src/system_volume/endpoint.rs)观察默认播放端点，不是逐会话读取。[Core Audio](https://learn.microsoft.com/en-us/windows/win32/coreaudio/audio-sessions)允许多进程共享会话和客户端填写显示名。[GetProcessId](https://learn.microsoft.com/en-us/windows/win32/api/audiopolicy/nf-audiopolicy-iaudiosessioncontrol2-getprocessid) 对跨进程会话可能只返回初始创建者；进程号会重用，且返回值不是与会话绑定的用户身份。只确认 Studio 自身处于活动、解锁的会话，或按 PID 查询另一个进程，不能证明该音频会话属于当前用户。

重启条件：找到能可靠绑定同一存活会话与当前用户的只读接口，并能给出不含私密路径的标签。仅在 Studio 设备页明确打开或刷新时读取；失焦、离页、锁屏或睡眠清空。先用注入适配器验证匿名、系统、跨进程、归属不明或已失效的一律不展示；不监听音频、不枚举程序、不保存、不改音量或静音。[麦克风静音](MICROPHONE_MUTE_SCOPE.md)是另一项功能；先由用户明确接受默认采集端点静音可能影响其他应用或会话。
