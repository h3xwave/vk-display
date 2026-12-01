# Protected Windows boot mode

The existing per-user LIMITED logon task remains the normal choice: it can use the interactive Studio, tray, user wallpaper and user sensor settings. The separate protected boot task is opt-in for unattended startup before login. It runs as LocalSystem in Session 0; the scheduler records Highest, but LocalSystem is already elevated. There is deliberately no Studio pipe, preview mapping, tray, user configuration, media listener, or vendor/HTTP sensor provider in this mode. By default it uses the simulated sink. Do not enable the existing interactive USB task at the same time as protected USB boot.

An administrator who trusts the exact executable can review the intended action from **64-bit Windows PowerShell 5.1** (started as administrator, preferably without loading a profile):

```powershell
.\packaging\windows\vk-boot-task.ps1 -Enable -BinaryPath 'C:\Verified\vk-daemon.exe' -BinarySha256 '<trusted SHA-256>' -WhatIf
```

Use a trusted build/release digest, not a checksum from an untrusted mirror. Removing `-WhatIf` requests explicit consent and registers the task without running it immediately. Only add `-Usb` after separate hardware approval and successful interactive hardware verification. Status uses `-Status`; `-Disable` stops/unregisters the matching task and deliberately retains the protected files. Stopping a running task is not a guarantee of a black frame. Upgrades are not automatic; the installer rejects pre-existing target paths or tasks instead of overwriting them.

The installer creates a new protected Program Files directory (SYSTEM/Administrators only), rejects reparse points and permissive parent ACLs, verifies a pinned digest and x64 PE header, and schedules only the fixed installed command. It never auto-elevates, installs USB drivers, takes a user config or uses user-writable executables at runtime.

CI may run a PowerShell plan preview and a boot-profile isolation smoke test. It does **not** install a task, boot Windows, communicate with a device, or claim actual administrator ACL deployment and pre-logon behavior pass. Those remain part of hardware acceptance.
