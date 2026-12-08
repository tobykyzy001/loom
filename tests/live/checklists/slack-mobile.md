# A-5 真实 Slack 与物理移动验收检查表

本检查表只定义可复核证据。当前 Slack、iOS、Android 均为 **NOT RUN**。在 `scenario-record.template.json` 的副本中逐项填写实际状态；`PASS` 必须带真实回执、状态快照、Artifact hash 或设备证据引用。桌面浏览器 390px 单独记录，不构成真机证据。

## 1. 真实 Slack closed loop

### 准备与隔离

- [ ] `slack_setup`：使用独立测试 workspace/App；`chat:write`、目标频道 message event、Events 与 Interactivity 均指向同一个公网可信 HTTPS `/slack/events`。
- [ ] `slack_credentials`：签名 secret、bot token、Loom client token 只通过环境变量引用或符合 Connector 约定的 0600 引用文件注入；`result.json` 不出现字段值、Authorization、`response_url` 或原始私有正文。
- [ ] `slack_scope`：管理员预先建立固定 ProjectBinding、read Grant、精确 Node/Installation/Worker、Source 与经认证 Principal；对每个允许 `(team,user,channel,thread)` 显式 `bindMapping()`，消息本身不产生 Grant。
- [ ] `slack_listener`：反向代理保留原始 request body；Connector 是单 writer/reconciler，启动时先排水持久 outbox 并显式执行 `reconcileTickets()`。

### 入站、审批、执行与回传

- [ ] `slack_signature`：真实 Slack 回调通过 `X-Slack-Signature`/`X-Slack-Request-Timestamp` 验证；保存事件 ID 的 SHA-256、验签结果与 Connector receipt，不保存 secret。
- [ ] `slack_received_vs_ticket`：依次观察 `received`、Ticket created、`awaiting_approval`，三者不混写；HTTP 200 或 Slack `ok:true` 只证明对应回执，不证明任务完成。
- [ ] `slack_reject`：在独立 mapped thread 发起一张 Ticket，点击真实 reject；中心仍 `waiting_approval`、Assignment 为 0，原 SourceEvent/Ticket 关联保持不变。
- [ ] `slack_approve`：另一独立 mapped thread 点击真实 approve；中心复核原 Grant/Binding/root/Node/Worker 后只产生一个 Assignment，审批审计去重。
- [ ] `slack_replay`：对同一真实事件做重复投递与中心/Connector 重启后的迟到重放；相同 bytes 走原幂等关联，不产生第二张 Ticket、第二个 Assignment 或第二次副作用；同 ID 不同 bytes 返回冲突。
- [ ] `slack_result`：真实回传 `succeeded`/`failed`/`budget_exceeded` 与实际中心状态一致；比较最终 Ticket、Report、Effect 与 Assignment。
- [ ] `slack_artifact_ref`：同一 thread 只收到 `loom://artifact/<id>` 引用；用已认证 Loom Client 读取该 Artifact 并核对 SHA-256；Slack 公开消息没有文件名、私有 prompt、文件 bytes、Artifact 正文或 secret。
- [ ] `slack_outbox_unknown`：记录 `chat.postMessage` 的 HTTP status、JSON `ok`、channel/ts；对响应丢失保留 pending/Unknown，按 at-least-once 对账，不宣称 Slack exactly-once，不自动重做未知工作。
- [ ] `slack_non_sensitive_approval`：审批卡片只含非敏感目标摘要和必要 opaque ID；不含原始资料、私有 transcript、secret 或未授权 Artifact 内容。

## 2. 物理 iOS 与 Android（各执行完整矩阵）

分别复制到 `ios_physical` 和 `android_physical`。记录 `device_class: physical`、设备 ID 的 SHA-256、OS/browser/version、网络、测试建筑/版本、时间、同一线性 Ticket ID 与中心 revision。模拟器、DevTools device mode、桌面 390px 均记为另一环境。

- [ ] `mobile_lan_https`：真机经设备可达 LAN HTTPS 打开同一 Ticket；证书被该真机信任，HTTP、loopback URL 或桌面成功不算此步证据。
- [ ] `mobile_same_authority`：手机与桌面看到相同 Ticket/Assignment/Report/Effect/Artifact 身份和状态，刷新后不创建重复 Ticket/Grant。
- [ ] `mobile_lock_screen`：任务执行中锁屏再解锁；重新读取中心权威状态，区分界面快照旧、网络错误、Ticket 实际运行状态，不把手机锁屏解释为 Host 停止。
- [ ] `mobile_network_switch`：执行中切换 Wi-Fi/蜂窝或两个受控网络；恢复后重新同步，无旧请求晚到污染当前 Ticket，不以断网推断 Host 离线或本次写入失败。
- [ ] `mobile_kill_reopen`：杀掉浏览器/PWA 进程后重开同一 Ticket；权威状态、Session/Report/Artifact 关联恢复，无隐性重复执行。
- [ ] `mobile_expired_auth`：使客户端认证过期，观察到明确 401/重新登录流程；旧快照不冒充最新权限，401 不混成普通网络错误或 Host 离线。
- [ ] `mobile_artifact`：在真机查看 Artifact 引用与允许的正文/元数据，下载 bytes 的 SHA-256 与中心 `ArtifactRef.sha256` 一致；敏感字段不出现在公开投影。
- [ ] `mobile_non_sensitive_approval`：真机只审批非敏感摘要；approve/reject 与中心审计一致，越权字段、私有正文、secret 不出现。
- [ ] `mobile_offline_desktop_continue`：在手机离线/杀进程期间，桌面 Host 继续执行同一任务；用手机离线前后的中心 Assignment/Report/Effect/Artifact 快照证明桌面执行未停止。手机恢复后看到同一最终状态。
- [ ] `mobile_cleanup`：关闭测试 Listener、撤销测试授权与临时证书信任（若专为测试安装）；测试 profile、日志和截图按保留策略处理。

## 3. 独立桌面 390px 行

`desktop_390px` 仅检查响应式布局、无横向溢出、Artifact/审批可操作性与公开投影，标注 `device_class: desktop_viewport`；它能补充 UX 证据，但上述物理设备每一项仍保持 NOT RUN，直到对应真机实测。
