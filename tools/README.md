# 开发工具

项目维护的打包、校验和验收工具用同一个 Cargo 工作区构建。要求 Rust 1.88 或更高版本；仓库不需要另外安装脚本解释器或 Python 包。普通用户使用现成的 Studio、后台或初装包不需要 Rust，这两个工具也不会作为产品运行部件安装。

在仓库根目录运行，使用工作区锁定的依赖：

```sh
cargo test --locked --workspace
cargo run --locked -p vk-packaging -- --help
cargo run --locked -p vk-evidence -- --help
```

## 构建便携包

先从干净的同一提交构建 Windows x64 的两个产品程序。以下示例在新的 Windows MSVC PowerShell 会话中运行；Linux 上也可用相应的交叉工具链生成 GNU 目标后，显式传对应 `--target` 和 `--bin-dir`。便携包校验和许可证整理还需要 Git、Cargo 缓存和相应 Rust 工具链的 `rust-docs` 组件。

```powershell
$revision = git rev-parse HEAD
$env:VK_BUILD_COMMIT = $revision
$savedRustFlags = $env:RUSTFLAGS
try {
    $env:RUSTFLAGS = "-C target-feature=+crt-static"
    cargo build --locked --release -p vk-daemon -p vk-studio --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw "Windows application build failed" }
} finally {
    $env:RUSTFLAGS = $savedRustFlags
}
cargo run --locked -p vk-packaging -- package-portable --bin-dir .\target\x86_64-pc-windows-msvc\release --output-dir .\dist --revision $revision
```

封装后的包可用 `vk-packaging verify-portable --output-dir PATH` 重算整个 ZIP 的 SHA-256，并核对外层同名摘要。若要在 Windows 上同时执行解包后的模拟联调，先构建本机的 `vk-evidence`，并给 `package-portable` 加 `--smoke --evidence-bin PATH`。需要完全离线时，先准备好锁定依赖和 Rust 文档，再给 Cargo 和打包命令分别传 `--offline`。

其他分发入口：

- `package-installer` 调用 [NSIS 构建初装包](../packaging/windows/INSTALLER.md)；`check-installer` 用可信的 [7-Zip 核对初装包](../packaging/windows/INSTALLER_SMOKE.md)，不运行安装器。
- `release-materials` 离线核对[候选材料](../packaging/windows/RELEASE-MATERIALS.md)；`verify-authenticode` 检查[签名结构／显式请求 Windows 信任检查](../packaging/windows/AUTHENTICODE.md)，不签名、不发布。
- `upgrade-preflight`、`upgrade-plan`、`startup-task-plan` 是分别针对[安装目录](../packaging/windows/UPGRADE-PREFLIGHT.md)、[升级与回滚](../packaging/windows/UPGRADE_PLAN.md)及[两项确切自启任务](../packaging/windows/STARTUP_TASK_PLAN.md)的只读检查或计划。正常运行不安装或注销任务。适用的原生查询仍使用 Windows 系统接口及经核对的 Windows PowerShell。

## 验证和采样

`vk-evidence check-wire` 从导出的 BMP 独立验证两种旋向的每个输出字节。`mock-e2e` 用编译好的进程跑模拟联调；Linux GUI 还需要本地 X11 或 Xvfb。`measure-preview` 采样模拟进程并比较两次报告。实际 Windows 设备的 [手工清单、脱敏软件状态和长时资源采样](../evidence/REAL_MACHINE_GUIDE.md) 分别走 `windows-acceptance` 和 `sample-soak`。

软件模拟、离线打包核验和签名结构检查都不能代替真实 Windows 安装、命名管道、完整签名验证及实体 USB 副屏验收。
