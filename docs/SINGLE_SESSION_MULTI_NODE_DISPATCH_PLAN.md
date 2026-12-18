# Loom 单会话多机智能拆解与异构分发开发计划（DSH 执行规范）

- **文档职责**：定义 Loom 从“单机手工填表式工单后台”回归 `vision.md` 初衷（`Your agents. Your machines. One conversation.`）的完整技术方案、SQLite `v18` 增量迁移、API 协议、异构双节点（**Gemini Node + 本地 DSH Node**）接力机制、前端单会话工作台改造，以及分波次（Wave 1 → Wave 5）实施与验收清单。
- **执行对象**：供本地 DSH 按波次（Wave）顺序自主实施与验证。
- **前置基准**：在用户提交当前工作区改动（Web 视觉重构 + DSH `>=0.3.0-rc.1 <0.4.0-0` 宿主适配）后的干净 Git HEAD 上执行。
- **关联文档**：产品定位见 [`../vision.md`](../vision.md)，正式架构不变量见 [`../architecture.md`](../architecture.md)，工程与安全红线见 [`../AGENTS.md`](../AGENTS.md)，前端零回归视觉契约见 [`WEB_UI_REDESIGN_SPEC.md`](WEB_UI_REDESIGN_SPEC.md)。

---

## 1. 背景诊断与核心设计原则

### 1.1 要解决的核心断层

当前仓库（SQLite Schema `v17`）已经建成了极其严密的**单机原子执行与安全围栏层**（`Ticket / Grant / Lease / Assignment / ArtifactRef / Effect / BudgetPolicy / Hash Audit`），但缺失了最关键的**上半截用户态协调层**：

1. **无真正的持续会话容器**：前端 `conversation` 页本质是“单票表单 `TicketComposer` + 孤立工单列表”，后端 `POST /api/v1/messages` 仅静态落库，没有在线的 Concierge 协调器接话与组织上下文。
2. **`Ticket` 表结构锁死单机单点**：`tickets` 表在创建时即锁定单一 `(project_id, grant_id, node_id, installation_id, worker_id)`，无法直接表达“机器 A 读本地仓库 → 机器 B 跑云端大模型分析 → 机器 A 落地修改”的跨机复合目标。
3. **`Planner` 拒绝路由，沦为手填五元组外键校验器**：现有 `planner.rs` 要求用户手动填齐 5 个精确 UUID，不做设备能力匹配，也不做多阶段拆解；而 `pipeline.rs` 仅支持写死的 `docs/` 两步固定字符串变换。

### 1.2 三条核心架构原则（纠偏而不毁底座）

1. **`Propose ≠ Auto-Grant`（主动推荐路由，绝不隐式越权）**
   `Discovery ≠ Permission` 只禁止“未经用户确认就擅自执行或暗中签发权限”，**绝不禁止 Concierge 帮用户算好最优跨机方案**。用户输入一句自然语言目标后，Concierge 主动读取所有在线节点的实时库存（目录声明、Harness 类型、模型能力、在线新鲜度），为每个子阶段推荐最匹配的 `(Node, Installation, Worker, Project)` 并列出权限缺口；用户只需在对话流里点一次**「批准并开始跨机执行」**，再由中心事务性落盘精确 `Binding / Grant / Ticket`。
2. **`Conversation First, Ticket Under the Hood`（会话置顶，工单下沉）**
   用户日常只与连续的 **`Conversation`（会话流）** 交互。一次跨机任务在会话内表现为一个 **`DispatchRun`（多机任务图，含 `1..N` 个有向无环 `DispatchStage`）**；每个 `DispatchStage` 在轮到它执行时，才实例化为底层的权威单机 **`Ticket`**，100% 复用现有的 `Lease`、签名轮询、`BudgetPolicy`、幂等 `Report`、`Artifact` 谱系与哈希链审计。
3. **异构双节点真实接力（Gemini + 本地 DSH）**
   通过标准 `loom.node.v1` 出站节点协议接入 **`packages/node-gemini`（Gemini 异构节点）**，与 **`plugins/dsh-loom`（本地 DSH 节点）** 同台在线注册。Concierge 根据“谁持有本地代码工作树、谁擅长跨视角推理/规划、谁具备本地测试执行环境”将同一会话内的不同 Stage 分发给不同节点，并通过经中心 SHA-256 校验的 `ArtifactRef` 自动完成跨节点产物接力。

---

## 2. 领域模型与 SQLite `v17 → v18` 增量迁移

### 2.1 新增 4 张持久化表（`crates/concierge/src/store.rs`）

