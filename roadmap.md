# Loom Roadmap

- 状态：M0.5 去 Fixture 真实可用闸门执行中；确定性本机任务链已有实证，完整 M0 和后续里程碑尚未完成
- 当前状态基线：2026-12-04；里程碑验收不预设日历日期或固定硬件
- 文档职责：维护里程碑范围、实施顺序、当前进度总览与验收缺口，不承载逐次提交、历史修复过程或本机临时证据路径

长期产品方向见 [vision.md](vision.md)，正式架构与安全契约见 [architecture.md](architecture.md)。实际完成度见 [IMPLEMENTATION_STATUS](docs/IMPLEMENTATION_STATUS.md)，M0.5 波次与放行清单见 [M0_5_GATE_PLAN](docs/M0_5_GATE_PLAN.md)，测试选择见 [testing.md](testing.md)。治理前的逐次增量与历史验收上下文完整保存在 [Roadmap 历史快照](docs/archive/2026-12-04_ROADMAP_HISTORY.md)。

## 1. 路线判断

首个目标不是搭齐全部控制面，也不是完成某条行业 Pipeline，而是验证：

> Loom 能否在真实、有限的用户环境中，可靠完成任务、如实说明能力边界，并让用户在需要时理解 Agent 如何协作。

路线图按以下顺序推进：

1. 先跑通单机最小闭环，避免在执行边界尚未验证前铺满 Registry 和调度协议；
2. 再感知真实项目与设备，包括明确回答“支持”“不支持”“未知”；
3. 随后引入第二个可信 Host，验证跨机交接而非只增加设备展示；
4. 随核心闭环验证 Vue 的多端交互，逐个验证三种桌面 Host；移动端不是等所有核心完成才开始的一次性移植；
5. 在已有可靠闭环上开发行业 Pipeline、异构 Harness 和开放生态。

每个里程碑都必须通过一组场景，而不是一条精心准备的演示。阶段完成不意味着所有长期架构组件已经实现，局部确定性测试、编译成功、安装完成或桌面窄视口也不能代替真实环境验收。

## 2. 当前与下一步

### 已确定的技术决策

- 首版控制面、裸机 Host Agent、Registry 与持久化应用层使用 **Rust**；Web UI 使用 **Vue 3 + TypeScript**。
- 桌面壳优先 **Tauri**；移动端先做响应式 Web / PWA，确有推送、商店与系统能力需求时再包装 Tauri Mobile 或薄原生壳。
- **DSH Host 的首选形态是 TypeScript Loom 插件**：作为完整 Local Node 主动注册中心，适配 Session、事件、心跳、Artifact 和本机权限；不为同一 DSH 机器强制部署 Rust Agent。
- 其他既有 Harness / 模型服务保留原技术栈，按 API / MCP / CLI / Connector 接入；本地模型服务复用所属 DSH Node，不要求再套一层 Agent。
- 协议使用版本化、语言中立的 Schema 与 HTTP / MCP / RPC，不把 Rust 或 TypeScript 内存对象当公共接口。
- macOS / Linux / Windows 是桌面 Host 目标，逐个平台验证；iOS / Android 首版用于查看、沟通和审批，不承诺后台 Worker / 长期在线 Host。
- 每种其他 Harness 需要 Adapter 实例但不强制宿主插件；按 **Native API → MCP → CLI → 专用 Runtime Plugin** 的顺序选择满足能力约束的接入方式。
- 提供**选择性组网安装和主动注册**：管理机审核包和 Inventory，在选中的机器安装 Plugin / Bare Agent，节点主动注册并完成一次性配对，中心保留 Grant / Lease / 任务权威。
- **Ansible / SSH 免密引导是允许的**：复用已有运维授权，传输、安装、提权和后续任务 Grant 分开；不做模型临时拼脚本的远程执行，也不因免密默认接管全 LAN。
- 分发代码和配置不等于分发 Secret、模型、权限或长期无人值守批准。首版仅承诺可信单用户 LAN 的官方包与固定受审计 Installer，不做任意第三方包和跨不受信网络的聊天触发安装。
- **先收口真实 M0，再横向扩张 M1–M6**：在完成去 Fixture 的真实日常闭环前，不再按技术名词横向新增 M3–M5 的局部原型；工程修复与架构整理优先保障主线可维护性。
- **跨平台与多端务实顺序**：桌面 Host 先锁定 **macOS + Linux** 跑透真实双机与 CI 协议一致性套件，**Windows 与 Tauri 桌面壳**在双机稳定后推进；移动端先以**首个真实 IM 垂直切片 + Web/PWA + SSE 推流**解决随时发起、通知与审批，**Tauri Mobile / 原生壳**继续后置。

接入、多端边界与部署见 [architecture.md](architecture.md) 第 7～8 章。Rust 运行时、SQLite 驱动、特定平台服务管理和 Tauri Mobile 的实际适用性，均须通过原型与目标设备验证。

### 当前里程碑进度总览（2026-12-04）

> 下表区分“局部确定性/单机切片已实证”与“里程碑整体通过”。未通过对应真实环境验收的里程碑不标为完成。当前 M0.5 未勾选项以闸门计划为准。

