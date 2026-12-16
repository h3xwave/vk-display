# vk-display 路线图与交付状态

状态快照：2026-12-16 16:26 UTC。当前主线：`master` 的 [`9108c6f`](https://github.com/h3xwave/vk-display/commit/9108c6ff0a2abcb11185390896f2b4daeed4ee93af5fec31cc00d3069aded4ad)。该快照区分已合入和候选版本；自动检查不代替 Windows 主机与 VK03M 实屏验收。

合入顺序：传感器校准、VK03M 只读取证、传感器显示历史及本地静态 PNG 已合入。PNG 的独立双审和[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49769694052) 已通过。[文本卡 `ede7cdc`](https://github.com/h3xwave/vk-display/commit/ede7cdc3d805cf1eec9d127b47972190a00ce95d46a884b43e18fe154af6e8d5) 双审和[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49771122755) 已通过并合入。[手动画布页 `7005197`](https://github.com/h3xwave/vk-display/commit/70051974b0ce63b9bf943403c948a4b86277091db7ae4ba2e80bf465e3b856ec) 已过双审与[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49772069097)，已合入。温度卡阈值变色与慢呼吸组合 [`2f541b6`](https://github.com/h3xwave/vk-display/commit/2f541b6fe93c426527d551df2cd0b2fe64cebe9b5a14b8ff2fb97b5239e92626) 已合入，[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49773069163) 通过。输出对比度／Gamma [`e30e578`](https://github.com/h3xwave/vk-display/commit/e30e5781be734121bbec538a77ee24b7437a47ad24d62f04d5f711ed56fc5067) 已合入，[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49774585462) 通过。GIF [`649a620`](https://github.com/h3xwave/vk-display/commit/649a620d5f78d01b396e28c5e14eca9dc53f70963709d031fae9d673c74476a4) 和定时画布页轮播 [`95e45ca`](https://github.com/h3xwave/vk-display/commit/95e45ca65c49ea8eb0184b2b75ff49f8be179e737c54b3231d49c5952e83b95d) 均通过双审及原生 CI，已依次合入（[GIF CI](https://github.com/h3xwave/vk-display/actions/runs/49781062425)、[轮播 CI](https://github.com/h3xwave/vk-display/actions/runs/49781938218)）。夜间软件调暗 [`5a9dcf7`](https://github.com/h3xwave/vk-display/commit/5a9dcf765247653fc432ec7c23c277ea3c6695c1b26eb1c2ec09083d0b61b937) 以轮播为父，双审和[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49784128957)通过并已合入。本地 JSON 修订 [`d960909`](https://github.com/h3xwave/vk-display/commit/d9609090e4dab310104c1c84feafffd4fa71527f0f400f35ce1a19a11cecc0d0) 保留普通固定卷读取及授权变更，双审和[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49790760393) 通过，已合入。静态 SVG [`40b9f7e`](https://github.com/h3xwave/vk-display/commit/40b9f7e08b61e6dec489e0a99a2af49d9ad17c96491ec5f7fae0e34475c47c41) 复用其共享文件句柄，独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49794616385) 通过，已合入。

组合功耗一期 [`e50cb13`](https://github.com/h3xwave/vk-display/commit/e50cb13f1a9b2231fbe7ba860e44d30022a36aca0b2971db5ff536cafa662b22) 已通过独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49797270697) 并合入。Windows 锁屏软件清黑 [`8a3e4f3`](https://github.com/h3xwave/vk-display/commit/8a3e4f339d360bb36e6da46a8a14a21856217975537bec3b2a0ba7756414f06a) 以该提交为父，已通过独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49800158943) 并合入。验证覆盖 Windows 原生合成 WTS 会话通知，以及运行实际进程的并发 IPC 和帧模拟；真实 Windows 锁屏和 VK03M 实屏另验。锁屏只读取证修订 [`a6f2f02`](https://github.com/h3xwave/vk-display/commit/a6f2f022e9237c3b8886ab2c5bcabbb5136a0ed21d63f8ef58097694f4d78f8b) 已通过独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49807041439) 并合入；已验证的是软件状态及模拟，不能据此判断屏幕是否点亮。

## 当前任务

| 任务名 | 模型 | effort | 任务状态 |
|---|---|---|---|
| 开发优先级、十分钟检查和双审流程 | — | — | 已完成 |
| P0：磁盘读写速率与实时双色渐变（[`5c868ce`](https://github.com/h3xwave/vk-display/commit/5c868cefcc5c7a5f3da171b78c410970579befdf8ab6ca1f434ae7a0fe663f22) 已双审，[CI](https://github.com/h3xwave/vk-display/actions/runs/49752848798) 已通过并合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P0：后台单帧渲染与编码计时（[PR #3](https://github.com/h3xwave/vk-display/pull/3) 已合入；[原分支 CI](https://github.com/h3xwave/vk-display/actions/runs/49753743714) 和[组合主线 CI](https://github.com/h3xwave/vk-display/actions/runs/49757214148) 均已通过） | GPT‑6.3 Astra | persistent | 已完成 |
| P0：Studio「设备与自检」显示独立帧耗时（沿用现有状态轮询，分别显示渲染、USB 编码的帧号和微秒；保留 FPS 并区分缺值；[`6a4f129`](https://github.com/h3xwave/vk-display/commit/6a4f1299a9df966d4a57799f3f53569615ad273c9422c5ee3d05a545973a799c) 已过双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49764707891) 并合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P0：图层显隐、锁定与置顶（[集成提交 `c8f21f3`](https://github.com/h3xwave/vk-display/commit/c8f21f3be7fc9da5b13bcbc0c24536cbe1fdeb6c52986fc0895d142b0ded83e9) 已合入，[CI](https://github.com/h3xwave/vk-display/actions/runs/49759081242) 已通过） | GPT‑6.3 Astra | persistent | 已完成 |
| P0：离线鼠标触控演练（[`5a2cbce`](https://github.com/h3xwave/vk-display/commit/5a2cbcea2e79a47cd246c6efce4bfa719cf27e764a24bc0db22d5244589bbb02) 双审及 [集成 CI](https://github.com/h3xwave/vk-display/actions/runs/49755010063) 已通过并合入） | 未确认 | 未确认 | 已完成 |
| P0：[Windows／VK03M 只读状态取证](evidence/REAL_MACHINE_GUIDE.md)（限量采集脱敏软件状态；[`ba3b008`](https://github.com/h3xwave/vk-display/commit/ba3b008920b21cdf420222d75ee2537ff123c9df81fecc8c0303836bbf8f4679) 已合入，双审和 [CI](https://github.com/h3xwave/vk-display/actions/runs/49767302129) 通过，不代替真机验收） | GPT‑6.3 Astra | persistent | 已完成 |
| P0：锁屏取证字段校准（保留旧手动清黑字段；分别显示手动和自动控制，冻结不明或缺字段时标为 `null`；`false` 不代表背光开启或实屏点亮；[`a6f2f02`](https://github.com/h3xwave/vk-display/commit/a6f2f022e9237c3b8886ab2c5bcabbb5136a0ed21d63f8ef58097694f4d78f8b) 双审及 [原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49807041439) 通过并合入，实屏未验） | GPT‑6.3 Astra | persistent | 已完成 |
| P0：VK03M 点亮、方向、拔插、休眠、读数、DPI、资源和 7 天长稳验收 | — | — | 未开始 |
| P0：[Windows 锁屏 opt-in 真机验收](evidence/ACCEPTANCE.md)（分别记录可选关闭行为、锁屏清黑、可靠解锁和手动暂停／清黑；软件状态快照不作实体屏回读） | — | — | 未开始 |
| P1：磁盘容量读数与卡片（[PR #1](https://github.com/h3xwave/vk-display/pull/1) 已合入；[原分支 CI](https://github.com/h3xwave/vk-display/actions/runs/49754718158) 和[组合主线 CI](https://github.com/h3xwave/vk-display/actions/runs/49757214148) 均已通过） | 未确认 | 未确认 | 已完成 |
| P1：[单文件主题包 v1：布局＋静态壁纸](evidence/VK_THEME_PACKAGE.md)（[修订 `4fb18c7`](https://github.com/h3xwave/vk-display/commit/4fb18c78bbb5a7ec49fa307ba5605d7af2068604866acf6312c2f98aa4b4e989) 双审及 [CI](https://github.com/h3xwave/vk-display/actions/runs/49763799495) 已通过，已合入 `master`；保留壁纸通道和位深） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：主题包跨机恢复一期（只打包显式勾选 PNG／SVG 的主图净化副本，不带温度备用；无选图仍导出 V1，V2 需要新版。[`f769f19`](https://github.com/h3xwave/vk-display/commit/f769f192ce1e48e753ff32606bb9f1a4137ab326d5268b2f65b59d43e3b366ca) 双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49817515065) 通过，含 Windows 干净配置恢复回归，已合入；实屏未验） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：主题包跨机恢复后续（自定义字体待支持并确认可分发；不包含本机温度切图备份） | — | — | 未开始 |
| P1：[本地静态 PNG 图片组件](evidence/PNG_COMPONENT.md)（缩放、不透明度、核对实例与配置版本后同路径重导；主题不附带组件原图或路径。精确版本已双审及原生 CI，已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：静态壁纸构图 · 铺满裁剪／完整显示（默认铺满，完整显示将选区居中留黑；路径为空时仍能切回铺满，再保存为旧版可读配置或主题。[`2f18a4a`](https://github.com/h3xwave/vk-display/commit/2f18a4ad605a294b8deb6d980592e332fa9d6a450c7ee98908bb42ca89b7ebb0) 双审和 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49811779972) 通过并合入；未验实体屏） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：自定义文本卡（绑定现有实时指标，未知和缺测显示 --，不执行公式；精确组合已双审及[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49771122755)，已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：状态驱动切图一期（可选 CPU／GPU 显示温度 ≥ 阈值，切换两个本地静态 PNG；缺测或备用不可用回主图。[`b8b9288`](https://github.com/h3xwave/vk-display/commit/b8b9288913cb85ca2c46bde536f634a1641060d0074b9d8f839dcabbb793ddb2) 已通过双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49805082328) 并合入；包含 Windows 普通模拟，没有实机传感器或实体屏验收） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：按风扇转速调整 GIF 一期（默认不跟随，沿用当前画布指定的 CPU／GPU 风扇角色，0.5／1／2 倍；缺测及冲突回原速，不增加采样或 FPS；本地独立双审已过，精确候选待正式双审与原生 CI，未验真实风扇或实体屏） | GPT‑6.3 Astra | persistent | 进行中 |
| P1：状态驱动切图后续（更多数据源、更多素材与自定义动画倍速） | — | — | 未开始 |
| P1：[本地 GIF 动图组件](evidence/PNG_COMPONENT.md)（沿用图片图层、文件时序与循环，GIF 自身不提高推流帧率；[`649a620`](https://github.com/h3xwave/vk-display/commit/649a620d5f78d01b396e28c5e14eca9dc53f70963709d031fae9d673c74476a4) 双审及[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49781062425)通过，已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：[本地静态 SVG 图片组件](evidence/PNG_COMPONENT.md)（Windows 固定本地卷；路径、形状、填充和透明，文字须转成路径；已过双审和 Windows 原生软件验证并合入，未验实体屏） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：自由布局画布对齐提示（主线已有邻卡边缘辅助线与 8 像素网格。只在开启吸附且自由拖动原落点确切对齐画布可放区域边界或中心时加线；邻卡线仍优先，不改变吸附、落点及纯净预览；[`6cc1901`](https://github.com/h3xwave/vk-display/commit/6cc19013f223ca3df76dc5735f9b72c1f9a816fa63d0aac495c019075e99fb83) 已合入，[同一提交的原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49834947605) 通过，覆盖 Studio 内合成指针拖动；不代表实体屏或触控验收） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：图层列表拖拽释放落点（主线已有拖拽排序和目标指示；修正列表与画布的实际主键落点，不改重排规则；[`177cb86`](https://github.com/h3xwave/vk-display/commit/177cb86e64b029294a989a6d62bf1890b398aef14e94656e2966fb64988c5c2f) 独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49802545859) 通过，已合入。Windows 原生测试用合成指针，不代表实体指针或实屏触控验收） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：内置表盘／环形仪表图标（只选自带图标或恢复默认，不导入素材。[`c020db1`](https://github.com/h3xwave/vk-display/commit/c020db11ed4ecab9e1e3f7ab5cf323136e90a5b633a1d9df1868e6fab6386372) 已通过独立双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49820328599)，验证真实 Studio 选择、软件像素及 V1／V2 往返；已合入，未验实体。给不支持新字段的旧版，请按[主题兼容说明](evidence/VK_THEME_PACKAGE.md#给旧版-studio-分享)复位后导出 V1） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：图片组件可选单色着色（默认原色；共享 PNG／GIF／SVG 合成的透明度与原帧节奏，主备图一致；主题保留视觉属性但不带源路径；[`c9ecd3e`](https://github.com/h3xwave/vk-display/commit/c9ecd3e079a79a4d15a063becd125d862023f2838981be9e368f77f6c91bfdc4) 已通过独立双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49825779853)，已合入；验证覆盖 Studio 与原生软件模拟，未验实体 VK03M） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：图片组件贴合轮廓一期（可选圆角裁切，仅图片外框；保留已有缩放／着色／透明度与帧节奏，不含自定义裁切路径。[`a6c277f`](https://github.com/h3xwave/vk-display/commit/a6c277fc7203827a05d160b43c92ca92956831111bc8fc76c9907bc0ef3dfeed) 已过独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49831650175) 并合入；验证覆盖原生软件模拟，未验实体 VK03M） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：其余图层操作、MP4、自定义字体与通用素材库（内置仪表图标不等同于可导入和复用的素材库） | — | — | 未开始 |
| P1：传感器校准（CPU/GPU 温度与功耗仅校准显示值；[`19776ba`](https://github.com/h3xwave/vk-display/commit/19776ba54e0e54ee97050b543db502cb91babc1ced95697244e630e0384e0ab6) 已合入，双审和 [CI](https://github.com/h3xwave/vk-display/actions/runs/49766762201) 通过） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：CPU/GPU 温度和功耗的本次运行极值（按真实通道记录校准后、未平滑的最小/最大值；不跨后台重启） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：可选显示平滑（默认关闭，沿用采样节奏；只改变上述四路显示值，不影响原始温度告警） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：CPU/GPU 温度阈值变色（默认关闭、只读显示温度；缺测或降温恢复原配色，不改系统告警和采样；组合双审与原生 CI 通过，已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：温度卡可选慢呼吸（达到阈值才平滑变色，每四秒一周期；缺测、降温、隐藏或关闭时不安排动画帧。组合双审与原生 CI 通过，已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：可选本地 JSON 文本数据源（Windows；只读授权且当前可见的键，主题与状态不携授权或数值；缺值／过期显示 --。旧候选已退回；修订按实际配置名检查侧车、撤销未准入的队列任务；精确版本双审与原生 CI 已过，已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：组合指标一期 · CPU + GPU 功耗估算（文本卡内置；任一路缺测显示 --；不代表插座实测。双审与[Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49797270697)通过，[`e50cb13`](https://github.com/h3xwave/vk-display/commit/e50cb13f1a9b2231fbe7ba860e44d30022a36aca0b2971db5ff536cafa662b22) 已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：文本卡可配置组合一期（可选 CPU＋GPU 显示功耗、网络收发或全机磁盘读写，只用现有样本；缺一显示 --。[`38950f2`](https://github.com/h3xwave/vk-display/commit/38950f2a5c01761ba161951f7bcf9881f0756c5c7dd16de5fb36157f80759f10) 已过独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49828330442) 并合入；软件合成采样和渲染验证，不代表真实机器计数器或实体屏） | GPT‑6.3 Astra | persistent | 已完成 |
| P1：更多有实际用途的组合指标（不承诺通用公式） | — | — | 未开始 |
| P1：HTTP／脚本数据入口 | — | — | 未开始 |
| P2：离线演练 CPU／GPU 卡片下钻（仅 Studio 鼠标演练中点按时读取已有负载、温度和功耗；缺值或快照失效显示 --，恢复后重按。[`9108c6f`](https://github.com/h3xwave/vk-display/commit/9108c6ff0a2abcb11185390896f2b4daeed4ee93af5fec31cc00d3069aded4ad) 已过独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49840877858) 并合入；原生覆盖 Studio 合成指针和软件快照，不是 HID，未验实体） | GPT‑6.3 Astra | persistent | 已完成 |
| P2：原生 HID 触控、校准、全局手势、擦屏锁与实体组件详情 | — | — | 未开始 |
| P2：手动画布页（用已有预设命名另存及切换；不改采样、画面方向和设备设置；重启恢复已保存画面，不持久化同画面的页名；[`7005197`](https://github.com/h3xwave/vk-display/commit/70051974b0ce63b9bf943403c948a4b86277091db7ae4ba2e80bf465e3b856ec) 双审和原生 CI 通过并合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P2：定时轮播已保存画布页（默认关闭；后台临时切换布局与背景，不写回工作画布；[`95e45ca`](https://github.com/h3xwave/vk-display/commit/95e45ca65c49ea8eb0184b2b75ff49f8be179e737c54b3231d49c5952e83b95d) 双审及[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49781938218)通过，已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P2：[Windows 锁屏时软件清黑](evidence/PERFORMANCE.md#windows-锁屏的软件输出)（可选，默认关闭；未确认会话状态时保持黑屏，可靠解锁不撤销手动暂停或清黑；不操作 Windows 锁屏、背光或电源。双审、原生合成 WTS 与真实进程并发模拟已过，已合入；真实 Windows 锁屏及实屏待验） | GPT‑6.3 Astra | persistent | 已完成 |
| P2：按 Windows 前台应用切换已保存页（默认关闭，仅匹配手填的本机 .exe 文件名，锁屏清黑时不查询，手动选择优先；[`f1ca7d0`](https://github.com/h3xwave/vk-display/commit/f1ca7d0d3b2e086ca20023474b912a712c135312da8d4d7f7b8dcbbae37aa24d) 已通过双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49814595673) 并合入；原生软件回归使用合成前台，未验真实 Windows 前台或实体屏） | GPT‑6.3 Astra | persistent | 已完成 |
| P2：独立睡眠联动 | — | — | 未开始 |
| P2：[夜间定时软件调暗](evidence/PERFORMANCE.md#输出色彩校准)（默认关闭，按本机时间，可跨午夜；只改软件输出，不改背光或电源。精确集成候选双审及[原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49784128957)通过，已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P3：本机主动提示条（仅 CLI／Studio 显式触发，单条约 3 秒，不保存；暂停、清黑或锁屏遮罩时不接受，恢复不重放。[`a8fbc9b`](https://github.com/h3xwave/vk-display/commit/a8fbc9b1ac5fc963d0fae1a876dbc891ba4b1bbe26a4f417477cfddf71c291cb) 已过独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49822902946)，已合入；Windows 以命名管道及合成锁屏验证软件帧，非实体屏。不监听系统事件，不提供 HTTP 或脚本入口） | GPT‑6.3 Astra | persistent | 已完成 |
| P3：系统事件横幅、受控快捷动作、分应用混音和 WASAPI 频谱 | — | — | 未开始 |
| P3：推流前对比度／Gamma（默认原色；软件输出和实时／模拟预览同口径。双审与原生 CI 通过，已合入） | GPT‑6.3 Astra | persistent | 已完成 |
| P3：高速动态推流与像素偏移 | — | — | 未开始 |

“已完成”用于已落地的流程、已通过准入且合入的功能，或有正式结果的实测。正在复审或等待 CI 的候选仍是“进行中”；被退回的版本不得合入。未派开发时标“—”，没有可确认的模型或 effort 时标“未确认”。 模型与 effort 按当前交付或复审配置记录，不追溯改写未确认的历史执行配置。

## 顺序和验收

| 优先级 | 依赖和验收 |
|---|---|
| P0 · 稳定基础 | 先保证现有模拟链路可复验；帧耗时区分实际渲染、实际编码、无样本和黑帧，不能把不同帧相加。布局和离线手势以回归测试验收。硬件验收单独固定构建、机型和驱动，记录点亮、方向、恢复及数据准确性。 |
| P1 · 监控与素材 | 在现有稳定的数据和配置接口上添加。覆盖缺值、真实零值、旧配置、重复名称、导入导出和回退；素材缺失不能损坏配置，保存不能阻塞界面。PNG、GIF 和静态 SVG 已合入。SVG 已验证 Windows 固定盘普通文件、透明像素和同路径重导，实体 VK03M 待验。主题包跨机恢复：在没有源文件的干净第二配置中恢复打包的素材、兼容旧 V1；本地路径、JSON 授权、设备设置不随包。MP4、状态驱动切图另列。 |
| P2 · 真机交互与场景 | 先确认实体触控报告和坐标边界，再启用真实输入、手势或场景替换。验收包括不抢主屏焦点、合法操作只发生一次，以及断线、误触与锁定时都能安全退出。 |
| P3 · 自动化与性能增强 | 等可控的输入和推流可观测后，再做系统事件、混音/频谱与突发帧率。用同一台架比较延迟、带宽和资源，再决定是否默认打开。 |

## 开发、审查与合入

1. 独立功能最多用四条开发线并行，每条明确指定 `GPT‑6.3 Astra / persistent`，各用独立分支。每十分钟查看分支、CI 和阻塞；一项进入审查后，可把下一个无依赖的任务交给空闲开发线。
2. 候选由两位独立审查者检查：一位从实际入口验证功能与回归，一位查代码、兼容性、边界及是否引入无必要的防御、轮询或复杂度。记录通过/失败和对应提交。
3. 任一审查不通过就退回，修复后对新提交复验。只有功能审查、代码审查和该候选的 CI 都通过，才能合入 `master`。不能用前一提交的结果代替当次检查。
4. 每次准备合入都维护此页：更新任务状态、依赖和验收范围，并附公开的候选提交与测试链接。合入后用实际主线提交和完成的验证补齐记录；同一批次更新，不把计划、等待中的 CI 或待实测写成已完成。

## 合入记录

| 日期（UTC） | 交付 | 主线提交 | 已验证及剩余 |
|---|---|---|---|
| 2026-12-16 | Windows 磁盘读写速率、实时线性与径向双色渐变。缺失的磁盘计数器独立重试，另一方向不中断。 | [`5c868ce`](https://github.com/h3xwave/vk-display/commit/5c868cefcc5c7a5f3da171b78c410970579befdf8ab6ca1f434ae7a0fe663f22) | 双审及 [Linux/Windows CI](https://github.com/h3xwave/vk-display/actions/runs/49752848798) 通过，已合入。实体 VK03M 与实际主机磁盘读数待测试。 |
| 2026-12-16 | Studio 离线鼠标触控：点／长按／滑动、十字准星、原始模拟坐标与 180° 画布坐标。 | [`5a2cbce`](https://github.com/h3xwave/vk-display/commit/5a2cbcea2e79a47cd246c6efce4bfa719cf27e764a24bc0db22d5244589bbb02) | 双审和[集成 CI](https://github.com/h3xwave/vk-display/actions/runs/49755010063) 通过。仅单鼠标模拟，未验实体 HID。 |
| 2026-12-16 | Windows 容量卡：按本地盘符显示容量；读写速率仍明确为全机值。 | [`76c88c7`](https://github.com/h3xwave/vk-display/commit/76c88c71494a7e0f3bc2af6d1762777f80d20ff1b921bfe0d61ae831613f9ca7) · [PR #1](https://github.com/h3xwave/vk-display/pull/1) | [原提交 `c2587fc`](https://github.com/h3xwave/vk-display/commit/c2587fc655dd2943c1f17894c4a4ac1c93babadee8dc739da8f8cd1511e71be5) 的[分支 CI](https://github.com/h3xwave/vk-display/actions/runs/49754718158) 和[组合 CI](https://github.com/h3xwave/vk-display/actions/runs/49757214148) 均已通过，实际 Windows 盘符待验收。 |
| 2026-12-16 | 后台状态接口报告渲染与 USB 编码独立的帧号和微秒耗时，清黑和缓存重发不会制造编码读数。 | [`523af28`](https://github.com/h3xwave/vk-display/commit/523af28bccea9b3b535527c86b1b52dadef852c2d8a68403906ee095a236e2f8) · [PR #3](https://github.com/h3xwave/vk-display/pull/3) | [原提交 `544ba70`](https://github.com/h3xwave/vk-display/commit/544ba703f7b922f468bbf1cc2ab09d54f9bb1dd68306d6000f8bf3e5df48f835) 的[分支 CI](https://github.com/h3xwave/vk-display/actions/runs/49753743714) 和[组合 CI](https://github.com/h3xwave/vk-display/actions/runs/49757214148) 均已通过，实体 VK03M 待实测。没有同时合入 Studio 耗时界面。 |
| 2026-12-16 | Studio 图层显隐、锁定和置顶；隐藏图层保留布局位置。 | [`c8f21f3`](https://github.com/h3xwave/vk-display/commit/c8f21f3be7fc9da5b13bcbc0c24536cbe1fdeb6c52986fc0895d142b0ded83e9) | 双审及 [集成 CI](https://github.com/h3xwave/vk-display/actions/runs/49759081242) 已过，包含磁盘卡、渐变和离线触控回归；未验实体屏。 |
| 2026-12-16 | Studio 单文件主题：画布及静态壁纸可分享，兼容旧 JSON；同名不覆盖，保存壁纸不占界面线程，保留壁纸通道与位深。 | [`4fb18c7`](https://github.com/h3xwave/vk-display/commit/4fb18c78bbb5a7ec49fa307ba5605d7af2068604866acf6312c2f98aa4b4e989) · [PR #2](https://github.com/h3xwave/vk-display/pull/2) | 双审及 [Linux/Windows 独立 CI](https://github.com/h3xwave/vk-display/actions/runs/49763799495) 通过，已合入。未包含 SVG、自定义字体或实体屏验证。 |
| 2026-12-16 | Studio「设备与自检」保留 FPS，分别显示后台渲染和 USB 编码的帧号与微秒，不额外轮询。 | [`6a4f129`](https://github.com/h3xwave/vk-display/commit/6a4f1299a9df966d4a57799f3f53569615ad273c9422c5ee3d05a545973a799c) | 双审、设备页回归及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49764707891) 已过；仅软件与模拟验证，实体 USB 传输及 VK03M 待实测。 |
| 2026-12-16 | Studio 手动画布页：命名另存和切换布局与背景，不改采样、画面方向和设备设置。 | [`7005197`](https://github.com/h3xwave/vk-display/commit/70051974b0ce63b9bf943403c948a4b86277091db7ae4ba2e80bf465e3b856ec) | 功能、代码双审和 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49772069097) 通过；未验实体 VK03M。 |
| 2026-12-16 | 本地 GIF 图片组件：支持文件帧时序与循环，暂停时冻结，沿用原有推流节奏。 | [`649a620`](https://github.com/h3xwave/vk-display/commit/649a620d5f78d01b396e28c5e14eca9dc53f70963709d031fae9d673c74476a4) | 双审及 [原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49781062425)通过；包含真实模拟帧与导入回归，未验实体 VK03M。 |
| 2026-12-16 | 已保存画布页定时轮播：投影布局与背景，不覆盖工作配置；GIF、媒体与帧身份随输出页。 | [`95e45ca`](https://github.com/h3xwave/vk-display/commit/95e45ca65c49ea8eb0184b2b75ff49f8be179e737c54b3231d49c5952e83b95d) | 双审及 [原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49781938218)通过；包含原生模拟，未验实体 VK03M。 |
| 2026-12-16 | Windows 本地静态 SVG 图片组件：支持路径、形状、填充与透明；文字须先转成路径。 | [`40b9f7e`](https://github.com/h3xwave/vk-display/commit/40b9f7e08b61e6dec489e0a99a2af49d9ad17c96491ec5f7fae0e34475c47c41) | 已过双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49794616385)；Windows 普通固定卷文件、透明渲染、校验后重导及模拟帧均已验证。未验实体 VK03M。 |
| 2026-12-16 | 文本卡组合功耗估算：CPU 与 GPU 显示功耗之和；任一路缺测时不生成估算，不计其他部件。 | [`e50cb13`](https://github.com/h3xwave/vk-display/commit/e50cb13f1a9b2231fbe7ba860e44d30022a36aca0b2971db5ff536cafa662b22) | 已过独立双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49797270697)；覆盖双通道、真实零值、缺测与渲染，未验证 Windows 实机传感器读数或插座功耗。 |
| 2026-12-16 | 温度驱动本地静态 PNG 切换；普通 CLI 状态不显示备用素材路径。 | [`b8b9288`](https://github.com/h3xwave/vk-display/commit/b8b9288913cb85ca2c46bde536f634a1641060d0074b9d8f839dcabbb793ddb2) | 独立双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49805082328) 通过，含 Windows 普通模拟的阈值、回退与状态脱敏验证；实机传感器与 VK03M 未验。 |
| 2026-12-16 | 锁屏取证只读区分手动与自动清黑；冻结不明和缺字段留空，不用 `false` 推断背光。 | [`a6f2f02`](https://github.com/h3xwave/vk-display/commit/a6f2f022e9237c3b8886ab2c5bcabbb5136a0ed21d63f8ef58097694f4d78f8b) | 独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49807041439) 通过。合成状态、只读字段及模拟验证通过，未实测 Windows 锁屏、背光或实体 VK03M。 |

| 2026-12-16 | 静态壁纸铺满／完整显示；在清空图片路径后仍能改回铺满，以便旧版读取配置和主题。 | [`2f18a4a`](https://github.com/h3xwave/vk-display/commit/2f18a4ad605a294b8deb6d980592e332fa9d6a450c7ee98908bb42ca89b7ebb0) | 独立双审和 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49811779972) 通过，涵盖软件帧、真实 Studio 操作入口与保存／导出兼容；未验实体 VK03M。 |
| 2026-12-16 | 单文件主题跨机恢复：默认 V1；V2 可显式打包静态 PNG／SVG 主图净化副本，不带原路径或温度备用。 | [`f769f19`](https://github.com/h3xwave/vk-display/commit/f769f192ce1e48e753ff32606bb9f1a4137ab326d5268b2f65b59d43e3b366ca) | 独立双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49817515065) 通过，含 Windows 干净配置恢复、原生预览和文件安全回归；VK03M 实屏未验。 |
| 2026-12-16 | 表盘和环形仪表可选内置中心图标，旧配置默认外观不变。 | [`c020db1`](https://github.com/h3xwave/vk-display/commit/c020db11ed4ecab9e1e3f7ab5cf323136e90a5b633a1d9df1868e6fab6386372) | 独立双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49820328599) 通过，覆盖 Studio 选择、软件像素和主题 V1／V2 往返；未验实体 VK03M。 |
| 2026-12-16 | 本机主动提示条：从 CLI 或 Studio 触发；替换、到期、暂停／清黑及锁屏行为不写入主题或状态。 | [`a8fbc9b`](https://github.com/h3xwave/vk-display/commit/a8fbc9b1ac5fc963d0fae1a876dbc891ba4b1bbe26a4f417477cfddf71c291cb) | 独立双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49822902946) 通过，Windows 使用命名管道模拟；未验实体 VK03M。 |
| 2026-12-16 | PNG／GIF／SVG 图片可选单色着色，保持透明度和帧节奏；主题保留设置。 | [`c9ecd3e`](https://github.com/h3xwave/vk-display/commit/c9ecd3e079a79a4d15a063becd125d862023f2838981be9e368f77f6c91bfdc4) | 独立双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49825779853) 通过，含原生软件模拟与主题往返；未验 USB 实际推流或实体 VK03M。 |
| 2026-12-16 | 文本卡支持三种固定组合，沿用已有采样和帧截止，不把读数写入共享主题。 | [`38950f2`](https://github.com/h3xwave/vk-display/commit/38950f2a5c01761ba161951f7bcf9881f0756c5c7dd16de5fb36157f80759f10) | 独立双审和 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49828330442) 通过，包含合成读数、实际 Studio 编辑和软件帧；未验真实计数器或实体 VK03M。 |
| 2026-12-16 | 图片组件可选圆角裁切，仅作用于图片外框，保留透明度、单色着色、温度切图与动画节奏。 | [`a6c277f`](https://github.com/h3xwave/vk-display/commit/a6c277fc7203827a05d160b43c92ca92956831111bc8fc76c9907bc0ef3dfeed) | 独立双审及 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49831650175) 通过，含 Windows 原生软件模拟和主题兼容；未验实际 USB 传输或 VK03M 画面。 |
| 2026-12-16 | Studio 离线鼠标演练可点按 CPU／GPU 卡查看已有读数；缺测或快照过期显示 --。 | [`9108c6f`](https://github.com/h3xwave/vk-display/commit/9108c6ff0a2abcb11185390896f2b4daeed4ee93af5fec31cc00d3069aded4ad) | 独立双审与 [Linux/Windows 原生 CI](https://github.com/h3xwave/vk-display/actions/runs/49840877858) 通过，覆盖合成指针及软件快照，不代表实体 HID、触控或 VK03M 验收。 |

## 可复验范围

- [`523af28` 组合主线 CI](https://github.com/h3xwave/vk-display/actions/runs/49757214148) 已通过；后续提交需在各自精确版本上重新验证。
- 真机验证记录从 [验收表](evidence/ACCEPTANCE.md) 和 [验收手册](evidence/REAL_MACHINE_GUIDE.md) 查找。没有 VK03M 实机结果前，不宣称物理屏输出、触控、重连、资源上限或长稳通过。
