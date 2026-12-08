# Loom M0.5 闸门与并行工程治理开发计划

- **文档职责**：定义 **M0.5 去 Fixture 真实可用闸门** 与 **并行工程治理（模块化拆分与文档瘦身）** 的范围、波次顺序、模块边界、安全红线与放行条件。本文是本阶段执行计划，不替代 [architecture.md](../architecture.md) 的正式协议契约、[roadmap.md](../roadmap.md) 的全局里程碑定义或 [IMPLEMENTATION_STATUS.md](IMPLEMENTATION_STATUS.md) 的实际验证记录。
- **规划基准**：基于 `HEAD 6d1f184` 及当前工作区已完成的 2026-11-28 缺陷修复批次（已验收；历史诊断见[归档](archive/2026-11-28_RESOLVED_ISSUES.md)）。
- **核心原则**：先彻底收口真实可用的 M0，再系统推进 M1–M6；不再在固定 Stub 上横向堆叠局部原型。

---

## 1. 范围界定与非目标

### 本阶段必须交付（两条并行轨道）

- **主线轨道（Track A：M0.5 真实可用闸门）**：
  1. 剥离生产主路径 Fixture 硬编码，升级 DSH 宿主版本/能力协商；
  2. 前置落地 Live LLM 预算、配额与熔断治理；
  3. 落地 Concierge 只读规划层（Planner 草案层）；
  4. 落地首个真实 IM 垂直切片（入站、映射、人工审批、执行与回传）；
  5. 完成真实 Live LLM 日常任务与真机 iOS / Android Web/PWA 端到端验收。
- **并行轨道（Track B：剩余工程债与可维护性治理）**：
  1. 拆分巨型单文件（`crates/concierge/src/api.rs`、`apps/web/src/state/workspace.ts`，按需跟进 `maintenance.rs`）；
  2. 文档瘦身与历史流水账归档（清除失效本机临时路径链接）。

### 本阶段明确不做（Non-Goals）

- 不扩展 Linux / Windows 硬件探测或真实本地图像运行时 Smoke Test（留待 **M1**）；
- 不做第二物理 Host 跨机大 Artifact 直传、`/nodes/effects/reconcile` 双向协议、多平台签名安装包或 SSH/Ansible Bootstrap（留待 **M2**）；
- 不做通用 Stage/Dependency DAG、多 Provider Model Registry 完整生命周期或 OS Secret Broker（留待 **M3**）；
- 不做第二类 Harness Adapter、Tauri 桌面壳、Tauri Mobile 原生壳（留待 **M4**）；
- 不做自动习惯观察抽象与通用 Skill 归纳（留待 **M5**）；
- 不将当前未验证环境标为通过，不凭单机/桌面 390px 模拟宣称真机或 Live 通过。

---

## 2. 执行波次与并行编排

为了避免巨型文件修改冲突，同时让结构拆分直接服务于后续新功能接入，按 **4 个波次（Wave 0 → Wave 3）** 推进：

```text
Wave 0（收尾与拍板）
  ├── 确认并收尾当前工作区 2026-11-28 缺陷修复批次
  └── 拍板：首个 IM 平台、Live Provider 与测试预算阈值、真机测试访问方式
        │
        ▼
Wave 1（解耦与结构拆解，三条线可并行）
  ├── [Track B-1] 拆分 api.rs（9,624 行）与 workspace.ts（1,130 行）
  ├── [Track A-1] 生产路径去 Fixture 硬编码 + DSH 能力/语义版本协商
  └── [Track B-2] 文档瘦身与历史流水账归档
        │
        ▼
Wave 2（Live 护栏、规划与 IM 入口，三条线可并行）
  ├── [Track A-2] Live LLM 预算、配额与熔断治理
  ├── [Track A-3] Concierge 只读规划层（Planner 草案层）
  ├── [Track A-4] 首个真实 IM 垂直切片
  └── [Track B-3] 按需拆分 maintenance.rs（3,409 行）
        │
        ▼
Wave 3（真实日常闭环验收与 M0.5 放行）
  └── [Track A-5] Live LLM 日常任务（资料 + 真实 Git Worktree 编程）
                  + 真实 IM 审批闭环 + iOS/Android 真机 PWA 验收
```

### 并行协作互斥约定

