# 2026-11-28 缺陷修复归档（已验收）

> **已关闭，不是当前待办。** 用户于 2026-12-04 确认验收成功。以下原文仅保留各问题当时的诊断上下文；不再代表当前代码仍然具有这些缺陷，也不作为继续修改的依据。当前实现与验证见 [实现状态](../IMPLEMENTATION_STATUS.md)，未完成的 M0.5 工作见 [闸门计划](../M0_5_GATE_PLAN.md)。

- **历史用途**：保存已修复缺陷的原始诊断、负例要求与当时的验收矩阵。所有实现和安全负例继续保留，不随本归档删除。
- **归档基线**：`HEAD 6d1f184` + 2026-11-28 工作区改动，不含本阶段未完成的 M0.5 重构。
- **展开范围**：包含已撤销、活跃兄弟下重复精确撤权；检查前注册 Notify；public 文件指纹；覆盖 JSON 读取的内部超时等后续审查收尾。
- **原文如下**。
- **基线版本**：`HEAD 6d1f184` + 当前工作区未提交改动（`plugins/dsh-loom`、`apps/web`、`pnpm-workspace.yaml` 等），整理日期 `2026-11-28`。

---

## 0. 接手开发必须遵守的约束

开始修改代码前，请先阅读仓库根目录 `AGENTS.md`，并严格遵守以下红线：

1. **按批次小步推进**：按下方 Batch 1 → Batch 2 → Batch 3 → Batch 4 顺序推进，每批改完立即运行对应验证并确认通过，不要把范围擅自扩展到 M1–M6 新功能。
2. **保留工作区与既有契约**：当前工作区存在未提交改动，除明确属于本清单的修复外不要回退用户已有修改；未获明确要求不得 `git commit` 或 `git push`；不得修改用户真实 DSH Profile 或系统凭据库。
3. **禁止为通过测试降低标准**：不得删除旧负例、放宽 Grant/Lease/Scope 校验、把未知副作用改写成失败或成功，也不得绕过权限检查。
4. **验证口径如实汇报**：`cargo clippy --workspace --all-targets --locked -- -D warnings` 必须 0 警告；未执行的集成/真机测试一律标注 `NOT RUN`，不得伪称全量通过。

---

## Batch 1：P0 立即修复（当前工作区阻断与安全缺陷）

### ISSUE-01：错误脱敏正则失效且泄露 `Authorization: Bearer` 凭据原文

- **严重级别**：P0（安全漏洞）
- **位置**：`plugins/dsh-loom/lib/connection-controller.js:11-14`
- **现状与根因**：
  ```js
  export function connectionReason(error) {
    return String(error instanceof Error ? error.message : error)
      .replaceAll(/(?:enroll(?:ment)?(?:[_-]?code)?|token|secret|api[_-]?key|authorization)\s*[:=]\s*[^\s,;]+/gi, '$1=[redacted]').slice(0, 280)
  }
  ```
  1. 正则使用非捕获分组 `(?:...)`，但替换串写了 `'$1=[redacted]'`，导致实际字面输出 `$1=[redacted]`；
  2. 遇到 `Authorization: Bearer <secret>` 时，`[^\s,;]+` 在空格处截断，仅替换了 `Authorization: Bearer`，**真实 `<secret>` 原文完整保留并暴露**到 UI 和错误消息中。
- **修复要求**：
  - 将键名改为显式捕获分组，使输出保留键名（如 `token=[redacted]`）；
  - 针对 `Authorization` 头支持 `Bearer` / `Basic` 等 scheme（例如匹配 `(authorization\s*[:=]\s*(?:bearer|basic)\s+)[^\s,;]+` 以及独立 `bearer\s+\S+`），确保整段凭据值被脱敏；
  - 保持输出长度上限 280 字符。
- **验收测试**：
  - 在 `plugins/dsh-loom/test/connection-controller.test.mjs` 中新增单元测试，覆盖 `Authorization: Bearer secret-xyz`、`token=abc`、`enrollment_code: enroll_123`、`api_key=xxx`，断言原秘密字符串完全不出现在返回值中，且不包含字面量 `$1`。