| 里程碑 | 当前状态 | 已实证核心能力 | 尚未收口的关键缺口 |
| --- | --- | --- | --- |
| **M0 单机任务闭环与会话可控** | 进行中（M0.5 闸门） | Rust Concierge 权威状态机、SQLite v17 与哈希审计链、Ed25519 注册/绑定/Grant/Lease/撤权/SIGKILL 恢复、去 Fixture 的公开 DSH 能力协商、中央+Worker 预算/显式放行、只读 Planner、普通 read/Worktree v2 证据、Slack Connector loopback、Vue 三层视图/显示偏好/显式记忆/PWA 离线壳 | 真实 Live LLM 日常任务、真实 Slack、真实 iOS/Android 验收；完整 M0 尚未放行 |
| **M1 真实项目与设备感知** | 局部切片 | 只读 Git/非 Git 探测（脱敏 remote + 禁 `fsmonitor`）、`loom.inventory.v1`、macOS `system_profiler` 实测硬件条件评估、Worker 离线/陈旧心跳区分、公开适配器目录观察、只读 Planner | 仅限 macOS arm64；缺 Linux/Windows 硬件探测、真实图像运行时 Smoke Test、通用模型/运行时发现与真实 Live 规划质量验收 |
| **M2 双机可靠交接** | 局部切片 | 同机双逻辑 Node 小 Artifact（≤1 MiB）签名直传与父谱系校验、本机 Bare 包校验、合成 Inventory 安装计划/审批/回滚 UI | 无第二台物理 Host 实测、跨机 TLS 与大 Artifact 直传、Linux/Windows 实测；`/nodes/effects/reconcile` 仍为 `501` 占位；无真实包签名安装器与 SSH/Ansible Bootstrap |
| **M3 通用 Pipeline 与模型治理** | 局部原型 | 固定两阶段文档流水线、`model_descriptor` 注册 + `place_model` + 固定 `loom-stub` 调用、合成 Credential 元数据 inspect/revoke | 非通用 DAG、不支持局部修改增量重跑、无真实多 Provider/私有模型生命周期、无真实 OS Secret Broker 与外发审批 |
| **M4 多 Worker / 多 Harness / 多端** | 早期雏形 | 同 Node 多 Installation 区分、过程折叠与发送者过滤 | 无第二类真实 Harness Adapter、公司/个人 Worker 严格隔离、Tauri 桌面壳、真机多端同步、会话分页检索/导出 |
| **M5 习惯学习与 Skill 建议** | 局部原型 | 人工构造来源的 `MemoryCandidate` 审阅/编辑/撤回、受限 `read_summary` Skill 回放验证 | 无真实使用自动习惯观察与抽象、无新旧指令冲突询问、无通用 Skill 归纳 |
| **M6 开放协议与生态** | 未启动 | 版本化协议雏形与部分 fixture | 尚未冻结开放 SDK、无第三方 Adapter 兼容套件、未完成品牌与包名可用性核查 |

### 当前主线与稳定导航

- 确定性单机首选复跑入口是 `node scripts/verify-baseline.mjs`，范围与未选套件的 `NOT_RUN` 口径见 [DETERMINISTIC_BASELINE](docs/DETERMINISTIC_BASELINE.md)。
- 普通生产 TicketComposer → DSH Agent/Session 链的独立验收见 [COMPOSER_LIFECYCLE](tests/harness/COMPOSER_LIFECYCLE.md)；Native Bare 直接 Artifact 交接见 [tests/direct/README.md](tests/direct/README.md)。二者都是受限本机确定性证据，不是 Live、移动或物理第二 Host 证明。
- Source 记录、显式授权、人工审批与失败重试边界见 [tests/sources/README.md](tests/sources/README.md)；浏览器、Artifact 和 PWA 见 [tests/browser/README.md](tests/browser/README.md)；代码与敏感读取见 [CODE_TASK](tests/harness/CODE_TASK.md) 和 [SENSITIVE_READ](tests/harness/SENSITIVE_READ.md)。
- 当前未验证环境与最新已通过范围统一由 [IMPLEMENTATION_STATUS](docs/IMPLEMENTATION_STATUS.md) 汇总。历史版本计数、逐次修复与失效本机证据链接只保留在归档，不把旧 PASS 自动延伸为当前结果。

### 下一刀：M0 的最小垂直切片

普通生产 TicketComposer objective → 创建一个 Ticket → 一个 DSH Worker 在授权目录内执行 → 产生一个可检查的 Artifact → 中心及真实宿主重启后继续复用原 Session 并恢复任务状态与结果引用。

当前该链已由 `node tests/harness/composer-lifecycle.mjs` 连续验证：真实 rc.5 isolated Profile + Rust Concierge + 普通生产 Vue/同源 Edge，完成一次真实 reader、一个越权拒绝、一个已运行 Agent 的真取消，再到同一 DB/token/port 与 Host root 打开原状态、原 Session follow-up。最终为 **4 Tickets / 4 Assignments / 4 Reports / 2 Artifacts / 1 Grant**，重开没有新 Grant/tool/provider，随后真实原 Session Resume 才产生预期新调用。入口与边界见 [COMPOSER_LIFECYCLE](tests/harness/COMPOSER_LIFECYCLE.md)。这是 deterministic zero-network fixture，不是自然语言泛化、Live Provider、移动真机、第二物理主机或全 M0 验收。

### 首个真实 IM 垂直切片

