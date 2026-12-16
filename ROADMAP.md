# vk-display 路线图与交付状态

状态快照：2026-12-16 08:48 UTC。主线基准：[`master` 的 `5a2cbce`](https://github.com/h3xwave/vk-display/commit/5a2cbcea2e79a47cd246c6efce4bfa719cf27e764a24bc0db22d5244589bbb02)。候选提交不代表已合入；CI 使用模拟设备，不代替 Windows 主机和 VK03M 实屏验收。

## 当前任务

| 任务名 | 模型 | effort | 任务状态 |
|---|---|---|---|
| 开发优先级、十分钟检查和双审流程 | — | — | 已完成 |
| P0：磁盘读写速率与实时双色渐变（[`5c868ce`](https://github.com/h3xwave/vk-display/commit/5c868cefcc5c7a5f3da171b78c410970579befdf8ab6ca1f434ae7a0fe663f22) 已双审，[CI](https://github.com/h3xwave/vk-display/actions/runs/49752848798) 已通过并合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P0：后台单帧渲染与编码计时（[`544ba70`](https://github.com/h3xwave/vk-display/commit/544ba703f7b922f468bbf1cc2ab09d54f9bb1dd68306d6000f8bf3e5df48f835) 修正清黑恢复，[原候选 CI](https://github.com/h3xwave/vk-display/actions/runs/49753743714) 已通过；本次合入候选基于最新主线重新验证） | GPT‑6.3 Astra | persistent | 候选复验中；本条所在提交进入主线后视为完成 |
| P0：Studio「设备与自检」显示独立帧耗时（本地回归已验证；待后端合入再单独提交，不增加轮询） | GPT‑6.3 Astra | persistent | 进行中 |
| P0：图层显隐、锁定和置顶（原实现 [`ce361a0`](https://github.com/h3xwave/vk-display/commit/ce361a059b7694ae8e787f593ff5c2dce4b444480f57dd4bf73a56ed4804a410) 已双审并通过 [CI](https://github.com/h3xwave/vk-display/actions/runs/49753146267)；集成候选基于触控和计时提交另行复验） | 未确认 | 未确认 | 候选复验中；本条所在提交进入主线后视为完成 |
| P0：离线鼠标触控演练（[`5a2cbce`](https://github.com/h3xwave/vk-display/commit/5a2cbcea2e79a47cd246c6efce4bfa719cf27e764a24bc0db22d5244589bbb02) 双审及 [集成 CI](https://github.com/h3xwave/vk-display/actions/runs/49755010063) 已通过并合入） | 未确认 | 未确认 | 已完成 |
| P0：VK03M 点亮、方向、拔插、休眠、读数、DPI、资源和 7 天长稳验收 | — | — | 未开始 |
| P1：磁盘容量读数与卡片 | 未确认 | 未确认 | 进行中 |
| P1：`.vktheme` 单文件主题（[`07adfcc`](https://github.com/h3xwave/vk-display/commit/07adfccfaba02558ac1d1379950874961daeef1d68ce7eee9f65e4a341858004) 的正常同名导入被拒，且保存阻塞界面线程，待重审） | 未确认 | 未确认 | 打回重修 |
| P1：其余图层操作、PNG/SVG/GIF/MP4 素材组件、字体/图标、模板与状态切图 | — | — | 未开始 |
| P1：外部数据入口、组合指标/峰值、采样平滑/校准和副屏阈值告警 | — | — | 未开始 |
| P2：原生 HID 触控、校准、全局手势、擦屏锁与组件详情 | — | — | 未开始 |
| P2：多页画布、按应用切页、轮播、锁屏/睡眠与夜间显示 | — | — | 未开始 |
| P3：系统事件横幅、受控快捷动作、分应用混音和 WASAPI 频谱 | — | — | 未开始 |
| P3：高速动态推流、色彩/Gamma 校准与像素偏移 | — | — | 未开始 |

“已完成”用于已落地的流程、已通过准入且合入的功能，或有正式结果的实测。正在复审或等待 CI 的候选仍是“进行中”；被退回的版本不得合入。未派开发时标“—”，没有可确认的模型或 effort 时标“未确认”。

## 顺序和验收

| 优先级 | 依赖和验收 |
|---|---|
| P0 · 稳定基础 | 先保证现有模拟链路可复验；帧耗时区分实际渲染、实际编码、无样本和黑帧，不能把不同帧相加。布局和离线手势以回归测试验收。硬件验收单独固定构建、机型和驱动，记录点亮、方向、恢复及数据准确性。 |
| P1 · 监控与素材 | 在现有稳定的数据和配置接口上添加。覆盖缺值、真实零值、旧配置、重复名称、导入导出和回退；素材缺失不能损坏配置，保存不能阻塞界面。PNG 组件未合入，不列为支持格式。 |
| P2 · 真机交互与场景 | 先确认实体触控报告和坐标边界，再启用真实输入、手势或场景替换。验收包括不抢主屏焦点、合法操作只发生一次，以及断线、误触与锁定时都能安全退出。 |
| P3 · 自动化与性能增强 | 等可控的输入和推流可观测后，再做系统事件、混音/频谱与突发帧率。用同一台架比较延迟、带宽和资源，再决定是否默认打开。 |

## 开发、审查与合入

1. 独立功能用最多三条开发线并行，各用独立分支。每十分钟查看分支、CI 和阻塞；一项进入审查后，可把下一个无依赖的任务交给空闲开发线。
2. 候选由两位独立审查者检查：一位从实际入口验证功能与回归，一位查代码、兼容性、边界及是否引入无必要的防御、轮询或复杂度。记录通过/失败和对应提交。
3. 任一审查不通过就退回，修复后对新提交复验。只有功能审查、代码审查和该候选的 CI 都通过，才能合入 `master`。不能用前一提交的结果代替当次检查。
4. 每次准备合入都维护此页：更新任务状态、依赖和验收范围，并附公开的候选提交与测试链接。合入后用实际主线提交和完成的验证补齐记录；同一批次更新，不把计划、等待中的 CI 或待实测写成已完成。

## 合入记录

| 日期（UTC） | 交付 | 主线提交 | 已验证及剩余 |
|---|---|---|---|
| 2026-12-16 | Windows 磁盘读写速率、实时线性与径向双色渐变。缺失的磁盘计数器独立重试，另一方向不中断。 | [`5c868ce`](https://github.com/h3xwave/vk-display/commit/5c868cefcc5c7a5f3da171b78c410970579befdf8ab6ca1f434ae7a0fe663f22) | 双审及 [Linux/Windows CI](https://github.com/h3xwave/vk-display/actions/runs/49752848798) 通过，已合入。实体 VK03M 与实际主机磁盘读数待测试。 |
| 2026-12-16 | Studio 离线鼠标触控：点／长按／滑动、十字准星、原始模拟坐标与 180° 画布坐标。 | [`5a2cbce`](https://github.com/h3xwave/vk-display/commit/5a2cbcea2e79a47cd246c6efce4bfa719cf27e764a24bc0db22d5244589bbb02) | 双审及 [Linux/Windows CI](https://github.com/h3xwave/vk-display/actions/runs/49755010063) 通过，已合入。仅单鼠标模拟，未验实体 HID。 |
| 2026-12-16 | 后台分别报告实际渲染、编码的帧号与微秒耗时；清黑和提前恢复不污染普通帧。 | [本次合入候选](https://github.com/h3xwave/vk-display/tree/dot/vk-land-timing)；以该提交进入 `master` 为准。 | [原候选](https://github.com/h3xwave/vk-display/commit/544ba703f7b922f468bbf1cc2ab09d54f9bb1dd68306d6000f8bf3e5df48f835)的 Linux/Windows CI 已通过；集成候选需复验。模拟不产生 USB 编码样本，尚无 VK03M 实屏实测。 |
| 2026-12-16 | Studio 图层显隐、锁定和置顶；隐藏卡片保留布局槽，不绘制或更新它的输出。 | [本次合入候选](https://github.com/h3xwave/vk-display/tree/dot/vk-land-layers)；以该提交进入 `master` 为准。 | 原图层实现通过双审和 [Linux/Windows CI](https://github.com/h3xwave/vk-display/actions/runs/49753146267)；当前候选另验图层、渐变、吞吐与离线触控的共同回归，实体屏待验。 |

## 可复验范围

- [当前主线提交的集成 CI](https://github.com/h3xwave/vk-display/actions/runs/49755010063) 已通过 Linux/Windows 构建、单测、模拟联调及 Windows 便携包验证。
- 真机验证记录从 [验收表](evidence/ACCEPTANCE.md) 和 [验收手册](evidence/REAL_MACHINE_GUIDE.md) 查找。没有 VK03M 实机结果前，不宣称物理屏输出、触控、重连、资源上限或长稳通过。
