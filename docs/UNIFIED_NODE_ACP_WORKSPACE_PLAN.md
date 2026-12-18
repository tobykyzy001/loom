# 统一工作区发现 + 多 Agent ACP `loom-node` + 批量 SSH 下发部署：架构与实施设计稿

> **文档单一职责**
> 本文档是 Loom 下一阶段三项核心演进——**Phase 1 统一工作区只读发现协议（`discovered_workspaces`）与一键纳管**、**Phase 2 单二进制多 Agent ACP Host Node（`crates/node` 升级）**、**Phase 3 真实批量 SSH 下发部署通道（`ssh-deployments`）**——的权威工程实施蓝图，供本机 `dsh` 按阶段切片直接落地实现与验收。
> 领域不变量与开发红线以 `AGENTS.md` 为准；正式协议与组件语义在各阶段代码落地时同步回写 `architecture.md`、`testing.md` 与 `docs/IMPLEMENTATION_STATUS.md`。

---

## 第 1 章：总体架构与核心不变量对照表

### 1.1 演进目标与架构全景

当前 Loom 在多机、多 Agent 真实落地时存在三处关键工程断点：

1. **工作区可见性断点**：节点上线后若未人工手写 `project_roots: { "<project_id>": "/abs/path" }`（且此时 `project_id` 往往尚未在 Concierge 创建，形成“先有鸡还是先有蛋”的循环依赖），协调器与模型大脑看不到该机器上的任何工作区；同时 `routes/projects.rs` 仅支持协调器本机 `std::fs::canonicalize` 且 `projects.root` 带全局 `UNIQUE` 约束，无法直接纳管远端主机上的同名路径（例如两台 Linux 机器各自拥有 `/home/dev/app`）。
2. **多 Agent 接入碎片化与远端失联治理缺失**：若为每类 CLI Agent（`dsh`、`gemini`、`claude-code`、`codex`）分别编写宿主插件或单独注册节点身份，会导致配对爆炸与运维失控；且部署到外部机器的节点若长期与 Concierge 失联，缺少持久化的自动退场（防“远端流浪”）与撤销即自停机制。
3. **批量上机缺少真实可审计运维通道**：现有 `install-plans`（`loom.install-plan.v1`）是严格限死在 `fixture-*` 合成 Inventory 上的离线状态机验证，不能也不应被直接篡改为真机 SSH 执行器，需要在保留其 100% 兼容与测试通过的前提下，旁路建立两阶段（只读预检 → 显式确认逐台签发一次性配对码下发）的真实批量 SSH 部署通道。

演进后的统一目标架构如下：

```text
┌─────────────────────────────────────────────────────────────────────────────────────────┐
│                             Vue 3 / PWA / Tauri Client (apps/web)                       │
│  ┌──────────────────────┐  ┌──────────────────────────┐  ┌───────────────────────────┐  │
│  │ 设备页 / 项目页      │  │ 会话页 (Conversation)    │  │ 部署页 (双模式隔离)       │  │
│  │ 按机器分组展示候选   │  │ 模型大脑回答跨机工作区   │  │ [真实 SSH 批量部署]       │  │
│  │ 工作区 → 显式确认弹窗│  │ 状态（仅消费脱敏摘要 ID，│  │ 阶段 A 只读预检 + SHA256  │  │
│  │ 一键登记 Project +   │  │ 绝不暴露裸绝对路径）     │  │ 阶段 B 确认下发 + 独立状态│  │
│  │ 绑定节点 + 可选最小  │  │                          │  │ [合成审阅计划(原样保留)]  │  │
│  │ Grant                │  │                          │  │ /api/v1/install-plans*    │  │
│  └──────────┬───────────┘  └────────────┬─────────────┘  └─────────────┬─────────────┘  │
└─────────────┼───────────────────────────┼──────────────────────────────┼────────────────┘
              │ Authenticated Client API  │ SSE / JSON                   │ /api/v1/ssh-deployments*
              ▼                           ▼                              ▼
┌─────────────────────────────────────────────────────────────────────────────────────────┐
│                         Rust Concierge (crates/concierge + crates/protocol)             │
│  • 单写者 SQLite 权威存储（Schema v22 → v23 → v24 → v25 按阶段增量事务迁移）            │
│  • Inventory 归一化：校验并有界投影 inventory.discovered_workspaces（上限 64/安装实例） │
│  • 双轨投影隔离：                                                                       │
│    - Owner 认证 API (GET /api/v1/nodes)：含 canonical_path 供人工核对纳管               │
│    - Brain / Capability Matrix：仅含 workspace_id / display_name / source / bound 摘要  │
│  • 授权闭环：POST /api/v1/workspaces/adopt（事务内创建 Project + ProjectBinding + 可选  │
│    最小 Grant），扩展 root 核验兼容 legacy project_roots 与 active discovered_workspaces│
│  • SSH 批量部署器 (ssh_deployment.rs)：零 Shell 拼接（Command::new("ssh").args([...])） │
│    阶段 A 只读探测 OS/Arch + 本地跨平台二进制 SHA-256 → 阶段 B 逐台签发独立配对码下发   │
└───────────────────────────────▲────────────────────────────────────────▲────────────────┘
                                │ Outbound HTTPS / HTTP (loom.node.v1)   │ Outbound HTTPS / HTTP
                                │ 1 台物理/虚拟机 = 1 个 loom-node       │ (平滑过渡兼容通道)
        ┌───────────────────────┴────────────────────────┐               │
        │   Unified Rust Host Node: crates/node          │     ┌─────────┴────────────────┐
        │   (单文件无界面二进制 `loom-node`)             │     │ plugins/dsh-loom         │
        │  • 生命周期治理：                              │     │ (已有 DSH 宿主插件)      │
        │    - --offline-exit-after-days <N> (默认 7 天) │     │ • 可选读取宿主服务       │
        │      持久化 last_successful_contact_at 防流浪  │     │   ctx.workspaceRegistry  │
        │    - 401/403 撤销信号 → 擦除 token + 优雅自停  │     │ • 映射至同一协议字段     │
        │  • 只读工作区扫描器：--workspace-scan-root     │     │   discovered_workspaces  │
        │    (深度/数量有界、禁 symlink 逃逸 → 上报发现) │     │   (source =              │
        │  • 确定性文件执行器 (保留 read_summary/edit)   │     │   dsh_workspace_registry)│
        │  • 通用 ACP v1 Client Driver (stdio NDJSON)：  │     └──────────────────────────┘
        │    - 多 Worker 心跳上报 (worker_id + harness)  │
        │    - 按需 spawn + Idle TTL 自动 session/close  │
        │    - session/request_permission 本地 Grant 围栏│
        │    - session/update 用量硬熔断 + Outbox 对账   │
        └───────┬───────────────┬───────────────┬────────┘
                │ stdio ACP v1  │ stdio ACP v1  │ stdio ACP v1 (按需拉起，空闲回收)
                ▼               ▼               ▼
         [dsh --profile acp] [gemini --acp] [claude-code-acp / codex-acp]
```

### 1.2 对照 `AGENTS.md` 核心不变量与安全红线逐项核查表

| `AGENTS.md` 领域不变量 / 红线 | 本设计稿中的工程落点与硬约束机制 | 涉及阶段 |
| --- | --- | --- |
| **`Discovery ≠ Permission`**<br>**`Capability ≠ Grant`** | 1. `discovered_workspaces` 与 `detected_agents` 纯属只读观测事实（`FactSource::HostReported`），心跳写入 `nodes.inventory` **绝不**自动创建 `projects`、`project_bindings` 或 `grants`。<br>2. Web UI「一键纳管」必须由已认证 Owner 在确认弹窗中显式核对机器身份、绝对路径、项目读写模式（默认 `read_only`）、目标 Worker 及是否同时授予最小 Grant 后点击确认，才发起 `POST /api/v1/workspaces/adopt`。<br>3. `loom-node` 探测到 `PATH` 中的候选 ACP 二进制仅记入 `inventory.detected_agents`（未启用），只有管理员在节点配置/CLI 显式启用的 Agent 才会注册为 `workers[]` 中的在线 Worker。 | Phase 1<br>Phase 2 |
| **`Agent ≠ Host`**<br>**`Worker ≠ Agent`** | 1. `loom-node` 代表受控物理/虚拟主机上的一个精确安装实例 `(node_id, installation_id)`（Host 层），负责凭据保管、心跳、Lease、路径围栏与 Outbox 对账。<br>2. 本机安装的 `dsh`、`gemini`、`claude`、`codex` 是被 `loom-node` 通过 ACP v1 stdio 驱动的子进程（Agent 层），不直接持有 Loom 节点私钥或中心 Bearer Token。<br>3. 每个已启用 ACP Agent Profile 映射为 `workers[]` 中的独立 `WorkerView`（如 `worker_id="acp-dsh"`, `harness_kind="acp:dsh"`），中心路由与 `Grant` 精确绑定到 `(node_id, installation_id, worker_id)` 三元组。 | Phase 2 |
| **`Project ≠ Chat`** | 会话（`conversations`）仍可在未绑定项目时自由询问“当前在线机器发现了哪些工作区”；发现列表与会话解耦，纳管后的 `Project` 是独立版本化领域实体，支持跨会话复用与独立撤权。 | Phase 1 |
| **`Assignment ≠ Ticket`**<br>**Grant 与 Lease 分离并版本化** | 1. Concierge 为 Stage 创建 `Ticket`，节点通过 `poll` 领取带短期 `lease_id`、`lease_epoch`、`lease_expires_at`、`grant_version`、`grant_digest` 与 `budget_policy` 的 `Assignment`。<br>2. `loom-node` 执行 ACP `session/prompt` 前及每次拦截 `session/request_permission` 时，均必须在本地重验 `Assignment` 的 `Grant` 签名摘要、操作集合（`read` vs `write`）、未过期时间窗及本地 Canonical Root 围栏。 | Phase 2 |
| **`Unknown Outcome ≠ Failed`**<br>**at-least-once + 对账** | 1. Phase 2 中 ACP 子进程在已产生写入工具调用（`tool_call` 含写操作或已批准 `write` 权限请求）后若崩溃、超时、与 `session/cancel` 竞态、或网络断连未完成回报，`loom-node` 严禁将其标为 `failed`（避免触发盲目重跑覆盖现场），必须写入本地 Effect Ledger + Outbox `state="unknown"`，中心将其置为 `reconciling`。<br>2. Phase 3 中 SSH 阶段 B 若在二进制上传启动后断连或心跳等待超时，目标主机状态记为 `unknown`（禁止在未对账前自动重跑同批次覆盖状态，重试按钮对 `unknown` 目标要求显式勾选对账确认并签发新配对码）。 | Phase 2<br>Phase 3 |
| **`Device Reachable ≠ Device Trusted`**<br>**`Built ≠ Installed ≠ Activated ≠ Registered ≠ Granted`** | Phase 3 严格拆分为独立可观测阶段：<br>1. 本地跨平台二进制存在且 SHA-256 校验通过 = `Built`；<br>2. 阶段 A SSH 预检连通 = `Reachable`（零远端写入、零配对码签发）；<br>3. 阶段 B 用户确认并上传二进制落盘 = `Installed`；<br>4. 远端进程拉起 = `Activated`（状态 `waiting_heartbeat`）；<br>5. 节点用独立一次性 `enrollment_code` 完成主动出站注册并送达新鲜心跳 = `Registered`（状态 `online`）；<br>6. 用户后续在设备/项目页显式纳管工作区并签发 `Grant` = `Granted`。任何前序阶段成功绝不越级冒充后序阶段。 | Phase 3 |
| **不向不可信 Prompt / 公开 DTO 泄露裸绝对路径、私钥或凭据** | 1. 延续 `crates/concierge/src/llm_brain.rs:1388`（`assert!(!serialized.contains("/secret/host/root"))`）红线：`CapabilitySnapshot` 中面向模型大脑的 `BrainContext`、`live_matrix` 与 `tool_inspect_capabilities` **严禁包含 `canonical_path` 或 `root`**，仅投影脱敏后的 `workspace_id`（`ws_<24hex>`）、`display_name`（仅目录基名/标题）、`node_id`、`installation_id`、`source`、`status`、`git_detected`、`managed_project_id` 与 `bound_worker_ids`。<br>2. 只有携带管理员 `LOOM_CLIENT_TOKEN` 的受认证 Owner Web UI 接口（`GET /api/v1/nodes`、`POST /api/v1/workspaces/adopt`）可见 `canonical_path` 以便人工审阅路径。<br>3. SSH 私钥路径、远端环境变量、一次性 `enrollment_code` 明文与节点 Bearer Token 绝不写入 SQLite 明文列、审计 `evidence` 或普通日志。 | Phase 1<br>Phase 2<br>Phase 3 |
| **禁止 Shell 拼接注入** | Phase 3 所有本机 `ssh` / `scp`（或通过 `ssh` 标准输入流式传输）调用一律使用 `tokio::process::Command::new("ssh").args([...])` 参数数组、显式 `--` 分隔符及白名单校验过的 `HostSpec`；远端执行的固定探测/安装动作不拼接任何未校验用户输入，杜绝命令注入。 | Phase 3 |
| **同一 `Node ID` 多 `Installation` 精确区分；不自动挑选替代者** | 1. `discovered_workspaces`、`project_bindings`、`grants`、`CapabilityNode` 全部精确锚定 `(node_id, installation_id)`。<br>2. 多台机器或多个 ACP Worker 同时满足条件且无唯一已授权目标时，保持 `PlacementOutcome::Ambiguous`，列出短别名 `w1..wN` 由用户选择，绝不静默挑选第一项。 | Phase 1<br>Phase 2 |
| **保留现有契约、增量事务迁移与全部既有测试** | 1. SQLite 迁移从当前 `user_version = 22` 按阶段增量演进（Phase 1 → `v23`，Phase 2 → `v24`，Phase 3 → `v25`），保持旧数据零丢失可读，同步更新迁移版本号断言。<br>2. `install_plans` / `install_targets` 表与 `/api/v1/install-plans*` 路由零改动保留，Phase 3 独立建表与路由。 | 全阶段 |

---

## 第 2 章：Phase 1 详细设计——统一工作区只读发现协议（`discovered_workspaces`）与一键纳管

### 2.1 协议 Schema 设计（`crates/protocol` & `loom.node.v1`）

在节点注册（`POST /api/v1/nodes/register`）与心跳（`POST /api/v1/nodes/{id}/heartbeat`）的 `inventory` JSON 对象中，新增标准化的只读候选工作区数组字段 `discovered_workspaces`。

#### 2.1.1 强类型数据结构定义（`crates/protocol/src/node.rs`）

```rust
pub const DISCOVERED_WORKSPACE_SCHEMA: &str = "loom.discovered-workspace.v1";
pub const MAX_DISCOVERED_WORKSPACES: usize = 64;
pub const MAX_WORKSPACE_NAME_CHARS: usize = 120;
pub const MAX_WORKSPACE_PATH_BYTES: usize = 4096;
pub const MAX_WORKSPACE_MARKERS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveredWorkspaceSource {
    /// 由 loom-node --workspace-scan-root 只读目录扫描发现
    DirectoryScan,
    /// 由 plugins/dsh-loom 从宿主 ctx.workspaceRegistry 只读同步发现
    DshWorkspaceRegistry,
    /// 由节点启动参数 --project-root 或配置显式声明的本地目录
    ExplicitProjectRoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveredWorkspaceStatus {
    /// 节点最近一次本地核验该目录存在且可作为工作区根目录
    Ok,
    /// 宿主注册表中仍保留记录，但底层物理目录当前缺失或不可达（如 DSH 'missing-dir'）
    MissingDir,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveredWorkspaceWire {
    /// 可选：节点建议的确定性 ID；Concierge 入库/投影时始终按权威公式重新计算覆写
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// 人类可读短名称（目录 basename 或 DSH Workspace.title），严禁放完整路径或凭据
    pub name: String,
    /// 节点本机 realpath / canonicalize 后的规范化绝对路径
    pub canonical_path: String,
    /// 发现来源枚举
    pub source: DiscoveredWorkspaceSource,
    /// 当前目录状态
    pub status: DiscoveredWorkspaceStatus,
    /// 可选：只读观测到的项目特征标记（仅允许固定白名单枚举字串，如 ".git", "Cargo.toml"）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<String>,
    /// 可选：是否观测到 .git（未知时为 None，不伪造 false）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_detected: Option<bool>,
    /// 可选：宿主侧原始只读标识（如 DSH WorkspaceId UUID），仅作诊断展示，不作授权凭据
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_workspace_key: Option<String>,
    /// 节点本地观测时间戳（RFC3339）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
}
```