首个平台已选为 **Slack**，在现有 M0 `Source / Trigger / Thread` 与单机任务链之上完成入站、审批、执行和回复闭环；不同时铺开多个平台。独立 Connector 与真实 Rust loopback 已实现，真实 Slack App/凭据/公网 HTTPS 回调仍待外部条件。

- 实现独立 IM Connector，将平台 Webhook / 事件流映射到 `SourceInstance / Thread / Trigger`，验证请求签名、事件身份、幂等、乱序与掉线补偿；
- 建立平台用户、会话与当前已认证 Loom Principal / Thread 的显式映射，凭据使用宿主支持的存储，不由消息正文或平台身份自动产生 Grant；
- 先支持一类受限的明确任务请求，沿用人工确认、既有 Grant / ProjectBinding / Node / Worker、Ticket / Assignment 和结构化 Report，不将通用自然语言直接变成执行权限；
- 将真实任务状态、需要审批和最终 Artifact 引用回复到同一 IM Thread，区分消息已接收、任务已创建与任务已完成；
- 以一个真实平台的端到端场景验收收消息、重复投递、确认 / 拒绝、执行、回复与中心重启恢复，再据此沉淀 M6 的 Source / Channel SDK。

当前 Slack Connector 已通过确定性单测和真实 Rust loopback：验签、显式 Principal 映射、重放/乱序、审批/拒绝、受限执行、同 thread 回传与双端恢复。它不等于真实 IM / OAuth、通用对话意图、多 Principal 隔离或多平台支持验收；真实 Slack 联调仍为 **NOT RUN**。

### M0.5 — 去 Fixture 真实可用闸门（全面进入 M1/M2 前必过）

必须先通过以下“真实可用”门槛，避免继续在固定 Stub 上堆叠局部防御而脱离真实日常使用：

1. **剥离生产主路径 Fixture 硬编码与升级宿主兼容策略**：将 `loom-stub/loom-stub-v1`、`loom_fixture_*` 和固定示例路径收敛至显式 fixture/测试适配层；以公开接口能力声明 + 语义版本范围协商替代写死 RC 白名单。能力声明不产生 Grant。
2. **Live LLM 预算、配额与熔断前置治理**：在真实付费 Provider 之前具备单 Ticket / 单日 Token 与费用预算、最大 Tool Turn 与重试次数熔断，以及超阈值前强制人工确认；中心与 Worker 两侧同时执行。
3. **Concierge 只读规划层**：结合真实 Inventory、已确认 Memory 与权限缺口生成可检查、可编辑、需用户显式确认的 Plan / Ticket 草案。Planner 严格只读，不隐式签发 Grant、绑定资源、选择替代 Worker 或产生 Effect。
4. **真实日常端到端验证**：至少一个真实 Live LLM Provider 在授权目录与真实 Git 仓库完成资料整理和小型源码修改，覆盖独立 Worktree、Diff、验证、取消与重启；结合真实 IM 和真实 iOS / Android 浏览器完成锁屏、切网、杀进程与过期认证恢复。
5. **并行工程治理**：拆分巨型 API/Web 状态文件，归档历史文档并清除主文档失效本机临时路径链接，同时保留全部生效契约、安全边界和 NOT RUN。

具体模块边界、负例、验证命令和复选框只由 [M0_5_GATE_PLAN](docs/M0_5_GATE_PLAN.md) 维护；本 Roadmap 不复制或替代其放行状态。

## 3. 里程碑

### M0 — 单机任务闭环与会话可控

**要证明什么**：一个 Concierge、一个作为 Local Node 的 DSH Loom Plugin 和一个 DSH Worker 能完成真实任务；过程可恢复、结果可检查、默认聊天不被内部协作淹没。它可独立部署在 DSH 所在主机，无需另装 Rust Agent。

**本阶段包含**：

- 单用户、单聊天入口、单可信 Host；
- Source / Trigger / Thread 的最小实现；
- Ticket、Grant、Assignment、结构化 Report 的最小持久模型；
- 一个本地 Project 目录的读写边界；
- Durable Effect 的最小链路、取消与重启恢复；
- Artifact 索引、执行证据和基础审计；
- Conversation / Activity / Collaboration 三层视图的最小版本；
- Agent / Worker 过程会话默认折叠、按任务展开、发送者过滤与全局/单任务显示偏好；
- 消息、SessionRef 与 Report 的关联；首版可只实现一个 DSH 内部子 Agent 场景；
- 用户明确“记住这个”时的单条 Memory 保存、查看和删除；首版不自动归纳全部历史会话；
- 完整 DSH Loom Plugin 最小版本：主动出站注册、一次性配对、心跳、Assignment、SessionRef、事件、ArtifactRef 和本机 Grant；
- MCP 仅用于需要的工具通道，不代替 Node 协议；不强制装 Rust Agent；
- Rust Concierge / Types workspace 与 TypeScript DSH Plugin 的版本化协议验证；
- Vue 3 响应式界面，同一 Ticket 在桌面与手机浏览器可查看过程、收起会话和完成一次非敏感审批。

**本阶段暂缓**：多 Host 调度和动态资源分配；通用 Model Registry 与模型自动放置；跨 Worker 全量 Transcript 汇聚；复杂任务 DAG、主动工作和跨会话自动习惯归纳；从会话自动生成 Skill、自主执行 Skill；任意行业生成 Pipeline。

**场景验收**：

