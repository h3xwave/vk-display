# 默认麦克风静音：范围核查

在 [公开主线 `f5f0684`](https://github.com/h3xwave/vk-display/commit/f5f068458b6218c6c7f773a7e08e3574ed62709af2fb5d6124c9ed32b305cfc5) 未发现麦克风静音入口；现有系统音量及输出切换提示只观察默认播放端点。本次只读源码和公开文档，无产品修改，未接设备、未调用音频接口。

- [Microsoft 端点音量说明](https://learn.microsoft.com/en-us/windows/win32/api/endpointvolume/nn-endpointvolume-iaudioendpointvolume)：共享采集会话的音量和静音与端点控制相连；设备有硬件静音时也会影响独占流。选择 [默认输入端点](https://learn.microsoft.com/en-us/windows/desktop/api/Mmdeviceapi/nf-mmdeviceapi-immdeviceenumerator-getdefaultaudioendpoint) 并复验同一设备，只能防止选错设备，不能保证不影响共用它的其他应用或音频会话。
- [现有同配置 IPC](../vk-core/src/ipc.rs) 验证的是本机配置密钥，不证明请求来自 Studio 点按；[媒体会话守卫](../vk-daemon/src/media_permission.rs) 也不授予输入端点写入。先明确是否接受端点级影响。若接受，再单独设计可撤销的 Studio 点按入口，只在当前实例与会话有效、同一端点仍匹配时投递；先用合成测试验证拒绝旧请求、无重放，以及调用失败和读回确认的区别。