#### 2.1.2 字段边界与 Canonical 校验规则

Concierge 在 `crates/concierge/src/inventory.rs` 中新增纯函数 `normalize_discovered_workspaces(node_id, installation_id, raw_array, freshness)`，执行如下**零信任归一化**（注意：不在 Concierge 本机对 `canonical_path` 调 `std::fs::canonicalize`，因为远端 Linux/Windows 节点路径不存在于 macOS Concierge 文件系统上！）：

1. **权威 `workspace_id` 派生（防跨节点伪造与碰撞）**：
   $$\text{workspace\_id} = \text{"ws\_"} \mathbin{\Vert} \operatorname{hex}\big(\operatorname{SHA256}(\text{"loom.discovered-workspace.v1\0"} \mathbin{\Vert} \text{node\_id} \mathbin{\Vert} \text{"\0"} \mathbin{\Vert} \text{installation\_id} \mathbin{\Vert} \text{"\0"} \mathbin{\Vert} \text{normalized\_canonical\_path})\big)[0..24]$$
   无论节点上报什么 `workspace_id`，Concierge 一律按上述公式确定性重算。同一 `(node_id, installation_id, canonical_path)` 在多次心跳间 `workspace_id` 恒定不变。
2. **`canonical_path` 纯语法 Canonical 校验（跨平台兼容 POSIX 与 Windows）**：
   - 字节长度 `1..=4096`，无 `\0`，无任何 ASCII/Unicode 控制字符（`!c.is_control()`），首尾无未裁剪空白；
   - **禁止根目录与泛化通配符**：拒绝 `"/"`、`"*""`、`"~"`、以 `"~/"` 开头的未展开路径；Windows 路径拒绝裸盘符根（如 `"C:\"`、`"C:/"`）或裸 UNC share 根；
   - **必须为绝对路径**：POSIX 以 `'/'` 开头（且不以 `"//"` 开头）；Windows 匹配 `^[A-Za-z]:[\\/].+`（注意盘符后必须带目录名，归一化时保留原始分隔符但剔除末尾多余 `/` 或 `\`）；
   - **禁止相对跳转段**：按 `'/'`（及 Windows 路径下的 `'\\'`）切分组件后，任何组件不得为 `"."` 或 `".."`，不得出现连续空分隔段（POSIX `//`）。
3. **`name` 脱敏与边界校验**：
   - 字符长度 `1..=120`，无控制字符；
   - 若节点传空串或传入了包含 `'/'` / `'\\'` 的路径形态字符串，Concierge 自动回退提取 `canonical_path` 的最后一个非空路径组件（basename），并执行 `looks_like_secret_memory` / `SECRET_SHAPES` 检查（命中敏感词形状时替换为 `"workspace"`），确保 `name` 安全进入模型大脑上下文。
4. **`markers` 白名单过滤**：
   - 最多保留 `MAX_WORKSPACE_MARKERS = 8` 项，且仅保留精确匹配白名单 `[".git", "Cargo.toml", "package.json", "pnpm-workspace.yaml", "pyproject.toml", "go.mod", "pom.xml", "CMakeLists.txt", "Makefile"]` 的项，杜绝借 `markers` 夹带任意文件名或私有信息。
5. **去重、上限与异常降级**：
   - 按 `canonical_path` 保序去重；
   - 单次心跳最多接纳 `MAX_DISCOVERED_WORKSPACES = 64` 条；超出部分截断并向 `NodeView.issues` 推入 `InventoryIssue { code: "too_many_discovered_workspaces", resource: "discovered_workspaces", confidence: FactConfidence::Error }`；
   - 单条校验不通过时跳过该条并推入 `InventoryIssue { code: "invalid_discovered_workspace", resource: "discovered_workspaces", confidence: FactConfidence::Error }`，**不因单条脏路径拒绝整包心跳**，也不在公开视图中回显原始脏字段。
   - 若节点心跳已陈旧（`freshness != Freshness::Fresh`），每条 `DiscoveredWorkspaceView.freshness` 同步降级为 `Freshness::Stale`。

---

### 2.2 SQLite 迁移与存储设计（Schema `v22` → `v23`）

#### 2.2.1 现有代码的两个真实阻塞点（已核实源码）

1. **`projects.root` 的全局 `UNIQUE` 约束与本机 `canonicalize` 限制**：
   - `crates/concierge/src/store.rs:95` 当前定义为 `CREATE TABLE projects(id TEXT PRIMARY KEY, name TEXT NOT NULL, root TEXT NOT NULL UNIQUE, mode TEXT NOT NULL, version INTEGER NOT NULL, created_at TEXT NOT NULL, inventory TEXT NOT NULL)`。
   - `crates/concierge/src/routes/projects.rs:20` 当前对 `POST /api/v1/projects` 强制执行协调器本机 `std::fs::canonicalize(root)`。
   - 当远端 Linux 节点 A 与远端 Linux 节点 B 都上报 `/home/dev/service` 时：协调器本机不存在 `/home/dev/service`，且两台机器是两个独立物理工作树，全局 `UNIQUE(root)` 会发生冲突；同时前端 `apps/web/src/binding-input.ts:81` 直接使用 `root_scope: project.root` 发起绑定，节点侧 `Assignment::decode` 也直接校验 `grant.project_root` 与节点本地真实路径相等，因此 **`projects.root` 必须继续存储目标主机上的真实 `canonical_path`，而唯一性约束必须升级为 `(origin_node_id, origin_installation_id, root)` 作用域唯一**。
2. **绑定与派发对 `inventory.project_roots[project_id]` 的硬编码依赖**：
   - 经全仓检索，`crates/concierge/src/` 中共有 5 处校核节点是否声明了项目根目录：
     1. `routes/grants.rs:150`（`create_project_binding`）
     2. `inventory.rs:1062`（`decide_placement`）
     3. `capability_router.rs:168`（`snapshot` 构造 `worker.project_roots`）
     4. `dispatch.rs:2046`（`authorize_existing_grant`）
     5. `routes/nodes.rs:51-71`（`GET /api/v1/nodes` 构造 `canonical_project_roots`）
   - 在一键纳管模式下，节点通过 `discovered_workspaces` 声明自己拥有 `/home/dev/service`（`status == "ok"`），无需在每次 Web UI 新建 `project_<uuid>` 后回头去改节点启动参数或配置文件重启节点！

#### 2.2.2 Schema `v23` 增量事务迁移（`crates/concierge/src/store.rs`）

- 将 `store.rs:84` 的最高支持版本检查从 `if current > 22` 更新为 `if current > 23`。
- 在 `if current < 22 { ... }` 之后追加 `if current < 23` 事务迁移块（仿照 `v19` 的 `PRAGMA foreign_keys=OFF` 原地重建表规范，保留全部既有行与外键关系）：

```sql
-- Migration v22 -> v23: Scoped host origin on projects for multi-host discovered workspace adoption
CREATE TABLE projects_v23(
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root TEXT NOT NULL,
    mode TEXT NOT NULL,
    version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    inventory TEXT NOT NULL,
    origin_node_id TEXT,
    origin_installation_id TEXT,
    origin_workspace_id TEXT
);

INSERT INTO projects_v23(
    id, name, root, mode, version, created_at, inventory,
    origin_node_id, origin_installation_id, origin_workspace_id
)
SELECT id, name, root, mode, version, created_at, inventory, NULL, NULL, NULL
FROM projects;

DROP TABLE projects;
ALTER TABLE projects_v23 RENAME TO projects;

-- 1) 协调器本机传统注册项目（origin_node_id IS NULL）继续保持 root 全局唯一，100% 兼容既有行为与测试
CREATE UNIQUE INDEX idx_projects_local_root_unique
    ON projects(root)
    WHERE origin_node_id IS NULL;

-- 2) 节点发现纳管项目按 (origin_node_id, origin_installation_id, root) 精确唯一，允许不同机器拥有同名路径，禁止同一安装实例重复纳管同一路径
CREATE UNIQUE INDEX idx_projects_host_root_unique
    ON projects(origin_node_id, COALESCE(origin_installation_id, ''), root)
    WHERE origin_node_id IS NOT NULL;

PRAGMA user_version = 23;
```

- **同步更新 `ApiError::from(rusqlite::Error)`**（`crates/concierge/src/api.rs:95`）：当命中 `idx_projects_local_root_unique` 或 `idx_projects_host_root_unique` 唯一约束冲突时，返回结构化 `409 Conflict`（`code: "project_already_registered"`，而不是笼统的 `500 storage_error`）。
- **同步更新硬编码版本号测试断言**：`crates/concierge/src/store.rs`（共 11 处 `assert_eq!(..., 22)`）与 `crates/concierge/src/install_plan.rs`（第 409、456 行 2 处 `assert_eq!(schema, 22)`）统一更新为当前目标 Schema 版本。

#### 2.2.3 统一根目录声明谓词 `inventory::node_declares_project_root`

在 `crates/concierge/src/inventory.rs` 中提供唯一权威核验函数，供 `routes/grants.rs`、`inventory::decide_placement`、`capability_router::snapshot`、`dispatch::authorize_existing_grant` 共用：

```rust
/// 核验指定节点安装实例的当前 inventory 是否声明了该 (project_id, expected_root)：
/// 1. 兼容路径：inventory.project_roots[project_id] == expected_root；或
/// 2. 统一发现路径：inventory.discovered_workspaces 归一化后存在
///    entry.canonical_path == expected_root && entry.status == DiscoveredWorkspaceStatus::Ok。
/// 注意：status == MissingDir 的条目绝不视为有效根目录声明。
pub fn node_declares_project_root(
    node_id: &str,
    installation_id: &str,
    inventory: &Value,
    project_id: &str,
    expected_root: &str,
) -> bool
```

同时在 `capability_router::snapshot`（`crates/concierge/src/capability_router.rs:168`）构造每个在线节点的 `roots: BTreeMap<String, String>` 时：
1. 先载入 legacy `public_roots(&raw["inventory"]["project_roots"])`；
2. 再对已注册的 `projects` 与有效 `project_bindings` 做精确匹配补全：若某个已注册 `Project` 的 `(origin_node_id, origin_installation_id)` 等于当前 `(node_id, installation_id)`（或存在该 `(project_id, node_id, installation_id)` 的未撤销 `project_binding`），且 `node_declares_project_root(...) == true`，则将 `(project_id, root)` 插入该节点下在线 Worker 的 `project_roots` 映射中。
3. **安全收益**：
   - 未纳管的候选工作区**不会**进入 `worker.project_roots`，因此模型大脑绝不能对未纳管目录直接生成 `DispatchPlan`；
   - 一旦用户在 Web UI 一键纳管为 `Project`（即使暂未创建 `Grant`），`worker.project_roots` 立即拥有 `project_id -> root` 映射，模型大脑与选址器即可正常规划该项目的 Stage 并准确计算出 `AuthorizationGap`（提示用户补齐 Binding 或一键批准单次/长期 Grant）；
   - 一旦该目录在节点侧被删除（心跳变成 `status: "missing_dir"` 或从 `discovered_workspaces` 消失），`node_declares_project_root` 立即返回 `false`，后续派发在 `stage_root` / `authorize_existing_grant` 处自动 fail-closed！

---

### 2.3 Concierge API 契约与模型大脑脱敏投影

#### 2.3.1 Owner 认证 API 投影

1. **`GET /api/v1/nodes` 与 `GET /api/v1/nodes/{id}/inventory` 扩展**：
   在 `NodeView`（`crates/concierge/src/inventory.rs`）中增加：
   ```rust
   #[serde(default)]
   pub discovered_workspaces: Vec<DiscoveredWorkspaceView>,
   ```
   其中 `DiscoveredWorkspaceView` 包含受认证 Owner 审阅所需的完整核对信息及当前纳管关联状态（由 Concierge 在读取时关联 `projects`、`project_bindings`、`grants` 实时计算，不信任节点自报的绑定状态）：
   ```rust
   #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
   pub struct DiscoveredWorkspaceView {
       pub workspace_id: String,
       pub name: String,
       pub canonical_path: String,
       pub source: DiscoveredWorkspaceSource,
       pub status: DiscoveredWorkspaceStatus,
       pub freshness: Freshness,
       pub markers: Vec<String>,
       pub git_detected: Option<bool>,
       #[serde(skip_serializing_if = "Option::is_none")]
       pub host_workspace_key: Option<String>,
       pub observed_at: Option<DateTime<Utc>>,
       /// 若已在 Concierge 纳管为 Project（匹配同一 node_id + installation_id + root 或存在有效 binding），返回对应 project_id
       pub managed_project_id: Option<String>,
       /// 当前在该 (node_id, installation_id) 上已绑定到此工作区的未撤销 worker_id 列表
       pub bound_worker_ids: Vec<String>,
       /// 当前是否存在至少一条关联此工作区且未撤销的 Grant
       pub has_active_grant: bool,
       /// 固定权限边界提示："discovery_only_not_grant"
       pub permission_boundary: String,
   }
   ```
   同时在 `routes/nodes.rs` 的 `GET /api/v1/nodes` 中：对已通过 `discovered_workspaces` 声明的绑定项目，在 `n["inventory"]["canonical_project_roots"][project_id]` 中填入对应的 `canonical_path`（仅当 `status == Ok` 时），使前端 `publishedSourceRoot(node, project)` 对远端主机纳管项目同样无缝可用。

2. **新增一键纳管接口：`POST /api/v1/workspaces/adopt`**（挂载于 `admin_routes`，受 `LOOM_CLIENT_TOKEN` 保护）：
   - **设计原则**：不改动既有 `POST /api/v1/projects` 的本机 `canonicalize` 语义（保护全部既有 `projects` 正负向单测与集成测试），为“从节点已发现工作区纳管”提供语义明确的专用事务端点。
   - **请求体 `AdoptWorkspaceInput`（`#[serde(deny_unknown_fields)]`）**：
     ```json
     {
       "node_id": "64位小写hex",
       "installation_id": "install-prod-01",
       "workspace_id": "ws_a1b2c3d4e5f60718293a4b5c",
       "expected_canonical_path": "/home/dev/my-service",
       "name": "my-service",
       "mode": "read_only",
       "bind_worker_ids": ["acp-dsh"],
       "grant_operations": []
     }
     ```
   - **事务内严格校验步骤（`BEGIN IMMEDIATE`）**：
     1. 校验 `(node_id, installation_id)` 存在且 `revoked_at IS NULL`；
     2. 从该节点当前 `inventory` 归一化解析 `discovered_workspaces`，查找精确匹配 `workspace_id` 的条目；若不存在则报 `404 workspace_not_found`；
     3. 核对 `entry.canonical_path == expected_canonical_path`（防止心跳恰好变化时的 UI TOCTOU 错绑），且 `entry.status == DiscoveredWorkspaceStatus::Ok`（`missing_dir` 拒绝纳管，报 `409 workspace_directory_missing`）；
     4. 校验 `mode` 为 `"read_only"`（默认）或 `"read_write"`；
     5. 若该 `(node_id, installation_id, canonical_path)` 已存在 `projects` 记录则幂等复用（若 `mode` 冲突则报 `409 project_already_registered`），否则创建 `project_<uuid>`，写入 `origin_node_id`、`origin_installation_id`、`origin_workspace_id`，`inventory` 记录 `{"form": if entry.git_detected == Some(true) { "working_tree" } else { "documents" }, "git_available": entry.git_detected, "location_kind": "host_discovered_workspace", "source": "host_discovered_workspace", "probed_at": now(), "pending": "Adopted from authenticated host workspace discovery; no implicit Grant unless explicitly requested."}`，写审计 `project.adopted_from_discovery`；
     6. 遍历去重后的 `bind_worker_ids`（可为空数组；非空时上限 16 个）：校验每个 `worker_id` 均已注册在该 `(node_id, installation_id)` 的 `workers` 列表中，为尚未绑定的 `worker_id` 插入 `project_bindings` 并写审计 `project.binding.approved`；
     7. **仅当** `grant_operations` 非空时（用户显式在 UI 勾选了同时授予最小权限，且 `bind_worker_ids` 非空）：复用 `routes/grants.rs::explicit_permissions` 校验操作集合（如 `["read"]`；若 `mode == "read_only"` 且请求含 `"write"` 则拒绝 `403 project_scope`），为上述每个刚绑定/已绑定的 `worker_id` 创建 `grants` 记录并写审计 `grant.created`；若 `grant_operations` 为空（默认），**零 Grant 创建**。
   - **响应体（`200 OK`）**：
     ```json
     {
       "project": { "...": "..." },
       "bindings": [ { "id": "binding_...", "worker_id": "acp-dsh", "binding_digest": "..." } ],
       "grants": [],
       "authority_summary": {
         "project_created": true,
         "bindings_created": 1,
         "grants_created": 0
       }
     }
     ```
   - **远端项目 `POST /api/v1/projects/{id}/probe` 防护**：在 `routes/projects.rs::probe_project` 中，若目标 `project["origin_node_id"]` 非空且路径不在协调器本机或属于远端节点发现项目，直接返回 `409 Conflict`（`code: "remote_host_probe_unsupported"`），提示通过节点心跳观测或向该节点派发只读任务，不误调协调器本机 `git`。

