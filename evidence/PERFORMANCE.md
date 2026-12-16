# Studio 性能复验（模拟，无 USB）

在同一台机器、同一桌面缩放及相同窗口状态下，从相同构建模式下的两份程序分别采样。不要同时运行其它 Studio 副本。脚本只为自己启动的后台创建临时配置并启用 `--demo --no-tray`，不注册计划任务、不连接硬件、不修改现有配置。Windows 需要桌面会话，以获得真实的 Studio 空闲工作集。

## 后台状态中的单帧开销

`vk-daemon ctl status` 的 `frame_timing` 给出最近一次可用的 `render`（后台渲染已发布画面）和 `encode`（USB 路径真正执行的像素编码），各含 `frame_no` 和微秒值 `elapsed_us`。只有同一后台实例、同一帧号才能对照；输出线程可能跳过中间帧。时间不含帧拷贝（含可选输出色彩校准和夜间调暗）、共享预览、窗口绘制或 USB 传输。编码成功也不代表实屏已收到。

暂无样本时省略对应字段。模拟输出不运行 USB 编码；清黑和缓存重发不会制造新的编码样本。空闲或暂停时样本仍指向最近实际测量的帧，并不代表刚测到一次。

## 输出色彩校准

Studio「设备与自检 → 推流与传感器配置 → 输出色彩校准」可调对比度（50–150%）和 Gamma（50–200%，100% 即 1.0）。100%／100% 和「重置色彩」关闭校色（夜间调暗独立生效）；Gamma 高于 100% 提亮暗部。校准作用于 daemon 已渲染帧的输出副本：模拟输出和 Studio 实时预览显示同一份 RGB，Windows USB 也把这份 RGB 送入现有编码。素材、主题、Windows／显卡色彩、旋转和触控坐标不变，清黑不经校准。实时预览不是实屏颜色回读，不能用它确认面板观感或 USB 传输。

Studio 同组「夜间软件调暗」默认关闭。开始和结束为本机当地时间（24 小时制，含开始、不含结束）；开始晚于结束则跨午夜，起止相同或亮度为 100% 不调暗。夏令时跳过的时间不会被补播；重复的当地时间两次都按同一规则。亮度为校色后的 RGB 百分比（5–100%），只改变输出和实时／模拟预览的像素，不是面板背光，不会切换电源或唤醒设备；清黑仍是纯黑。设置仅保存在本机显示配置，不随画布页和主题迁移。

A/B 性能测试应两侧都用同一组输出色彩与夜间亮度设置。只有校色或调暗生效时才在输出复制时逐通道查同一张固定表；表在生效的设置变化时更新，不加帧缓冲、线程或采样频率。

## 采样与核对

为这一组环境起一个不含个人信息的标签。只有机器、电源配置、桌面缩放、窗口状态和渲染器设置都一致时，才在两份报告用同一个 `--context`。它不是机器身份证明；脚本不会读取或记录主机名。

```powershell
python evidence/measure_preview.py --bin PATH-TO-BASELINE --seconds 60 --warmup 8 --edits 40 --context local-100pct --build-profile release --output before.json
python evidence/measure_preview.py --bin PATH-TO-NEW-BUILD --seconds 60 --warmup 8 --edits 40 --context local-100pct --build-profile release --output after.json
python evidence/measure_preview.py compare before.json after.json --before-bin PATH-TO-BASELINE --after-bin PATH-TO-NEW-BUILD --output comparison.md
```

两次采样都用同一份脚本。报告核对参数、可观察环境、脚本和实际应用的模拟配置摘要；模式、输入或环境不一致，或任一采样阶段没有跑满要求的时长时停止，不输出看似可比的差值。旧版 JSON 缺少这些元数据，需重新采样。已有输出文件不会被覆盖；交替多轮请分别命名。若不再持有两份二进制，可同时省略 `--before-bin` 与 `--after-bin`；报告会明确标记只展示记录的摘要，没有复验文件。两份二进制摘要相同，则比较的是重复采样波动，而不是版本变化。只有实际比较成功才会生成 Markdown。

## 如何读报告

- `daemon_idle` 和 `studio_idle` 分开统计，不一边编辑一边做空闲采样。报告含采样期间的进程 CPU 时间、单核口径及整机逻辑核口径百分比、工作集采样峰值。对比表 CPU 差值是百分点，内存是 MiB。
- 没有图形窗口的 runner 可对两个版本都使用 `--daemon-only`，前提是该 runner 仍支持后台本地 IPC；不能拿这个结果和开窗样本比较。若环境限制使 IPC 无法启动，离线测试夹具只能验证报告逻辑，不能代替性能数据。
- `edit_to_observable_framebuffer` 从 IPC 修改发送前计时，每次未观测到目标像素时等待 5 ms 再查共享预览映射；验证实际像素变成新值后停止。JSON 含原始样本和 nearest-rank p95。该代理指标包括 IPC、离屏渲染及共享帧发布，**不包含鼠标输入、Studio 窗口呈现、USB 或实体屏**。
- 建议在独占机器至少交替跑三轮，再看空闲 CPU、工作集及代理时延有无稳定变化。CI 快测用于防止工具失效，不用共享 runner 上的短采样来证明 Windows 性能目标达成。没有同条件可比数据时，不作性能判断。
