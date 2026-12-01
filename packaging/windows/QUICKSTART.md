# VK Display · Windows x64 便携版

1. 解压整个 ZIP 到有写权限的目录，保留 `portable.flag`。如果旧版仍在运行，请先从托盘退出旧后台；仅关闭 Studio 不会结束后台。
2. 双击 `vk-studio.exe`。用「故障演练」体验模拟画面，不写入 USB、不安装驱动，不需要管理员权限。
3. 在 Studio 中可核对程序版本和运行模式。验收时请区分模拟联调与真实设备试用。

ZIP 旁的 `.sha256` 可用 `Get-FileHash .\vk-display-*-windows-x64-portable.zip -Algorithm SHA256` 核对；`SHA256SUMS.txt` 则是包内成员的校验值。包未签名，不要求关闭 Windows 安全防护。没有实体设备验收结论、驱动或自动更新。程序、源码、依赖声明和许可位置参见 `BUILD.txt`。