#### 2.3.2 模型大脑（`llm_brain` & `capability_router`）脱敏上下文投影

为满足“模型大脑能准确回答各在线机器发现了哪些工作区、哪些已登记绑定、哪些未纳管，同时**绝不向不可信 Prompt 暴露裸绝对路径**”的双重目标：

1. **`CapabilityNode` 扩展脱敏工作区摘要**（`crates/concierge/src/capability_router.rs`）：
   在 `CapabilityNode` 中新增字段 `pub discovered_workspaces: Vec<PublicDiscoveredWorkspace>`（注意：**结构体定义中物理上不存在 `canonical_path` 字段**，从类型层面根绝序列化泄漏可能）：
   ```rust
   #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
   #[serde(deny_unknown_fields)]
   pub struct PublicDiscoveredWorkspace {
       pub workspace_id: String,
       pub display_name: String,
       pub source: String,
       pub status: String,
       pub git_detected: Option<bool>,
       pub markers: Vec<String>,
       pub managed_project_id: Option<String>,
       pub managed_project_name: Option<String>,
       pub bound_worker_ids: Vec<String>,
       pub has_active_grant: bool,
   }
   ```
   > **关于 `authority_digest()` 的稳定性注意**：`CapabilitySnapshot::authority_digest()` 仅用于检测规划期间影响任务安全的权限/在线 Worker 变化；未纳管的候选工作区增减不影响已注册 Project 的权限边界，或纳入 `nodes` 哈希均可，但 `PublicDiscoveredWorkspace` 不含 `observed_at` 时间戳，确保 `snapshot_is_bounded_public_and_heuristic_preserves_cross_node_order` 中“仅时间戳变化不改变 `authority_digest()`”的既有单测 100% 通过！

2. **三处大脑可见入口同步注入脱敏摘要**：
   - `llm_brain::build_brain_context` 的 `capability_matrix` 新增 `"discovered_workspaces"` 数组（按在线/离线节点汇总，总条数上限 `128` 条，优先在线节点）；
   - `llm_brain::tool_inspect_capabilities` 返回 JSON 新增 `"discovered_workspaces"` 数组（每项带所属 `node_id`、`installation_id`、该节点在线 Worker 的 `worker_key` 别名列表、`workspace_id`、`display_name`、`source`、`status`、`managed_project_id`、`bound_worker_ids`、`has_active_grant`）；
   - `capability_router::is_capability_query` 关键词列表补充 `"哪些工作区"`、`"什么工作区"`、`"未纳管"`、`"候选项目"`、`"discovered workspaces"`、`"what workspaces"`，并在确定性 `capability_report(snapshot)` 文本中列出每台机器已发现工作区的名称、状态（已纳管为项目 X / 未纳管候选）。
   - `llm_brain::system_prompt()` 规则补充 1 条简洁说明：*“当 `capability_matrix.discovered_workspaces` 中存在 `managed_project_id = null` 的候选工作区时，说明该机器已发现该工作区但尚未在 Loom 登记纳管；不可直接对其调用 `propose_dispatch`，请用自然语言告知用户可在「设备」或「项目」页点击「一键纳管」确认绑定后再派发任务。”*

---

### 2.4 `plugins/dsh-loom` 接入本机 DSH `ctx.workspaceRegistry` 设计

已核实本机安装的 `@deepseek-ai/dsh-workspace@0.3.0-rc.1`（`src/types.ts`）真实契约：
- 服务名：`ctx.workspaceRegistry`（Cordis Service，方法 `list(): readonly Workspace[]`）；
- `Workspace` 属性：`id: WorkspaceId`（UUID）、`path: string`（已 `fs.realpath` 规范化的绝对路径）、`title: string`、`status(): Promise<'ok' | 'missing-dir'>`（实时无缓存目录状态检查）。

#### 2.4.1 非侵入式平滑接入方案

1. **绝不把 `'workspaceRegistry'` 加入 `export const inject = [...]` 硬依赖**（`plugins/dsh-loom/index.js:16`）：
   - 现有大量隔离单测与 harness 场景仅挂载最小 mock `ctx`（未挂载 `@deepseek-ai/dsh-workspace`）。若放进 `inject`，会导致未装该服务的测试宿主不触发 `apply`。
   - 统一通过已有的 `readHostService(ctx, 'workspaceRegistry')`（位于 `plugins/dsh-loom/lib/host-compatibility.js`）动态可选读取！当宿主未挂载 `workspaceRegistry` 或 `typeof registry?.list !== 'function'` 时，静默回退为空列表（不报错、不改变既有 `inventory` 结构）。
2. **新增只读采集器 `plugins/dsh-loom/lib/workspace-discovery.js`**：
   - 函数 `collectDshWorkspaces(ctx, { maxEntries = 64 } = {})`：
     1. 调用 `const registry = readHostService(ctx, 'workspaceRegistry')`，不存在则返回 `undefined`；
     2. 调用 `registry.list().slice(0, maxEntries)`，并发执行 `await Promise.allSettled(items.map(async ws => ({ ws, status: await ws.status() })))`（单条超时/异常隔离，不阻塞心跳）；
     3. 将 `'missing-dir'` 映射为协议枚举 `'missing_dir'`，`'ok'` 映射为 `'ok'`；
     4. 过滤确保 `typeof ws.path === 'string' && isAbsolute(ws.path) && ws.path !== '/'`，提取 `name = (ws.title?.trim() || basename(ws.path)).slice(0, 120)`；
     5. 输出符合 `DiscoveredWorkspaceWire` 的对象：`{ name, canonical_path: ws.path, source: 'dsh_workspace_registry', status, host_workspace_key: String(ws.id).slice(0, 128), observed_at: new Date().toISOString() }`。
3. **心跳动态刷新与执行期 Root 围栏同步**：
   - 在 `plugins/dsh-loom/src/runner.js` 的 `LocalNodeRunner` 中支持可选异步钩子 `this.options.discoverWorkspaces`：
     - `registrationFacts()` / `start()` / 周期 `heartbeat()` 时，若 `discoverWorkspaces` 返回非空数组，则在 `inventory` 中附带 `discovered_workspaces`（若返回 `undefined`，即未挂载 `workspaceRegistry` 且无额外发现源，则**不添加 `discovered_workspaces` 键**，保证所有断言 `deepStrictEqual(inventory, { project_roots: ... })` 的既有测试零破坏！）。
   - 在 `LocalNodeRunner.assertApprovedRoot(assignment, grant)`（`plugins/dsh-loom/src/runner.js:230`）中：
     - 原逻辑仅查 `this.projectRoots?.[assignment.project_id]`；
     - 扩展为：先查 `this.projectRoots?.[assignment.project_id]`；若未命中，且存在动态读取到的 `workspaceRegistry` 中当前 `status() === 'ok'` 且 `realpath(ws.path) === realpath(grant.project_root)` 的工作区，同样放行通过！这样本机 DSH 工作区在 Web UI 一键纳管后，无需手改 `dsh-loom` 插件配置中的 `project_roots` 即可立即接单执行！

---

### 2.5 Web UI 交互与一键纳管确认流程（`apps/web`）

严格遵循 `Discovery ≠ Permission` 与“人工绑定不得自动挑选替代者”原则：

1. **设备页（`apps/web/src/views/DevicesView.vue`）按机器内嵌候选工作区面板**：
   - 在每张节点卡片（`article.node-item`）中，展示该 `(node_id, installation_id)` 上报的 `node.inventory?.discovered_workspaces ?? []`：
     - 状态徽章区分：`未纳管候选`（中性蓝灰）、`已登记项目（未授权）`（琥珀提示）、`已绑定并具备有效 Grant`（绿色就绪）、`目录缺失 missing_dir`（灰色禁用纳管，仅只读提示）。
     - 每条展示：`name`、等宽字体 `canonical_path`、来源标签（`目录扫描` / `DSH 工作区` / `显式配置`）、特征徽章（`Git` / `Cargo` / `Node` 等）。
     - 未纳管且 `status === 'ok'` 且节点未撤销时，右侧提供 **`纳管为项目…`** 按钮；若已纳管但当前节点上还有新 Worker 未绑定，提供 **`补充绑定 / 授权…`** 按钮。
2. **项目页（`apps/web/src/views/ProjectsView.vue`）顶部汇总「待纳管机器工作区」折叠区**：
   - 按在线机器 `(nodeDisplayTitle, installation_id)` 分组汇总所有 `managed_project_id == null && status === 'ok'` 的候选工作区卡片；为空时自动隐藏，不占主视觉空间；每项点击同样唤起同一个纳管确认弹窗。
   - 对已纳管的远端项目卡片（`project.inventory?.location_kind === 'host_discovered_workspace'`），将底部「重新读取本地事实」按钮文案与禁用态适配为「由所属节点心跳持续观测」，避免误触协调器本机 `git probe` 报错。
3. **显式纳管确认弹窗（新增 `apps/web/src/components/WorkspaceAdoptDialog.vue`）**：
   - 用户点击「纳管为项目…」后弹出（**绝无静默一键直接写库授权**），表单包含：
     1. **只读身份核对区**：所属设备名称、`Node ID`、`Installation ID`、节点上报的精确 `canonical_path`、发现来源 `source`；
     2. **项目名称**（可编辑，默认填入 `workspace.name`）；
     3. **项目读写边界 `mode`**（单选：**默认选中 `read_only`（只读项目）**；可选 `read_write`（受控读写，需后续写 Grant 才可写））；
     4. **绑定执行 Worker 多选框**（列出该安装实例当前 `node.workers`，单 Worker 时默认勾选，多 Worker 时清晰展示每个 `worker_id · harness_kind` 供用户勾选）；
     5. **可选最小初始 Grant 复选区**（**默认不勾选**，体现 `Discovery ≠ Permission` 与绑定/授权分离，同时支持用户在一个显式确认弹窗内看清影响后一次完成）：
        - `[ ] 同时为所选 Worker 创建只读 Grant（read）`
        - `[ ] 同时为所选 Worker 创建写入 Grant（write，仅当上方选择 read_write 时可用）`
     6. 明确副作用说明条与确认按钮 `确认登记并绑定` → 调用 `POST /api/v1/workspaces/adopt` → 成功后刷新 `projects`、`nodes`、`grants`。

---

### 2.6 Phase 1 精确文件改动清单

| 文件路径 | 改动性质 | 精确改动点说明 |
| --- | --- | --- |
| `crates/protocol/src/node.rs` | 修改 | 新增 `DISCOVERED_WORKSPACE_SCHEMA`、`MAX_DISCOVERED_WORKSPACES`、`DiscoveredWorkspaceSource`、`DiscoveredWorkspaceStatus`、`DiscoveredWorkspaceWire` 及跨平台纯语法绝对路径校验辅助函数与单测。 |
| `crates/protocol/src/lib.rs` | 修改 | `pub use node::{..., DiscoveredWorkspaceSource, DiscoveredWorkspaceStatus, DiscoveredWorkspaceWire, DISCOVERED_WORKSPACE_SCHEMA, MAX_DISCOVERED_WORKSPACES};` 导出新类型。 |
| `crates/concierge/src/store.rs` | 修改 | 1. 最高 schema 版本升至 `23`，新增 `v22 -> v23` `projects` 表重建迁移（新增 `origin_node_id`、`origin_installation_id`、`origin_workspace_id` 及条件唯一索引 `idx_projects_local_root_unique` / `idx_projects_host_root_unique`）。<br>2. 更新 `store.rs` 内既有的 schema 版本号断言（22 → 23），新增跨主机同名 root 不冲突与同安装重复 root 拒绝测试。 |
| `crates/concierge/src/inventory.rs` | 修改 | 1. 新增 `DiscoveredWorkspaceView`、`normalize_discovered_workspaces`、`compute_workspace_id`、`node_declares_project_root`。<br>2. `NodeView` 增加 `discovered_workspaces: Vec<DiscoveredWorkspaceView>`，在 `trusted_node_view` 中关联 `store` 的 `projects` / `project_bindings` / `grants` 填充 `managed_project_id`、`bound_worker_ids`、`has_active_grant`。<br>3. `decide_placement` 中根目录匹配改调 `node_declares_project_root`。 |
| `crates/concierge/src/routes/workspaces.rs` | **新增** | 实现 `POST /api/v1/workspaces/adopt`（`AdoptWorkspaceInput`、`adopt_workspace` 事务处理器、审计事件 `project.adopted_from_discovery`）。 |
| `crates/concierge/src/routes/mod.rs` | 修改 | 注册并 `pub(crate) use workspaces::*;`。 |
| `crates/concierge/src/api.rs` | 修改 | 1. `admin_routes` 挂载 `.route("/workspaces/adopt", post(adopt_workspace))`。<br>2. `From<rusqlite::Error>` 识别 `idx_projects_*_root_unique` 返回 `409 project_already_registered`。 |
| `crates/concierge/src/routes/nodes.rs` | 修改 | `GET /api/v1/nodes` 保留 `view.discovered_workspaces`，并将已通过 `discovered_workspaces(status=ok)` 声明的绑定项目同步进 `canonical_project_roots`。 |
| `crates/concierge/src/routes/projects.rs` | 修改 | `probe_project` 对 `origin_node_id.is_some()` 且非协调器本机可读路径返回明确 `409 remote_host_probe_unsupported`。 |
| `crates/concierge/src/routes/grants.rs` | 修改 | `create_project_binding` 的 `declared` 校验改调 `crate::inventory::node_declares_project_root`，兼容 `project_roots` 与 `discovered_workspaces(status=ok)`。 |
| `crates/concierge/src/capability_router.rs` | 修改 | 1. 新增脱敏 `PublicDiscoveredWorkspace`（无 `canonical_path` 字段）并挂入 `CapabilityNode`。<br>2. `snapshot()` 将已纳管且 `node_declares_project_root` 为真的项目注入对应节点在线 Worker 的 `project_roots`。<br>3. 更新 `is_capability_query` 与 `capability_report`。 |
| `crates/concierge/src/llm_brain.rs` | 修改 | 1. `build_brain_context` 与 `tool_inspect_capabilities` 增加脱敏 `discovered_workspaces` 投影。<br>2. `system_prompt()` 补充候选工作区回答与引导纳管规则。<br>3. 新增红线单测：断言含 `/secret/discovered/repo` 的节点在 `BrainContext` 与 `tool_inspect_capabilities` JSON 输出中**零裸路径泄露**。 |
| `crates/concierge/src/dispatch.rs` | 修改 | `authorize_existing_grant`（第 2046 行）改调 `crate::inventory::node_declares_project_root`。 |
| `crates/concierge/src/install_plan.rs` | 修改 | 仅同步 2 处历史迁移测试中的最新 `PRAGMA user_version` 断言值（22 → 23），业务逻辑零改动。 |
| `plugins/dsh-loom/lib/workspace-discovery.js` | **新增** | 可选读取 `readHostService(ctx, 'workspaceRegistry')`，映射 `list()` + `status()` 为 `discovered_workspaces`。 |
| `plugins/dsh-loom/index.js` | 修改 | 向 `runLocalDshPlugin` 传入基于 `ctx` 的 `discoverWorkspaces` 可选回调（不修改 `export const inject`）。 |
| `plugins/dsh-loom/lib/coordinator.js` & `src/runner.js` | 修改 | 1. 心跳与注册在 `discoverWorkspaces` 有结果时附带 `inventory.discovered_workspaces`。<br>2. `assertApprovedRoot` 支持核验当前 `workspaceRegistry` 中 `status === 'ok'` 的真实路径。 |
| `apps/web/src/api/types.ts` & `apps/web/src/api/client.ts` (或对应 API 模块) | 修改 | 新增 `DiscoveredWorkspace`、`AdoptWorkspaceInput`、`AdoptWorkspaceResponse` 类型与 `adoptWorkspace()` API 调用函数。 |
| `apps/web/src/lib/projectRoot.ts` | 修改 | `publishedSourceRoot` 兼容匹配 `discovered_workspaces` 中 `status === 'ok'` 的 `canonical_path`。 |
| `apps/web/src/components/WorkspaceAdoptDialog.vue` | **新增** | 一键纳管显式确认弹窗组件。 |
| `apps/web/src/views/DevicesView.vue` & `ProjectsView.vue` & `App.vue` | 修改 | 按机器分组渲染候选工作区列表、状态徽章与 `WorkspaceAdoptDialog` 事件流闭环。 |