1. **先拆 `api.rs` 再加新路由**：`Track B-1` 迁出内联测试并建好 `routes/` 子模块之前，`Track A-2/A-3/A-4` 仅在独立领域模块或 `crates/protocol` 中实现核心逻辑，不往 9,624 行的 `api.rs` 继续追加大段路由代码。
2. **JS 单一来源守护**：任何改动 `packages/node-client` 或 `plugins/dsh-loom` 客户端源码的切片，必须经由现有同步/构建脚本（`scripts/sync-node-client.mjs`、`scripts/build-plugin-client.mjs`）生成副本并通过 `js-source-sync.test.mjs`，禁止手工双改导致漂移。
3. **公共契约零回退**：所有重构与新切片不得破坏既有 HTTP 路径、状态码、错误码、SQLite 增量迁移可读性、公开 DTO 投影与现有安全负例。

---

## 3. 主线轨道详单（Track A：M0.5 闸门）

### A-1：剥离生产主路径 Fixture 硬编码 & 升级 DSH 宿主兼容策略

- **目标**：解除生产控制面、前端和插件对测试 Stub、固定工具名与特定 DSH 预发布版本的强绑定，为真实 Provider 与 DSH 正式版升级扫清障碍。
- **涉及模块**：
  - Rust：`crates/concierge/src/{code_evidence.rs, model_inventory.rs, model_registry.rs, model_observation.rs, maintenance.rs, api.rs}`
  - Web：`apps/web/src/lib/{codeEvidence.ts, modelInventory.ts}`
  - DSH 插件：`plugins/dsh-loom/lib/{dsh-adapter.js, model-binding.js, model-policy.js, model-inventory.js, read-evidence.js, code-evidence.js}`、`plugins/dsh-loom/package.json`
- **关键改动**：
  1. **Fixture 隔离**：将 `loom-stub/loom-stub-v1`、`loom_fixture_*` 工具名及固定示例路径收敛到显式的 fixture/测试适配层或显式开关中；生产默认路径不再假定固定测试模型或测试文件名。
  2. **DSH 版本与能力协商**：先核对当前安装 DSH 版本的公开宿主接口，将写死的 `0.2.2-rc.3` / `0.2.2-rc.5` 白名单替换为「公开接口能力声明 + 语义版本兼容范围」校验；证据字段继续记录实际宿主版本与协议版本，不靠宽松跳过掩盖不兼容。
- **硬边界**：
  - 既有隔离 DSH 确定性测试仍须可用，不得删减旧负例或放宽字节/谱系/敏感读取断言；
  - 能力声明是观测事实，不自动产生 Grant。
- **最小验证**：
  - `cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked`
  - `node --test plugins/dsh-loom/test/*.test.js plugins/dsh-loom/test/*.test.mjs`、`node tests/harness/bundle-preflight.mjs`
  - `pnpm --dir apps/web typecheck && pnpm --dir apps/web test`
  - 针对不兼容宿主版本 / 缺失公开能力的负例测试 + 隔离 DSH 生命周期回归（`tests/harness/composer-lifecycle.mjs` 等）。

### A-2：Live LLM 预算、配额与熔断前置治理

- **目标**：在开启任何真实付费 Provider 之前建立可控成本护栏，防止 Agent 死循环、异常重试或失控工具调用产生高额账单（承接 [testing.md](../testing.md) 第 6 节与 [roadmap.md](../roadmap.md) M0.5）。
- **涉及模块**：
  - `crates/protocol`：预算策略 Schema、用量摘要与 `budget_exceeded` 状态/原因定义；
  - `crates/concierge`：单 Ticket / 单日 Token 与费用上限持久化、原子累计与审计记录、超阈值审批/放行门禁；
  - `plugins/dsh-loom`：执行期统计实际 Turn 数、重试次数与 Provider 返回用量，达到软/硬阈值立即停止并上报结构化证据；
  - `apps/web`：任务视图展示已消耗 Token/Turn/费用与预算上限，支持超阈值前人工确认或中止。
- **关键改动**：
  1. 支持配置 `max_tokens_per_ticket`、`max_cost_per_ticket`、`max_daily_cost`、`max_tool_turns`、`max_retries` 等有界策略；
  2. 达到上限时清晰进入 `budget_exceeded`（或需人工确认的暂停态），保存已完成步骤、已有 Artifact 与调用用途，禁止自动无限重试；
  3. 明确区分「预算耗尽停止」「用户主动取消」「工具错误/Unknown Effect」，不混写状态。