| 场景 | 通过条件 |
| --- | --- |
| Rust ↔ DSH 协议 | Rust Concierge 向配对节点签发任务与 Lease，TypeScript Plugin 承担完整本地 Node 语义；任一方升级、断线或崩溃不产生伪造状态 |
| 移动 Web 基线 | iOS 与 Android 浏览器可进入同一 Ticket、查看产物和展开允许的过程；锁屏、断网后刷新仍对应原 Ticket，不承诺后台仍在执行 |
| 编程任务 | 在示例仓库完成一个小改动，展示变更与验证结果，不访问未授权目录 |
| 资料处理任务 | 读取授权资料并生成独立 Artifact，不覆盖原文件，结果可追溯 |
| 中心重启 | 运行中和已完成任务均能恢复；外部失败不被伪造成成功 |
| 取消任务 | 用户停止意图被持久保存，不被自动恢复覆盖 |
| 多 Agent 小任务 | 主 Agent 委派一个子 Agent；默认只显示关键阶段，展开后能看到委派、回复和结论的关联 |
| 主动注册 | 插件使用一次性配对码 / 预注册证书主动连接；中心完成身份挑战，未批准节点不能执行 Assignment，撤销后不能继续领取 |
| DSH 接入能力 | 真实验证任务提交、取消、运行状态、失败和重新打开宿主 Session；复用宿主日志和凭据机制，不私造不可恢复事件或手写 Profile |
| 显示偏好 | 全局折叠、单任务展开及再次折叠均生效，不改变 Task、Report 和 Artifact 数据 |
| 敏感过程 | 展开记录不暴露测试 Secret 或未授权文件内容；权限边界不只依赖 UI |
| 审计保留 | 隐藏过程后，任务授权、关键决定、结果和待处理副作用仍可查询 |
| 显式记忆 | 用户说“记住默认用中文报告”后可查看、修改和删除该 Memory；它不改变项目访问权限 |
| 记忆隔离 | 项目级偏好不在另一个项目自动生效；旧偏好不覆盖本次明确指令 |

**进入 M1 的证据**：通过 M0.5 闸门，至少两类真实任务在 Live LLM 与预算熔断保护下完成端到端运行，覆盖成功、失败、取消与重启，并完成真实移动端与首个 IM 入口的审批/恢复验证。先根据实测确认最小领域模型，再冻结 M1 Registry Schema。

### M1 — 真实项目与设备感知

**要证明什么**：系统理解项目在哪里、设备实际有什么能力，并能把能力结论用于规划；也能准确说明“不支持”和“尚未知道”。

**本阶段包含**：

- Project Registry：Canonical Remote、Working Tree、Generated Workspace 和 Credential Location 分离；
- 本地修改探测、只读内容映射、ProjectRef 与 Assignment 连接；
- Host / Worker / Harness 注册和心跳；
- 硬件、服务、模型、运行时和队列事实采集，扩展至 Linux / Windows，不再仅限 macOS；
- “用户声明 / Host 自报 / Controller 实测 / 当前未知”的来源标记；
- Capability Probe 与能力不可用原因；
- Concierge 只读规划层接入真实 Inventory，根据项目与设备事实生成带选点理由的待确认 Ticket / Plan 草案，不因规划自动产 Grant；
- Activity / Fleet 只读视图；
- 能力检测的时间与缓存状态，避免把旧库存当当前事实。

**本阶段暂缓**：自动跨机执行；自动安装模型、Clone 仓库或下载权重；将远程服务作为默认能力补齐方式；根据单个图像生成演示推断通用媒体能力。

**场景验收**：

| 场景 | 通过条件 |
| --- | --- |
| Git 项目 | 说明权威远端、实际工作树和未提交修改；只读任务不改仓库、不自动 Clone |
| 普通资料目录 | 能注册非 Git 项目，路径不被误当成全局 Artifact URI |
| 权限不足 | 能发现项目引用但拒绝读取；发现资源不自动产生 Grant |
| 本地图像能力问询 | 列出必要运行时、模型和硬件的实测状态；不能运行则明确回答不能、缺失什么 |
| 最小图像 Smoke Test | 只在环境满足且用户授权时执行一次小尺寸生成；证明可用性，不要求固定模型或专用 GPU |
| 无 GPU 设备 | 不把图像生成不可用等同整个 Host 不可用；仍列出其他能力 |
| 无本地模型 | 不假称存在模型，不自动外发或下载；提供排队、安装或经授权使用已有服务等选项 |
| Host 离线 | 显示离线及最后探测时间，不把缓存状态写成在线实测 |
| 工作负载变化 | 忙碌、显存不足或服务异常能与“从未安装”区分 |
| 库存到 Placement | 根据一次简单任务解释为什么选某 Host；没有合适 Host 时等待或询问 |

**进入 M2 的证据**：能力矩阵由实际探测产生，并覆盖能力存在、缺失、离线、无权限和状态过期五类情况；至少一个不具备图像能力的测试环境也得到正确、可操作的回答。

### M2 — 双机可靠交接

**要证明什么**：第二台可信计算机不是 Fleet 页面上的装饰；任务能在两个 Host 之间受控交接，失败时不产生虚假交付或重复副作用。

**本阶段包含**：