在 `Store::migrate` 中新增 `if current < 18` 增量事务迁移（上限更新为 `if current > 18`），**不改动任何 `v1..v17` 既有表的列语义、摘要或审计哈希链**：

```sql
CREATE TABLE IF NOT EXISTS conversations (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    default_project_id TEXT REFERENCES projects(id),
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active', 'archived')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS conversation_turns (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id),
    sequence INTEGER NOT NULL CHECK(sequence >= 1),
    role TEXT NOT NULL CHECK(role IN ('user', 'concierge', 'system')),
    kind TEXT NOT NULL CHECK(kind IN ('message', 'dispatch_proposal', 'dispatch_update', 'capability_report')),
    content TEXT NOT NULL,
    dispatch_run_id TEXT,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    UNIQUE(conversation_id, sequence)
);
CREATE INDEX IF NOT EXISTS conversation_turns_conv_seq
    ON conversation_turns(conversation_id, sequence);

CREATE TABLE IF NOT EXISTS dispatch_runs (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id),
    source_turn_id TEXT NOT NULL REFERENCES conversation_turns(id),
    objective TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN (
        'proposed', 'waiting_approval', 'running', 'succeeded',
        'failed', 'cancelled', 'cancel_requested', 'reconciling', 'budget_exceeded', 'discarded'
    )),
    planner_mode TEXT NOT NULL CHECK(planner_mode IN ('capability_heuristic', 'gemini_live')),
    plan_json TEXT NOT NULL,
    plan_digest TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK(revision >= 1),
    cancel_requested_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS dispatch_runs_conversation
    ON dispatch_runs(conversation_id, created_at);

CREATE TABLE IF NOT EXISTS dispatch_stages (
    run_id TEXT NOT NULL REFERENCES dispatch_runs(id),
    stage_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
    title TEXT NOT NULL,
    objective TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('read_summary', 'edit_file', 'model_text', 'dsh_agent_turn')),
    relative_path TEXT,
    project_id TEXT NOT NULL REFERENCES projects(id),
    node_id TEXT NOT NULL,
    installation_id TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    harness_kind TEXT,
    placement_reason TEXT NOT NULL,
    depends_on_json TEXT NOT NULL DEFAULT '[]',
    grant_id TEXT REFERENCES grants(id),
    project_binding_id TEXT REFERENCES project_bindings(id),
    ticket_id TEXT UNIQUE REFERENCES tickets(id),
    output_artifact_id TEXT REFERENCES artifacts(id),
    status TEXT NOT NULL CHECK(status IN (
        'proposed', 'waiting_upstream', 'ready', 'running',
        'succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded', 'blocked_by_upstream'
    )),
    budget_policy_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(run_id, stage_id)
);
CREATE INDEX IF NOT EXISTS dispatch_stages_ticket
    ON dispatch_stages(ticket_id) WHERE ticket_id IS NOT NULL;
```

### 2.2 迁移回归已知坑位提醒（DSH 必查！）

仓库现有多处历史迁移测试硬编码了 `PRAGMA user_version` 等于最新版本号 `17`。升级至 `18` 时，**必须同步检索并更新以下位置的最新 schema 版本断言**（同时新增 `v17 -> v18` 保留旧 Grant / Ticket / Artifact / Audit 完整性的专项单测）：

- `crates/concierge/src/store.rs`：`v14_ticket_history_gains_only_a_bounded_integer_priority`、`future_schema_remains_an_explicit_error`（改为 `19` 报错 `supported 18`）、`fresh_store_has_optional_code_evidence_without_backfill`、`v13_upgrade_preserves_legacy_authority_and_artifact_hash`、`v15_upgrade_is_additive_and_preserves_old_authority_and_bytes`、`experimental_v9_upgrade_adds_nullable_assignment_digest`、`upgrades_existing_v3_records_without_replacing_authority`；
- `crates/concierge/src/lib.rs`：`skill_replay_regressions::real_v6_snapshot_migrates_to_v15_without_rewriting_grant_artifact_or_audit`。

---

## 3. 协议与后端协调层设计（`crates/protocol` + `crates/concierge`）

### 3.1 版本化跨机分发协议（`crates/protocol/src/dispatch.rs`）

在 `crates/protocol` 新增 `dispatch.rs` 并导出：