- **硬边界**：
  - 预算校验与耗尽拦截在中心与 Worker 两侧同时生效，不依赖前端隐藏按钮；
  - 达到预算触发停止时，保留已有真实外部副作用的 Unknown/Confirmed 事实，不做虚假回滚。
- **最小验证**：
  - Rust 单元/路由测试（单票超限、单日超限、重试超限、重启后已用额度不丢失、预算扩展需显式确认且写审计）；
  - DSH 插件确定性模拟测试（在零网络 Stub 上触发最大 Turn/Token 熔断，验证停止后无额外 Provider/Tool 调用）。

### A-3：Concierge 只读规划层（Planner 草案层）

- **目标**：补齐「用户交代自然语言目标 → 系统结合项目、设备、能力库存与已确认记忆拆解任务或反问缺口 → 生成待确认执行草案」的产品闭环。
- **涉及模块**：
  - `crates/protocol`：只读 `PlanDraft` / `TicketDraft` Schema（含目标拆解、所需项目/能力/Grant 缺口说明、引用记忆与选点理由）；
  - `crates/concierge`：只读规划接口与上下文汇聚（仅读取已授权元数据、Project Inventory、Node Inventory 与用户确认的 Memory，严禁触碰未授权目录或私密 Transcript）；
  - `apps/web`：对话/任务入口展示结构化 Plan 草案，允许用户编辑步骤、明确选择已有 Grant/ProjectBinding/Worker 或拒绝，再显式确认转化为正式 Ticket。
- **关键改动**：
  1. 明确规划输入边界：标注哪些事实来自实测、哪些来自自报、哪些当前未知；缺失能力或权限时诚实说明并给出可选下一步，而非伪造可执行计划；
  2. 严格分离「草案（Draft）」与「正式工单（Ticket/Assignment）」：生成、修改、丢弃草案不产生 Grant、Assignment 或外部 Effect；
  3. 用户确认草案时走现有正式 `POST /tickets` / `SourceWorkSpec` 权限与事务校验路径。
- **硬边界**：
  - **Planner 严格只读**：不得隐式签发 Grant、不得自动绑定 ProjectBinding、不得自动选择“看起来可用”的替代 Node/Installation/Worker；
  - 草案确认前的历史快照若因撤权/下线失效，正式创建必须按当前权威状态拒绝。
- **最小验证**：
  - Rust 契约与权限负例测试（验证 Planner 无法写业务授权表、无权限项目不泄漏内容、缺能力时返回明确缺口而非伪造可执行绑定）；
  - Web 组件测试（草案预览、编辑、拒绝、确认创建及撤权/过期刷新边界）。

### A-4：首个真实 IM 垂直切片

