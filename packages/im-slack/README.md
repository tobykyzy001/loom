# Loom Slack IM Connector（A-4）

独立的 Slack Events API / Interactivity Connector。Slack 协议、身份映射、Ticket 关联及 Slack outbox 均留在本包和 Connector 自有 SQLite；Concierge 仍只处理既有 Source、Ticket、Grant、Binding、Node、Worker 与审批协议。

## 已实现的受限边界

- **入站验证**：`X-Slack-Signature: v0=...` 的 HMAC-SHA256 对 `v0:timestamp:<original raw bytes>` 计算并做常量时间比较；默认 ±300 秒时间窗，拒绝畸形/过期/未来时间。JSON 或 `payload=<json>` 表单解码只发生在验签之后；HTTP listener 实际读取上限 64 KiB。
- **有界事件**：支持 `url_verification`、普通 `event_callback + message`（无 subtype）及一个 `block_actions` approve/reject 按钮。未知 envelope 字段、非法/超长 ID、跨 team 消息、多个 action、其他命令和 Task kind 均失败关闭。原始事件 token、Slack `response_url` 和凭据不进入持久事件或日志。
- **显式身份与工作范围**：`SlackStore.bindMapping()` 持久绑定完整 `(team,user,channel,thread)` 到已认证 `principalId + sourceId + clientThreadId`，以及既有 `projectId + grantId + nodeId + workerId`。映射首次写入后不可换绑；Webhook 没有登记映射、登记 Principal、签发 Grant、选择 Binding/Node/Worker 或自动放置能力。
- **唯一受限命令**：`loom read RELATIVE_PATH`。路径必须是严格相对路径，不接受绝对路径、反斜杠、空段、`.` 或 `..`。一个显式 Slack thread 只关联一张 Ticket；新工作应使用新的显式映射 thread。
- **Source/Ticket 复用**：消息先映射为 `loom.source-event.v1 / user_message`，再使用原八字段 `POST /api/v1/tickets`（含 `source_event_id`）创建 `read_summary`。objective 与不可变 SourceEvent 完全相同，Grant/Project/Node/Worker 来自持久映射，不来自 Slack 消息。审批使用原 `/api/v1/tickets/{id}/approval`，审批 ID 确定性派生并以真实审计去重；reject 保持 `waiting_approval` 且不产生 Assignment，approve 由中心复核原授权后才产生 Assignment。
- **持久幂等与恢复**：Connector 自有 SQLite 保存 raw event SHA-256、规范化事件、SourceEvent/Ticket 身份、冻结 Ticket request、状态快照和 outbox。重复 ID 不同 bytes/content 返回 409；相同重放走原 Source/Ticket 幂等接口。Source receipt 与 `received`、Ticket 关联与 `ticket_created/awaiting_approval` 分别在本地事务中提交。
- **同一 thread 回传**：显式区分 `received`、`awaiting_approval`、`ticket_created`、`succeeded`、`failed`、`budget_exceeded`、`artifact_ref`。待审批消息携带 approve/reject Block Actions。公开 Artifact 只给 `loom://artifact/<id>`，不给文件名、私有 prompt、文件 bytes、Artifact 正文或 secret。
- **Slack API 回执**：`chat.postMessage` 同时要求 HTTP success、JSON `ok:true`、匹配 channel 和非空 ts；响应有上限。`ok:false` 留在持久 outbox，不标为 sent。Concierge HTTP 响应同样有类型、字节及 SourceEvent/Ticket 身份复核，不把服务端私有错误原文转发到 Slack。
- **凭据与默认网络**：签名 secret、Slack bot token、Loom client token 仅从环境变量或本机 0600 JSON 中的**环境变量引用**读取。Slack 与 Concierge base URL 必须显式注入；包没有默认 Slack 公网 endpoint、启动定时器或安装/初始化时的网络请求。代码中的 connector-unit/loopback token 均为合成测试值。

## 存储与副作用语义

默认文件为 `<state-dir>/slack-connector.sqlite3`，目录 0700、数据库 0600（POSIX），外键、WAL、`synchronous=FULL`。映射不含 Grant/Binding 凭据本身，只含 opaque ID。

入站 Source/Ticket 去重由 external event ID、冻结请求和 Concierge 持久约束共同完成。Slack 出站采用持久 **at-least-once outbox**：同一 Connector 实例按序发送，只有合格回执才记 sent。若 Slack 已收到消息但响应丢失，原项仍 pending，后续重试可能产生重复公开消息；包不宣称 Slack exactly-once，也不自动重做 Unknown 工作。

