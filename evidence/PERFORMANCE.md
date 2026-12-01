# Studio 性能复验（模拟，无 USB）

在同一台机器、同一桌面缩放及相同窗口状态下，从相同构建模式下的两份程序分别采样。不要同时运行其它 Studio 副本。脚本只为自己启动的后台创建临时配置并启用 `--demo --no-tray`，不注册计划任务、不连接硬件、不修改现有配置。Windows 需要桌面会话，以获得真实的 Studio 空闲工作集。

```powershell
python evidence/measure_preview.py --bin PATH-TO-BASELINE --seconds 60 --edits 40 --output before.json
python evidence/measure_preview.py --bin PATH-TO-NEW-BUILD --seconds 60 --edits 40 --output after.json
```

- `daemon_idle` 和 `studio_idle` 分开统计，不一边编辑一边做空闲采样。报告含采样期间的进程 CPU 时间、单核口径及整机逻辑核口径百分比、工作集采样峰值。不支持图形窗口的 runner 使用 `--daemon-only`；该模式不代表开窗基线。
- `edit_to_observable_framebuffer` 从 IPC 修改发送前计时，最多每 5 ms 查看一次共享预览映射，验证实际像素变成新值后停止。报告含原始样本和 nearest-rank p95。该代理指标包括 IPC、离屏渲染及共享帧发布，**不包含鼠标输入、Studio 窗口呈现、USB 或实体屏**。
- 比较时核对报告里的两份二进制 SHA-256 和环境。建议至少交替跑三轮，再看空闲 CPU、工作集及代理时延有无稳定变化。CI 快测用于防止工具失效，不用共享 runner 上的短采样来证明 Windows 性能目标达成。