- 确定性 Resource Scheduler 与 Placement；
- Assignment / Attempt、Lease、心跳和 fencing；
- 任务级输入简报与 ArtifactRef；
- Host 间受控 Artifact 传输，大文件不经过 Router；
- 跨机 Structured Report、Effect Ledger 与真实 `/nodes/effects/reconcile` 双向对账协议，替代当前 `501` 占位，处理 Host 崩溃后的 Unknown Outcome；
- 远程安全组网与多端认证基线：TLS/mTLS 或受控私网 + HTTPS；分设备可独立吊销的会话令牌、有效期/轮换与敏感审批近期强确认；
- Concierge → Client 的轻量 SSE 事件流，SQLite + Artifacts 备份/迁移校验、过期临时表与 Artifact 配额清理以及诊断版 `loom doctor`；
- 无可用设备的排队、替代建议和显式重调度；
- Collaboration 视图增加 Host / Worker / Assignment 关联与跨机过程追踪；
- Package Manifest、内容寻址包 Store、OS / arch / Harness 版本兼容检查；
- 选择性 Rollout：管理机批准包版本，选择部分 Host，本机独立安装 Grant、健康检查与回滚；
- Bare Agent、DSH Loom Plugin 与其他官方 Adapter 的安装和启停，分别声明宿主兼容版本；
- 新机器可选手动安装，或通过**独立授权的 Ansible / SSH Bootstrap**引导；安装后仍需主动注册和配对；
- 已有节点可通过自身通道后续升级；Bootstrap 不自动获得后续项目 / 模型 / 外发权限；
- 跨平台优先锁定 **macOS + Linux** 双物理机闭环与 CI 协议一致性套件；Windows Host 在双机稳定后独立验证；
- Host 包按 OS / arch 独立构建、签名和回滚，平台服务、凭据库与目录权限走本机适配层。

**本阶段暂缓**：无中心任务争抢；任意 Session 无损迁移；通用 exactly-once 承诺；多机动态任务 DAG 的所有优化；任意第三方插件、全网自动更新、跨不受信网络部署；直接同步本机安装目录、Harness Profile、凭据和私有模型。

**场景验收**：

| 场景 | 通过条件 |
| --- | --- |
| 编程与分析交接 | Host A 读取项目并生成简报，Host B 返回分析 Artifact；双方只获得所需最小输入 |
| 纯文档流水线 | 跨机摘要、校对和产物保存可追踪，不依赖 GPU 或媒体模型 |
| 可选媒体流水线 | 仅在已有授权图像环境时附加验证，不是 M2 必要条件 |
| Host 离线 | 原 Ticket 保留；未执行、执行失败和结果未知分别表达 |
| 重复回调 | 同一 Report / Effect 重复投递不重复提交副作用 |
| Lease 过期 | 旧 Host 后续执行结果不会被接受为当前权威结果 |
| 结果未知 | 进入对账或询问，不盲目重跑、不宣称成功 |
| 过程追踪 | 用户能按 Ticket 展开两个 Worker 的交接消息、Shared Brief、Assignment 和 Artifact 关系 |
| Host 侧原文不可用 | 中心显示摘要和可见性缺口，不伪造完整 Transcript |
| 选择性安装 | 已批准包仅部署到选中的测试 Host；未选中设备不改变安装状态，逐机校验签名与摘要 |
| 平台不兼容 | 缺少对应 OS / arch / Harness 版本的设备明确跳过，不复制不兼容目录或伪报全部成功 |
| 本机安装权限 | 管理端不单方面获得新目录、模型、外发或宿主管理员权限；逐目标批准并保留 Secret 在本机 Broker |
| 安装失败回滚 | 健康检查失败时回到上一可用版本；断线时安装结果进入 Unknown 并对账 |
| 配置与 Skill | 可单独选择性分发不涉敏配置 / Skill 包；保存和安装仍不授予执行或自动运行权 |
| 免密 Bootstrap | 只使用已批准 Inventory / 凭据引用，执行固定安装任务并记录逐机结果 |
| 注册与安装分离 | 安装成功的节点仍需出站注册和一次性配对；伪造或撤销身份不能领取 Assignment |
| 最小安装权限 | 优先用户级安装；sudo、系统服务、防火墙修改、重启分别明确授权；SSH Key 不进入模型上下文 |
| 无凭据机器 | 不暗中扫描或猜测登录；可提示手动安装或单独配置明确 Bootstrap 授权 |
| Rust 跨平台 | 分别安装并运行平台矩阵签名 Host 包，验证路径、进程、服务、凭据库与恢复；编译成功不是支持证据 |
| DSH 节点无重复 Agent | 已有 DSH 的主机只安装并配对 DSH Loom Plugin，不强制再安装 Rust Host Agent |

**进入 M3 的证据**：至少两类不同载荷任务完成双机测试，并完成断线、重连、过期租约、重复回调和未知结果故障注入。选择性安装必须通过官方 Host Agent / Adapter 包在部分目标上的部署、失败回滚和权限测试；在 macOS 之外至少通过一类 Linux 或 Windows Host 验证，另一个桌面系统保留为明确后续项。跨机成功、编译成功或安装演示本身不足以通过。

### M3 — 通用 Pipeline 与模型治理

**要证明什么**：用户能组合适合自己的多阶段任务；私有模型、输入和产物始终受权限与位置约束。