---

### 2.7 Phase 1 测试与验收命令

```bash
# 1. 协议层：discovered_workspaces 边界、跨平台绝对路径与非法路径拒绝单测
cargo test -p loom-protocol discovered_workspace

# 2. 协调器层：Schema v23 迁移、跨主机同名路径纳管、inventory 归一化、大脑零路径泄露红线测试
cargo test -p loom-concierge inventory
cargo test -p loom-concierge workspaces
cargo test -p loom-concierge llm_brain
cargo test -p loom-concierge capability_router

# 3. Concierge 全量单元与契约回归（确保既有 projects / grants / dispatch / install_plan 100% 绿灯）
cargo test -p loom-concierge

# 4. DSH Loom 插件回归与 workspaceRegistry 可选注入单测（含无 workspaceRegistry 宿主的向后兼容）
pnpm --dir plugins/dsh-loom test
pnpm --dir plugins/dsh-loom check

# 5. 前端类型检查与组件单测
pnpm --dir apps/web typecheck
pnpm --dir apps/web test
```

---

## 第 3 章：Phase 2 详细设计——统一 `loom-node`（`crates/node`）升级为多 Agent ACP Host Node

### 3.1 设计定位与模块划分

升级后的 `loom-node`（`crates/node`）定位为**每台受控物理/虚拟主机仅需部署 1 个的无界面单文件二进制宿主守护进程**：
- 通过 **1 条主动出站 HTTP(S) 长轮询与心跳通道**（零入站监听端口）代表整台机器的精确安装实例 `(node_id, installation_id)`；
- 同时承载两类本地 Worker：
  1. 既有确定性文件 Worker（`worker_id = "default"`, `harness_kind = "bare-rust-deterministic"`，执行 `read_summary`、`edit_file`、`model_descriptor`，保持全部既有 Bare Node 测试 100% 兼容）；
  2. 任意多个显式启用的本地 **ACP v1 CLI Agent Worker**（如 `worker_id = "acp-dsh"` / `harness_kind = "acp:dsh"`、`worker_id = "acp-gemini"` / `harness_kind = "acp:gemini"`、`worker_id = "acp-claude"` / `harness_kind = "acp:claude"`、`worker_id = "acp-codex"` / `harness_kind = "acp:codex"`），通过 `tokio::process` stdio NDJSON（JSON-RPC 2.0）通用驱动按需拉起、空闲回收。

> **兼容性核实**：`crates/protocol/src/core.rs` 中 `WorkerId`（`1..=128` 字符）与 `HarnessKind`（`1..=64` 字符）的字符集规则均为 `[A-Za-z0-9_.:-]`，原生支持冒号 `:` 与连字符 `-`，因此 `"acp:dsh"`、`"acp:gemini"`、`"acp-dsh"` 无需放宽任何协议正则即可直接通过 `HarnessKind::parse` 与 `WorkerId::parse`。

`crates/node/src/` 新增与演进模块结构如下：
- `config.rs`（**新增**）：解析 CLI 新增参数与可选私有节点配置文件 `node-config.json`（权限核验 `0o600`），统一合并显式 `project_roots`、`workspace_scan_roots`、`offline_exit_after_seconds` 与 ACP Agent 配置列表。
- `lifecycle.rs`（**新增**）：管理持久化 `last_successful_contact_at` / `first_started_at`、`--offline-exit-after-days` 超时优雅退场状态机、中心 `401/403` 撤销即自停状态机及专用退出码定义。
- `scanner.rs`（**新增**）：有界只读工作区目录扫描器（`--workspace-scan-root`），防符号链接逃逸，输出 `Vec<DiscoveredWorkspaceWire>`，并与已授权执行根严格隔离。
- `acp/mod.rs`、`acp/protocol.rs`、`acp/transport.rs`、`acp/pool.rs`、`acp/fence.rs`、`acp/executor.rs`（**新增**）：纯 Rust `tokio` stdio NDJSON ACP v1 Client Driver、按需进程池与 Idle TTL 回收器、`session/request_permission` 本地 `Grant` + Canonical 路径围栏拦截器、`session/update` 收集与预算硬熔断执行器。

---

### 3.2 CLI 参数、配置文件与状态持久化（`crates/node`）

#### 3.2.1 `loom-node start` CLI 参数扩展（`crates/node/src/main.rs`）

打破原 `main.rs:37` 中 `--project-root` 强制 `required_unless_present = "bindings_file"` 的限制，改为启动时校验“至少提供了 `--project-root`、`--bindings-file`、`--workspace-scan-root` 或 `--config` 之一（**永远禁止默认回退到进程 `cwd`**）”：

```rust
Command::Start {
    #[arg(long)]
    coordinator: String,
    #[arg(long)]
    state_dir: PathBuf,
    #[arg(long)]
    artifact_dir: PathBuf,
    /// 可重复：显式静态映射 PROJECT_ID=/CANONICAL/APPROVED/ROOT（保留 100% 向后兼容）
    #[arg(long = "project-root", conflicts_with = "bindings_file")]
    project_roots: Vec<String>,
    /// 可重复：只读扫描指定父目录下的候选工作区并上报 discovered_workspaces（不自动产生执行授权）
    #[arg(long = "workspace-scan-root")]
    workspace_scan_roots: Vec<PathBuf>,
    /// 连续无法与 Concierge 完成已认证通信超过 N 天后优雅退出（支持小数如 0.5；默认 7.0 天；0 表示禁用）
    #[arg(long, default_value_t = 7.0, value_parser = parse_offline_exit_days)]
    offline_exit_after_days: f64,
    /// 可选节点私有配置文件（mode 0600 JSON，用于登记 ACP Agent 列表、scan_roots 等，便于 Phase 3 SSH 批量写入）
    #[arg(long, env = "LOOM_NODE_CONFIG_FILE")]
    config: Option<PathBuf>,
    /// 可重复：快捷启用内置或自定义 ACP Agent Profile，格式 `<id>=<program> [args...]` 或预置名 `dsh` / `gemini` / `claude` / `codex`
    #[arg(long = "enable-acp-agent")]
    enable_acp_agents: Vec<String>,
    /// 是否只读探测 PATH 中已安装的候选 ACP Agent 二进制并上报 detected_agents（默认 true，探测不自动启用 Worker）
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    probe_acp_agents: bool,
    /// 空闲 ACP 子进程自动 session/close 回收阈值（秒，范围 10..=3600，默认 300）
    #[arg(long, default_value_t = 300, value_parser = bounded_idle_ttl)]
    acp_idle_ttl_seconds: u64,
    // 其余既有参数：enrollment_code, once, heartbeat_seconds, wait_seconds, bindings_file, direct_peers_file 原样保留
}
```

#### 3.2.2 节点私有配置文件 `node-config.json` Schema（`loom.node-config.v1`）

存放于 `state_dir` 或独立 `0o600` 路径（Phase 3 SSH 下发时直接生成此文件，避免在命令行 `ps aux` 中暴露复杂参数）：

```json
{
  "schema": "loom.node-config.v1",
  "coordinator": "https://loom.example.internal:8787",
  "offline_exit_after_days": 7.0,
  "workspace_scan_roots": ["/home/dev/workspaces", "/srv/repos"],
  "project_roots": {},
  "probe_acp_agents": true,
  "acp_idle_ttl_seconds": 300,
  "acp_agents": [
    {
      "worker_id": "acp-dsh",
      "harness_kind": "acp:dsh",
      "profile_id": "acp",
      "command": "dsh",
      "args": ["--profile", "acp"],
      "enabled": true,
      "allow_write": true,
      "max_turn_seconds": 600,
      "env_passthrough": ["HOME", "PATH", "USER", "LANG", "LC_ALL", "DSH_HOME"]
    },
    {
      "worker_id": "acp-gemini",
      "harness_kind": "acp:gemini",
      "profile_id": "default",
      "command": "gemini",
      "args": ["--acp"],
      "enabled": true,
      "allow_write": true,
      "max_turn_seconds": 600,
      "env_passthrough": ["HOME", "PATH", "USER", "LANG", "GEMINI_API_KEY", "GOOGLE_API_KEY"]
    }
  ]
}
```

内置预置模板表（当用户传 `--enable-acp-agent dsh` 等简写时自动展开，禁止任何 shell 解析，固定 `program` + `args` 数组）：
- `dsh` → `worker_id="acp-dsh"`, `harness_kind="acp:dsh"`, `command="dsh"`, `args=["--profile", "acp"]`
- `gemini` → `worker_id="acp-gemini"`, `harness_kind="acp:gemini"`, `command="gemini"`, `args=["--acp"]`
- `claude` → `worker_id="acp-claude"`, `harness_kind="acp:claude"`, `command="claude-code-acp"`, `args=[]`
- `codex` → `worker_id="acp-codex"`, `harness_kind="acp:codex"`, `command="codex-acp"`, `args=[]`

#### 3.2.3 `StateStore` 向后兼容持久化扩展（`crates/node/src/state.rs`）

保持 `node-state.json` 的 `"version": 1` 不变（所有新增字段读取时缺省为 `None` / 空 Map，确保既有测试 fixture 的 `node-state.json` 100% 原样可读）：

```rust
pub struct Persisted {
    pub version: u64,
    pub assignments: BTreeMap<String, Value>,
    pub completions: BTreeMap<String, Value>,
    pub outbox: Vec<OutboxItem>,
    pub deliveries: Vec<Value>,
    pub last_assignment_id: Option<String>,
    pub active_assignment_id: Option<String>,
    pub heartbeat_at: Option<String>,
    // --- Phase 2 新增向后兼容持久化字段 ---
    /// 节点首次初始化 state_dir 的不可变 UTC RFC3339 时间戳（重启不覆盖）
    pub first_started_at: Option<String>,
    /// 最近一次收到 Concierge 已认证成功 HTTP 2xx 响应的 UTC RFC3339 时间戳（重启不重置！）
    pub last_successful_contact_at: Option<String>,
    /// 若节点已因中心撤销（"revoked_by_coordinator"）或超期失联（"offline_timeout_exceeded"）退场，持久化记录原因
    pub decommissioned_reason: Option<String>,
    pub decommissioned_at: Option<String>,
}
```

---

### 3.3 防“远端流浪”与撤销即自停状态机（`crates/node/src/lifecycle.rs`）

```text
                       ┌──────────────────────────────────────────┐
                       │ 启动打开 StateStore (runner.lock 排他锁) │
                       └────────────────────┬─────────────────────┘
                                            ▼
                   decommissioned_reason == "revoked_by_coordinator"
                         且未提供新 --enrollment-code ?
                        ├── 是 ──▶ 拒绝网络轮询，立即退出 EXIT_REVOKED (78)
                        ▼ 否
               ┌────────────────────────────────────────────────────┐
               │                  Active 循环运行                   │
               │ • 每次 enroll/heartbeat/poll/ack/deliver 收到合法  │
               │   2xx JSON 回执 → 更新 last_successful_contact_at  │
               │   并清除旧 offline_timeout_exceeded 标记           │
               └─────────┬────────────────────────────────┬─────────┘
                         │                                │
     连续失联时长 >= offline_exit_after_seconds      收到节点级撤销信号：
     (anchor = last_successful_contact_at            • 任意节点认证接口 HTTP 401
               .or(first_started_at))                • 或 heartbeat/poll HTTP 403
     且 offline_exit_after_days > 0                    code ∈ {heartbeat_inactive,
                         │                             node_revoked, unauthorized}
                         ▼                                ▼
         ┌───────────────────────────────┐  ┌──────────────────────────────────┐
         │    DrainingOfflineTimeout     │  │         RevokedSelfStop          │
         │ 1. 停止新 poll 领单           │  │ 1. 立即停止 poll 与心跳          │
         │ 2. 若有进行中任务：最多等 30s │  │ 2. 向活跃 ACP 会话发 cancel 并   │
         │    或发 session/cancel；未确  │  │    终止子进程；未决写副作用落盘  │
         │    认副作用落盘 state=unknown │  │    state=unknown 供本地取证      │
         │ 3. Outbox 持久化刷盘          │  │ 3. 原子删除 state_dir 下的凭据   │
         │ 4. 关闭全部空闲 ACP 子进程    │  │    token 文件，写入              │
         │ 5. 写入 decommissioned_reason │  │    decommissioned_reason=revoked │
         │ 6. 退出 EXIT_OFFLINE (75)     │  │ 4. 退出 EXIT_REVOKED (78)        │
         └───────────────────────────────┘  └──────────────────────────────────┘
```

#### 关键工程细节与防误杀边界

1. **内部时间表达与防时钟回拨**：
   - `--offline-exit-after-days <N>`：要求 `N >= 0.0 && N.is_finite() && N <= 3650.0`；`N == 0.0` 时 `offline_exit_after_seconds = None`（显式禁用）；`N > 0.0` 时 `offline_exit_after_seconds = Some(((N * 86_400.0).round() as u64).max(60))`（最小 60 秒，方便集成测试用 `--offline-exit-after-days 0.001` 即 `60s` 或测试专用内部注入时钟验证超时退场，无需真等 7 天！）。
   - **重启不重置计时**：`StateStore::open` 时若 `first_started_at.is_none()`，写入当前 UTC 时间并立刻 `flush()`；`last_successful_contact_at` **严禁**在启动时用 `Utc::now()` 初始化！若节点进程每隔 1 小时被外部重启且始终连不上 Concierge，计时锚点 `anchor = last_successful_contact_at.or(first_started_at)` 保持不变，满 N 天照常触发退场。
2. **精确区分“节点级撤销（401/403）”与“单任务 Lease 围栏拒绝（403）”**：
   - 已核实 `crates/concierge/src/api.rs:285`（`authenticate_node` 失败或 `revoked_at IS NOT NULL` 返回 **`401 Unauthorized`**）以及 `routes/nodes.rs:297`（`heartbeat` 未命中活跃安装返回 **`403 heartbeat_inactive`**）。
   - 与此同时，`routes/nodes.rs:568` 在 `/api/v1/nodes/reports` 或 `/api/v1/nodes/artifacts` 上对过期 Lease 会返回 **`403 stale_lease`**、**`403 assignment_owner`**、**`403 artifact_lineage`**。
   - 因此 `NodeClient` 将 `HttpError` 显式分类为 `AuthFailureKind::InstallationRevoked`（所有 `401`，以及 `code` 为 `"heartbeat_inactive"` / `"node_revoked"` / `"unauthorized"` 的 `403`）与 `AuthFailureKind::AssignmentFenced`（单任务 `403`）。**仅 `InstallationRevoked` 触发整机撤销自停与擦除 `token`**；单任务 `AssignmentFenced` 继续沿用现有 `mark_delivery_error(..., retryable = false)` 隔离单条 Outbox，绝不误杀整台主机！
3. **与 OS 守护进程防无限重启约定**：
   - 规定标准退出码常量：`EXIT_OK = 0`、`EXIT_ERROR = 1`、`EXIT_OFFLINE_EXPIRED = 75`、`EXIT_REVOKED = 78`。
   - **双重防拉起保障**：
     - 守护进程配置层：Phase 3 生成的 `systemd` unit 默认带 `Restart=on-failure` 与 `RestartPreventExitStatus=75 78`；
     - 二进制自卫层：对于不支持按特定退出码停止重启的简易看门狗或 `launchd` / Windows 计划任务，`loom-node` 启动打开 `StateStore` 后立即检查：
       - 若 `decommissioned_reason == Some("revoked_by_coordinator")` 且本次未传入新的 `--enrollment-code`：直接打印单行结构化诊断日志并以 `EXIT_REVOKED (78)` 退出（零网络连接）；
       - 若 `decommissioned_reason == Some("offline_timeout_exceeded")`：允许做 **1 次** `10s` 超时的轻量心跳重连探测；若仍不可达则不进入轮询循环、不刷屏，直接再次以 `EXIT_OFFLINE_EXPIRED (75)` 退出。

---

### 3.4 通用工作区目录扫描器与发现/授权隔离（`crates/node/src/scanner.rs`）