- `CONVERSATION_SCHEMA = "loom.conversation.v1"`
- `DISPATCH_PLAN_SCHEMA = "loom.dispatch-plan.v1"`
- `DISPATCH_INPUT_SCHEMA = "loom.dispatch-upstream-input.v1"`
- **核心约束与校验（`DispatchPlan::validate()`）**：
  1. `stages` 数量 `1..=8`，`stage_id` 唯一且满足现有 `StageId` 字符集；
  2. `depends_on` 只能引用同一 `DispatchPlan` 内已声明的 `stage_id`，用拓扑排序强制校验 **严格有向无环（DAG）**；
  3. 每个 `DispatchStagePlan` 明确携带：
     - `stage_id`、`title`、`objective`、`kind`、可选 `relative_path`、`depends_on: Vec<String>`；
     - `target`: `{ project_id, node_id, installation_id, worker_id, harness_kind }`；
     - `placement_reason`: 可读选点依据（标注事实来源：`observed` / `host_reported`）；
     - `authorization_gap`: `{ missing_project_binding: bool, suggested_root_scope: Option<String>, missing_grant_operations: Vec<Permission>, matched_grant_id: Option<String>, matched_binding_id: Option<String> }`；
     - `budget_policy: Option<BudgetPolicy>`（对任何 Live LLM / `dsh_agent_turn` / `model_text` 阶段默认注入有界预算护栏，例如 `max_tokens_per_ticket: 16384, max_tool_turns: 12, max_retries: 2, max_cost_per_ticket: "0.50"`，允许前端在批准前调整）。

### 3.2 多机能力路由器与 Gemini 规划适配（`crates/concierge/src/capability_router.rs`）

负责将会话中的用户消息 + 当前网络拓扑转换为「直接能力回答」或「多阶段跨机 `DispatchPlan`」：

1. **严格只读输入边界**：
   仅读取已注册 `projects`（名称、`mode`、`inventory.form/git_available/dirty`）、在线 `nodes` 的 `trusted_node_view`（`reachability == Online`、`freshness == Fresh`、`workers[].harness_kind`、`workers[].capabilities`、`inventory.project_roots`、`model_catalog`）、当前未撤销 `project_bindings / grants`、以及同项目已确认 `memories` 摘要。**严禁读取本地未授权目录内容、私钥、Token 或私有 Session Transcript。**
2. **双模式路由引擎**：
   - **模式 A：确定性能力启发式路由（`capability_heuristic`，默认零网络可用）**：
     - 若用户消息是环境能力问询（如“现在有哪些机器在线？”“哪台能改代码/能调大模型？”），直接生成 `kind = "capability_report"` 的诚实库存回复，列出在线/离线节点、已绑定目录与能力缺口（对齐 Roadmap 北极星 N1）。
     - 若用户消息包含跨阶段或多角色意图（或同时存在异构在线节点，如 `dsh` 节点持有目标 `project_roots` + `gemini` 节点具备推理/分析能力）：
       - **本地代码/文件阶段**优先路由给声明了 `inventory.project_roots[project_id]` 且在线的 `dsh`（或 `bare`）Worker；
       - **分析/方案设计/评审/总结阶段**优先路由给在线的 `gemini` Worker（若无独立 `gemini` 节点，则明确说明由同一在线节点分阶段完成，或标注缺失的能力等待用户决定）；
       - 自动按语义顺序建立依赖边（例如：*“先读取/提取…再分析/总结”* → `Stage 1 (DSH read_summary)` → `Stage 2 (Gemini analysis)`；*“先设计方案…再修改代码/验证”* → `Stage 1 (Gemini plan)` → `Stage 2 (DSH edit/worktree)`）。
   - **模式 B：Gemini Live 规划路由（`gemini_live`，当配置了 `LOOM_CONCIERGE_GEMINI_API_KEY_ENV` 时可选启用）**：
     - 在 `tokio::task::spawn_blocking` / 异步 HTTP 客户端（不持有 `Store` 互斥锁！）中，将脱敏后的在线设备能力矩阵 JSON 与用户会话最近上下文发送给 Gemini Structured Output（`responseMimeType: "application/json"`），请求生成 `DispatchPlan` 草案；
     - **代码权威兜底校验**：模型返回的每一个 `node_id / installation_id / worker_id / project_id / kind` 必须由 Rust 代码重新对照当前 `Store` 权威快照逐项核验并重算 `authorization_gap`；若模型引用了不存在或离线的节点，立即拒绝幻觉字段并转为明确的缺口说明。

### 3.3 会话与跨机分发路由（`crates/concierge/src/routes/conversations.rs` + `dispatch.rs`）

在 `crates/concierge/src/api.rs` 的 `admin_routes`（受 Client Bearer Token 保护）挂载以下路由：