**本阶段包含**：通用 Stage / Dependency / Artifact Lineage；Model Registry 的 Register / Approve / Place / Invoke / Retire 最小生命周期；Host 侧 Secret Broker 与模型/凭据引用；`local-only`、`no-copy` 和外发批准；修改输入后只重跑受影响阶段；Pipeline 模板与自定义组合；游戏资产、文档研究、代码分析等作为可插拔模板。

**本阶段暂缓**：自动寻找、下载和复制所有缺失模型；默认把任务发给公共服务；为不同任务类型复制任务与权限系统；以单一行业案例代替全套验收。

**场景验收**：

| 场景类别 | 代表性场景 | 共同通过条件 |
| --- | --- | --- |
| 科研与文档 | 项目资料检索 → 摘要 → 报告 → 引用核对 | 引用可回查，失败阶段可单独重试 |
| 编程 | 需求简报 → 独立 Worktree 修改 → 测试 → Review Artifact | 不覆盖本地修改，凭据不进入上下文 |
| 知识整理 | 多目录资料 → 去重组稿 → 版本化输出 | 权限隔离、输入与输出版本清晰 |
| 私有模型文本 | 授权本地模型 → 私有文档摘要 | 私有内容不被发送或记录到未授权位置 |
| 可选图像生成 | 本地文案生成 → 已授权图像运行时 → 版本化候选图 | 仅在环境支持时运行；谱系包含模型 Revision、参数与位置 |
| 不支持的能力 | 请求缺少的模型、图像生成或工具能力 | 明确缺口，安全替换或保持排队，不假称完成 |
| 局部修改 | 改变中间输入，仅重跑受影响后代阶段 | 未受影响 Artifact 保持身份与版本关系 |
| 权限撤销 | 运行中撤销模型、目录或外发 Grant | 新执行停止，旧 Lease 失效，未授权写入被拒绝 |

**通过标准**：至少三个不同任务类别使用同一套 Ticket / Grant / Assignment / Artifact 核心完成；额外类别专用代码只存在于 Adapter 或模板层。游戏资产只是可选回归测试。

### M4 — 多 Worker、多 Harness、多端与会话检查器

**要证明什么**：同机或跨机的多个 Worker、不同 Harness 能协作，桌面与移动端能访问同一任务脉络，但不因共享 UI、设备或模型而共享权限、记忆和全部过程。

**本阶段包含**：

- 同机公司 / 个人 Worker 身份、目录、记忆与默认 Placement 隔离；
- DSH 之外的第二类 Harness Adapter，优先复用 Native API / MCP；专用 Runtime Plugin 独立声明宿主兼容版本；
- ConversationSegment / MessageRef 的适配、分页、搜索和按权限导出；
- Worker 内部会话、Worker 间消息和用户可见摘要分别设置展示策略；
- Harness 无法提供完整过程时明确展示记录完整度；
- 任务级与多 Worker / 多 Harness 级成本、设备、时间和通知预算；单任务基础 Token/费用上限与熔断已在 M0.5 前置；
- Tauri 桌面壳真实安装、升级与最小本机操作，保留纯 Web 客户端；
- iOS / Android Web / PWA 会话恢复、SSE 更新、任务追踪、Artifact 查看、审批与通知入口；
- 仅在 PWA + IM 明确无法满足通知、系统强认证或后台需求时再评估 Tauri Mobile / 薄原生壳；
- 身份认证后的多客户端连接恢复、受限权限、实时断线提示，移动端无需保持连接才能恢复任务视图。

**场景验收**：

- 两类 Harness 完成同一协议下的委派和交付，统一 Ticket 不强迫统一内部 Session；不为每个 Harness 重复控制面；
- 用户能展开两个 Harness 的协作链，也能回到无过程消息干扰的主对话；
- 搜索、复制、导出和引用过程消息同样经过权限检查；
- 公司 / 个人 Worker 不互相读取目录、凭据和长期记忆；
- Adapter 不支持完整 Transcript 时 UI 明示可见性缺口；
- 大量过程消息下主聊天仍可用，按需加载不阻塞任务状态读取；
- macOS、Linux、Windows 桌面 Host 均完成安装、后台运行、凭据与恢复测试；至少一个桌面平台验证 Tauri 壳；
- 同一 Ticket 在桌面、一台 iOS 和一台 Android 真实设备上保持身份、任务状态和交流记录一致；
- 用户只能看到其权限范围内容；敏感操作有明确摘要和显式、近期设备确认，常用手机登录不产生无限授权；
- 手机锁屏、杀进程、网络变化后桌面 Host 不受影响；移动客户端恢复展示权威状态，不冒充持续在线 Host；
- Web、桌面壳和移动壳前端版本兼容；旧客户端不误读新协议，部分客户端断线不影响其他设备；
- Tauri Mobile / 原生壳只有在设备通知、认证、后台限制和权限用例验证后才标为支持，否则交付 PWA 并明确缺口。

### M5 — 习惯学习、Skill 建议与受控自主性

**要证明什么**：Loom 能从使用中提出真正有用的 Memory / Skill 建议；长期记忆和主动工作改善体验，但不覆盖新指令、不扩大权限，也不以高频消息或建议制造价值感。

当前仅有来源可查的人工偏好审阅、候选文字纠正、接受/拒绝/撤回和受限 Skill 回放等局部原型。真实沟通中的自动观察、有效抽象、候选作用域调整、冲突处理、批量历史整理、自然语言偏好质量和通用 Skill 归纳仍未验证，不能据此标记 M5 或 N3 完成。现有边界与复跑入口见 [tests/observations/README.md](tests/observations/README.md) 和 [tests/skills/README.md](tests/skills/README.md)。