1. **扫描输入与根目录安全预检**：
   - 每个 `--workspace-scan-root <DIR>`（上限 `16` 个）启动时通过 `canonical_host_root` 校验存在且为真实目录（非 symlink）；
   - 严禁将文件系统根（`/`、`C:\`）、系统敏感目录（`/etc`、`/var`、`/System`、`/proc`、`/sys`、`C:\Windows`）或与 `state_dir`、`artifact_dir` 有父子包含关系的目录设为 `scan_root`（注：允许扫描用户代码父目录如 `/Users/dev/Coding` 或 `/home/dev/repos`）。
2. **有界只读 BFS 扫描算法**：
   - 常量上限：`MAX_SCAN_DEPTH = 3`、`MAX_VISITED_DIRS = 512`、`MAX_DISCOVERED_WORKSPACES = 64`；
   - 目录读取仅调用 `std::fs::read_dir` 与 `std::fs::symlink_metadata`（**零文件内容读取、零子进程 `git` 执行、零目录写入**）；
   - 遇到 `metadata.file_type().is_symlink()` 一律跳过，不跨符号链接递归；
   - 跳过所有以 `.` 开头的隐藏子目录（仅用 `symlink_metadata(dir.join(".git"))` 检测当前目录是否含 `.git` 目录或 worktree gitfile）及构建缓存目录 `["node_modules", "target", "dist", "build", "out", "__pycache__", ".venv", "venv", "vendor"]`；
   - 项目特征文件白名单检测：`[".git", "Cargo.toml", "package.json", "pnpm-workspace.yaml", "pyproject.toml", "go.mod", "pom.xml", "CMakeLists.txt", "Makefile"]`；
   - 命中任一特征标记时，对候选目录执行 `std::fs::canonicalize`，二次验证 `canonical.starts_with(&canonical_scan_root)` 且不与 `state_dir` / `artifact_dir` 重叠，构造 `DiscoveredWorkspaceWire { name: basename, canonical_path, source: DirectoryScan, status: Ok, markers, git_detected: Some(has_git), observed_at }`；若命中 `.git`，不再向下递归其内部子目录（防止 monorepo 内部几十个 crate 挤占 64 条配额）。
   - 同时将 `--project-root` / `bindings_file` 中的显式绑定目录检查物理存在性（存在为 `Ok`，缺失为 `MissingDir`），以 `source: ExplicitProjectRoot` 合并上报（按 `canonical_path` 去重，显式配置优先）。
   - 刷新节流：扫描结果在节点内存缓存 `60s`（`Instant`），心跳周期（默认 `15s`）内复用缓存，满 `60s` 重新只读扫描。
3. **「扫描发现的候选工作区」与「已授权执行根」严格分离**：
   - `NodeWorkspaceAuthority` 内部维护两个独立结构：
     - `explicit_bindings: Bindings`（来自 `--project-root` 或签名 `--bindings-file` 的 `ProjectId -> PathBuf`）；
     - `discovered_candidates: BTreeSet<PathBuf>`（最近一次 `scanner` 核验为真实非 symlink 目录且 `status == Ok` 的规范化工作区根集合）。
   - 当收到 `Assignment` 时，`LocalNodeRunner::resolve_verified_execution_root(&preliminary, &raw)` 执行两级严格核验：
     1. 若 `explicit_bindings` 中配置了 `preliminary.project_id`，要求 `Assignment` 内经中心签发的 `grant.project_root`（及 `resource.root_scope`）经 `canonical_host_root` 规范化后与 `explicit_bindings[project_id]` 完全一致（保留 100% 既有语义）；
     2. 若 `explicit_bindings` 未静态配置该 `project_id`（即用户在 Web UI 通过 Phase 1 一键纳管了扫描发现的工作区并签发了 `ProjectBinding` + `Grant`），则首先解析 `Assignment` 中的 `grant.project_root` == `resource.root_scope`，重算 `binding_digest` 与 `grant_digest` 完整一致且 Lease 未过期，**再核验 `canonical_host_root(grant.project_root)` 必须精确等于 `discovered_candidates` 中的某一个工作区根目录**（严禁前缀匹配或任意子路径/父路径匹配！若该目录未在 `scan_root` 中被扫描为有效工作区，立即 `reject_assignment` fail-closed！）。

---

### 3.5 Assignment `kind` 方案评估与协议/协调器扩展（Schema `v23` → `v24`）

#### 3.5.1 三种候选方案对比评估

| 评估维度 | 方案 A：强行复用 `dsh_agent_turn` | 方案 B：废弃旧名并全量替换为 `acp_agent_turn` | **方案 C（选定最优方案）：保留 `dsh_agent_turn` 兼容，增量新增 `acp_agent_turn`（只读）与 `acp_agent_edit`（读写）** |
| --- | --- | --- | --- |
| 既有测试兼容性 | 表面免迁移，但语义污染 DSH 专项断言 | **破坏** `store.rs`、`dispatch.rs`、`conversations.rs` 等 44+ 处断言与历史 `plan_json` | **零破坏**：既有 `dsh-loom` 与 44+ 处测试原封不动保持 100% 绿灯 |
| 读写权限最小化（`Capability ≠ Grant`） | `dsh_agent_turn` 在 `capability_router.rs:781` 写死仅需 `Permission::Read`，无法为需要改代码的 ACP 轮次申请 `write` Grant！而 `edit_file` 强制单文件 `relative_path` | 若只设一个 `acp_agent_turn`，要么只读无法改代码，要么所有查询都索要 `write` 违反最小权限原则 | **精确最小权限**：<br>• `acp_agent_turn` → 仅需 `[Permission::Read]`（支持只读自动派发）<br>• `acp_agent_edit` → 需 `[Permission::Read, Permission::Write]`（禁止只读项目、禁止自动派发，且无需限死单文件 `relative_path`） |
| 多 Agent 语义清晰度 | Gemini / Claude / Codex 被迫伪装成 `dsh_agent_turn` | 清晰但破坏历史数据 | 清晰表达通用 ACP 协议轮次，`dsh-loom` 原生插件继续用 `dsh_agent_turn`，`loom-node` ACP Worker 声明 `acp_agent_turn`（及配置 `allow_write=true` 时声明 `acp_agent_edit`） |
| 改动侵入面 | 小但有权限缺陷 | 极大 | **小且闭合**：`crates/protocol` 枚举加 2 变体 + `store.rs` `v24` 重建 `dispatch_stages` `CHECK` 约束 + `capability_router` / `llm_brain` / `dispatch` 分支对齐 |

#### 3.5.2 对 `crates/protocol` 与 `crates/concierge` 的精确改动点

1. **`crates/protocol`**：
   - `src/dispatch.rs`：`DispatchStageKind` 新增 `AcpAgentTurn`（`"acp_agent_turn"`）与 `AcpAgentEdit`（`"acp_agent_edit"`）；`requires_live_budget(self)` 对两者均返回 `true`（自动获得默认预算护栏：`max_tokens_per_ticket: 16_384`, `max_tool_turns: 12`, `max_retries: 2`, `max_cost_per_ticket: "0.50"`）；`DispatchStagePlan::validate` 保持仅 `EditFile` 强制 `relative_path.is_some()`，`AcpAgentTurn` / `AcpAgentEdit` 的 `relative_path` 为可选焦点提示。
   - `src/domain.rs`：`TicketKind` 新增 `AcpAgentTurn` 与 `AcpAgentEdit`（序列化为 `"acp_agent_turn"` / `"acp_agent_edit"`）。
2. **`crates/concierge`**：
   - `src/store.rs`（**Schema `v23 -> v24` 迁移**）：仿照 `v19` 在 `PRAGMA foreign_keys=OFF` 下原地重建 `dispatch_stages` 表，将列约束扩展为：
     `kind TEXT NOT NULL CHECK(kind IN ('read_summary', 'edit_file', 'model_text', 'dsh_agent_turn', 'acp_agent_turn', 'acp_agent_edit'))`；同步更新 `store.rs:3049` 的 `CHECK` 字符串断言与版本号断言（23 → 24）。
   - `src/inventory.rs`：`Capability` 枚举新增 `AcpAgentTurn`（`operation() -> "read"`）与 `AcpAgentEdit`（`operation() -> "write"`，要求 Worker `supported_effects` 包含 `"acp.write"` 或 `"file.write"`）。
   - `src/capability_router.rs`：
     - `worker_capabilities` 白名单加入 `"acp_agent_turn"`、`"acp_agent_edit"`；
     - `local_harness(harness)` 匹配扩展 `|| harness.starts_with("acp:")`；
     - `required_permissions(kind)`：`AcpAgentTurn => &[Permission::Read]`，`AcpAgentEdit => &[Permission::Read, Permission::Write]`；
     - `revalidate_plan`：当 `stage.kind == DispatchStageKind::AcpAgentEdit` 且目标项目 `mode == "read_only"` 时，与 `EditFile` 一致拒绝 `403 project_scope`；
     - `heuristic_plan`：当目标项目在线 Worker 仅声明 `acp_agent_turn` / `acp_agent_edit`（无 `dsh_agent_turn`）时，推理/代码检查阶段自动选用 `AcpAgentTurn`，泛化编码实现阶段选用 `AcpAgentEdit`。
   - `src/llm_brain.rs` & `src/dispatch.rs`：
     - `brain_tool_declarations`、`system_prompt`、`gemini_live_plan` 的 `kind` 枚举加入 `"acp_agent_turn"` 与 `"acp_agent_edit"`（并在语气铁律中同样禁止把这两个内部枚举名直接背给用户）；
     - `auto_dispatch_eligible`：允许已完整授权的 `AcpAgentTurn`（只读），**严禁** `AcpAgentEdit` 自动派发；
     - `inject_memory_context_tx` 与 `inject_skill_context_tx`（`dispatch.rs:1464, 1473`）以及 `apply_pinned_skills`：对 `AcpAgentTurn | AcpAgentEdit` 同样启用已确认记忆与 Skill 流程注入（确定性 `ReadSummary | EditFile` 仍保持零注入）；
     - `input_for_assignment`：当 `AcpAgentTurn` / `AcpAgentEdit` Stage 存在上游依赖 `depends_on` 时，Concierge 在 `poll` 下发的 `Assignment` JSON 中附带经 SHA-256 校验的 `upstream_input`（`DispatchUpstreamInput`），供 ACP Driver 拼入首轮结构化上下文。
   - `src/maintenance/tickets.rs`：
     - 放开 `create_ticket_for_dispatch` 与 `matching_physical_node` 对 `"acp_agent_turn"`（需 `read` Grant）与 `"acp_agent_edit"`（需 `read` + `write` Grant）的匹配；
     - 在 `assignment_for_poll` 中，确保 `Assignment` payload 显式携带目标 `worker_id`（已有字段 `a.worker_id`），使单台多 Worker `loom-node` 收到 `Assignment` 后能精确路由到对应的本地 Worker（`"default"` 走确定性 `executor.rs`，`"acp-*"` 走 `acp::executor`）。

---

### 3.6 通用 ACP v1 Client Driver 详细设计（`crates/node/src/acp/`）

已对齐本机安装的 `@deepseek-ai/dsh-acp@0.3.0-rc.1`（`README.zh.md`、`src/index.ts`、`src/updates.ts`）与 `@agentclientprotocol/sdk@1.4.0` 真实契约。

#### 3.6.1 本机只读探测 vs 显式启用多 Worker 注册

1. **只读探测（`probe_acp_agents = true`）**：
   - 启动及每 `300s` 在 `PATH` 中只读检索已知可执行文件存在性（仅 `which` / 文件可执行位检查，**不默认盲目执行未知二进制**，避免触发未授权外部二进制的首次初始化弹窗或副作用）：
     `dsh`、`gemini`、`claude-code-acp`、`codex-acp`。
   - 探测结果**仅写入 `inventory.detected_agents`**：
     ```json
     "detected_agents": [
       { "agent_key": "dsh", "harness_kind": "acp:dsh", "binary_found": true, "enabled_worker_id": "acp-dsh" },
       { "agent_key": "gemini", "harness_kind": "acp:gemini", "binary_found": true, "enabled_worker_id": null }
     ]
     ```
   - Concierge `NodeView` 新增有界字段 `detected_agents: Vec<DetectedAgentView>`（上限 `16` 项，剥离任何本地二进制绝对路径，仅保留 `agent_key`、`harness_kind`、`binary_found`、`enabled_worker_id`），供设备页展示“该机器已检测到 `gemini` CLI，可在节点配置启用”。
2. **多 Worker 心跳上报**：
   - `loom-node` 在 `POST /api/v1/nodes/heartbeat` 的 `workers` 数组中同时上报：
     - `WorkerSnapshot { worker_id: "default", harness_kind: "bare-rust-deterministic", capabilities: [read_summary, edit_file, model_descriptor], supported_effects: ["file.replace"], status }`
     - 对每个 `enabled == true`（且本地二进制可执行检查通过；若二进制缺失则该 Worker `status = Degraded`）的 ACP Agent Profile，上报独立 `WorkerSnapshot`：
       - `worker_id`: 如 `"acp-dsh"`、`"acp-gemini"`
       - `harness_kind`: 如 `"acp:dsh"`、`"acp:gemini"`
       - `profile_id`: 如 `"acp"`
       - `capabilities`: `[acp_agent_turn]`（当配置 `allow_write: true` 时追加 `acp_agent_edit`）
       - `supported_effects`: `allow_write: true` 时为 `["acp.write", "file.write"]`，否则 `[]`。

#### 3.6.2 按需拉起、stdio NDJSON 传输与 Idle TTL 进程池（`acp/transport.rs` & `acp/pool.rs`）

1. **平时零常驻进程**：`loom-node` 空闲时**不拉起任何 ACP 子进程**。
2. **池键与隔离粒度**：
   - 池键为 `(worker_id, canonical_project_root)`，最大并发存活空闲实例数 `MAX_IDLE_ACP_PROCESSES = 4`。
   - 不同工作区目录绝不混用同一个 ACP `cwd` 会话；当某个 `(worker_id, root)` 被撤权或超过 `acp_idle_ttl_seconds`（默认 `300s`）无活跃任务时，后台清理协程执行优雅回收：
     - 若 `agentCapabilities.sessionCapabilities.close` 支持，发送 JSON-RPC `session/close({ sessionId })`（超时 `3s`）；
     - 关闭子进程 `stdin` → 等待 `2s` → 若未退出发 `SIGTERM`（Windows `child.kill()`）→ `2s` 后强杀回收。
3. **子进程沙箱化启动规范**：
   - `tokio::process::Command::new(&profile.command).args(&profile.args)`（零 `sh -c`）；
   - `.current_dir(&verified_canonical_root)`；
   - `.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true)`；
   - **环境变量白名单隔离**：`.env_clear()` 后仅透传 `profile.env_passthrough` 中列出的宿主变量（如 `PATH`、`HOME`、`USER`、`LANG`、对应 Agent 所需的 `GEMINI_API_KEY` / `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` / `DSH_HOME`），**严禁把 `LOOM_ENROLLMENT_CODE`、`LOOM_CLIENT_TOKEN` 或任何 `LOOM_*` 节点凭据变量透传给 ACP 子进程**！
4. **双向 JSON-RPC 2.0 NDJSON 多路复用状态机**：
   - `stdout` 使用 `BufReader::lines()` 逐行读取（单行上限 `4 MiB`，超出硬熔断防内存打爆）；`stderr` 由独立异步任务按行读取至 `16 KiB` 环形脱敏缓冲区（仅作本地故障诊断摘要，绝不把原始 `stderr` 当作 JSON-RPC 消息或公开回显）；
   - 首次拉起握手序列：
     1. Client → Agent Request `initialize`:
        `{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"loom-node","version":"0.1.0"},"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}}`
        （显式告知 Agent 不通过 Client 代理越权读写宿主任意文件，所有工具权限走 `session/request_permission` 审查）；
     2. 收到 `InitializeResponse` 后，发送 `session/new`:
        `{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"<verified_canonical_root>","mcpServers":[]}}` → 记录返回的 `sessionId`。
   - 任务轮次执行：发送 `session/prompt({ sessionId, prompt: [{ type: "text", text: formatted_objective_and_upstream }] })`，在等待该请求 `id` 的最终响应期间，循环并发处理 Agent 发来的：
     - Notification `session/update`
     - Server-to-Client Request `session/request_permission`（必须回写同 `id` 的 JSON-RPC Response）
     - 来自 `loom-node` 中心轮询观察到的取消信号或预算超限信号 → 立即向子进程 `stdin` 写入 Notification `{"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"..."}}`。

#### 3.6.3 `session/request_permission` 权限与路径围栏策略（`acp/fence.rs`）

当收到 ACP Agent 发来的 JSON-RPC 请求 `session/request_permission`（含 `{ sessionId, toolCall: { toolCallId, title, kind, rawInput, locations }, options }`）时，`acp/fence.rs` 按以下**确定性零信任决策树**同步裁决（**无人工远程阻塞挂起，无提权，毫秒级本地失败闭合**）：