1. `GET /api/v1/conversations`：列出会话列表（无会话时前端或 `bootstrap` 可引导/自动打开默认主会话）。
2. `POST /api/v1/conversations`：创建新会话（可选 `title`、`default_project_id`），写 `conversation.created` 审计。
3. `GET /api/v1/conversations/{id}`：返回会话详情、按 `sequence` 排序的 `turns`、以及关联的所有 `dispatch_runs`（含各 `stages` 最新状态、关联 `ticket_id`、`status`、`usage` 和产出的 `ArtifactRef` 摘要）。
4. `POST /api/v1/conversations/{id}/messages`：
   - 请求体：`{ "content": "...", "project_id": "可选默认项目", "planner_mode": "auto|capability_heuristic|gemini_live" }`；
   - 行为：在同一事务内写入 `role='user'` Turn，随后运行 `capability_router`（若走 `gemini_live`，先释放读锁调模型，回来再开写事务校验快照！），写入 `role='concierge'` 回复 Turn 及 `status='proposed'` 的 `dispatch_runs` / `dispatch_stages`；
   - **安全红线**：发消息**只产出提案（`proposed`），零 `Grant` 创建、零 `ProjectBinding` 创建、零 `Ticket` 创建、零外部 `Effect`**。
5. `POST /api/v1/conversations/{id}/runs/{run_id}/approve`：
   - 请求体：
     ```json
     {
       "expected_revision": 1,
       "approve_execution": true,
       "provision_missing_authorizations": true,
       "stage_overrides": {
         "stage_1": { "budget_policy": { "max_tokens_per_ticket": 16384, "max_tool_turns": 10, "max_retries": 2 } }
       }
     }
     ```
   - 行为（单个 `BEGIN IMMEDIATE` 原子事务）：
     1. 校验 `dispatch_runs` 当前 `status == 'proposed'` 且 `revision == expected_revision`；
     2. 重新核验所有 Stage 的目标 `(node_id, installation_id, worker_id)` 当前必须未撤销且在线（非 `offline`）；
     3. 若某 Stage 存在缺口且 `provision_missing_authorizations == true`：仅在目标 Node 的 `inventory.project_roots` 已真实声明对应 `project_id` 根目录时，在同一事务内创建精确 `(project_id, node_id, installation_id, worker_id, root_scope)` 的 `ProjectBinding`（写 `project.binding.approved` 审计）和最小所需操作（`["read"]` 或 `["read","write"]` 或 `["invoke_text"]`）的 `Grant`（写 `grant.created` 审计）；若 Node 未声明该目录，明确返回 `409 root_not_declared_on_node`，绝不猜测本机路径！
     4. 将 `dispatch_runs.status` 置为 `'running'`，为所有 **`depends_on` 为空的根 Stage** 调用 `maintenance::create_ticket` 创建真实底层 `Ticket + Assignment + BudgetPolicy`，将其余有依赖的 Stage 置为 `'waiting_upstream'`，写入 `dispatch.run.approved` 审计；
     5. 提交事务后立即调用 `state.work_changed.notify_waiters(); state.work_changed.notify_one();` 唤醒各机器长轮询。
6. `POST /api/v1/conversations/{id}/runs/{run_id}/discard` 与 `POST /api/v1/conversations/{id}/runs/{run_id}/cancel`：
   - `discard`：拒绝尚未批准的 `proposed` 方案，不产生任何权限或工单；
   - `cancel`：对运行中的 `DispatchRun` 持久记录 `cancel_requested_at`，将所有尚未启动的 `waiting_upstream` Stage 直接置为 `'cancelled'`，对所有活跃 `ticket_id` 复用 `maintenance::cancel`，并唤醒对应 Node 投递停止帧。

### 3.4 跨机器自动接力推进钩子（关键联动点！）

1. **上游产出传递（`dispatch::input_for_assignment`）**：
   - 在 `maintenance::assignment_for_poll`（及 `routes/artifacts.rs` 的父谱系校验）中，若当前 `ticket_id` 属于某个 `dispatch_stages` 且具有 `depends_on` 上游阶段：
     - 收集所有上游 Stage 已核验的 `output_artifact_id` 对应的 `ArtifactRef`（`artifact_id`、`ticket_id`、`origin_node_id`、`sha256`、`location`、`parents`）及有界文本内容（单上游最大 `256 KiB` UTF-8 文本或摘要，总计不超过 `512 KiB`），构造 `dispatch_input`（schema `loom.dispatch-upstream-input.v1`）随 `Assignment` 下发给下游机器；
     - 下游机器上传新 `Artifact` 时，`metadata.parents` 携带这些上游 `ArtifactRef`，中心核验字节哈希与不可变父谱系完全一致，形成真正的**跨机器加密哈希证据链**！
