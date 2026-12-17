# REL-3b · 卸载前的两项自启归属核对

这是读查询和待授权计划，并不卸载。它只通过本机 Task Scheduler 的 [GetTask 精确名称接口](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/nf-taskschd-itaskfolder-gettask) 查根目录中两项：从明确的配置路径推导的 `VKDisplay-…` 登录项，以及固定的 `VK Display Protected Boot`。不会列举任务、读取进程、打开目标 daemon/配置文件、解析未知账号域名、调用产品的删除入口或连接远程计算机。只输出匹配状态和查询名称；不输出任务 XML、命令行、账户信息或文件正文。

## 用法

依赖同批 [REL-1a 的固定系统 PowerShell 启动器](AUTHENTICODE.md)：只加载经确认的绝对系统 Utility 模块和命令，不加载用户配置、同名模块或模块分析缓存。不具备此本机安全入口时不查询、只报未确认。

在要核对的普通或便携安装的所有者账户下，运行 64 位 Windows Rust 构建。`--daemon` 和 `--config` 必须是任务**原来登记**时所用的准确绝对路径，不是现在另一个副本的路径：

```powershell
cargo run --locked -p vk-packaging -- startup-task-plan --daemon "$env:LOCALAPPDATA\Programs\VK Display\vk-daemon.exe" --config "$env:APPDATA\vk-display\config.toml"
```

省略两项参数只核对可选的 SYSTEM 开机项，登录项会标为未确认。登录名称计算支持 ASCII 和不参与大小写映射的常用汉字；对无法精确推导的路径，不猜测、不查询其他任务。无需自动提权；读不到 SYSTEM 项时是未确认，不是不存在。

## 如何看结果

- `ABSENT`：调度器明确报告这个根目录、这个确切名字不存在；不代表没有其它安装或配置的任务。
- `MATCH`：已核对名称、唯一执行动作（路径和工作目录按序号规则不区分大小写，参数按序号精确比较）、预期权限主体、单一触发器，以及现有脚本声明的相关设置。仅在确认后，才考虑另外授权注销这一项；普通登录项和可选 SYSTEM 项应分别决定。运行进程、程序文件、SYSTEM 目录和用户配置不在本计划的授权中。
- `OTHER_DEFINITION`：同名对象的可核对定义和已知的 VK 定义不同。无法凭名字判定具体产品，保留原项。
- `UNPROVEN`：例如读取权限不足、触发条件被改过、账号只显示无法直接比对的别名，或本机没有受支持的 Windows 路径。保留原项。

登录项复用现有 `desktop.rs` 的哈希命名与精确 `serve --config` 参数（含已知的 USB 变体），并要求当前账户 SID、普通交互权限及登录触发器。SYSTEM 项复用 [受保护开机脚本](vk-boot-task.ps1) 的 Program Files 固定路径、精确参数/工作目录、LocalSystem 服务账户、开机触发器和明确配置的设置。匹配这些定义不是文件签名，也不能证明原始创建者或保证稍后没有并发变化；若要做实际清理，须重新读取验证并另行确认。

这里只提供合成证据测试，尚未在原生 Windows 调度器上验收。没有执行安装器、注销、禁用、停止或删除任何任务。