### ISSUE-02：`connection-controller.test.mjs` 顶层引用未定义环境变量直接崩溃

- **严重级别**：P0（测试阻断）
- **位置**：`plugins/dsh-loom/test/connection-controller.test.mjs:8`
- **现状与根因**：
  - 第 8 行 `const installedRequire = createRequire(resolve(process.env.DSH_INSTALL_DIR, 'package.json'))` 全文未被引用；
  - 常规执行 `node --test` 未设置 `DSH_INSTALL_DIR` 时，加载文件即抛出 `TypeError [ERR_INVALID_ARG_TYPE]`。
- **修复要求**：
  - 删除无用的 `installedRequire` 及未使用的 `createRequire` 导入；
  - 检查 `plugins/dsh-loom/test/local-integration.test.js` 在常规环境（及超时限制下）能否干净关闭所有 HTTP server / timer 并正常退出，避免测试进程挂起。
- **验收命令**：
  - `node --test plugins/dsh-loom/test/*.test.js plugins/dsh-loom/test/*.test.mjs` 全部 PASS 且进程自动退出。

### ISSUE-03：`plugins/dsh-loom/client.js` 状态轮询与连接测试共享序号导致 UI 永久卡死

- **严重级别**：P0（功能缺陷）
- **位置**：`plugins/dsh-loom/client.js:152-191, 233`
- **现状与根因**：
  - `refreshStatus()`（5 秒定时轮询及 `save()` 后触发）与 `testConnection()` 共用同一个 `sequence.current` ref；
  - 若 `testConnection()` 尚在执行期间触发了 `refreshStatus()` 或 effect cleanup，`sequence.current` 递增后，`testConnection()` 的 `finally` 中 `if (ticket === sequence.current)` 为 `false`，导致 `setTesting(false)` 和 `request.current = undefined` 永不执行——测试按钮永久禁用，且后续定时轮询因 `if (request.current) return` 被永久阻断；
  - 第 233 行 `h("div", { className: "loom-form", role: "status", messages: [] }, ...)` 向原生 `<div>` 传递了非法 React DOM 属性 `messages`。
- **修复要求**：
  - 拆分为独立的 `statusSequence` 与 `testSequence`（或以当前 `controller2` 身份判定清理 `request.current` 与 `testing`）；
  - 组件卸载时中止 `request.current` 并避免卸载后 `setState`；
  - 移除第 233 行无效属性 `messages: []`。
- **验收测试**：
  - 补充回归测试，模拟 `testConnection()` 未完成时并发触发 `refreshStatus()` / `save()`，断言 `testing` 最终恢复为 `false`、`request.current` 清理完毕且后续状态轮询恢复正常。

### ISSUE-04：`LoomNodeConnection.resetWorker()` 未重置 `workerActive`

- **严重级别**：P0（状态机缺陷）
- **位置**：`plugins/dsh-loom/lib/connection-controller.js:135-143`
- **现状与根因**：
  - `workerStarting()` 将 `this.workerActive = true`，但 `resetWorker()` 只清空了 `runtimeHeartbeat` 和 `runtimeError`，未将 `this.workerActive` 置回 `false`。
- **修复要求**：
  - 在 `resetWorker()` 中补充 `this.workerActive = false`。
- **验收测试**：
  - 在 `connection-controller.test.mjs` 增加测试：调用 `workerStarting()` → `recordWorker('node-a')` → `resetWorker()` 后，`getConnectionStatus()` 不应继续返回在线心跳或遗留错误态。

### ISSUE-05：`@loom/dsh-loom` 连接客户端模块导出名不一致

- **严重级别**：P0（打包/模块契约不一致）
- **位置**：
  - `plugins/dsh-loom/package.json:10`（`"./connection_client": "./lib/connection-client.js"`）
  - `plugins/dsh-loom/lib/connection-controller.js:23, 27`（`package: '@loom/dsh-loom/connection-client'`）
  - `plugins/dsh-loom/client.js:317-318`（`@loom/dsh-loom/connection-client`）