2. **自动唤醒下一台机器（修改 `crates/concierge/src/routes/nodes.rs` 的 `report()`）**：
   - 在 `routes/nodes.rs` 的 `report()` 完成 `tx.commit()?` 之后，立即执行：
     ```rust
     let advanced = crate::dispatch::on_ticket_updated(&mut store, &ticket)?;
     drop(store);
     if advanced.woke_downstream {
         state.work_changed.notify_waiters();
         state.work_changed.notify_one();
     }
     ```
   - `on_ticket_updated` 逻辑：
     - 若当前 Stage 的 `Ticket` 变为 `'succeeded'`：锁定其产出的最新验证 `Artifact` 为 `output_artifact_id`，检查同 `run_id` 下所有 `waiting_upstream` 的后继 Stage；凡是所有 `depends_on` 均已 `'succeeded'` 的后继 Stage，立即在事务内复核其 `Grant / Binding / Node` 仍有效（若中途被撤权则置为 `failed` 并记录 `grant_revoked_before_stage`），自动创建下游机器的 `Ticket + Assignment + BudgetPolicy`，更新 Stage 为 `'running'`，并在会话 `conversation_turns` 插入一条简洁的跨机交接进度更新；当所有 Stage 均 `'succeeded'` 时，将 `dispatch_runs.status` 置为 `'succeeded'` 并写入最终汇总 Turn！
     - 若当前 Stage 的 `Ticket` 变为 `'failed' | 'cancelled' | 'reconciling' | 'budget_exceeded'`：所有依赖它的未启动下游 Stage 立即转为 `'blocked_by_upstream'`，`dispatch_runs` 聚合为对应状态，**绝不在上游失败或结果未知时盲目启动下游机器**。

---

## 4. 异构双节点适配：`packages/node-gemini` + `plugins/dsh-loom`

### 4.1 新增 Gemini 异构 Worker 节点（`packages/node-gemini`）

在 `packages/node-gemini` 创建轻量 ESM 包（纳入 `pnpm-workspace.yaml`），直接复用 `@loom/node-client` 的 `LocalNodeRunner`、Ed25519 密钥对、一次性配对注册、持久 `NodeState` outbox 与幂等回执：

1. **节点身份与心跳声明**：
   - `worker_id` 默认 `gemini-worker`（可配置），`harness_kind: "gemini"`；
   - 声明支持能力：`["read_summary", "dsh_agent_turn"]`（或与 `DispatchStage` 对齐的通用分析/规划任务能力），以及可选 `project_roots`（当允许 Gemini 节点只读某个本地目录时才显式映射；纯云端推理节点可映射空目录或专用沙盒缓存目录，仅接收上游节点传来的 `dispatch_input` 产物字节，实现**代码不出本地目录、只传脱敏简报给云端模型**的经典隐私分工！）。
2. **双后端执行器（`--backend api | cli`）**：
   - **`api` 后端（首选推荐，精确计量预算）**：
     - 仅通过指定环境变量名（如 `--api-key-env GEMINI_API_KEY`，密钥绝不落盘、不入日志、不进报告）调用 Gemini REST 接口 `https://generativelanguage.googleapis.com/v1beta/models/${model}:generateContent`（默认模型 `gemini-2.5-flash` 或用户指定的 `gemini-2.5-pro`）；
     - 执行前检查 Assignment 上的 `budget_policy`（缺失预算且非显式测试 stub 时拒绝执行）；
     - 将 Stage `objective` 与上游节点传来的 `dispatch_input.upstream_artifacts`（校验 SHA-256 与字节长度一致后）组装为结构化 Prompt；
     - 从响应 `usageMetadata`（`promptTokenCount / candidatesTokenCount / totalTokenCount`）提取真实 Token 用量封装为 `loom.budget-usage.v1` 随 `Report` 上报；若超出 `max_tokens_per_ticket` 则按契约上报 `budget_exceeded`；
     - 将生成的 Markdown 分析/方案报告作为不可变 UTF-8 `Artifact` 上传（自动附带上游 `parents` 谱系）并提交 `succeeded` Report。
   - **`cli` 后端（兼容本机已登录的 `gemini` CLI）**：
     - 使用 `child_process.spawn('gemini', ['-p', prompt], { shell: false })` 在受控隔离临时工作目录内执行，绑定超时与 `AbortController`（收到中心 `cancel_requested` 时发送 `SIGTERM` 并如实上报 `cancelled` / `unknown`）。

### 4.2 升级本地 DSH 插件支持跨机 `dispatch_input` 接力（`plugins/dsh-loom`）