1. **前置有效性与取消/预算检查**：
   - 若当前 `Assignment` 已处于 `cancel_requested`、已触发预算硬熔断、或当前 UTC 时间已超过 `assignment.lease_expires_at`：立即返回 `{"outcome": {"outcome": "cancelled"}}`。
2. **绝不选择 `allow_always`**：
   - 在 `params.options` 中仅查找 `kind == "allow_once"` 的 `optionId`（作为批准选项）与 `kind == "reject_once"` 的 `optionId`（作为拒绝选项）。**永远不返回 `allow_always`**，确保每一次工具副作用都必须重新经过 `loom-node` 围栏检查。
3. **操作类别判定（只读 vs 写入/执行）**：
   - 根据 ACP `ToolKind`（`toolCall.kind`）及 `rawInput` 结构化归类：
     - **纯只读类（`ReadClass`）**：`kind` 精确属于 `["read", "search", "think", "fetch_local"]` 且不含 shell/command 字段；
     - **写入/变更/命令执行类（`MutateClass`）**：`kind` 属于 `["edit", "write", "delete", "move", "execute", "bash", "command", "other"]` 或 `kind` 缺失/未知（未知类别一律按 `MutateClass` 从严对待！）。
   - **对照本地已核验 `Grant` 与 `Assignment.kind`**：
     - 若为 `ReadClass`：要求 `assignment.grant.operations` 包含 `"read"`；
     - 若为 `MutateClass`：必须同时满足 ① `assignment.kind == "acp_agent_edit"`（只读 `acp_agent_turn` 即使关联了读写 Grant 也严禁产生写入副作用！）；② `assignment.grant.operations` 同时包含 `"read"` 与 `"write"`；③ 若为任意 shell/terminal `execute` 类且 `rawInput` 中检测到绝对路径逃逸、`..`、网络下载执行或重定向到工作区外，直接拒绝。
     - 权限不满足时：立即返回 `{"outcome": {"outcome": "selected", "optionId": "<reject_once_id>"}}`，并在本地轮次审计计数 `rejected_permission_requests += 1`。
4. **Canonical 路径围栏（防 `../` 与符号链接逃逸）**：
   - 提取 `toolCall.locations`（ACP 标准 `[{ path, line? }]`）以及 `toolCall.rawInput` 中所有路径形态键值（`path`, `file_path`, `filePath`, `cwd`, `directory`, `target`, `source`, `destination`）：
   - 对每个提取出的路径 `p`：
     1. 若为相对路径，拼接为 `candidate = canonical_binding_root.join(p)`；若为绝对路径，`candidate = PathBuf::from(p)`；
     2. 逐级分量检查：拒绝含 `\0`、Windows 跨盘符前缀；词法归一化或逐级存在祖先 `symlink_metadata` + `canonicalize()` 校验：任何已存在祖先分量若为指向 `canonical_binding_root` 外部的 symlink，立即判定逃逸并拒绝（`reject_once`）；
     3. 确认最终解析路径 `resolved.starts_with(&canonical_binding_root)`；
     4. **工作区内高危自修改禁区**：即使在 `canonical_binding_root` 内，写入类操作也严禁触碰 `.git/hooks`、`.git/config`（防止植入恶意 Git Hook 在用户下次敲 `git status` 时 RCE！），且严禁触碰 `state_dir` 或 `artifact_dir`。
   - 只有全部路径核验通过且操作权限匹配时，才返回 `allow_once`；一旦向 `MutateClass` 工具返回了 `allow_once`（或观察到 `MutateClass` `tool_call` 进入 `in_progress`），立即将当前轮次的本地状态位 `has_unconfirmed_or_mutating_effect` 置为 `true` 并提前写入 `artifact_dir/<effect_id>.effect.json`（`status: "recorded"`）。

#### 3.6.4 `session/update` 收集、预算硬熔断、产物哈希与 Outbox 恢复

1. **`session/update` 流式收集与进度节流上报**：
   - `agent_message_chunk`：拼接到当前轮次输出缓冲（上限 `MAX_ACP_OUTPUT_BYTES = 256 * 1024`，即 `256 KiB`，严格对齐 `crates/protocol/src/dispatch.rs:24` 的 `MAX_UPSTREAM_ARTIFACT_BYTES`，确保下游 Stage 可直接消费验证！超出部分截断并附注 `[truncated at 256 KiB bound]`）；
   - `agent_thought_chunk`：**仅计数字符数，不落入公开 Artifact 或公开消息**（保护折叠思维链不污染交付物）；
   - `tool_call` / `tool_call_update`：累计 `tool_turns`（每次新 `toolCallId` 计 `+1`），记录脱敏工具调用摘要 `{ tool_call_id, kind, status }`（剥离 `rawInput` 明文参数，严守 `AGENTS.md`“公开 DTO 不能回显 tool 参数”红线！），每 `3s` 最多节流发送 1 次 `/api/v1/nodes/events` 折叠活动摘要；
   - `usage_update`（及 `PromptResponse.usage`）：映射为 `loom_protocol::BudgetUsage` **增量 Delta**（维护 `reported_tokens_watermark`，每次仅上报新增 `delta = current - watermark`，防止重复累加）。
2. **本地 + 中心双层预算硬熔断**：
   - `Assignment` 在 `poll` 时已携带 `budget_policy`、`usage`（当前已耗量）与 `budget_version`（见 `routes/nodes.rs:328`）；
   - `acp/executor.rs` 每次收到 `tool_call` 或 `usage_update` 时，立即在本地对照 `budget_policy` 核验 `max_tool_turns`、`max_tokens_per_ticket`、`max_cost_per_ticket`：
     - 一旦任一指标超限：立即发 `session/cancel` 中止 ACP 子进程 → 封装最终增量 `BudgetUsage` 与精确匹配的 `BudgetExceededReason`（`ToolTurns` / `TicketTokens` / `TicketCost`）→ 将已收集输出（若有）生成带 SHA-256 校验的证据 Artifact → 向 Outbox 入队 `state = "budget_exceeded"` 的 `Report`（若中止前已有未决写副作用且无法确认完整性，则严守优先级上报 `state = "unknown"` 进入 `reconciling`，与 `routes/nodes.rs:703` 的 `preserve_independent_outcome` 契约完全一致！）。
3. **产物哈希、取消竞态与断网 Outbox 恢复（`Unknown Outcome ≠ Failed`）**：
   - **正常完成（`stopReason == "end_turn"` 且未触发取消/超限）**：
     - 将模型最终 UTF-8 Markdown 回复（附结构化工具统计脚注，不含私有参数）原子写入 `artifact_dir/<artifact_id>.bin`，计算真实字节 `sha256` 与 `size_bytes`，构造 `loom.artifact.v1` 引用（若有 `upstream_input` 则精确填写 `parents` UUID 列表以保持谱系完整）；
     - 先 `state.enqueue("artifact", upload)`，再更新本地 Effect Ledger 为 `"confirmed"`，再 `state.enqueue("report", report_body)` 并 `state.complete(...)`；随后走与确定性执行器完全一致的 `acknowledge` → `dispatch_outbox()` 幂等投递流程（断网时保留在 `node-state.json` 的 `outbox` 中按指数退避重传，绝不重跑 ACP 模型轮次！）。
   - **取消与故障分流（核心安全分支）**：
     - 若在**任何 `MutateClass` 工具获批/启动之前**收到中心 `cancel_requested`：发 `session/cancel` → 上报 `state = "cancelled", cancel_acknowledged = true`；
     - 若在**任何 `MutateClass` 工具启动之前**子进程启动失败或返回协议错误（零写副作用确定无疑）：上报 `state = "failed"`（允许用户公开安全重试）；
     - 若 **`has_unconfirmed_or_mutating_effect == true`**（已批准过写/执行权限或写工具已开始）之后发生：取消竞态、子进程非零退出、超时或 `loom-node` 进程崩溃重启（由 `StateStore::open` 自动捕获 `active_assignment_id`）：**一律入队 `state = "unknown"` + `Effect { status: "unknown" }`**，交由中心置为 `reconciling`，绝不伪造 `failed` 或 `cancelled`！

---

### 3.7 Phase 2 精确文件改动清单

| 文件路径 | 改动性质 | 精确改动点说明 |
| --- | --- | --- |
| `crates/protocol/src/dispatch.rs` | 修改 | `DispatchStageKind` 新增 `AcpAgentTurn`、`AcpAgentEdit`；`requires_live_budget` 返回 `true`；新增 DAG 与预算校验单测。 |
| `crates/protocol/src/domain.rs` | 修改 | `TicketKind` 新增 `AcpAgentTurn`、`AcpAgentEdit`。 |
| `crates/protocol/src/node.rs` | 修改 | 新增 `DetectedAcpAgentWire` 结构体与字段边界校验（`agent_key`, `harness_kind`, `binary_found`, `enabled_worker_id`）。 |
| `crates/concierge/src/store.rs` | 修改 | Schema 升至 `24`：新增 `v23 -> v24` 重建 `dispatch_stages` 表扩展 `kind CHECK` 包含 `'acp_agent_turn'`、`'acp_agent_edit'`；同步更新版本号与 SQL `CHECK` 文本断言。 |
| `crates/concierge/src/inventory.rs` | 修改 | `Capability` 新增 `AcpAgentTurn`、`AcpAgentEdit`；`NodeView` 新增有界 `detected_agents: Vec<DetectedAgentView>`。 |
| `crates/concierge/src/capability_router.rs` | 修改 | 支持 `acp:*` `harness_kind`、`acp_agent_turn`（`Read`）与 `acp_agent_edit`（`Read + Write`）、只读项目写阶段拦截及启发式路由适配。 |
| `crates/concierge/src/llm_brain.rs` | 修改 | 工具声明 `propose_dispatch`、`system_prompt`、`auto_dispatch_eligible`（仅允许已授权 `AcpAgentTurn`，禁止 `AcpAgentEdit`）与 Skill 传播适配。 |
| `crates/concierge/src/dispatch.rs` | 修改 | `AcpAgentTurn` / `AcpAgentEdit` 接入记忆/Skill 注入；在 `poll` 下发时为有 `depends_on` 的 Stage 注入经 SHA-256 校验的 `upstream_input`。 |
| `crates/concierge/src/maintenance/tickets.rs` | 修改 | 放行 `acp_agent_turn` / `acp_agent_edit` Ticket 创建与多 Worker 精确 `worker_id` 选址下发。 |
| `crates/concierge/src/install_plan.rs` | 修改 | 仅同步 2 处迁移测试最新 `PRAGMA user_version` 断言（23 → 24）。 |
| `crates/node/src/main.rs` | 修改 | 新增 `--workspace-scan-root`、`--offline-exit-after-days`、`--config`、`--enable-acp-agent`、`--probe-acp-agents`、`--acp-idle-ttl-seconds` 参数及专用退出码 `75` / `78` 处理。 |
| `crates/node/src/lib.rs` | 修改 | 导出 `config`、`lifecycle`、`scanner`、`acp` 模块。 |
| `crates/node/src/config.rs` | **新增** | `loom.node-config.v1` 加载器、`0o600` 权限校验、内置 ACP Agent 模板表与 CLI 参数合并校验。 |
| `crates/node/src/lifecycle.rs` | **新增** | `OfflineWatchdog` 与 `RevocationGuard`、`EXIT_OFFLINE_EXPIRED (75)` / `EXIT_REVOKED (78)` 及防守护进程无限拉起前置检查。 |
| `crates/node/src/scanner.rs` | **新增** | 有界只读 BFS 工作区目录扫描器（深度/数量限制、禁 symlink、忽略列表、60s 缓存）与 `NodeWorkspaceAuthority` 双集合核验。 |
| `crates/node/src/state.rs` | 修改 | `Persisted` 向后兼容新增 `first_started_at`、`last_successful_contact_at`、`decommissioned_reason`、`decommissioned_at`。 |
| `crates/node/src/client.rs` | 修改 | 1. 心跳支持多 Worker 列表、`discovered_workspaces`、`detected_agents` 上报；新增 `/api/v1/nodes/events` 上报方法。<br>2. 精确区分 `InstallationRevoked`（401 / `heartbeat_inactive`）与单任务 `AssignmentFenced`（403 `stale_lease`）。 |
| `crates/node/src/wire.rs` & `runner.rs` | 修改 | 1. 支持可选 `relative_path` 与目标 `worker_id` 分发（`"default"` → `executor.rs`，`"acp-*"` → `acp::executor`）。<br>2. 集成 `lifecycle` 接触时间刷新、超期退场、401/403 撤销擦除 `token` 自停、空闲 ACP 池定时回收。 |
| `crates/node/src/acp/{mod,protocol,transport,pool,fence,executor}.rs` | **新增** | 完整 Rust `tokio::process` stdio NDJSON ACP v1 驱动、Idle TTL 池、`session/request_permission` 权限与 Canonical 路径围栏、`session/update` 预算硬熔断与 Outbox 落盘。 |
| `apps/web/src/views/DevicesView.vue` & `api/types.ts` | 修改 | 设备详情展示 `detected_agents`（区分“已探测未启用”与“已启用在线 Worker”）及 `acp:*` Worker 标签。 |

---

### 3.8 Phase 2 测试与验收命令

```bash
# 1. Node 单元与契约测试：
#    - scanner 深度上限、symlink 逃逸拒绝、.git 截断、state_dir 隔离测试
#    - lifecycle 持久化计时（模拟重启不重置）、超期退出码 75、401 撤销擦除 token 退出码 78、单任务 403 stale_lease 不误杀节点测试
#    - ACP mock stdio 子进程端到端：按需拉起、Idle TTL 自动 session/close、request_permission 只读拒绝写/拦截 ../ 与 .git/hooks、usage_update 预算硬熔断、写后崩溃转 unknown 对账
cargo test -p loom-node

# 2. 既有 Bare Node 确定性回归测试集（必须 100% 原样通过）
node tests/runner/process-owner.mjs
node tests/runner/bare-integration.mjs
node tests/models/bare-descriptor.mjs
node tests/direct/bare-handoff.mjs

# 3. 协议与协调器多 Worker + ACP Stage Kind 回归测试
cargo test -p loom-protocol
cargo test -p loom-concierge

# 4. 本机真实 DSH ACP (--profile acp) 冒烟闭环（可选集成验收，零云端计费可使用本地 mock/stub profile）
cargo build -p loom-node -p loom-concierge
```

---

## 第 4 章：Phase 3 详细设计——真实批量 SSH 下发安装 `loom-node`（「部署」页升级）

### 4.1 兼容性红线与通道隔离原则

1. **零破坏保留合成 `install-plans`**：
   - `crates/concierge/src/install_plan.rs`、`crates/concierge/src/package_manifest.rs`、`crates/concierge/src/routes/install.rs`、SQLite 表 `install_plans` / `install_targets`、路由 `/api/v1/install-plans*` 以及现有测试 `tests/install/plan.mjs`、`tests/install/browser.mjs` **保持业务逻辑零修改**（仅在 `install_plan.rs` 迁移版本号断言处跟随 `PRAGMA user_version` 升至 `25`）。
2. **旁路建立真实运维通道 `ssh-deployments`**：
   - 独立领域 Schema：`loom.ssh-deployment-batch.v1`；
   - 独立 SQLite 表：`ssh_deployment_batches` 与 `ssh_deployment_targets`（Schema `v24 -> v25` 增量建表）；
   - 独立 REST 路由前缀：`/api/v1/ssh-deployments*`；
   - 严格遵循 `AGENTS.md`：*“可用有明确运维授权的 SSH / Ansible / MDM 做固定、可审计的 Bootstrap；它不是模型临时拼 Shell 的授权，也不暗中扫描或猜测登录。”* 模型大脑**不暴露**任何触发 SSH 下发的工具声明，所有批次预检与确认下发均只能由持 `LOOM_CLIENT_TOKEN` 的人类管理员在 Web UI「部署」页显式发起。

---

### 4.2 多行主机列表解析与零 Shell 注入白名单规范

#### 4.2.1 多行输入解析规则（前后端同构校验，Rust 端为最终权威）

管理员在 Web「部署」页多行文本框中输入主机列表（单批次上限 `MAX_SSH_BATCH_TARGETS = 32` 台）：
1. 按 `\r?\n` 切分每一行，执行 `.trim()`；
2. 跳过空行以及以 `#` 开头的整行注释（同时支持行尾空白后 `#` 注释剥离，如 `dev@10.0.1.12:2222 # gpu-box-1`）；
3. 支持三种受控格式，统一解析为强类型 `SshHostSpec { canonical_key, user: Option<String>, host: String, port: Option<u16> }`：
   - `~/.ssh/config` 主机别名：`gpu-dev-01`
   - 带用户名主机/别名：`ubuntu@10.0.1.25` 或 `deploy@build-mac.internal`
   - 带显式端口：`ubuntu@10.0.1.25:2222` 或 `[2001:db8::1]:2222` / `root@[2001:db8::1]:22`
