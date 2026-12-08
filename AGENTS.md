# AGENTS.md

本文件只提供 Loom 的开发约束和事实来源导航。它不是架构协议、测试场景全集或历史变更日志；不要把每轮上下文都放在这里。

## 1. 先确定范围，再读事实来源

1. 先明确本轮要交付的最小功能及受影响模块，不顺带扩展平台、Harness、Pipeline 或 Registry。
2. 阅读相关代码、Manifest、邻近测试和本表的专项文档；不需每次通读所有设计与历史证据。
3. 产品目的、领域语义和里程碑分别见 `vision.md`、`architecture.md`、`roadmap.md`。不确定某约束是否仍有效时，以当前实现、正式协议和专项契约为准。
4. 当前完成度和未验证能力见 `docs/IMPLEMENTATION_STATUS.md`、`BASELINE.md`、`MEMORY.md`。局部 PASS、编译成功、单机验证均不代表 M0 或 M1–M6 整体完成。
5. 涉及 DSH 时先用 `dsh-doc` Skill 核对当前安装版本的真实接口，不凭本项目旧文档猜测宿主 API。

### 文档单一职责

| 文件 | 负责内容 |
| --- | --- |
| `vision.md` | 用户、产品目标、体验原则和非目标 |
| `architecture.md` | 组件、协议、权限、恢复、存储、接口和安装的正式契约 |
| `roadmap.md` | 里程碑范围、实施顺序与验收缺口 |
| `docs/M0_5_GATE_PLAN.md` | M0.5 去 Fixture 真实可用闸门与并行工程治理的波次执行计划及放行清单 |
| `docs/architecture/README.md` | 架构图的语义和维护方式，不是执行证据 |
| `docs/DETERMINISTIC_BASELINE.md` | Rust 权威下单机确定性基准及其边界 |
| `docs/BARE_PACKAGE.md` | 当前 Bare Host 原生打包候选的本机验证 |
| `testing.md` | 测试分层、实际入口、场景选择、Fixture、成本与发布验收策略 |
| `tests/runner/README.md` | Local Node 的注册、准入、回执、取消、恢复、所有权和故障测试 |
| `tests/browser/README.md` | 浏览器、PWA、离线、Artifact 与交互验收 |
| `tests/sources/README.md` | Source 入站历史、显式授权、审批及任务关联 |
| `tests/harness/*.md` | DSH 生命周期、代码任务、敏感读取、委派、模型与插件等专项契约 |
| `tests/observations/README.md` | Memory 与观察候选的来源、审阅、编辑和撤回边界 |
| `tests/pipeline/README.md`、`tests/direct/README.md` | 受限文档流程、直接交接与父谱系验证 |
| `tests/models/README.md`、`tests/model-inventory/README.md` | 模型描述、放置、调用和库存观察的受限能力及验证 |
| `tests/install/README.md`、`tests/projects/README.md` | 合成安装计划、包清单与本机项目观察 |

修改语义时更新对应的正式文档和专项测试说明；当前完成度更新状态文档。不要把同一实现细节、验证证据和限制复制到多个入口。新文档先定义单一职责，再加入必要导航。

## 2. 技术选择与系统边界

- **Rust**：Concierge、权威任务状态、Registry、Policy、Lease、持久化，以及 Bare Host Agent。
- **Vue 3 + TypeScript**：共享 Web / PWA；**Tauri** 是桌面壳方向，移动先采用 PWA。
- **DSH Loom Plugin（TypeScript / JavaScript）**：首个原生 Local Node，位于 `plugins/dsh-loom`，通过版本化协议主动注册。其他 Harness 使用各自的原生插件或 API / MCP / CLI 接入，不以假 Adapter 宣称支持。
- Rust 负责协议、领域逻辑和平台适配分层；跨语言只共享版本化协议，不共享数据库或私有 FFI ABI。
- 首个开发基线是 macOS 单机闭环，不代表 Linux、Windows 或物理移动设备已验证。手机首版是 Client，不是 Always-on Host。

```text
Vue / PWA / Tauri Client
              │ authenticated versioned Client API
              ▼
Rust Concierge（Ticket / Grant / Lease / Registry / Artifact / Audit）
              ▲ outbound authenticated registration + assignment / lease
              │
       ┌──────┴────────────┐
DSH Loom Plugin        Bare Rust Host Agent
已有 DSH 的 Host        无 DSH 的桌面 / Linux
       └──────┴────────────┘
       API / MCP / CLI / Python Runtime Connector
```

除用户明确要求重新设计外，保留以下事实区别：

