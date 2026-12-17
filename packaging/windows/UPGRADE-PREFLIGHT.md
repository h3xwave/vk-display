# Windows 安装／升级预检（REL-2a）

从源码仓库根目录，在**准备安装的 Windows 用户**的 PowerShell 中运行。需要 Python 3.11 或更新版本，不需要管理员权限；这不是随便携包发布的安装器。

```powershell
py -3 -B .\packaging\windows\upgrade_preflight.py --mode portable --target "$env:LOCALAPPDATA\VK Display Portable"
py -3 -B .\packaging\windows\upgrade_preflight.py --mode installed --target "$env:LOCALAPPDATA\Programs\VK Display"
```

两条命令分别检查便携解压目录和未来每用户安装版的程序目录。只对**可信且在检查期间保持稳定的本机安装路径**使用此工具。它读取显式指定目录及当前用户 `%APPDATA%\vk-display` 的必要元数据，不读取配置或二进制内容，不扫描进程、退出或启动程序，也不写入目标、配置、注册表或自启项。脚本不主动建立网络连接，但 Windows 的路径重定向或同步行为不由预检控制。

| 结果 | 退出码 | 如何处理 |
| --- | ---: | --- |
| `CLEAR` | 0 | 检查当时未发现目录冲突，目标为空或尚不存在。未验证写权限、文件锁或实际安装。 |
| `REVIEW` | 1 | 两个预期的 EXE 名称均存在，且与所选模式相符。无法单靠元数据认定它们属于本项目或未被锁定；人工确认是要升级的副本、备份配置，从托盘退出对应旧后台并关闭 Studio，再走单独的升级流程。 |
| `BLOCKED` | 2 | 目录不适合或无法验证（例如模式冲突、文件不全、其他非空目录或权限错误）。保留原目录和数据，改选独立的本地空目录，或按提示处理后重试。 |

便携版保留 `portable.flag`，默认使用程序目录下的 `config.toml`；安装版目录不能含便携标记或同级配置，默认使用当前用户的 `%APPDATA%\vk-display\config.toml`。两种模式均拒绝目标目录与安装版配置目录互相包含的情况。支持普通绝对盘符路径；识别到 UNC、映射盘、SUBST、目录联接、符号链接或按需下载路径时停止检查并报告阻塞。

结果是逐路径检查时的快照，不是覆盖授权。脚本不能保证目录、盘符映射或重定向在各次检查间未被替换。无法确认路径状态时请使用独立本机空目录；如果检查期间或之后发生变化，丢弃结果，待路径稳定后重跑。未检查其他位置的 VK Display 实例、文件标识、手动传入的 `--config` 或安装替换权限。标准安装器、精确停止旧版、备份回滚及原生 Windows 连续升级验收仍属后续 REL-2 工作。

## 验证

```powershell
py -3 -B -m unittest discover -s packaging/windows -p test_upgrade_preflight.py -v
```

Linux 可用 `python3` 替换 `py -3` 来运行合成夹具；原生 Win32 元数据和 CLI 测试只在 Windows 执行。

## 已登记安装的升级计划

若安装由包含 REL-3a 所有权登记的初装包创建，可另用 [REL-2c](UPGRADE_PLAN.md) 检查已安装文件和候选便携包，打印只读的升级／回滚计划。它不会执行这些操作。