- **修复要求**：
  - 统一导出路径与挂载标识命名（与 `tests/harness/bundle-preflight*` 及 DSH 宿主实际加载约定对齐），并运行 `node tests/harness/bundle-preflight.mjs` 确认预检通过。

### ISSUE-06：Workspace 依赖锁与 `apps/web/node_modules` 失步

- **严重级别**：P0（构建/测试环境阻断）
- **位置**：`pnpm-workspace.yaml`、`pnpm-lock.yaml`、`plugins/dsh-loom/package.json`
- **现状与根因**：
  - `plugins/*` 纳入 workspace 后，`plugins/dsh-loom/package.json` 新增的 DSH 依赖引入了 `@deepseek-ai/dsh-deque@0.2.2-rc.5`；当前 `apps/web/node_modules/.bin` 为空，导致 `pnpm --dir apps/web typecheck` / `test` / `build` 在无外网环境下报错失败。
- **修复要求**：
  - 检查 `plugins/dsh-loom/package.json` 中仅由 DSH 宿主提供的依赖是否应归入 `peerDependencies`（避免破坏 Web workspace 独立安装）；
  - 在可用网络环境重新同步 `pnpm install` 与 `pnpm-lock.yaml`，验证 `apps/web` 的 `typecheck`、`test`、`build` 全部通过。

### ISSUE-07：`ConnectionCheck.run()` 消耗真实一次性配对码并遗留孤立 Node 记录

- **严重级别**：P1（运维/体验缺陷，建议与 Batch 1 一并评估）
- **位置**：`plugins/dsh-loom/lib/connection-controller.js:38-95`
- **现状与根因**：
  - `testConnection()` 在临时目录创建新密钥对并调用真实 `POST /api/v1/nodes/register`，消耗掉用户的一次性 `enrollment_code`，随后在 `finally` 中删除临时目录与私钥，导致 Concierge 数据库中遗留一个永不可恢复的活跃 `nodes` 行（`profile_id: 'connection-check'`），且用户随后启用主 Worker 时必须重新生成配对码。
- **修复要求**（二选一，推荐方案 A）：
  - **方案 A**：在 Concierge 新增只读/无副作用的连通性与配对码预检能力（或不落库 `nodes`、不消费 code 的受限检查），确保连通性测试不产生孤立节点；
  - **方案 B（最小改动）**：若必须保留真实注册验证，则在前端 `DevicesView` 补齐节点撤销入口（见 ISSUE-15），并在测试完成后自动撤销该临时测试节点或清晰标明清理方式。

---

## Batch 2：Rust 控制面一致性、并发与安全修复（`crates/concierge`）

### ISSUE-08：多 Installation 场景下 `revoke_node`、`create_grant`、`create_ticket` 存在身份歧义

- **严重级别**：P1（安全与权限边界缺陷）
- **位置**：
  - `crates/concierge/src/api.rs:5299-5354`（`revoke_node`）
  - `crates/concierge/src/api.rs:5152`（`create_grant`）
  - `crates/concierge/src/api.rs:7334-7350`（`create_ticket`）
- **现状与根因**：
  - `nodes` 表主键为 `(id, installation_id)`，但 `store.get("nodes", &node)` 只按 `WHERE id=?1` 取 SQLite 返回的任意第一行。
  - 在同一 `node_id` 下有 A（已撤销）和 B（活跃）两个 Installation 时：`POST /nodes/{id}/revoke` 若命中 A 会返回 `duplicate: true` 而**漏撤 B**；若命中 B 则执行 `UPDATE nodes ... WHERE id=?2` **误撤全部安装**，且无法按 `installation_id` 单独撤销。
  - `create_ticket` 第 7334-7348 行用 `nodes.into_iter().find(|n| n["id"] == target)` 校验节点，未检查 `installation_id`、未排除 `revoked_at IS NOT NULL`。
- **修复要求**：
  - `POST /api/v1/nodes/{id}/revoke` 支持显式指定 `installation_id`（JSON body 或 query）：当存在多个未撤销 Installation 且未指定 `installation_id` 时返回明确 `409 exact_installation_required`（或按协议显式确认 `revoke_all: true`）；单安装时保持现有向后兼容行为；更新 `nodes` 和 `assignments` 时精确匹配 `(node_id, installation_id)`（注意检查 `assignments` 是否需要关联对应 `tickets.installation_id`）；
  - `create_ticket` 节点预检必须匹配 Grant 对应的 `(node_id, installation_id)` 且要求 `revoked_at IS NULL`。
