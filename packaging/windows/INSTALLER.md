# Windows x64 每用户初装包（REL-2b）

这是**初装配方**，不是正式 Release 或覆盖升级器。无须 REL-2a 的 Python 预检；编译时只接收仓库 `package_portable.py` 已产生的可信 Windows x64 便携 ZIP、同名 `.zip.sha256` 与准确源码提交号。需要 Python 3.11+ 和 [NSIS 3.11](https://nsis.sourceforge.io/)。两种工具可在 Windows 或 Linux 构建机运行；**编译不执行 Windows 安装器**。

## 构建与校验

在源码仓库根目录运行，例如当前检出正好是生成便携 ZIP 的提交时：

```powershell
py -3 -B .\packaging\windows\package_installer.py --portable-zip .\dist\vk-display-v0.1.1-windows-x64-portable.zip --revision (git rev-parse HEAD) --output-dir .\dist\setup
```

如 `makensis` 不在 PATH，以 `--makensis` 传完整路径。Linux 使用 `python3`，提交参数可用 `--revision "$(git rev-parse HEAD)"`。输入 ZIP 由其他检出构建时，应传该构建的完整提交号。可加 `--verify-only` 仅校验并临时准备载荷，不需要编译器，也不生成安装包。

脚本核对外层 ZIP 文件名和摘要、原项目全部包内文件的 SHA-256 清单、构建提交与 x64 Windows 目标，并复核两个 EXE 的可移植性与导入清单。输出独立的 `vk-display-v…-windows-x64-setup.exe` 与同名 `.exe.sha256`，不会覆盖已有输出。安装目录保存原项目许可证及 `SOURCE-AND-NOTICES.zip`，内含对应源码、依赖许可及构建信息。校验值不等于发布者签名；不要使用来源不明的包。本脚本不下载工具或数据，也不发布产物。

## 安装行为

- 只支持 Windows 10 或更新的 AMD64 系统和当前用户安装。以普通用户运行，不要以管理员身份运行。
- 按提示明确选择 `%LOCALAPPDATA%\Programs` 下的**新建、尚不存在的** VK Display 程序目录，例如 `VK Display` 或 `VK Display Test`。已有目录（即使为空、含未知文件、是便携目录或旧安装）、已有每用户安装登记、静默安装或无权限均不走初装。路径应是可信且稳定的本地目录；这些检查不是用于抵抗并发重定向或路径替换。
- 安装器不会检查或结束其他位置正在运行的实例。若已启动旧版或便携版，请先关闭 Studio，并从托盘退出相应后台。在安装完成前不启动 Studio 或 daemon；日后需要时手动打开所选目录的 `vk-studio.exe`。
- 不安装驱动、开机任务或自启项。没有 `portable.flag`，不复制、不删除、不迁移配置。后来运行的安装版按应用既有规则使用 `%APPDATA%\vk-display\config.toml`；若这里原先已有设置，初装不会覆盖它。便携副本及其配置不受影响。
- 成功后在当前用户的应用列表登记基础卸载入口。卸载只处理这个已登记目录内预先列出的文件名；设置与额外文件保留。请先手动退出程序。卸载登记未能删除或核实时保留卸载入口；登记撤销后若卸载器本体未删，报告未完成，不重新登记残留文件。初装配方尚不核对卸载时的文件内容，遗留文件不要仅凭文件名认定安全。REL-3 的旧版自启清理，以及 REL-2 的升级、回滚、进程协调，均未交付。

## 验证边界

```powershell
py -3 -B -m unittest discover -s packaging/windows -p test_package_installer.py -v
```

可在隔离 Windows 虚拟机用标准用户手动验收：选择新目录可安装；选择旧版／空目录／便携目录或二次安装应拒绝；设置、启动任务与运行中的其他程序不变；卸载保留配置及额外文件。Linux 的编译、静态检查和载荷夹具不能代替 Windows 运行验收，也不验证设备、原生升级或签名。

开发者可参阅[初装包离线烟测与 Windows 隔离方案](INSTALLER_SMOKE.md)，先审查载荷再打开隔离环境。
