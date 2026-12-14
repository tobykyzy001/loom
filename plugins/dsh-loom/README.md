# Loom DSH 节点

让 DSH 作为 Loom 本地 Worker，连接你的 Concierge，领取已明确授权的任务。使用 DSH 自带的 Agent 与 Session，无需另装 Rust Agent，也不需要为节点开放入站端口。

**0.2.0 · DSH >=0.3.0-rc.1 <0.4.0-0（目标版本 0.3.0-rc.1）**　默认不连接中心、不注册节点、不执行任务。

## 安装

在 DSH **插件 → 添加插件** 中选择本包的 `plugins/dsh-loom` 目录，然后打开组合包详情并启用。普通更新或重装时保留原有节点状态目录，才能继续使用原节点身份。

## 连接 Loom

1. 在 Loom 的项目页登记项目并记下 **Project ID**，在设备页生成一次性配对码。
2. 在本页的 **连接到 Loom** 中填写中心地址，例如 `http://127.0.0.1:8787`，不要追加 `/api/v1`。填入配对码。
3. 打开 **连接中心并领取任务**，点击 **保存连接**。仅保存地址等设置不会启动 Worker。
4. 高级设置按需展开：可选择创建或复用 Agent Session，调整节点状态、产物目录和 Project Root 映射。普通使用可直接采用默认建议值。

保存后查看页面顶部的状态：**未连接**表示 Worker 关闭或尚未确认注册；**连接失败**会显示阶段、错误码和中心返回；只有真实 Worker 心跳被接受后才显示绿色 **连接成功**。也可以继续去 Loom **设备**核对节点。启动时遇到临时网络错误或中心 5xx 响应会按有上限的指数退避自动重试；配置错误和 401/403 等明确拒绝会保留失败状态，等待修正。

已保存配置启用 Worker 后，状态卡的 **重新连接** 会先取消等待中的退避并释放旧 Worker，再按已保存配置串行重启。存在未保存修改时请先保存；重连不会开启关闭的 Worker、修改配置或创建 Grant。

「故障排查：配对码只读预检」检查中心地址及一次性配对码当前是否可用于注册。它不创建身份或节点、不消耗配对码、不发送心跳、不启动任务轮询，也不创建 Grant；同一配对码随后可用于主 Worker 注册。只有主 Worker 注册并完成真实心跳才能显示连接成功；单独启用插件总开关、保存设置或预检通过，都不代表已配对或已获得项目/执行权限。

随后在 **项目** 绑定实际的 Worker，再到 **权限** 创建最小 Grant，最后才提交任务。目录声明不是授权。

## Live 预算与熔断

- 非确定性 Provider/Agent 任务必须随 Assignment 提供中央 `budget_policy`、累计 `usage` 和匹配的 `budget_version`。缺少预算时，Worker 在 `followup` 或工具执行前拒绝；只有显式 `loom-stub` fixture 保留无预算的零网络测试路径。
- Worker 读取公开 `session/event` 的 `turn/start`、`llm/retry`、`assistant/message` / `assistant/attempt`，以及公开 `agent/pre-step` 拦截点。Token 只采用真实 `TokenUsage.inputTokens/outputTokens/totalTokens` 与缓存计数，不按回复文本估算；缺失精确用量时为 Unknown，费用未知不等同于零。
- 达到 Turn、Token、费用或重试硬阈值时，通过公开 `Agent.cancel({ kind: 'hook', reason })` 停止绑定的 Agent，并上报 `budget_exceeded`、`usage`、`budget_reason`。该原因不复用用户取消；已确认的 Effect 和无法证实的 Effect 分别保留 Confirmed / Unknown，不伪造回滚。
- 每个 Assignment 的增量经正式 `/nodes/reports` outbox 上报，请求身份随原始完成记录跨重启重放；Report 未送达仍留在 outbox，不当作中央已确认事实。`daily_cost_usd` 由中心派生，不由 Worker 提交。确定性测试入口为 `node --test plugins/dsh-loom/test/budget-guard.test.js`；真实 Live 仍属于单独显式验证。

## 停用与恢复

- 本页顶层总开关负责整个插件的启停；「连接中心并领取任务」负责 Worker 的注册与轮询。
- 暂停 Worker 不会取消正在执行的任务，也不会自动删除原 Agent Session 或节点身份。
- 连接问题先核对中心根地址、配对码、目录可写性与节点权限。

高级参数（`base_url`、`enrollment_code`、`state_dir`、`artifact_dir`、`agent_session_id`）及高级部署参考见 [REFERENCE.md](./REFERENCE.md)。普通使用不需要手动编辑 DSH 的配置文件。

[架构说明](../../architecture.md) · [测试说明](../../testing.md)

仓库仅提供安装源，不会自动修改你现在使用的 DSH Profile。配置表单的实际修改只面向这个 Loom 节点。安装后执行 `corepack pnpm@12.21.0 --dir plugins/dsh-loom check` 可检查插件源码语法。