- **验收测试**：
  - 在 `crates/concierge` 新增多 Installation 回归测试：A 已撤 + B 活跃时，撤销 B 必须真实生效、A 保持原 `revoked_at` 不变；A/B 均活跃时仅撤销 A 不得影响 B 的心跳与任务执行；全部已撤销后重复撤销返回 `duplicate: true` 且不新增审计。

### ISSUE-09：多条写路径的业务变更与审计非原子提交（含 `cancel` 重复写假审计）

- **严重级别**：P1（数据与审计一致性缺陷）
- **位置**：
  - `crates/concierge/src/api.rs:4590-4597`（`create_project`）
  - `crates/concierge/src/api.rs:4942-4946`（`probe_project` —— 完全缺失审计）
  - `crates/concierge/src/api.rs:5196-5202`（`create_grant`）
  - `crates/concierge/src/api.rs:5420-5429`（`enrollment`）
  - `crates/concierge/src/api.rs:7623-7638` 与 `crates/concierge/src/maintenance.rs:546-565`（`cancel`）
- **现状与根因**：
  - 上述 4 处均分两次自动提交写业务表与 `store.audit(...)`，审计失败会留下无审计的脏业务行；
  - 更严重的是 `cancel`：`maintenance::cancel()` 中 `UPDATE tickets` 与 `UPDATE assignments` 本身就不在事务内；且当 Ticket 已经是 `succeeded` 或 `cancel_requested == true` 时，`maintenance::cancel()` 直接 `return Ok(())`，但 `api.rs:7629` 仍**无条件追加一条 `cancel.requested` 审计记录**！
- **修复要求**：
  - 将 `create_project`、`create_grant`、`enrollment`、`probe_project`、`cancel` 全部改造为单连接 `BEGIN IMMEDIATE` 事务，业务写入与 `store::audit_tx` 原子提交/回滚；
  - `maintenance::cancel()` 返回明确的变更状态（是否实际改变了 Ticket 状态）：对已 `succeeded` 或已 `cancel_requested` 的重复请求不重复写 `cancel.requested` 审计（并保持现有 API 响应字段兼容）。
- **验收测试**：
  - 参照现有 `explicit_memory_creation_and_audit_fail_together` 的持久 SQLite Trigger 故障注入模式，为 `create_project`、`create_grant`、`enrollment`、`cancel` 添加审计失败整体回滚测试；额外验证对 `succeeded` 和已 `cancel_requested` Ticket 调用 `POST /tickets/{id}/cancel` 不产生多余审计。

### ISSUE-10：全局 `std::sync::Mutex<Store>` 持锁执行同步阻塞 I/O 与外部子进程

- **严重级别**：P1（并发与可用性缺陷）
- **位置**：
  - `crates/concierge/src/api.rs:4933-4949`（`probe_project` 持锁运行最多 3 个 `git` 子进程，最长阻塞 6 秒）
  - `crates/concierge/src/api.rs:7002-7069`（`artifact` 持锁读取最多 8 MiB 文件 + SHA-256 + Base64）
  - `crates/concierge/src/api.rs:5206-5259`（`nodes` 持锁对所有声明根目录执行 `std::fs::canonicalize`）
  - `crates/concierge/src/store.rs:573-597`（`verify_audit` 持锁一次性加载全量 `audits` 表到内存）
- **修复要求**：
  - `probe_project`：先短持锁读取 `project.root` 后**立即释放锁**，通过 `tokio::task::spawn_blocking` 执行 `project_probe`，再重新加锁校验项目仍存在并事务更新 `inventory` + 审计；
  - `artifact`：先短持锁读取并校验元数据和 `store_root`，**释放锁**后在 `spawn_blocking` 中完成文件打开、大小/SHA-256 校验与 UTF-8/Base64 编码；
  - `nodes`：先短持锁取节点列表，释放锁后（或在 `spawn_blocking` 中）执行 `canonicalize`；
  - `verify_audit`：改用 `stmt.query_map` 流式逐行校验，不一次性收集到 `Vec<Value>`。