4. **严格白名单字符集（防参数注入与代理命令逃逸）**：
   - **首字符红线**：`raw_entry`、`user`、`host` **严禁以 `'-'` 开头**（彻底封死 `-oProxyCommand=...`、`-J`、`-L` 等 OpenSSH 选项注入攻击！）；
   - **长度红线**：整条目标长度 `1..=255` 字节；`user` 长度 `1..=64`；`host` 长度 `1..=253`；`port` 范围 `1..=65535`；
   - **字符白名单**：
     - `user`：仅允许 ASCII `[A-Za-z0-9._-]`，首字符必须为 `[A-Za-z0-9_]`；
     - `host`（域名 / IPv4 / SSH Config 别名）：仅允许 ASCII `[A-Za-z0-9._-]`，首尾必须为 `[A-Za-z0-9]`，不含 `".."`；若为方括号包裹的 IPv6 字面量 `[...]`，内部仅允许 `[0-9a-fA-F:]` 且通过 `std::net::Ipv6Addr::from_str` 严格解析；
   - **绝对禁止字符**：任何空白字符、控制字符、`$`、`` ` ``、`;`、`|`、`&`、`>`、`<`、`"`、`'`、`\`、`(`、`)`、`{`、`}`、`*`、`?`、`!`、`~`、`/`；
5. **去重策略**：按归一化 `canonical_key`（如 `ubuntu@10.0.1.25:2222`；未指定默认 22 端口时不强加 `:22` 以尊重 `~/.ssh/config` 别名里的 `Port` 配置）保序去重，并记录 `deduplicated_count` 返回前端展示。

#### 4.2.2 批次公共参数校验（`SshBatchCommonParams`）

- `coordinator_url`：通过 `llm_brain::validate_base_url` 同等级 HTTP(S) URL 校验（拒绝非 `http/https`、空白与控制字符；若管理员填了 `127.0.0.1` / `localhost` 而目标包含非本机主机，预检报告给出醒目的 `loopback_coordinator_warning` 风险提示，防止远端机器连自己 `127.0.0.1` 导致假失联！）；
- `offline_exit_after_days`：`f64`，范围 `0.0..=365.0`（默认 `7.0` 天）；
- `workspace_scan_roots`：`Vec<String>`（`0..=16` 项），每项必须通过第 2.1.2 节的跨平台纯语法绝对路径白名单校验，且禁止含任何 shell 元字符（仅允许 `[A-Za-z0-9._/\\:-]` 与受控目录名，拒绝引号、反引号、`$`、`;`、换行）；
- `enabled_acp_agents`：`Vec<String>`，仅允许内置受控枚举集合 `["dsh", "gemini", "claude", "codex"]` 的子集（默认为空数组 `[]`，即默认仅开启只读探测 `probe_acp_agents: true`，只有管理员显式勾选才启用对应 ACP Worker）。

---

### 4.3 数据库表与 API 契约（Schema `v24` → `v25`）

#### 4.3.1 SQLite Schema `v25` 增量建表（`crates/concierge/src/store.rs`）

完全新增两张表，不触碰既有 `install_plans` / `install_targets`：

```sql
-- Migration v24 -> v25: Real auditable batch SSH deployment tables alongside synthetic install_plans
CREATE TABLE IF NOT EXISTS ssh_deployment_batches(
    id TEXT PRIMARY KEY,
    schema TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN (
        'preflight_running', 'preflight_ready', 'preflight_failed',
        'deploying', 'completed', 'partial_attention'
    )),
    coordinator_url TEXT NOT NULL,
    offline_exit_after_days REAL NOT NULL,
    workspace_scan_roots_json TEXT NOT NULL,
    enabled_acp_agents_json TEXT NOT NULL,
    plan_digest TEXT,
    approved_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS ssh_deployment_targets(
    batch_id TEXT NOT NULL,
    target_id TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    host_spec_json TEXT NOT NULL,
    canonical_host TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN (
        'pending', 'preflight_ok', 'preflight_failed',
        'deploying', 'waiting_heartbeat', 'online', 'failed', 'unknown'
    )),
    detected_os TEXT,
    detected_arch TEXT,
    remote_shell_family TEXT,
    existing_node_state_json TEXT,
    matched_binary_platform TEXT,
    matched_binary_sha256 TEXT,
    matched_binary_size_bytes INTEGER,
    enrollment_id TEXT,
    expected_installation_id TEXT,
    registered_node_id TEXT,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    last_stage TEXT,
    diagnostic_summary TEXT,
    preflight_at TEXT,
    deployed_at TEXT,
    heartbeat_observed_at TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(batch_id, target_id),
    FOREIGN KEY(batch_id) REFERENCES ssh_deployment_batches(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_ssh_targets_batch_ordinal
    ON ssh_deployment_targets(batch_id, ordinal);

PRAGMA user_version = 25;
```

> **凭据零落盘铁律**：注意 `ssh_deployment_targets` 表中**只存 `enrollment_id`（外键关联 `enrollment_codes.id`），绝不存 `enrollment_code` 明文**！一次性配对码明文仅在阶段 B 内存任务执行期间短暂持有并通过 SSH 标准输入管道直接写入远端 `0o600` 临时凭据或瞬时进程环境，写完即刻在内存清零。

#### 4.3.2 REST API 契约（挂载于 `admin_routes`，需管理员 Bearer Token）

1. **`GET /api/v1/ssh-deployments/binaries`**（只读查看本机已就绪的跨平台 `loom-node` 发布包清单）：
   - 扫描受控发布目录（环境变量 `LOOM_NODE_DIST_DIR`，默认优先查找 `<concierge_exe_dir>/dist/loom-node/` 及本机当前架构的 `<concierge_exe_dir>/loom-node`）；
   - 对每个平台目录（`darwin-arm64`、`darwin-x86_64`、`linux-x86_64`、`linux-arm64`、`windows-x86_64`、`windows-arm64`）复用 `package_manifest.rs` 同级文件描述符防替换核验 + 二进制魔数校验（Mach-O / ELF / PE 头与 CPU 架构位匹配，拒绝伪造扩展名或 symlink）+ 计算真实 `sha256` 与 `size_bytes`。
2. **`POST /api/v1/ssh-deployments/preflight`**（**阶段 A：创建批次并并发执行只读 SSH 预检**）：
   - 输入：`{ hosts_text: String, coordinator_url: String, offline_exit_after_days: f64, workspace_scan_roots: Vec<String>, enabled_acp_agents: Vec<String> }`
   - 行为：解析校验主机列表 → 落盘 `status='preflight_running'` 批次与 `status='pending'` 目标行（写审计 `ssh_deployment.preflight_started`）→ 释放 Store 锁，使用有界并发信号量（`Semaphore::new(8)`，单台超时 `15s`）执行只读 SSH 探测 → 核对本地对应 `(os, arch)` 的 `loom-node` 二进制及 SHA-256 → 更新各目标为 `preflight_ok` 或 `preflight_failed` → 计算涵盖全部 `preflight_ok` 目标身份、目标 OS/Arch、二进制 SHA-256 及公共配置参数的不可变 **`plan_digest = SHA256(canonical_json)`** → 返回完整批次计划快照。
   - **阶段 A 铁律**：零远端文件写入、零 `enrollment_codes` 签发、零 `nodes` / `grants` 注册。
3. **`GET /api/v1/ssh-deployments` & `GET /api/v1/ssh-deployments/{batch_id}`**：
   - 查询历史批次与单批次逐台实时进度；同时对处于 `waiting_heartbeat` 的目标自动在读取时对账 `nodes` 表：若匹配到 `installation_id == target.expected_installation_id && revoked_at IS NULL` 且收到新鲜心跳，则原子推进该目标为 `online`，填充 `registered_node_id` 与 `heartbeat_observed_at`，写审计 `ssh_deployment.target_online`！
4. **`POST /api/v1/ssh-deployments/{batch_id}/confirm`**（**阶段 B：显式确认批量下发**）：
   - 输入：`{ reviewed_plan_digest: String, selected_target_ids?: Vec<String> }`
   - 校验：核对 `reviewed_plan_digest == batch.plan_digest`（任何不一致拒绝 `409 plan_digest_mismatch`）；仅挑选当前状态为 `preflight_ok`（且在 `selected_target_ids` 内）的主机启动后台并发下发任务（写审计 `ssh_deployment.confirmed`），立即返回 `202 Accepted`（或更新后的批次快照），前端轮询 `GET /api/v1/ssh-deployments/{batch_id}` 实时刷新每台机器状态。
5. **`POST /api/v1/ssh-deployments/{batch_id}/targets/{target_id}/retry`**（**单台独立重试**）：
   - 输入：`{ reviewed_plan_digest: String, reconcile_unknown_confirmed?: bool }`
   - 状态门控：
     - `preflight_failed` → 重新对该单台执行只读预检（若通过则重算/绑定单台摘要供确认）；
     - `failed`（明确在远端副作用生效前失败，如传输中断且临时文件未切换，或启动前校验失败）→ 为该单台**重新签发全新一次性 `enrollment_code`** 并单独重跑下发，不影响同批任何其他主机；
     - `unknown`（SSH 在远端启动阶段断连，或进程已拉起但迟迟未收到心跳，严守 `Unknown Outcome ≠ Failed`）→ **默认拒绝盲目重试**（`409 unknown_target_requires_reconciliation`）！必须在执行过只读状态对账探测（或管理员显式传入 `reconcile_unknown_confirmed: true` 确认远端未冲突）后才允许幂等修复配置或重签配对码。

---

### 4.4 SSH 预检、安全传输与跨平台（macOS / Linux / Windows OpenSSH）规范

#### 4.4.1 统一 OpenSSH 调用安全基线（零交互、零 Shell 拼接）

所有本机 `ssh` 子进程调用统一通过固定构造器 `build_ssh_command(spec: &SshHostSpec)` 创建：

```rust
let mut cmd = tokio::process::Command::new("ssh");
cmd.stdin(Stdio::piped()) // 或在纯无输入预检时 Stdio::null()
   .stdout(Stdio::piped())
   .stderr(Stdio::piped())
   .kill_on_drop(true)
   .args([
       "-o", "BatchMode=yes",                  // 严禁交互式密码提示挂起后台协程
       "-o", "StrictHostKeyChecking=accept-new",// 拒绝已知主机公钥篡改 MITM，允许新主机首连
       "-o", "ConnectTimeout=10",
       "-o", "ServerAliveInterval=5",
       "-o", "ServerAliveCountMax=2",
       "-o", "ForwardAgent=no",                // 严禁把管理员本机 SSH Agent 转发给远端机器！
       "-o", "ClearAllForwardings=yes",
       "-T",                                   // 不分配伪终端
   ]);
if let Some(port) = spec.port {
    cmd.arg("-p").arg(port.to_string());
}
if let Some(user) = &spec.user {
    cmd.arg("-l").arg(user);
}
cmd.arg("--"); // 强制结束选项解析，彻底阻断 host 变参注入
cmd.arg(&spec.host);
```

#### 4.4.2 阶段 A 只读探测与跨平台识别（POSIX vs Windows OpenSSH）

阶段 A 执行 **1 条完全固定、无任何外部变量插值的只读探测命令**：
- 先尝试通用 POSIX 常量只读探针：
  `uname -s; uname -m; ( [ -x "$HOME/.loom/node/bin/loom-node" ] && echo "LOOM_EXISTING=present" || echo "LOOM_EXISTING=absent" )`
  - 若退出码为 `0` 且首行输出识别为 `Linux` 或 `Darwin`：
    - `Darwin` + `arm64`/`aarch64` → `darwin-arm64`（`remote_shell_family = "posix"`）
    - `Darwin` + `x86_64` → `darwin-x86_64`（`remote_shell_family = "posix"`）
    - `Linux` + `x86_64`/`amd64` → `linux-x86_64`（`remote_shell_family = "posix"`）
    - `Linux` + `aarch64`/`arm64` → `linux-arm64`（`remote_shell_family = "posix"`）
- 若首条探针非零退出或输出不符合 POSIX `uname`（典型如 Windows Server / Windows 11 OpenSSH 默认登录 Shell 为 `cmd.exe` 或 `powershell.exe`）：
  - 自动回退执行第 2 条完全固定的零插值 Windows PowerShell 只读探针：
    `powershell.exe -NoProfile -NonInteractive -Command "$PSVersionTable.OS; [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture; Test-Path \"$env:LOCALAPPDATA\Loom\node\bin\loom-node.exe\""`
  - 识别 `Windows` + `X64` → `windows-x86_64`、`Arm64` → `windows-arm64`（`remote_shell_family = "windows_powershell"`）。
- 随后在 Concierge 本机核验对应 `matched_binary_platform` 的预编译二进制文件是否存在且头魔数与 SHA-256 合法：
  - 若 SSH 连通成功且本机拥有对应架构的已校验二进制 → `preflight_ok`；
  - 若 SSH 认证失败/超时，或本机缺少目标平台（如 `linux-x86_64`）的 `loom-node` 二进制 → `preflight_failed`，在 `diagnostic_summary` 中明确提示缺失的构建目标路径（如 `请先交叉编译 target/x86_64-unknown-linux-musl/release/loom-node 放入 dist/loom-node/linux-x86_64/`）。

#### 4.4.3 阶段 B 隔离目录布局、流式校验传输与守护启动

阶段 B 为每台选中的 `preflight_ok` 主机在数据库事务中**单独签发 1 个独立一次性 `enrollment_code`**（有效期 `10` 分钟，写入 `enrollment_codes` 表并记录 `enrollment_id`）及确定性安装标识 `expected_installation_id = format!("ssh-{batch_short}-{target_short}")`，随后按主机 `remote_shell_family` 执行固定三步流：

1. **远端隔离目录规范（绝不触碰用户 `~/.dsh` 或全局系统配置）**：
   - **macOS / Linux**：
     - 二进制staging与正式路径：`~/.loom/node/bin/loom-node`（`0o755`，先写同目录 `.loom-node.tmp.<op_id>`，核验远端 SHA-256 与预期 64 位 hex 完全相等后才 `mv -f` 原子替换！）
     - 状态隔离目录：`~/.loom/node/state`（`0o700`）
     - 产物隔离目录：`~/.loom/node/artifacts`（`0o700`）
     - 节点私有配置：`~/.loom/node/state/node-config.json`（`0o600`，内含 `coordinator`、`offline_exit_after_days`、`workspace_scan_roots`、`probe_acp_agents: true`、`acp_agents`）
   - **Windows OpenSSH**：
     - 根目录：`%LOCALAPPDATA%\Loom\node\`（`bin\loom-node.exe`、`state\`、`artifacts\`、`state\node-config.json`，使用 `icacls` 锁定仅当前登录用户完全控制 ACL）。
2. **零命令拼接的流式传输与远端 SHA-256 强校验**：
   - **不把 JSON 配置内容或配对码拼在远端命令行参数里**（既杜绝引号转义漏洞，又防止远端其他用户通过 `ps aux` 偷看到 `--enrollment-code`！）：
   - **Step B1（上传并校验二进制）**：Concierge 打开已锁定的本地二进制文件描述符，通过 `ssh ... -- <host>` 的 **`stdin` 字节流**直接写入远端固定脚本创建的 `.loom-node.tmp` 文件；远端使用 `shasum -a 256` / `sha256sum`（Windows 用 `(Get-FileHash -Algorithm SHA256).Hash.ToLower()`）计算接收到的文件哈希并打印到 `stdout`；Concierge 在本地比对远端回传哈希 == `matched_binary_sha256` 后，才执行原子 `mv` 就位（哈希不符立即删除 `.tmp` 并标为 `failed`，此时未改动远端旧进程，可安全重试！）。
   - **Step B2（通过 `stdin` 写入 `0o600` `node-config.json` 与单次引导环境）**：Concierge 在 Rust 侧用 `serde_json::to_vec_pretty` 生成严格合法的 `node-config.json`（含 `offline_exit_after_days` 等），经 `ssh` `stdin` 原子落盘至 `0o600` `node-config.json`。
   - **Step B3（拉起服务 / 后台守护并进入 `waiting_heartbeat`）**：
     - **Linux（检测到 `systemctl --user` 可用时）**：写入 `~/.config/systemd/user/loom-node.service`（含 `Restart=on-failure`、`RestartPreventExitStatus=75 78`），一次性配对码通过 `0o600` 瞬时 `enrollment.env`（`loom-node` 首次 `enroll` 成功后立即主动 `unlink` 删除该单次文件！）传入，`systemctl --user daemon-reload && systemctl --user enable --now loom-node.service`；若无 user systemd（如精简容器/SSH 会话），自动回退 `nohup ~/.loom/node/bin/loom-node start --config ... >/dev/null 2>&1 &` 并校验 PID 存活。
     - **macOS**：写入 `~/Library/LaunchAgents/io.loom.node.plist` 并 `launchctl bootstrap gui/$(id -u)`（或非 GUI SSH 会话回退 `nohup` 后台守护 + `runner.lock` 防重）。
     - **Windows**：通过固定 PowerShell `Start-Process -WindowStyle Hidden`（或用户级计划任务 `Register-ScheduledTask`）后台拉起 `loom-node.exe start --config ...`。
3. **心跳闭环确认（`waiting_heartbeat` → `online` / `unknown`）**：
   - Step B3 返回成功后，目标状态置为 `waiting_heartbeat`（证明 `Activated`，但尚未 `Registered`）；
   - 后台观察器在 `45s` 窗口内每 `2s` 检查 `nodes` 表是否出现该机器使用此 `enrollment_id` 完成注册且 `last_heartbeat` 新鲜：
     - 一旦命中 → 状态跃迁为 **`online`**（记录 `registered_node_id`）；
     - 若 Step B3 执行中途 SSH 连接中断，或满 `45s` 仍未收到首次注册/心跳 → 状态跃迁为 **`unknown`**（严守 `Unknown Outcome ≠ Failed`：远端进程可能已在运行只是防火墙阻断了回连 `coordinator_url`，提示管理员核查网络后对账）。

---

### 4.5 逐台独立状态机与 Web「部署」页交互（`apps/web`）

#### 4.5.1 逐台独立状态转换图

```text
  [pending]
      │ (阶段 A 只读 SSH 预检)
      ├── 失败/缺包 ──▶ [preflight_failed] ──(单台重新预检)──▶ [pending]
      ▼ 通过 + 二进制 SHA256 锁定
  [preflight_ok]
      │ (阶段 B 用户核对 plan_digest 点击确认下发)
      ▼ 签发该台专属一次性 enrollment_code
  [deploying]
      ├── 启动前明确失败 (如磁盘满/哈希不符已清理 tmp) ──▶ [failed] ──(仅重试失败项)──▶ [deploying]
      ├── 启动阶段 SSH 断连 ─────────────────────────────▶ [unknown] (需显式对账确认后才可重跑)
      ▼ 远端进程已拉起
  [waiting_heartbeat]
      ├── 45s 内收到匹配安装身份的新鲜心跳 ──────────────▶ [online] (引导前往设备/项目页纳管工作区)
      └── 超时未达中心 ──────────────────────────────────▶ [unknown]