```text
Agent ≠ Host                         Worker ≠ Agent
Project ≠ Chat                       Discovery ≠ Permission
Capability ≠ Grant                   Assignment ≠ Ticket
Delivered ≠ Read                     Unknown Outcome ≠ Failed
Collapsed Transcript ≠ Deleted Transcript
Visible Transcript ≠ Authorized Resource Access
Observed Habit ≠ Confirmed Preference
Saved Skill ≠ Standing Grant         Mobile Client ≠ Always-on Host
Device Reachable ≠ Device Trusted    Built ≠ Installed ≠ Activated ≠ Registered ≠ Granted
```

### 权限、状态与数据

- Concierge 是 Ticket、Grant、Lease、调度和恢复的权威。节点注册和自报能力不产生 Grant；节点按需声明身份、安装和工作范围，中心不能靠自动发现替代 Policy。
- Grant 与 Lease 分离并版本化。执行、重放、Artifact、Report 和 Effect 必须保持原 Assignment 的权限与物理范围；撤权后旧凭据或缓存不能复活权限。
- 副作用采用 **at-least-once + 对账**，不承诺无证据的 exactly-once。ACK 不是完成；取消请求、取消确认与 Unknown Effect 分开；重试不得擅自重做未知副作用。
- 重放保留原请求、身份、关联与时间事实。接收状态必须按协议验证，不能只看 HTTP 200；普通回执缓存与停止、撤权和对账路径分开。
- 公开重试仅限正式契约允许的失败状态，不改变原授权或物理范围。等待审批的任务不能使用普通重试绕过人工决定。
- 数据迁移保持增量、事务性和旧数据可读。业务写入与所属审计应原子提交；旧 Grant、Ticket、Artifact、Effect、谱系与审计不能因重放、升级或补证而被偷偷改写。
- Artifact 按真实字节、hash、所有者、来源和谱系校验。公开 DTO 使用专门投影，不能回显私有 SQL 字段、prompt、凭据、tool 参数或 transcript；看到内容不等于获得新资源权限。
- Source 历史和冻结 Spec 不是持续执行授权。自然语言、历史链接或客户端自报验证都不能代替显式授权、审批与真实 Worker 执行。
- 默认过程折叠，结构化 Report 才表示状态。展开、搜索、复制、导出也要检查权限；缺失能力明确降级，不伪造 Transcript 或成功状态。
- 用户明确说的记忆才可保存；自动观察先成为可审阅、可撤回的 Candidate。Skill 必须按契约回放验证，保存不产生长期执行 Grant。
- Priority、设备可达性、Node / Worker 在线状态及模型目录都是各自领域的事实，不是新授权，也不能混为实际硬件可用性或执行资格。
- Secret、私钥、私有模型权重和完整会话不写入 Prompt、普通日志或全局配置；使用宿主支持的 Credential Store / 本机 Broker。

### 节点安装与 DSH 插件

- 首次配对需要明确信任。安装后仍需主动注册、配对、有效 Grant 与 Assignment；不复制另一个 Profile 的凭据、身份、私有数据或权限。
- 可用有明确运维授权的 SSH / Ansible / MDM 做固定、可审计的 Bootstrap；它不是模型临时拼 Shell 的授权，也不暗中扫描或猜测登录。
- 优先复用 DSH 真实 Agent、Session、插件配置和 Client Slot 能力。插件缓存不是唯一事实，不追加宿主无法恢复的私有 Session Event。
- 配置使用正式 manifest、Config Editor / `cordis.patch.yml` 和安装接口，不猜包路径，不直接改用户正在使用的 Profile。插件更新不能成为未签名或未授权的静默副作用。
- DSH 的 Host 行为需要其专项测试证明，Rust / Vue 测试不能代替；vendored 客户端和共享 Node 客户端也要分别检查，不能假定修改主包会自动覆盖副本。
- 委派、源码编辑、敏感读取等详细停止、撤权、来源证明边界见各自 `tests/harness/*.md` 和 `architecture.md`，修改时先读该专项，不用此索引重新解释协议。

### Rust / Vue 实现

- 持久化采用适合单用户的事务化存储，中心保持单写者。新增表和字段必须先明确所有权、迁移、旧数据保留与公开投影。
- 外部 Connector 明确支持的操作和平台依赖；文件、进程、凭据目录 ACL 分别适配 OS，不假定 POSIX 与 Windows 相同。
- Vue 只消费版本化 API。人工绑定、撤权、重试和审批不得在多个 Node、Installation、Grant 或 Worker 间自动挑选“看起来可用”的替代者。
- 同一 Node ID 的多个 Installation 必须按完整身份区分和选择；历史 Worker、root、在线状态不能用于隐式换绑或获得权限。
- 网络读取失败保留旧快照的真实含义，401、403 和网络错误分别处理。客户端断连不等于 Host 离线、任务停止或本次写入未达中心。
- 迟到的异步响应不能污染当前 Ticket、Project 或表单。旧快照不能冒充最新权限或最新同步状态。
- 移动端窄视口模拟只是桌面浏览器验证；真手机需单独验证锁屏、杀进程、网络切换、过期认证与推送不可用。手机退出不停止桌面任务。

