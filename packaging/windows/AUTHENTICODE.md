# REL-1a · Windows EXE 的签名预检

这不是签名流程，不生成证书，不验证便携 ZIP，也不把文件 SHA-256 或 PE 的 `asInvoker` 声明当作签名。它只读取你明确指定的**可信、稳定、本机普通 EXE**，不运行目标、不修改文件、证书信任策略或注册表。

## 默认：离线核对嵌入签名的结构

```powershell
cargo run --locked -p vk-packaging -- verify-authenticode .\dist\vk-display-v0.1.1-windows-x64-setup.exe
```

默认不调用系统信任验证或发起网络请求。它按 [PE 证书表](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format#the-attribute-certificate-table-image-only) 的文件偏移和长度读取 [WIN_CERTIFICATE](https://learn.microsoft.com/en-us/windows/win32/api/wintrust/ns-wintrust-win_certificate) 中的 PKCS#7 SignedData 外层结构。`NO_EMBEDDED_SIGNATURE` 表示没找到支持的嵌入记录，不表示没有外置目录签名；`EMBEDDED_NOT_VERIFIED` 表示有嵌入记录，**并未**验证签名是否有效、证书链、时间戳或发布者。结构、文件和路径异常会拒绝，不用其他字符串替代检查。默认不返回验证成功状态。

## 明确同意后，才请求 Windows 验证

只有在 Windows 上且你接受 **Windows 的证书信任检查可能联网并更新系统管理的证书链缓存**，才同时传入以下两个开关及发布者证书的准确指纹：

```powershell
cargo run --locked -p vk-packaging -- verify-authenticode .\dist\vk-display-v0.1.1-windows-x64-setup.exe --native-windows --allow-windows-trust-network --expected-cert-sha256 "<从独立可信渠道取得的发布者证书 DER SHA-256>"
```

指纹是证书 DER 数据的 SHA-256，不是 EXE 的散列，也不一定是证书查看器默认显示的 SHA-1。没有指纹、没有联网许可、没有 Windows 或系统工具不能提供结果时，不会报通过。系统检查只在能核对 64 位系统 Windows PowerShell、绝对系统模块和所需命令来源时使用 [Get-AuthenticodeSignature](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.security/get-authenticodesignature?view=powershell-5.1)；不读取用户 PowerShell 配置，不自动加载同名模块，关闭 PowerShell 模块分析缓存，不改信任策略。若 Windows 选用了目录签名，脚本不把它当成此处的嵌入验证。

`WINDOWS_VALID_PINNED`（退出码 0）仅表示当前 Windows 策略报告嵌入签名为 `Valid`，且返回的签名者证书指纹与传入值相同。不能保证不同机器的信任状态、独立时间戳/吊销策略或发布资格。无签名记录/已发现但未验证/无法获得结果为退出码 1；结构错误、Windows 明确不接受或指纹不符为退出码 2。不要对来自不可信共享目录、符号链接或正在变化的文件运行，路径和文件验证是当前快照。

本增量的原生分支只通过模拟结果核验分流，尚未在真实 Windows 信任链或正式签名产物上验收；默认离线路径已与项目自己生成的未签名 GNU/NSIS 产物核对。
