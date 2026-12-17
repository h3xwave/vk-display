# 15 套内建主题的软件截图基线

基线从实际的三个配置初始预设和十二个内建参考主题生成，不读取用户配置、设备、
原有图片或系统传感器。用合成 CPU/GPU/磁盘/网络/音乐数据，固定日期、时间、
帧号、locale 和锁定的测试字体，调用正常的软件渲染器。常规 Studio 的字体逻辑
不变；此固定字形集不覆盖本机 CJK 字体、系统字形或文本选择。

`reference_theme_baseline.tsv` 按发行顺序记录每套实际主题的逻辑图层位置、大小、
可见性与整体翻转，以及 960×360 原始 RGBA 和两个旋向完整 UYVY 帧（含头尾）
的 CRC32。45 张 PNG 不进入版本库；CRC32 只用于发现基线变化，不做来源验证。

在仓库运行：

```sh
cargo test --offline --locked -p vk-core all_factory_presets_match_the_software_baseline
```

测试验证 15 套布局均在画布内、固定输入下的像素不变，并检查两个旋向编码的头尾。
它也由工作区普通测试运行，不是手动跳过的验收项。
需要人工查看截图或更新基线时，指定一个**尚不存在**的输出目录：

```sh
VK_THEME_BASELINE_OUTPUT=/path/to/new-review-dir \
  cargo test --offline --locked -p vk-core all_factory_presets_match_the_software_baseline
```

导出 15 张横向 PNG、各 15 张 90° 与 270° 的可查看 PNG，以及重新计算的 TSV。
发现变化时仍会失败，仅写指定输出目录，不改仓库里的真值。先审查具体差异，再有意
替换仓库中的 TSV，重新跑测试。旋转 PNG 用来查视角；真实帧编码另有独立 CRC 和头尾
检查，不把 PNG 当成设备传输记录。

这些是固定输入的软件证据，不是 15 套在实体 VK03M 上的亮度、色彩或旋向验收。