**本阶段包含**：

- Concierge 路由记忆、Worker 私有工作记忆、Task Working Memory 与 Shared Brief；
- 记忆筛选、替代、归档、预览纠错与恢复；
- 轻量 HabitObservation：只记录经规则筛选的重复选择、明确反馈和成功工作流摘要；
- MemoryCandidate：从重复偏好形成可编辑建议，说明来源、出现次数、适用范围和最近观察时间；
- SkillCandidate：从多次同类会话归纳名称、适用条件、输入、步骤、验证和产物，支持预览与编辑；
- 手动“总结这段会话为 Skill / Memory”和受控批量历史整理；
- 候选接受、拒绝、稍后处理、暂停建议、不再建议、撤销及派生内容清理；
- 保存 Skill 后的样例回放、版本和验证状态；
- 主动观察和 Speculative Work 的明确规则；
- 用户默认显示偏好与长期通知规则的持久化。

**本阶段暂缓**：未经确认把所有历史会话写入长期 Memory；因技能来自多次成功会话就无人值守运行；自动跨项目、跨用户分享学习结果；未经审核把工具参数、私有路径、Secret 或完整会话复制进 Skill。

**场景验收**：

| 场景 | 通过条件 |
| --- | --- |
| 重复沟通偏好 | 多次选择中文简报后提出带依据的 Memory 建议；用户编辑作用域后保存，其他项目不受影响 |
| 重复操作习惯 | 多次选择同一 Worker / 交付格式后仅形成候选，不自动变成 Placement Grant |
| 重复工作流 | 多次类似报告整理后生成 Skill 草案，包含输入、步骤、验证和 Artifact，而非聊天摘要 |
| 手动提炼 | 用户选中一段会话要求生成 Skill / Memory，可分别保存并检查 |
| 拒绝与纠错 | 拒绝后不马上用相同内容打扰；“不再建议”长期生效且能撤销 |
| 敏感内容 | 会话含测试 Secret、私有模型或未授权资料时，候选不得复制这些内容 |
| 权限边界 | 保存或执行 Skill 不自动获得目录、模型、外发或长期无人值守权限 |
| 回放验证 | 已保存 Skill 在样例任务中通过预期检查；失败标为未验证 |
| 指令冲突 | 新明确指令优先于旧习惯；冲突时询问，不静默覆盖 |
| 记忆性能 | 不调用冷记忆时不占用当前上下文，大量候选不阻塞正常对话 |
| 主动工作 | Speculative Work 遵守 Grant，敏感副作用仍需确认 |
| 展示偏好 | 会话折叠不被误解为删除记忆、撤销授权或停止习惯建议 |

**通过标准**：使用人工构造的重复会话和至少一类真实使用记录评估建议：候选须来源可查、内容可编辑、拒绝可尊重、作用域不混淆。只生成一份 Skill 文档不足以通过，还必须通过权限、隐私、回放和冲突测试。

### M6 — 开放协议与生态验证

**要证明什么**：外部实现可以接入，而不是只有 Loom 自己的内置组件能理解协议。

**本阶段包含**：

- 开源核心协调器、Host Agent、协议与默认 UI；
- 版本化 Resource / Project / Model / Grant / Artifact / Conversation / Memory / Skill Schema；
- Harness SDK 与 Source / Channel SDK，吸收首个真实 IM 垂直切片中已验证的来源身份、事件恢复和回复契约，不预先把单一平台 API 固定为通用协议；
- 用户规则、能力、设备定义、显示偏好，以及经用户审核并脱敏的 Memory / Skill 导入导出；
- 第三方 Adapter 的兼容性与安全测试套件。

**通过标准**：至少一个独立实现的 Adapter 根据公开文档通过协议、权限、故障和消息可见性测试；导入配置、Memory 或 Skill 不会隐式授予资源访问权或自动执行权。

## 4. 跨里程碑的北极星验收

### N1：本地资源可用性报告

用户问：“我的本地环境现在能做什么？能否本地支持图片生成？”系统应按设备和任务类型列出：

- 已安装、已实测、仅自报和当前未知的信息；
- 硬件、运行时、模型、工具、服务和负载；
- 项目位置、保存形式及访问权限；
- 若不支持图像生成，缺的是模型、运行时、硬件、授权还是可用资源；
- 用户可选择的下一步：补充环境、指定已有 Host、授权其他服务、缩小任务或等待。

该场景不要求最终回答“可以”。**准确回答“不能”和“还不知道”，同样是核心产品能力。**

### N2：用户自定义的跨机成果

用户提出一个符合自己设备和项目情况的目标，Loom 能证明：

1. 知道输入在哪里、是什么保存形式，并获得恰当授权；
2. 选择执行环境的理由来自真实资源事实；
3. Agent / Worker 协作默认不干扰主对话，需要时可展开检查；
4. 没有共享不必要的完整 Transcript、凭据和私有资料；
5. 产物能追溯到输入、执行者、模型或工具、版本和保存位置；
6. 局部修改只重跑相关阶段；
7. 离线、重连、重复回调和不确定结果不会造成虚假交付或重复副作用。

游戏资产可以成为这个验收的一个实例，但不是所有用户的必答卷。