1. 在 `plugins/dsh-loom/lib/dsh-dispatcher.js` 与 `lib/dsh-adapter.js` 中：
   - 保留现有 `artifact_input` + `delegation_tools === 'scoped_fixture'` 的全部单测与隔离委派契约不改；
   - 新增对权威 `assignment.dispatch_input`（`schema === 'loom.dispatch-upstream-input.v1'`）的正式支持：
     1. 逐项核对 `dispatch_input.upstream_artifacts` 中每个上游产物的 `artifact_id`（合法 UUID）、`origin_node_id`、`ticket_id` 以及解码字节的实时 `SHA-256 === ref.sha256`（若哈希不符或超长，立即拒绝执行并上报失败/待对账，绝不盲跑）；
     2. 将已核验的上游产物（例如来自 `gemini-worker` 的重构方案或审查清单）格式化为只读受控上下文块 `[Verified Upstream Artifact from <origin_node_id> / <artifact_id>]` 注入本次 DSH Agent `followup` 任务提示词；
     3. 当 DSH Agent 完成读取摘要或 Git Worktree 修改并产出新 `Artifact` 时，将已验证的上游 `ArtifactRef` 列表写入 `metadata.parents`，与中心谱系核验闭环对齐。
2. **同步构建守卫**：修改共享客户端或插件后，必须运行 `node scripts/sync-node-client.mjs` / `node scripts/build-plugin-client.mjs` 并通过 `bundle-preflight.mjs`。

---

## 5. Web 前端单会话多机工作台改造（`apps/web`）

遵循 `docs/WEB_UI_REDESIGN_SPEC.md` 的 **Tactile Precision** 设计系统（高对比度深石板墨色 + Electric Indigo `#4F46E5` 强调色 + 严禁 `< 11px` 蚂蚁字），把 `Conversation` 首页真正变成“一个联系人调动多台机器”的工作台：

### 5.1 新增与调整组件

1. **`apps/web/src/api/conversations.ts` & `apps/web/src/state/conversations.ts`**：
   - 封装会话读取、发送自然语言消息、批准/拒绝/取消 `DispatchRun` 及自动轮询更新状态；复用 `core.ts` 的 `run()` 与 `credentialEpoch` 保护（将 `'conversation-write'`、`'dispatch-write'` 加入 `writesNeedingCredentials`）。
2. **`apps/web/src/components/ConversationThread.vue`（主对话界面）**：
   - **顶部在线算力网络概览条（`.fabric-roster-bar`）**：一行紧凑展示当前在线的每个 Node / Worker 胶囊（例如 `🟢 dsh-macbook (DSH · 读写 loom)`、`🟢 gemini-node (Gemini · 云端分析)`），无在线节点时温和提示去「设备」配对。
   - **连续消息流（`.turn-stream`）**：按时间顺序展示用户目标消息、Concierge 的环境能力答复、跨机分发卡片与最终汇总交付。
   - **底部极简自然语言输入框（`.chat-composer`）**：可选关联默认项目（自动预选最近活跃项目），一个干净的多行输入框（`⌘ ↵` 发送），彻底告别首屏 8 层审批表单墙。
   - **兼容模式切换开关**：顶部右侧保留一个轻量胶囊切换 `会话分发模式` / `单票精确模式`——切换到 `单票精确模式` 时完整渲染原有的 `TicketComposer`、`PlanDraftEditor`、`Source` 入口与 `TicketList`，**确保现有 20 个 Vitest 测试与全部 Playwright/Edge 浏览器自动化脚本 100% 零改动通过！**
3. **`apps/web/src/components/DispatchPlanCard.vue`（跨机任务图与一键授权卡）**：
   - 可视化展示 `Stage 1 → Stage 2 → ...` 的跨机器拓扑链：
     - 每个节点块清晰标注：**Stage 标题**、**分配机器与 Harness 标签**（如 `本地 DSH` vs `Gemini`）、**选点理由**（`placement_reason`）、**当前状态胶囊**，以及完成后可直接点击预览/下载的 **`Artifact` 产物芯片**（带父子谱系标识）；
   - **内联一键授权与启动区**：
     - 若存在缺失的 `ProjectBinding` 或 `Grant`，用清晰人话列出*“本次执行将新增以下最小授权：允许节点 `dsh-macbook` 只读访问项目 `loom`…”*；
     - 折叠展示有界预算护栏摘要（点击可微调 Token/Turn 上限）；
     - 提供高对比度主按钮 **「批准并开始跨机分发」**（或已具备全部授权时的 **「开始跨机分发」**）与次级按钮 **「取消草案」**；点击某个 Stage 还能直接在右侧 `ActivityPanel` / `TicketDetail` 下钻查看该机器底层的 `Assignment / SessionRef / Diff / Audit`。

### 5.2 前端零回归铁律