部署保持单个 Connector writer/reconciler。启动后及运行期间由宿主显式调用 `reconcileTickets()`；它只查询已关联的非终态 Ticket 并新增实际状态/Artifact 回传，不创建 Ticket、Grant 或 Assignment。

## 测试入口

在本目录执行：

```bash
npm test
node --test test/rust-loopback.integration.js
```

也可以使用：

```bash
pnpm --dir packages/im-slack test:unit
pnpm --dir packages/im-slack test:integration
```

- `test/*.test.js`：确定性 `node:test`，覆盖签名字节与时间窗、有界 schema/命令、0600 配置、持久映射、重放/冲突/乱序、未知身份、拒绝零执行、批准/审计去重、重启、`ok:false`、outbox、failed/budget_exceeded、Artifact 公开投影。
- `test/rust-loopback.integration.js`：使用真实 Rust `loom` 进程、真实 Concierge SQLite/HTTP、真实 `LocalNodeRunner` 文件读取与 Artifact/outbox，以及两个本测试自有的临时 loopback HTTP listener。覆盖无效签名/身份、重复回调、拒绝不执行、批准执行、首次 Slack HTTP 200 但 `ok:false`、回传、Concierge 与 Connector 重启及迟到重放。目录和端口均由测试独立创建/释放；不调用真实 Slack 或计费模型。
- failed / budget_exceeded 的 Connector 回传当前由确定性单测覆盖；真实 A-2 预算执行链路不是本包测试的替代证明。

## Lead 最小接入事项

1. 用现有管理 API 先建立目标 ProjectBinding、read Grant、Node/Installation/Worker 和 `POST /sources`；Connector 不代替这些步骤。多 Installation 时选择 Grant 对应的精确 Node ID，中心仍校验原 installation。
2. 对每个允许的 `(team,user,channel,thread)` 调用一次 `bindMapping()`，关联已认证 Principal、刚创建的 Source 和上述固定 scope；独立审批用户若代表同一 Principal，也必须有同 Source/Thread 的显式映射。
3. 注入 `LOOM_SLACK_SIGNING_SECRET`、`LOOM_SLACK_BOT_TOKEN`、`LOOM_CLIENT_TOKEN`，或把 `LOOM_IM_SLACK_CONFIG` 指向 0600 引用文件：

   ```json
   {
     "signing_secret_env": "PROJECT_SLACK_SIGNING",
     "bot_token_env": "PROJECT_SLACK_BOT",
     "loom_client_token_env": "PROJECT_LOOM_CLIENT"
   }
   ```

   文件不接受 secret 字面量，日志不得打印这些环境变量。
4. 实例化 `SlackStore`、`ConciergeClient`、`SlackApiClient`、`SlackConnector`，用 `listenSlackConnector()` 在显式 loopback 端口监听。生产公网入口由部署 TLS 反向代理转发到 `POST /slack/events`，保留原始 request body；Slack Events Request URL 与 Interactivity Request URL 均指向同一路径。Slack App 需要与实际部署匹配的签名 secret、bot token、`chat:write`、所选频道 message event 及 Interactivity。
5. 显式提供 `https://slack.com/api/`（真实部署）或受控 loopback base URL。启动单实例 reconciler，并在启动时先排水持久 outbox；真实公网回调需由 lead 提供可达 HTTPS 地址。

最小组装形状（映射通过独立运维步骤预先写入）：

```js
const store = SlackStore.open(process.env.LOOM_IM_SLACK_STATE_DIR)
const credentials = loadCredentialConfig()
const connector = new SlackConnector({
  store,
  signingSecret: credentials.signingSecret,
  concierge: new ConciergeClient({ baseUrl: process.env.LOOM_BASE_URL, clientToken: credentials.loomClientToken }),
  slack: new SlackApiClient({ baseUrl: process.env.LOOM_SLACK_API_BASE_URL, botToken: credentials.botToken }),
})
const listener = await listenSlackConnector(connector, { port: Number(process.env.LOOM_IM_SLACK_PORT) })
await connector.reconcileTickets()
```

**真实 Slack App / 真实凭据 / 公网 HTTPS 回调 / 真实 Slack Web API 联调：NOT RUN。** 目前 PASS 仅指上述确定性单测与真实 Rust 本地 loopback 集成，不代表 M0.5 A-4 的真实 IM 验收已经放行。