```

#### 4.5.2 Web「部署」页双模式交互设计（`apps/web/src/views/InstallPlansView.vue` + 新增子组件）

1. **100% 保护既有 `tests/install/browser.mjs` 测试选择器**：
   - 在 `InstallPlansView.vue` 顶部新增简洁的模式分段切换栏（Segmented Tabs）：
     - Tab 1：`批量 SSH 部署 loom-node`（新增组件 `SshBatchDeployPanel.vue`）
     - Tab 2：`合成包审阅基线（Fixture）`（原 `InstallPlansView.vue` 模板结构与全部 `data-plan-id`、`data-target-id`、`data-status` 属性**原封不动保留**；且当检测到 `policy?.fixture_reporting === true` 或 URL hash/query 指定合成模式时默认展示或一键可切，确保既有浏览器自动化回归零改动通过！或者在同一页面上下分区/默认展开真实 SSH 部署同时保留下方折叠或切换的合成审阅区——实施时先检查 `tests/install/browser.mjs` 的精确首屏选择器，若 `tests/install/browser.mjs` 直接断言 `.install-plans-view .plan-draft` 可见，则采用“上方或并列卡片 / 默认保留 `.plan-draft` 可见或按 `tests/install/browser.mjs` 精确兼容”策略，确保一条旧断言都不破！）。
2. **`SshBatchDeployPanel.vue` 三步渐进式交互卡片**：
   - **卡片 1：本机可用跨平台二进制包状态条**（调用 `GET /api/v1/ssh-deployments/binaries`，展示 `darwin-arm64`、`linux-x86_64` 等各平台包就绪状态与短 SHA-256）。
   - **卡片 2：批量主机与公共策略输入表单**：
     - 多行 `<textarea>`（占位提示示例：`# 每行一台，支持 ~/.ssh/config 别名、user@host、user@host:port`），实时统计去重后有效台数与语法错误行高亮；
     - 公共参数栏：`Coordinator 回连地址`（自动预填当前 `window.location.origin`，当含 `localhost`/`127.0.0.1` 且目标非本机时弹出黄色提示条）、`失联自动退出天数 N`（数字输入，默认 `7` 天）、`远端工作区扫描根目录`（多标签输入，如 `/home/dev/workspaces`）、`显式启用 ACP Agent`（多选框：`dsh` / `gemini` / `claude` / `codex`，默认全不勾选仅只读探测）；
     - 主按钮：**`阶段 A：只读 SSH 预检并生成计划`**。
   - **卡片 3：预检计划审阅与逐台执行看板**：
     - 展示批次不可变 `plan_digest`、预检通过台数 / 失败台数；
     - 表格/卡片逐台展示：`主机标识`、`探测 OS / Arch`、`匹配二进制 SHA-256`、`远端已有节点状态`、`当前状态徽章`（8 种状态清晰配色）、`诊断摘要`；
     - 顶部批量确认区（仅当存在 `preflight_ok` 且尚未下发时激活）：明确提示*“确认后将为 N 台通过预检的主机分别签发一次性配对码并下发启动；节点上线后仍需在设备/项目页显式纳管工作区与授予 Grant”* → 按钮 **`阶段 B：确认批量下发（N 台）`**；
     - 单行操作按钮：`failed` 行显示 **`单独重试此主机`**；`unknown` 行显示警告说明与 **`已核查远端状态，对账重试…`** 二次确认入口；`online` 行显示 **`前往设备页纳管工作区 →`** 快捷跳转。

---

### 4.6 Phase 3 精确文件改动清单

| 文件路径 | 改动性质 | 精确改动点说明 |
| --- | --- | --- |
| `crates/concierge/src/store.rs` | 修改 | Schema 升至 `25`：新增 `v24 -> v25` 创建 `ssh_deployment_batches` 与 `ssh_deployment_targets` 表及索引；同步版本号断言（24 → 25）。 |
| `crates/concierge/src/ssh_deployment.rs` | **新增** | 1. 多行主机解析器与零 Shell 注入白名单校验（`SshHostSpec`）。<br>2. 跨平台二进制核验器（Mach-O / ELF / PE 头 + fd 锁定 SHA-256）。<br>3. `Command::new("ssh").args([...])` 阶段 A 只读预检（POSIX + Windows PowerShell 回退）与 `plan_digest` 计算。<br>4. 阶段 B 逐台签发独立 `enrollment_code`、`stdin` 流式上传校验、守护启动、心跳对账与单台重试状态机。 |
| `crates/concierge/src/routes/ssh_deployments.rs` | **新增** | 实现 `list_ssh_binaries`、`preflight_ssh_deployment`、`list_ssh_deployments`、`get_ssh_deployment`、`confirm_ssh_deployment`、`retry_ssh_deployment_target` 六个受认证 Handler。 |
| `crates/concierge/src/routes/mod.rs` & `src/api.rs` | 修改 | 导出并在 `admin_routes` 挂载 `/ssh-deployments*` 路由（原 `/install-plans*` 路由一字不改）。 |
| `crates/concierge/src/install_plan.rs` | 修改 | 仅同步 2 处迁移测试最新 `PRAGMA user_version` 断言（24 → 25）。 |
| `apps/web/src/api/types.ts` & `apps/web/src/api/sshDeployments.ts` | 修改 / **新增** | 新增 `SshDeploymentBatch`、`SshDeploymentTarget`、`SshTargetStatus`、`SshBinaryCandidate` 类型与 API 客户端封装。 |
| `apps/web/src/components/SshBatchDeployPanel.vue` | **新增** | 多行输入实时校验、阶段 A 预检摘要核对、阶段 B 确认批量下发与逐台状态看板/单台重试组件。 |
| `apps/web/src/views/InstallPlansView.vue` | 修改 | 在保留全部既有合成 `install-plans` DOM 结构与测试选择器的前提下集成 `SshBatchDeployPanel.vue`。 |

---

### 4.7 Phase 3 测试与验收命令

```bash
# 1. SSH 部署器单元与安全红线测试：
#    - 多行解析、注释剥离、去重
#    - 恶意主机名注入拦截（"-oProxyCommand=...", "host;rm -rf /", "user@host`id`", "$()", 换行/空白）100% 拒绝
#    - ELF / Mach-O / PE 二进制头与 SHA-256 篡改拒绝
#    - 本地伪造 mock ssh 可执行脚本（不连真外网）驱动完整阶段 A -> plan_digest 篡改拒绝 -> 阶段 B -> 单台失败隔离与重试 -> 断连 unknown 禁止盲目重试测试
#    - 验证 SQLite 与 audits 表中零 enrollment_code 明文落盘
cargo test -p loom-concierge ssh_deployment

# 2. 既有合成 install-plans 全套回归（必须 100% 绿灯，证明零回归破坏）
cargo test -p loom-concierge install_plan
node tests/install/plan.mjs
node tests/install/browser.mjs

# 3. 前端类型检查与部署面板组件测试
pnpm --dir apps/web typecheck
pnpm --dir apps/web test
```

---

## 第 5 章：分阶段执行顺序与风险缓解清单

为避免一次性改动面过大导致定位困难，交由本机 `dsh` 实施时应严格按以下 **7 个最小可独立验证切片（Slice）** 串行推进；**每个切片完成后必须先跑通该切片的门禁测试，全绿后再进入下一切片**：

### 5.1 最小改动切片与推荐实施顺序

| 切片编号 | 所属阶段 | 最小交付范围 | 门禁验收标准（全过才进下一切片） |
| --- | --- | --- | --- |
| **Slice 1A** | Phase 1 后端核心 | `crates/protocol`（`DiscoveredWorkspaceWire`）+ `crates/concierge`（Schema `v23` 迁移、`inventory::normalize_discovered_workspaces`、`node_declares_project_root`、`POST /api/v1/workspaces/adopt`、模型大脑 `PublicDiscoveredWorkspace` 脱敏投影） | `cargo test -p loom-protocol && cargo test -p loom-concierge` 全绿；重点核验模型大脑输出不含裸路径单测通过 |
| **Slice 1B** | Phase 1 插件与前端 | `plugins/dsh-loom` 可选读取 `ctx.workspaceRegistry` + `apps/web` 设备页/项目页分组候选展示与 `WorkspaceAdoptDialog.vue` 显式确认弹窗 | `pnpm --dir plugins/dsh-loom test`、`pnpm --dir apps/web typecheck`、`pnpm --dir apps/web test` 全绿 |
| **Slice 2A** | Phase 2 生命周期与扫描器 | `crates/node`：`config.rs`、`lifecycle.rs`（`--offline-exit-after-days` 持久化计时 + 退出码 `75`、`401/403` 节点级撤销删 `token` + 退出码 `78`）、`scanner.rs`（`--workspace-scan-root` 有界扫描与 `NodeWorkspaceAuthority` 双集合核验） | `cargo test -p loom-node` 及 4 个既有 `tests/runner/bare-*.mjs`、`process-owner.mjs`、`bare-descriptor.mjs`、`bare-handoff.mjs` 100% 通过 |
| **Slice 2B** | Phase 2 协议与协调器多 Worker | `crates/protocol` + `crates/concierge`（Schema `v24` 扩展 `acp_agent_turn` / `acp_agent_edit`、`acp:*` harness 路由、`detected_agents` 投影、`upstream_input` 下发） | `cargo test -p loom-protocol && cargo test -p loom-concierge` 全绿 |
| **Slice 2C** | Phase 2 ACP v1 Driver 闭环 | `crates/node/src/acp/*`（`tokio::process` stdio NDJSON 驱动、按需拉起 + Idle TTL `session/close`、`session/request_permission` 权限与路径围栏、`session/update` 预算硬熔断与 Outbox `unknown` 对账）+ Web 设备页展示 `detected_agents` | 使用内置确定性 Mock ACP Agent 子进程跑通全套正负例（越权拦截、symlink 逃逸拦截、`.git/hooks` 写拦截、预算熔断、写后崩溃转 `unknown`），随后用本机 `dsh --profile acp` 冒烟验证 |
| **Slice 3A** | Phase 3 SSH 后端引擎 | `crates/concierge`（Schema `v25` 建表、`ssh_deployment.rs` 白名单解析、跨平台二进制魔数+SHA256 校验、固定参数数组 `ssh` 阶段 A/B 状态机与 Mock SSH 脚本集成测试） | `cargo test -p loom-concierge ssh_deployment` 与 `cargo test -p loom-concierge install_plan`、`node tests/install/plan.mjs` 全绿 |
| **Slice 3B** | Phase 3 Web「部署」页升级 | `apps/web` 新增 `SshBatchDeployPanel.vue` 并无损集成进 `InstallPlansView.vue`，同步更新 `architecture.md`、`testing.md` 与 `docs/IMPLEMENTATION_STATUS.md` | `pnpm --dir apps/web typecheck`、`pnpm --dir apps/web test`、`node tests/install/browser.mjs` 全绿 |

---

### 5.2 核心工程风险与缓解措施清单

| 风险点 | 触发场景 | 具体工程缓解措施 |
| --- | --- | --- |
| **R1：SQLite 版本号硬编码断言连带失败** | `crates/concierge/src/store.rs`（11 处）与 `install_plan.rs`（2 处）存在 `assert_eq!(schema, 22)` | 在 `store.rs` 中提取单一公开常量 `pub const CURRENT_SCHEMA_VERSION: i64 = ...;`，在 Slice 1A 将这 13 处测试断言统一引用或同步更新，后续 `v24`、`v25` 迁移不再遗漏。 |
| **R2：单任务 Lease 过期 `403` 误触发整机撤销自停** | 网络抖动导致旧任务 `Report` 超时收到 `403 stale_lease`，若笼统见 `403` 就删 `token` 退出会误杀在线节点 | `NodeClient` 严格按 HTTP 状态码 + `error.code` 双重判定：仅 `401` 或 `error.code ∈ {"heartbeat_inactive", "node_revoked", "unauthorized"}` 触发 `RevokedSelfStop (78)`；单任务 `stale_lease` / `assignment_owner` 仅冻结该条 Outbox。 |
| **R3：ACP 子进程环境变量泄露节点或协调器密钥** | `loom-node` 自身通过环境变量接收了 `LOOM_ENROLLMENT_CODE`，若继承环境拉起第三方 CLI Agent 会泄露给外部模型 | `acp/transport.rs` 强制执行 `Command::env_clear()`，仅按每个 Agent Profile 的 `env_passthrough` 白名单显式拷贝必要变量，且硬编码黑名单过滤所有 `LOOM_*` 变量。 |
| **R4：ACP Agent 通过写入 `.git/hooks` 绕过路径围栏实现宿主持久化控制** | `.git/hooks/pre-commit` 位于授权的 `project_root` 目录内部，单纯检查 `starts_with(project_root)` 会放行 | `acp/fence.rs` 在 `starts_with(&canonical_binding_root)` 之上叠加仓库控制面写黑名单：任何针对 `.git/` 子树（尤其是 `.git/hooks`、`.git/config`）的写入/移动/删除请求一律强制返回 `reject_once`。 |
| **R5：批量 SSH 下发时管理员误填 `http://127.0.0.1:8787` 作为回连地址** | 管理员在浏览器打开 `localhost:8787` 操作批量部署，预填了 loopback 地址下发给远端机器，远端 `loom-node` 连自己的 `127.0.0.1` 永远失联 | 阶段 A 预检器检测 `is_loopback_url(&coordinator_url)` 且目标主机列表非 `localhost`/`127.0.0.1` 时，在预检摘要中标红阻断或强制要求管理员填写对远端可达的局域网/Tailscale/公网地址后再进入阶段 B。 |
| **R6：破坏 `InstallPlansView.vue` 既有合成部署 E2E 用例** | `tests/install/browser.mjs` 依赖现有部署页的固定文案与 DOM 属性 | 实施 Slice 3B 前先精读 `tests/install/browser.mjs` 全部选择器，保留合成审阅卡片全部原有 DOM 属性与交互路径，跑通 `node tests/install/browser.mjs` 作为必过门禁。 |