- **严禁违反 PWA 5 静态资源契约**：禁止使用动态 `import()` 懒加载新视图或引入任何外部字体/图标 CDN，构建后 `apps/web/dist` 必须依然只有 root HTML、manifest、favicon 和单组 hash JS/CSS 共 5 个同源静态文件（必须跑过 `tests/browser/shell-cache.test.mjs`）。
- **保留所有既有 `data-*`、`id`、`aria-label`**，390×844 窄视口下 `DispatchPlanCard` 自动从横向/双列阶段流折叠为纵向步骤流，零横向溢出。

---

## 6. 分波次执行计划与验收步骤（Wave 1 → Wave 5）

请 DSH 严格按以下 5 个波次推进；**每完成一个波次必须先跑通该波次的验证命令，全绿后再进入下一波次**。

### Wave 1：协议层跨机 DAG Schema 与 SQLite `v18` 持久化迁移
- **交付代码**：
  - `crates/protocol/src/dispatch.rs`（`DispatchPlan`、DAG 拓扑无环验证、Stage 选择与权限缺口 DTO、上下游 `DispatchUpstreamInput`）；
  - `crates/concierge/src/store.rs`（`v17 -> v18` 四张新表增量迁移 + 对齐旧迁移测试中的最新版本号断言）。
- **本波验证**：
  ```sh
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo test -p loom-protocol --locked
  cargo test -p loom-concierge store:: --locked
  cargo test -p loom-concierge skill_replay_regressions:: --locked
  ```

### Wave 2：Concierge 多机能力路由器、会话 API 与 `report()` 自动跨机唤醒
- **交付代码**：
  - `crates/concierge/src/capability_router.rs`（在线节点库存匹配、异构角色分工启发式路由 + 可选 Gemini Structured Output 规划适配与权威二次校验）；
  - `crates/concierge/src/dispatch.rs`（会话 Turn 管理、事务性一键补齐已声明目录的 `Binding + Grant`、根 Stage Ticket 派发、`on_ticket_updated` 跨机自动推进与上游失败阻断、级联取消）；
  - `crates/concierge/src/routes/conversations.rs`、`crates/concierge/src/routes/mod.rs`、`crates/concierge/src/api.rs`、`crates/concierge/src/routes/nodes.rs`（接入 `report()` 推进唤醒钩子与 `poll()` 的 `dispatch_input` 下发）。
- **关键负例单测（必写）**：
  1. 发会话消息只创建 `proposed` 草案，数据库 `grants / project_bindings / tickets / effects` 行数零新增；
  2. 批准前若某目标 Node 被撤权或变 `offline`，`approve` 必须以 `409` 拒绝且整笔事务回滚，不自动偷换另一台机器；
  3. Node 未在 `inventory.project_roots` 声明项目路径时，`provision_missing_authorizations` 必须拒绝，不猜测路径；
  4. Stage 1 在 Node A 失败、取消或 `budget_exceeded` 时，Node B 上的 Stage 2 必须转为 `blocked_by_upstream`，绝不签发 Node B 的 Ticket/Assignment；
  5. Stage 1 在 Node A 成功后，自动创建 Stage 2 Ticket 并携带 Stage 1 的精确 `ArtifactRef`，中心重启后 `Conversation` 与 `DispatchRun` 状态完整保留且不重复创建子票。
- **本波验证**：
  ```sh
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo test --workspace --locked
  ```

### Wave 3：`packages/node-gemini` 异构节点 + `plugins/dsh-loom` 跨机产物接力
- **交付代码**：
  - 新增 `packages/node-gemini`（`package.json`、`src/index.js`、`src/gemini-api-executor.js`、`src/gemini-cli-executor.js`、`bin/loom-gemini-node.js` 及确定性单测）；
  - 更新 `plugins/dsh-loom/lib/{dsh-dispatcher.js, dsh-adapter.js}` 支持已核验 SHA-256 的 `dispatch_input` 只读上下文注入与子 `Artifact` `parents` 谱系上报；
  - 新增双节点确定性跨机闭环集成测试 `tests/dispatch/multi-node-loopback.mjs`（在同一真实 Rust Concierge 下同时注册 Node A `dsh/local` 与 Node B `gemini` 本地 mock 服务，验证单会话一句话 → 双节点两阶段自动接力 → Artifact 父子谱系 SHA-256 核验 → 重启恢复）。
- **本波验证**：
  ```sh
  corepack pnpm@12.21.0 install
  corepack pnpm@12.21.0 --dir packages/node-client test
  corepack pnpm@12.21.0 --dir packages/node-gemini test
  corepack pnpm@12.21.0 --dir plugins/dsh-loom test
  node tests/harness/bundle-preflight.mjs
  node tests/dispatch/multi-node-loopback.mjs
  ```