### N3：从真实使用形成可复用经验

用户多次完成同类任务后，系统可以提出：“我注意到你通常这样处理，要保存为这个项目的工作流吗？”用户可以检查来源会话摘要，删去不应保留的信息，修改适用范围，再保存为项目级 Skill；稳定沟通偏好则保存为 Memory。之后的同类任务可以引用它，但每次资源访问和副作用仍正常申请授权。用户拒绝、纠错或撤回后，系统能够停止旧建议使用。

## 5. 多场景测试矩阵

每个里程碑按适用能力选择测试项；“不适用”必须给出环境或权限理由，不能直接跳过记录。

| 测试维度 | 最低覆盖要求 |
| --- | --- |
| 任务类别 | 编程、资料处理、知识整理、至少一个用户自己的高频任务 |
| 可选专项能力 | 文本模型、图像、其他媒体或专用工具按实际库存加入，不强制拥有 |
| 成功路径 | 新建任务、重复任务、局部重跑、结果再次读取 |
| 资源状态 | 无设备、单设备、多设备、忙碌、离线、恢复、状态过期 |
| 能力状态 | 已实测可用、未安装、版本不兼容、无权限、当前未知 |
| 项目形态 | Git 工作树、含未提交修改仓库、非 Git 资料目录、独立 Worktree |
| 故障 | 中心重启、Host 重启、Worker 崩溃、网络中断、Lease 过期、重复回调、Unknown Outcome |
| 权限 | 只读、写入批准、撤销、跨项目隔离、跨 Worker 隔离、Secret 泄漏检查 |
| 会话可见性 | 默认折叠、全局展开、单任务覆盖、按 Worker 过滤、分页/检索、导出、原文不可用 |
| 习惯学习 | 显式记住、重复偏好建议、Skill 提炼、来源预览、接受/编辑/拒绝、撤回、作用域隔离 |
| 学习安全 | Secret 过滤、跨项目误用、新旧指令冲突、无永久授权推断、Skill 未验证、回放失败 |
| 交付 | Artifact 哈希与位置、输入谱系、验证证据、未完成与失败说明 |
| 平台与设备 | macOS / Linux / Windows Host；桌面 Web、Tauri 壳；iOS / Android Web / PWA；每个已宣称 Target 单独验证 |
| 移动边界 | 锁屏、杀进程、网络切换、通知点击、过期认证、敏感审批；移动离线不中断桌面 Host，不冒充长期 Worker |
| 跨端兼容 | 任务与消息同步、协议版本协商、旧客户端行为、设备撤销、部分客户端断线、跨端权限一致性 |
| 真实使用 | 不只跑固定脚本；让用户完成自己的目标，并记录误导回答、额外确认和恢复成本 |

每次里程碑验收应保存场景清单、环境快照、实际结果和失败记录。测试拓扑、确定性 / Replay / Live LLM 模式、硬断言与 Token 预算详见 [testing.md](testing.md)。测试文档定义实现与触发方案，里程碑产品范围仍以本 Roadmap 为准。下一轮范围由证据调整，而不是仅按章节顺序自动推进。

## 6. 尚未决定的问题

这些是实现时会用原型和测试回答的问题，不提前伪装成既定事实：

- Concierge、中心存储与首个 Host Agent 的进程边界；
- 中心保存多少消息原文，多少内容仅以 Host 侧 MessageRef 引用；
- DSH 子 Agent 消息与外部 Assignment 消息的最小统一 Schema；
- 哪些行为属于“用户可见关键协作”，如何减少无意义过程通知；
- 能力探测的缓存时长、健康检查和用户主动刷新机制；
- 哪些远程服务可以成为一等执行环境，以及对应费用和外发批准模型；
- Artifact 内容寻址、跨机传输和重跑缓存的具体实现；
- Tauri Mobile 是否能满足实际通知与系统认证需求，还是应保留 PWA / 采用薄原生壳；
- 各桌面 OS 支持的后台服务方式、自动更新签名与系统凭据库实现；
- 移动离线访问的最小只读缓存，以及如何过期、加密与撤销，不把本地副本当权威状态；
- 多少次、多大一致性才形成习惯建议，以及如何对不同建议类型减少打扰；
- 原始会话与 HabitObservation / Candidate 的默认保留期限，以及删除证据后来源如何呈现；
- Slack 真实部署的 TLS 回调、凭据托管、Principal 映射运维和审批通知是否满足日常使用；
- 远程安全组网默认推荐方式，以及多设备会话令牌的轮换、过期与单端吊销协议；
- 只读 Planner 在真实 Live 模型下的目标拆解质量、缺能力澄清和人工修改成本；
- 长期运行下 SQLite + Artifacts 的备份迁移格式、过期临时表/冷 Artifact 保留配额与不破坏审计链的归档策略；
- 后续 DSH 版本的能力协商矩阵，以及哪些公开接口变化需要调整语义版本范围。

## 7. 近期完成定义

Roadmap 的近期成功标准不是 Agent 数量、设备数量或是否做出了游戏图片，而是用户能自然地说：

> 它知道我的项目在哪里、我的环境实际能做什么；不能做的会如实告诉我。我只交代目标，平时只看关键进展，需要时又能看清 Agent 是怎么协作的。它会记住我确认过的习惯，把值得复用的流程建议成 Skill，最后得到可验证的结果。