- **验收测试**：
  - 原有 `git-probe.mjs`、`artifact_read_binds_scope_path_integrity_and_utf8`、`verify_audit` 等全部回归通过；补充并发测试验证慢 `probe_project` 执行期间 `/api/v1/health` 与 `/api/v1/bootstrap` 不被阻塞。

### ISSUE-11：公开 `/nodes/challenge` 无限流、多张表无过期清理、`--web-dir` 隐式持久化与服务运维缺口

- **严重级别**：P1（安全与运维隐患）
- **位置**：
  - `crates/concierge/src/api.rs:5435-5455`（公开 `challenge` 路由）
  - `crates/concierge/src/api.rs:4532-4558`（`fallback` 与 `serve`）
  - `crates/concierge/src/store.rs:56-66, 485, 570`（无清理表 + `LIMIT 500` 硬截断）
  - `crates/concierge/src/api.rs:5748-5768`（`poll` 每秒忙轮询）
  - `crates/concierge/src/node_api.rs:79-89`（未鉴权的 `501` 路由）
- **修复要求**：
  1. **Challenge 防洪与清理**：为 `/api/v1/nodes/challenge` 增加有界并发/速率限制（或每分钟/总活跃未用 challenge 上限），并在创建时或后台定期清理过期未使用的 `challenges` 和 `enrollment_codes`；
  2. **`--web-dir` 不再落盘**：将 `web_dir: Option<PathBuf>` 作为运行期字段放在 `api::State` 中，停止写入 SQLite `settings("web_dir")`，避免重启不带 `--web-dir` 时仍错误提供旧静态目录；
  3. **静态安全头与优雅退出**：`serve_web` 响应补齐 `X-Content-Type-Options: nosniff`、`X-Frame-Options: DENY` 等基础安全头；`serve()` 增加 `SIGINT/SIGTERM` 优雅关停；
  4. **分页与唤醒**：为 `/tickets`、`/grants`、`/memories`、`/audit` 补齐 `limit` / `cursor` / `has_more` 兼容扩展（不破坏现有默认调用）；用 `tokio::sync::Notify` 在新建任务/取消/撤权时唤醒 `poll()` 减少忙等；
  5. **补齐 `/nodes/effects/reconcile` 鉴权**：在返回 `501` 前先走 `node_identity` 鉴权（或按协议明确未登录返回 `401`）。

### ISSUE-12：`crates/concierge/src/api.rs` 重复代码与死代码清理

- **严重级别**：P2（代码质量）
- **位置**：
  - `crates/concierge/src/api.rs:5260-5295`（`nodes()` 中两段完全重复的 `workers` 字段白名单过滤循环）
  - `crates/concierge/src/api.rs:4950-4953`（死代码 `#[allow(dead_code)] async fn grant_data`）
- **修复要求**：删除重复循环和 `grant_data`。

---

## Batch 3：前端与 PWA 缺陷修复（`apps/web`）

### ISSUE-13：Service Worker 激活依赖易失内存回执且缺乏自动版本递增

- **严重级别**：P1（PWA 离线可靠性缺陷）
- **位置**：`apps/web/public/sw.js:3, 7, 349-399`
- **现状与根因**：
  1. `activateShell()` 强依赖模块全局变量 `installedShellReceipt`。若浏览器在 `install` 完成至 `activate` 触发期间休眠回收 SW 线程，`installedShellReceipt` 为 `null`，激活必定抛错失败；
  2. `SHELL_CACHE_VERSION = 2` 为手写常量。每次前端重新 `vite build` 产出新 hash 的 JS/CSS 后，若未手工修改该数字，非空旧缓存 `loom-shell-v2` 不会被覆写且 `verifyCandidate(target, receipt)` 必败，导致离线壳无法升级。