### Wave 4：Web 单会话多机工作台与浏览器零回归验收
- **交付代码**：
  - `apps/web/src/api/conversations.ts`、`apps/web/src/state/conversations.ts`（并从 `workspace.ts` 聚合导出）；
  - `apps/web/src/components/ConversationThread.vue`、`apps/web/src/components/DispatchPlanCard.vue`；
  - `apps/web/src/App.vue` 与 `apps/web/src/styles.css`（默认进入单会话多机分发流，支持一键切回单票精确模式，保持全部既有选择器与窄屏响应式规则）；
  - 新增前端组件单测 `apps/web/tests/conversation-dispatch.test.ts`。
- **本波验证**：
  ```sh
  corepack pnpm@12.21.0 --dir apps/web typecheck
  corepack pnpm@12.21.0 --dir apps/web test
  corepack pnpm@12.21.0 --dir apps/web build
  node --test --test-timeout=20000 tests/browser/shell-cache.test.mjs
  node scripts/verify-baseline.mjs
  ```

### Wave 5：真实 Gemini + 本地隔离 DSH 双异构节点端到端实测
- **交付代码**：
  - 新增端到端实测驱动 `tests/live/multi-node-conversation.mjs`（遵循 `tests/live/` 安全规范：使用独立临时目录、隔离 DSH Profile `loom-live-multinode-*`、测试自有 Git Worktree、显式预算护栏、绝不触碰用户日常 `desktop` Profile 或把 API Key 写入日志/报告）。
- **必须跑通的 2 条真实单会话跨节点场景**：
  1. **场景 1（本地 DSH 采集 → Gemini 云端分析）**：
     - 在同一 `Conversation` 发送目标：*“读取当前授权项目的核心模块说明并提取结构简报，然后交给 Gemini 节点从跨机架构角度分析潜在风险并输出改进清单”*；
     - 验证 Concierge 自动将 **Stage 1** 路由给持有项目目录的 **本地隔离 DSH 节点**（产出带 `read_evidence` 的 `Artifact 1`），随后自动唤醒 **Gemini 节点** 领取 **Stage 2**（接收 `Artifact 1` 字节并校验 SHA-256，调用真实 Gemini 模型产出 `Artifact 2`，其 `lineage/parents` 精确指向 `Artifact 1`），最终汇总写回同一会话并核对真实 `BudgetUsage`。
  2. **场景 2（Gemini 方案生成 → 本地 DSH Worktree 执行与验证）**：
     - 在同一 `Conversation` 继续发送第 2 轮跟进目标：*“先由 Gemini 节点针对测试仓库失败用例生成最小修复方案说明，再交给本地 DSH 节点在授权 Git Worktree 中按方案完成源码修改并运行 `node --test` 验证”*；
     - 验证 **Stage 1（Gemini 节点）** 产出修复简报 `Artifact 3` → 自动触发 **Stage 2（本地 DSH 节点）** 注入 `Artifact 3`、完成真实文件修改并跑通测试，产出 `loom.code-provenance.v2` diff/test 证据且 `parents` 关联清晰；最后停止并重启 Concierge，确认整条多轮会话、两个 `DispatchRun`、所有跨节点 `Artifact` 哈希与审计链 100% 完好且零额外重跑。
- **实测启动示例（在配置好本机 DSH 运行时变量与 Gemini Key 的终端中执行）**：
  ```sh
  # 仅在当前终端内存传入 Gemini API Key，切勿写入文件或提交 Git
  read -s -p "Gemini API Key: " GEMINI_API_KEY && printf '\n'
  export GEMINI_API_KEY

  export LOOM_MULTI_NODE_LIVE=1
  export LOOM_GEMINI_API_KEY_ENV=GEMINI_API_KEY
  export LOOM_GEMINI_MODEL='gemini-2.5-flash'
  export LOOM_LIVE_DSH_PROFILE='loom-live-multinode'
  # 按本机实际 DSH 安装位置提供（与 tests/live/driver.mjs 相同约定）
  # export DSH_PROFILE=desktop
  # export DSH_NODE_EXECUTABLE='/Applications/...'
  # export DSH_INSTALL_DIR='/Applications/...'

  node tests/live/multi-node-conversation.mjs
  ```
- **完成收口更新**：
  - 将实际运行通过的命令、场景计数、Token 用量摘要及任何未运行项（如第二台物理主机仍属 M2 `NOT RUN`）如实更新至 `docs/IMPLEMENTATION_STATUS.md`。