- **目标**：选择一个真实 IM 平台跑通入站消息、人工确认审批、任务执行与状态/Artifact 回复闭环，承担随时发起与移动通知入口（承接 [roadmap.md](../roadmap.md#首个真实-im-垂直切片)）。
- **涉及模块**：
  - 新增独立 IM Connector（与核心 Concierge 通过版本化 API / `Source` 契约解耦，不将单一 IM 协议硬编码进核心状态机）；
  - 复用 `crates/concierge/src/{source_events.rs, source_work.rs}` 的 `SourceInstance / Thread / Trigger / SourceWorkSpec`；
  - 凭据管理：使用宿主支持的凭据存储 / 本机配置隔离，不写入 Prompt、普通日志或 Git。
- **关键改动**：
  1. **入站可靠性**：校验平台请求签名与事件身份，将平台 Webhook / 事件流映射为幂等 `SourceEvent`，处理重复投递、乱序与断线补拉；
  2. **显式 Principal 映射**：建立平台账号/会话到已认证 Loom Principal 与 Thread 的显式绑定；平台消息本身永不自动产生 Grant；
  3. **受限任务与审批闭环**：先支持一类受限明确任务请求（结合 A-3 草案或显式命令），沿用人工确认/拒绝、既有 Grant/ProjectBinding/Node/Worker 与结构化 Report；
  4. **状态回传**：将任务已创建、待审批摘要、执行完成/失败/预算中止与 Artifact 引用回复到同一 IM Thread，明确区分「消息已收到」「任务已创建」「任务已完成」。
- **硬边界**：
  - 严禁把自然语言消息正文或平台用户身份当成系统 Grant；
  - 重放、重复 Webhook 回调与中心重启后不得创建重复 Ticket/Assignment 或重复副作用；
  - 公开回复与日志严禁回显 Secret、私有 Prompt 或未授权文件内容。
- **最小验证**：
  - Connector 签名校验、重放幂等、乱序与无效映射单测；
  - 选定真实 IM 平台的端到端联调（收消息 → 重复投递不重跑 → 拒绝保持未执行 → 批准执行 → 回传状态与 Artifact 引用 → 中心重启后状态与 Thread 关联恢复）。

### A-5：真实日常端到端验收（Live LLM + 真机移动 Web/PWA）

- **目标**：用真实模型、真实 Git 仓库、真实 IM 与真实手机设备走完日常闭环，形成 M0.5 放行证据（严格遵守 [testing.md](../testing.md) 第 6 节的成本与真实性口径）。
- **验收场景**：
  1. **Live 资料整理任务**：在显式授权目录与预算 Profile 下，由真实 Live LLM Provider 读取资料并生成独立可追溯 Artifact，不覆盖原文件，校验内容哈希与敏感信息不越界；
  2. **Live 小型源码修改任务**：在隔离的真实 Git 测试仓库中，使用独立 Worktree 完成一次真实小改动 → 生成可审阅 Diff → 执行真实测试验证 → 验证运行中取消、中心与 DSH 重启恢复原 Session；
  3. **真实 IM + 移动审批闭环**：经由 A-4 选定 IM 渠道触发并完成一次人工审批/拒绝与结果回传；
  4. **真机移动 Web / PWA 验收**：在至少一台真实 iOS 与一台真实 Android 设备的浏览器中访问同一 Ticket，实测锁屏、切网、杀进程后重开恢复权威状态、过期认证重新登录、查看 Artifact 与非敏感审批，确认手机离线不影响桌面 Host 执行。
- **证据与汇报口径**：
  - 每次 Live 运行必须显式开启预算参数，记录真实 Provider、模型名、Token/费用消耗、结果 `result.json` 与失败归因（区分 `environment / protocol / policy / harness / model_behavior / budget`）；
  - 任何未在真机或 Live 环境下执行的条目必须诚实标注 `NOT RUN`，不得以 Stub 或桌面 390px 模拟替代。

---

## 4. 并行轨道详单（Track B：剩余工程债与仓库治理）

### B-1：巨型单文件模块化拆分

- **目标**：降低 M0.5 与后续 M1/M2 的开发、审查与并发修改阻力（当前 `crates/concierge/src/api.rs` 已达 9,624 行，`apps/web/src/state/workspace.ts` 达 1,130 行）。
- **执行步骤**：
  1. **Rust `api.rs` 拆分（分两步保稳）**：
     - Step 1：先将 `api.rs` 内联的 4,300+ 行测试迁至独立测试模块/集成测试文件，不改动生产逻辑；
     - Step 2：按领域将路由拆分至 `crates/concierge/src/routes/`（如 `auth`、`projects`、`grants`、`nodes`、`tickets`、`artifacts`、`memories`、`sources`、`models`、`pipelines`、`install`），保留共享提取器与状态定义在统一入口。
  2. **Web `workspace.ts` 拆分**：
     - 按领域拆分为 `apps/web/src/state/` 下的子模块（如 `auth.ts`、`tickets.ts`、`sources.ts`、`resources.ts`、`preferences.ts`），由 `workspace.ts` 作为组合聚合层导出，保持现有组件调用与 229+ Web 单测平滑通过。
- **硬边界**：纯结构重构，不顺带更改 API 路由、错误码、权限逻辑或状态语义。
- **最小验证**：
  - Rust：`cargo fmt --all -- --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked`
  - Web：`pnpm --dir apps/web typecheck && pnpm --dir apps/web test && pnpm --dir apps/web build`
  - 跨组件回归：`node scripts/verify-baseline.mjs`

### B-2：文档瘦身与历史流水账归档

- **目标**：解决核心文档膨胀（`docs/IMPLEMENTATION_STATUS.md` 286 KB、`roadmap.md` 144 KB 等）与 140+ 条失效本机临时路径（`/tmp/loom-*`、`/var/folders/...`）污染上下文的问题。
- **执行步骤**：
  1. 将 `docs/IMPLEMENTATION_STATUS.md` 和 `roadmap.md` 中过往的逐次提交流水账按时间或领域归档至 `docs/archive/`；
  2. 清理主文档中指向本机临时目录的失效链接，改为指向稳定的测试脚本入口或专项 README；
  3. 复核 `AGENTS.md`、各专项 README 与主文档的相对链接，确保单一职责且能力描述互不矛盾。
- **硬边界**：不删减仍在生效的架构契约、安全红线和已知未验证边界（`NOT RUN` 项）。

### B-3（按需并行）：`maintenance.rs` 领域拆分

- **目标**：将 `crates/concierge/src/maintenance.rs`（3,409 行）拆分为职责更清晰的子模块（如任务状态迁移/取消、Lease 与重试、对账与清理），放在 Wave 2 空档推进，不阻塞 Track A 主线。

---

## 5. 开工前需拍板的 3 个外部决策

以下 3 项涉及外部账号、付费凭据与物理测试设备，建议在 Wave 0 明确后再推进 A-2 / A-4 / A-5：

1. **首个真实 IM 平台选型（决定 A-4）**：确定首个接入平台（例如 Telegram / Slack / 飞书等）及其测试 Bot/App 凭据存放方式与回调网络可达方案。
2. **Live LLM Provider 与测试预算阈值（决定 A-2 / A-5）**：选定首个真实 Provider / 模型、单 Ticket 与单日最高费用上限，以及用于源码修改验收的隔离测试 Git 仓库。
3. **真机移动测试条件（决定 A-5）**：确认可用的一台 iOS 与一台 Android 测试设备，以及手机访问本机 Concierge Web/PWA 的受控局域网 / HTTPS 方案。

---

## 6. M0.5 闸门放行清单（进入 M1 的硬门槛）

全部勾选且留存对应运行证据后，方可宣告 **M0 / M0.5 正式收口** 并全面进入 M1：

- [x] **Wave 0 收尾**：2026-11-28 缺陷批次及后续四项边界修正已验收（2026-12-04）；本环境执行的 `node scripts/verify-baseline.mjs` 与 Rust/Node/Plugin/Web/Edge 定向回归均已退出 0。
- [x] **去 Fixture 与宿主协商（A-1）**：生产主路径无 `loom-stub` / `loom_fixture_*` / 写死 RC 版本白名单依赖，DSH 能力与语义版本协商通过正反例验收；2026-12-04 完成公开接口范围与精确 descriptor/route 校验，Rust/插件/Web/隔离 DSH 生命周期回归通过。
- [x] **预算与熔断（A-2）**：单票/单日 Token 与费用上限、Turn/重试熔断及 `budget_exceeded` 语义在中心与 Worker 两侧实证生效；2026-12-04 完成 Schema 17 原子累计、日配额、零新用量终态、显式扩展/重试及真实 Effect 保留，中央/Worker 确定性回归全绿（真实付费 Live 另属 A-5 NOT RUN）。
- [x] **只读规划层（A-3）**：自然语言目标可基于真实项目/设备/已确认记忆生成可编辑 Plan 草案，且经人工确认后才落为正式 Ticket，零隐式授权；2026-12-04 完成版本化草案、真实 Router/权限负例与 Web 编辑确认，Planner 生成/编辑/丢弃不写业务或审计表。
- [ ] **首个真实 IM 闭环（A-4）**：真实 IM 平台完成收消息、重复投递幂等、人工确认/拒绝、受限执行、结果回传与重启恢复；
- [ ] **Live 日常与真机验收（A-5）**：至少两类真实任务（资料整理 + 真实 Git 独立 Worktree 小型代码修改）在 Live LLM + 预算保护下通过成功/失败/取消/重启验收，且真实 iOS + Android 设备通过锁屏/切网/杀进程/过期认证恢复实测；
- [x] **并行工程治理（B-1 & B-2）**：`api.rs` 与 `workspace.ts` 完成模块化拆分且回归全绿，主文档完成瘦身归档并清除失效本机临时路径链接；2026-12-04 同轮完成 `maintenance.rs` 领域拆分，主文档合计减少 88.0%。