## 3. 开发与验证规则

### 每轮实现

1. 先列出本轮代码改动及最小验证集，保持范围稳定。发现旁支问题时记录，除非它直接阻断本轮正确性，不扩大实现和验证范围。
2. 先读再改，保留现有契约和用户工作区改动。没有明确要求不创建 commit 或 push，也不动无关的生产 Profile、凭据、远端机器或私有项目。
3. 修改协议、权限、路由和宿主适配时，添加相应成功与失败断言。不能删旧用例、换有利 prompt、降低标准或用 Replay 冒充 Live 使测试通过。
4. 测试只使用隔离、测试所有的目录、数据库、端口和 Profile；区分真实实现、Stub、loopback、逻辑 Node、真实 DSH 与物理设备。
5. 新功能如实报告能力缺口和失败状态。不得把 UI 可点击、文档存在、安装完成或 HTTP 200 当作端到端任务成功。

### 测试分层与选择

E2E 验证真实跨组件链路和发布环境，**不是每次局部修改都完整执行的历史回归集合**。先运行最便宜的失败定位测试，再选择必要集成；细节由 `testing.md` 和受影响模块的专项 README 定义。

| 本轮改动 | 默认验证 |
| --- | --- |
| 纯函数、组件、配置解析、DTO、领域状态机 | 对应单元 / 契约测试、类型检查及关键负例 |
| Manifest、模块导出、打包内容 | 对应包测试和非安装 preflight；不因仅改导出而跑所有 Host E2E |
| 跨组件接口或共享权限 / 恢复路径 | 受影响的协议与集成回归，保留相关负例和重放检查 |
| DSH 注册、启动、Session、实际工具行为 | 对应隔离 DSH 生命周期场景，而非无关模型、源码或浏览器长链 |
| Vue 用户交互 | 组件测试与受影响浏览器场景；纯逻辑变化无需完整浏览器矩阵 |
| 版本候选、发布物、共享安装基础设施 | 完整 E2E 与目标平台矩阵；逐项记录未执行环境 |
| Live 模型语义或模型行为验收 | 显式启用的 Live 场景、预算和证据，不作为普通改动默认前置 |

- 实际命令以当前 Manifest、`testing.md` 和专项 README 为准。没有统一组合入口时如实说明，不臆造 `verify:*` 脚本。
- E2E 失败时先定位并重跑负责该行为的定向用例，稳定后再跑必要的组合场景；不要每改一处都启动整个平台链。
- 不为缩短测试绕过权限、字节、身份、谱系或恢复断言。可先由单测覆盖详细分支，E2E 保留能证明生产路径使用同一逻辑的代表场景。
- 默认确定性 Worker / Replay 零 Token。真实计费模型单独启用并记录成本；设备、环境或凭据未执行写 `NOT RUN`，不得从历史证据推断本轮 PASS。
- 运行产生的临时证明和文件保存在测试自己的目录。历史修复计数、特定机器 PID、临时 proof 路径和完整过程只进入相应证据或状态文档，**不再写入本文件**。

### 文档与交付

- 设计决定写 `architecture.md`，产品承诺写 `vision.md`，里程碑范围写 `roadmap.md`；不要在本文件集中累积命令、完整测试描述或历史进度。
- 交付清楚区分已实现、已定向测试、已集成验证、已在目标平台验证和未验证。列出本轮实际执行的命令，未运行 E2E 就说明其留待后续。
- 文档检查相对链接、术语与过时状态。不要只同步局部测试数量却留下互相矛盾的当前能力描述。
- 交付前检查最终 diff，只审阅和提交本任务文件；保留其他会话和用户已有修改。

## 4. 里程碑入口

当前优先级与验收以 `roadmap.md` 为准，不把这里保留的 M0 初始切片描述误作最新进度。M0 核心是单机任务闭环与可控会话；移动端长期 Worker、多 Harness、自动学习和通用 Pipeline / 开放生态按既定里程碑实施。

首个开发切片仍是：Rust Concierge 最小 Ticket API → DSH 插件主动注册与配对 → 授权目录任务 → Session / Report / ArtifactRef → 恢复 → Vue 显示。已完成部分以当前状态文档和实际代码为准，不每次退回到初版重新验证整个平台。