- **修复要求**：
  - 将安装期生成的 `receipt`（仅含公开路径与 SHA-256，不含任何 Token 或业务数据）安全持久化到 `PENDING_SHELL_CACHE` 专用元数据条目（或 IndexedDB），并在 `activateShell()` 读取校验后删除，消除对易失内存变量的依赖；
  - 在 `apps/web/vite.config.ts` 中增加构建插件，自动将构建指纹/版本号注入输出 `dist/sw.js`，替代手工递增常量；
  - 保留既有安全边界（不缓存 `/api/`、不缓存带 `Authorization` 请求、不覆盖已有健康缓存直至 read-back 验证通过）。
- **验收测试**：
  - `node --test tests/browser/shell-cache.test.mjs` 新增“模拟 `install` 与 `activate` 之间重置内存变量（SW 重启）”用例并 PASS；
  - 若环境允许，复跑 `node tests/browser/offline-shell.mjs` 与 `offline-shell-update.mjs`。

### ISSUE-14：前端写请求无超时保护导致 `state.busy` 永久锁死

- **严重级别**：P1（交互可靠性缺陷）
- **位置**：`apps/web/src/api/client.ts:47-62`
- **现状与根因**：
  - `timeoutMs`（默认 30s）仅对 `GET/HEAD/OPTIONS` 生效；所有 `POST/PUT/PATCH/DELETE` 无超时信号，网络卡死时 `state.busy[key]` 永远为 `true` 无法再操作；
  - 第 49 行 `init.signal = signal` 直接修改了调用方传入的 `init` 对象。
- **修复要求**：
  - 不再原地修改调用方的 `init`；
  - 为写请求引入可配置超时（例如 `writeTimeoutMs = 45000`），超时后抛出明确的 `ApiError(0, 'write_timeout', ...)`，文案明确提示“写入请求超时，服务端可能已处理，请刷新确认权威状态，不要盲目重复提交”，并确保 `run()` 的 `finally` 正常解除 `busy`；
  - 确保不改变既有读超时 `read_timeout` 和 `credential_epoch_changed` 契约。
- **验收测试**：
  - 在 `apps/web/tests/client.test.ts` 中增加写请求超时测试及不修改调用方 `init` 对象断言。

### ISSUE-15：Web UI 缺失节点撤销入口，且仅在对话页单票轮询

- **严重级别**：P1（功能闭环缺口）
- **位置**：`apps/web/src/views/DevicesView.vue`、`apps/web/src/state/workspace.ts:407-420`、`apps/web/src/App.vue`
- **现状与根因**：
  - 后端已有 `POST /api/v1/nodes/{id}/revoke`，但前端没有任何触发入口，管理员无法通过 UI 撤销失信节点或测试遗留节点；
  - `startPolling()` 仅在 `page === 'conversation'` 时每 12 秒轮询当前单张 Ticket，其他页面状态陈旧。
- **修复要求**：
  - 在 `workspace.ts` 新增 `revokeNode(nodeId, installationId?)`（对接 ISSUE-08 修复后的精确撤权契约），在 `DevicesView.vue` 为未撤销的安装卡片增加带 `ConfirmDialog` 二次确认的“撤销节点”操作；
  - 评估在后续增量中通过轻量 SSE 通知或受控页面级刷新改善设备与任务列表实时性（注意不得引入后台无认证轮询）。
- **验收测试**：
  - 在 `apps/web/tests/devices-presence.test.ts` 中新增撤销节点渲染、确认与错误回退测试。

### ISSUE-16：`workspace.ts` 重复条件与无界缓存清理

- **严重级别**：P2（代码质量）
- **位置**：`apps/web/src/state/workspace.ts:347, 352, 62-66, 150-155, 174`
- **现状与根因**：
  - 第 347 和 352 行存在重复判断 `state.ticket?.id !== id || state.ticket?.id !== id`；
  - 多个模块级 `Map`（`acceptedPreferences`、`rememberedSourceThreads`、`projectProbeVersions`）以及按 Ticket ID 写入的 `localStorage` 键 `loom.preferences:<ticketId>` 无上限淘汰。
- **修复要求**：
  - 删除重复条件；
  - 给模块级 Map 与本地偏好缓存加有界容量上限（例如 LRU / 最多保留最近 N 条），避免长期会话膨胀。

