# CI-1a · Windows 初装包烟测

依赖 [REL-2b 每用户初装配方](INSTALLER.md)。这一增量分为两件事：**离线检查安装包已实现**；**真实初装须在开发者显式打开的一次性 Windows 环境中验收**。不新增远端 CI job，也不自动启动 Setup、Studio、后台或 Windows Sandbox。

## 1. 先做离线验收

需要 Python 3.11+ 和本机可信的 [7-Zip](https://www.7-zip.org/)（推荐 25.01 或更新且支持读取 NSIS 的版本）。Windows PowerShell 示例：

```powershell
py -3 -B .\packaging\windows\check_installer.py --setup .\dist\setup\vk-display-v0.1.1-windows-x64-setup.exe --portable-zip .\dist\vk-display-v0.1.1-windows-x64-portable.zip --revision (git rev-parse HEAD)
```

仅在此检出正好是生成便携 ZIP 的提交时使用 `git rev-parse HEAD`；否则传构建记录的完整提交号。安装包和便携 ZIP 都要有同名 `.sha256` sidecar。如 7-Zip 不在 PATH，传 `--seven-zip` 及其完整本机路径；Linux 可用 `python3` 并传 `7z` 或 `7zz`（支持 NSIS）。

工具核验 Setup 名称、摘要和 PE 的进程清单资源（按 [PE 资源格式](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format#the-rsrc-section) 的数字 ID 查找 RT_MANIFEST/#1，并检查每个数字语言项的 [应用清单](https://learn.microsoft.com/en-us/windows/win32/sbscs/application-manifests) 根版本、基本身份字段和 asInvoker、uiAccess=false 声明）；只在临时目录用 7-Zip 枚举并解包。两个 EXE、许可证、初装说明和随附源码/声明必须与已验证的输入一致；额外载荷（含 `portable.flag` 和用户配置）会拒绝。仅支持这里需要的 PE/应用清单结构；缺失或不一致会拒绝，不从其它资源或字符串推断。这只核对文件的清单声明和字节，不证明 Windows 实际运行权限、插件来源、发布者签名或 Windows 安装结果。临时 System.dll 只核对该条目被允许，不按文件名证明其来源。

## 2. 显式选择一次性 Windows 验收环境

若你已有支持且**事先启用** [Windows Sandbox](https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-configure-using-wsb-file)，可在 Windows 给上面的命令加 `--sandbox-dir .\dist\fresh-install-smoke`。工具只创建一个全新验收目录和 `.wsb`，不会打开它。启用 Windows 可选功能不属于本工具；没有 Sandbox 时，在单独的一次性 Windows VM 中使用下述清单。

生成的配置禁用联网和剪贴板，只读映射单独的输入子目录（已校验 Setup、摘要和清单），无自动登录命令。开发者检查这些设置后，**手动打开 `FreshInstallSmoke.wsb`**。不要双击宿主机目录中的 Setup。只在来宾 `C:\VKDisplaySmokeInput` 打开来宾清单并运行 Setup。Sandbox 的账户不必然是标准非管理员账户；若要验收普通账户权限，请在一次性 VM 中手动以标准账户登录后运行。无需复制或改动宿主机真实配置、自启任务或生产安装目录。

来宾验收重点：已有／便携目录拒绝，将所选新目录安装；核对两个 EXE、无便携标记、来宾当前用户登记，以及来宾模拟设置没有被覆盖。安装后不要求启动应用；关闭来宾以丢弃本轮变化。升级、回滚、卸载、签名和原生设备运行均不在 CI-1a 范围。

## 合成自测

```powershell
py -3 -B -m unittest discover -s packaging/windows -p test_installer_smoke.py -v
```
