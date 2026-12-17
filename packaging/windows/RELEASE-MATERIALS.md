# REL-4b · 离线核对 Windows x64 发布材料

从源码仓库根目录运行。将**同一个候选版本**的文件放到一个可信、普通、在检查期间不变的本机目录中；不需要管理员、网络、签名私钥或已安装的 VK Display。示例版本和路径仅供替换：

```powershell
py -3 -B .\packaging\windows\release_materials.py --version v0.2.0 --directory .\staged-v0.2.0
```

Linux 也可用 `python3 -B packaging/windows/release_materials.py --version v0.2.0 --directory ./staged-v0.2.0` 核对。

| 候选目录内必须有 | 检查内容 |
| --- | --- |
| `vk-display-v0.2.0-windows-x64-setup.exe` | 文件名和 SHA-256；不运行也不解包 |
| `vk-display-v0.2.0-windows-x64-portable.zip` | 文件名和 ZIP 本体的 SHA-256；不查看内层成员 |
| `RELEASE_NOTES.md` | UTF-8，第一行非空内容为 `# VK Display v0.2.0`，并有正文；核对其 SHA-256 |
| `SHA256SUMS` | 此目录的三行 ASCII 摘要，覆盖以上三件材料，不包括自身；每行是 64 位十六进制 SHA-256 加同目录文件名（标准 `sha256sum` 两空格或空格加 `*` 形式）。不能用归档内的 `SHA256SUMS.txt` 代替 |

如果 Setup 或便携 ZIP 的同名 `.sha256` 已放入候选目录，也会核对它是否只有正确的文件名和同一个摘要。缺少可选 sidecar 不影响材料校验；单有 sidecar 不能替代整体 `SHA256SUMS`。工具不创建摘要、报告、临时文件或发布，也不访问 GitHub、安装器、凭据、签名私钥或系统设置。只读取上述固定文件并忽略其他内容。请先将材料复制到可信的本机目录，不要在共享盘、同步占位文件或可能被改动/重定向的目录中执行；普通文件检查不能证明 POSIX 挂载的归属或提供并发隔离。

- **退出 0，`MATERIALS MATCH`**：这些文件名、说明版本及摘要相符。**不表示可发布、签名有效或文件来自项目。**
- **退出 1，`MATERIALS BLOCKED`**：缺文件，或名称、说明/摘要不一致。核对来源，不要靠重写摘要把可疑文件变成“通过”。
- **退出 2，`MATERIALS NOT CHECKED` 或用法错误**：路径/输入无法核对。换稳定的本机目录或修正参数。

即使材料相符，以下仍会报告 **UNVERIFIED**，不能用文件名、同目录的宣称文件、摘要或模拟代替：

1. **签名**：另外验证预期发布者、安装器和便携包内两个 EXE 的信任链及 RFC3161 时间戳；校验清单须按实际发布门槛独立认证。签名者未核、证书未验证或缺签名均不是通过。
2. **CI**：在可信服务上人工核对成功完成的工作流确属本次候选提交和这些产物；离线摘要并未验证工作流或构建身份。
3. **原生验收**：另行核对实际 Windows 安装／升级／卸载观察，以及适用的[实体设备验收](../../evidence/ACCEPTANCE.md)。便携包构建预检和离线安装器烟测不是原生结果。

该工具不依赖第四批初装配方/离线安装器烟测；它也不替代这些工具。Windows 只复用已公开升级预检的本地路径守卫，不运行其目录/用户配置检查。当前不创建 tag、签名、上传或发布。

## 合成测试

```powershell
py -3 -B -m unittest discover -s packaging/windows -p test_release_materials.py -v
```