---

## Batch 4：可维护性重构与仓库治理（建议在 Batch 1–3 稳定后分批执行）

### ISSUE-17：消除 `packages/node-client/src` 与 `plugins/dsh-loom/src` 手工副本漂移，拆分巨型文件

- **严重级别**：P2（高维护成本与漏修风险）
- **位置**：
  - `packages/node-client/src/` vs `plugins/dsh-loom/src/`（当前 `client.js`、`executor.js`、`runner.js`、`state.js`、`validation.js` 5 个文件已分叉）
  - `plugins/dsh-loom/client.js`（手工内联复制了 `client-config.mjs` 与 `client-locales.json`）
  - `crates/concierge/src/api.rs`（8,331 行，含 4,310 行测试）、`maintenance.rs`（3,376 行）、`apps/web/src/state/workspace.ts`（1,090 行）
- **修复要求**：
  - **JS 单一来源**：建立显式同步/构建脚本（并在 preflight 或测试中做一致性校验），使 `plugins/dsh-loom/src` 共享核心与 `client.js` 由源文件自动生成，消除手工拷贝漂移；
  - **渐进拆分**：优先将 `crates/concierge/src/api.rs` 顶部 4,300 行测试迁至独立测试模块，再按领域拆分路由子模块（保持对外路由、状态码、错误码 100% 不变）；同理将 `workspace.ts` 拆分为领域子 store。

### ISSUE-18：解耦生产路径中的 Fixture/RC 硬编码并清理仓库杂物与文档

- **严重级别**：P2（生产可用性阻塞 & 仓库整洁度）
- **位置**：
  - 硬编码 `0.2.2-rc.3` / `0.2.2-rc.5`：`crates/concierge/src/code_evidence.rs:607`、`apps/web/src/lib/codeEvidence.ts:9`、`plugins/dsh-loom/lib/dsh-adapter.js:15`
  - 硬编码 `loom-stub/loom-stub-v1` 与 `loom_fixture_*`：`api.rs:7217`、`maintenance.rs:179,434`、`model_registry.rs:805,1053`、`model_inventory.rs:576`、`code_evidence.rs:15-16,194-371`、`apps/web/src/lib/modelInventory.ts:28`、`plugins/dsh-loom/lib/dsh-adapter.js:22-132`
  - 平台硬编码 `darwin/arm64`：`package_manifest.rs:215,260`、`install_plan.rs:246,325`、`inventory_probe.rs:27`
  - 未忽略目录与文档链接：`.gitignore` 缺少 `.artifacts/`、`artifacts/`、`.pnpm-store/`；`docs/IMPLEMENTATION_STATUS.md`（286 KB）等文档包含 140+ 条失效的 `/tmp/loom-*` 与 `/var/folders/...` 本机临时路径。
- **修复要求**：
  - 短期先补全 `.gitignore`、归档冗余流水账并清理文档中失效的本机临时路径链接；
  - 随后在独立切片中将 DSH 宿主版本校验由写死 RC 白名单升级为结构化能力/兼容版本检查，并将 `loom-stub` 与 `loom_fixture_*` 隔离至显式 fixture 适配层，为真实 Live Provider 与跨平台（Linux/Windows）支持扫清障碍。

---

## 附：推荐最小回归验证矩阵

每完成一个批次后，至少运行以下对应命令并记录真实退出码：

| 修改范围 | 必跑命令 |
| --- | --- |
| Rust 任意改动 | `cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked` |
| Node Client / DSH 插件 | `node --test packages/node-client/test/*.test.js`、`node --test plugins/dsh-loom/test/*.test.js plugins/dsh-loom/test/*.test.mjs`、`node tests/harness/bundle-preflight.mjs` |
| Web 前端 / PWA | `pnpm --dir apps/web typecheck && pnpm --dir apps/web test && pnpm --dir apps/web build`、`node --test tests/browser/shell-cache.test.mjs` |
| 跨组件基线回归（Batch 1–3 完成后） | `node scripts/verify-baseline.mjs` |
