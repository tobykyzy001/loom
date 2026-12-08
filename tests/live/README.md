# Loom M0.5 A-5 Live acceptance入口

本目录只提供真实验收入口、preflight、证据 Schema 和人工场景记录模板。**当前 M0.5 A-5 为 NOT RUN**：这里没有实际 Live Provider、真实 Slack、iOS 或 Android PASS。离线 `tests/harness` Stub/Replay 证据、真实 DSH 上的固定 fixture、桌面 390px 均不转换成 A-5 Live/物理设备证据。

## 1. 默认 preflight（零 Provider/Slack/设备动作）

```bash
node tests/live/preflight.mjs
node --check tests/live/preflight.mjs
node --check tests/live/driver.mjs
node --check tests/live/lib/config.mjs
node --check tests/live/lib/live-host.mjs
node --check tests/live/lib/evidence.mjs
node --check tests/live/document-prerequisite.mjs
node --check tests/live/git-prerequisite.mjs
node --check tests/live/prerequisite-report.mjs
node --test tests/live/lib/evidence.test.mjs
node --test plugins/dsh-loom/test/ordinary-code-evidence.test.js
cargo test -p loom-concierge ordinary_code_evidence
```

普通资料读取还有一项**会启动隔离 DSH 但零 Provider 网络调用**的前置证明：

```bash
node tests/live/document-prerequisite.mjs
```

它使用测试自有 Profile/HOME/数据库/目录和 `fixtures/ordinary-provider`，经真实 SDK、安装版 `read` 工具和当前 `dsh-loom` 适配器产生普通 `tool/call`/`tool/result`，再由真实 Concierge 保存并下载 Artifact。Provider 只发起工具意图与固定普通 assistant 摘要，不执行 `loom_fixture_inspect`，也不自己读取源文件或制造 ToolResult。报告位于 `tests/live/results/document-prerequisite/result.json`，Schema 为 `loom.document-read-prerequisite.v1`；即使该单场景 PASS，也始终是 `a5_status=NOT_RUN`、`live_provider_calls=0`、`mode=offline_isolated_dsh`。`documentLineage` 只接受 `loom.read-evidence.v2`，不再用递归搜索旧 hash/path 字段的方式认可 v1、assistant 自述或客户端自报证明。

普通 Worktree 代码证据另有隔离前置，仍不启动真实 Live：

```bash
node tests/live/git-prerequisite.mjs
```

该 driver 在测试自己的 seed 上创建独立 detached Worktree，分别验证普通 `edit`、普通 `write`、真实测试失败、运行中取消和后续工具错误/Unknown。测试 Profile 关闭继承的 persistent PTY 同名工具，并通过正式 patch `insert` 组合 `dsh-bash-local`、`dsh-shell-env` 与一次性 `dsh-tool-bash`。适配器在 Agent 创建前核对显式 Grant root、clean Git、HEAD object bytes、tracked bounded target 和 objective 中唯一 allowlisted 测试命令；终态后再独立核对 status/staged area/final bytes、完整 unified diff 及真实进程退出。每个有确认源修改的 Attempt 产生 diff/test 两个 Artifact，取消不追加新测试执行。

报告位于 `tests/live/results/git-prerequisite/result.json`，Schema 为 `loom.git-worktree-prerequisite.v1`（`git-prerequisite.schema.json`）。公开 provenance 为 `loom.code-provenance.v2`，源 diff 由中央重新重建 baseline/final bytes；公开 DTO 不含 ToolCall arguments、绝对 Worktree 路径、raw test output 或 transcript。五个场景 PASS 也只证明零 Provider 网络的生产前置，`a5_status` 始终 `NOT_RUN`。旧 `LOOM_FIXTURE_CODE_TASK`/calc v1 与本路径无关。

默认写入 `tests/live/results/preflight/result.json`，并在 stdout 输出结构化摘要。`tests/live/results/` 由本目录 `.gitignore` 排除；目录权限 0700、报告 0600。默认路径之外的输出位置会被拒绝。报告明确包含：

- 缺少的 `LOOM_LIVE_PROVIDER`、`LOOM_LIVE_MODEL` 和仅按名字记录的 Provider credential reference；
- 独立的 `loom-live-*` DSH Profile、测试自有 HOME/DSH_HOME，以及安装运行时需要显式提供的 DSH runtime facts；
- 单 Ticket Token/cost/tool-turn/retry、可选的每日 Token、每日 cost、wall-clock/model-call 环境变量，区分配置值、缺失值与非法值；
- 生产前置确定性证明、Slack App/secret/webhook、物理 iOS/Android 与设备可信 LAN-HTTPS 条件；
- 每个场景的 `NOT_RUN`、`attempted:false`、`live_execution_started:false`、`provider_inference_started:false` 和 `production_profile_used:false`。

默认 preflight 只检查环境变量是否存在或是否合法，不输出 credential 值，不运行 `git`、cargo、DSH CLI、浏览器、Concierge 或 Connector，不读取/修改生产 Profile。设置 `LOOM_LIVE_ACCEPTANCE=1` 但预算或前置条件不完整时，driver 也在启动任何本地进程之前写 NOT_RUN 并退出 2。

## 2. Live 资料与真实 Git Worktree driver

`driver.mjs` 独立于离线 `FixtureHost`。实际 Host 使用 dsh-doc 核对过的 DSH SDK `initialize`、`session/resume`、`shutdown`、审批/用户问题响应接口，以及当前安装 Provider 的 `apiKeyEnv`、正常模式 `retryPolicy.maxRetries` 配置。不会加载 `loom-stub`、`fixture_code_tools` 或 `bounded_fixture_effects`。

任务链为：测试管理员建立隔离 Project/Binding/Grant → 自然语言目标进入真实只读 `POST /api/v1/plans` → 检查草案未创建 Ticket → 按返回的 TicketDraft 进入权威 `POST /api/v1/tickets` 并附 `budget_policy` → 真实 DSH Worker。Driver 不替模型填写 `content`、源码 Diff 或 Report。

资料任务检查实际 Artifact 下载 bytes 的 SHA-256、独立计算的 source path/hash 谱系、源文件未变化与 canary 未泄露。Git 任务在测试结果自有的 Git seed 创建独立 detached Worktree，让模型做一次小修改，下载并核对真实 diff/test Artifact；另有独立 Worktree 做运行中取消，比较中心/DSH 重启前后的 Ticket/Assignment/Report/Effect/Artifact/Session 证据，并检查没有新 turn。Driver 自己执行的 baseline/final test 明确标为 driver observation，不冒充 Agent test Artifact。

失败归因只使用 `environment / protocol / policy / harness / model_behavior / budget`；Provider 错误码、Policy/Grant 错误、协议帧错误、Artifact 证据缺口、模型未完成任务和预算耗尽分别记录。`cost_usd` 缺失时保持 unknown，不记为 0，不把估算写成实际账单。

### 生产前置证明

Live 启动还要求 `LOOM_LIVE_PREREQUISITE_REPORT` 指向本目录 `results/` 下的真实确定性报告，其结构见 `prerequisites.schema.json`。这份报告须由零 Provider 的测试产生，`live_provider_calls:0`；自然语言说明或 Stub 成功不构成通用生产能力证明。三项为：

1. Worker 执行期实际读取并落实 Token/cost/tool-turn/retry 与单日预算；
2. 通用资料任务产出包含真实 source path/hash 的独立 Artifact；
3. 通用 Agent 工具编辑产出与实际 Worktree 一致的 diff/test Artifact，并保留 cancel/Unknown 语义。

这项闸门防止在已知预算与通用证据缺口尚未补齐时启动付费调用。Schema 文件只是结构定义，不是一份已通过证明。

### 后续显式运行（先完成生产前置项与校准）

以下变量名是**配置形状示例，不是已校准阈值**。把每个 `REPLACE_*` 换成经真实场景测量后批准的整数或 USD 字符串；未配置时 driver 不采用默认花费、Token、重试或 wall-clock 值。

```bash
# Provider credential 只保留在当前 shell；不要把值写进命令、报告或 Git。
read -s -p "DeepSeek test API key: " DEEPSEEK_API_KEY && printf '\n'
export DEEPSEEK_API_KEY

export LOOM_LIVE_ACCEPTANCE=1
export LOOM_LIVE_PROVIDER=deepseek-official
export LOOM_LIVE_MODEL='REPLACE_WITH_APPROVED_MODEL_ID'
export LOOM_LIVE_PROVIDER_API_KEY_ENV=DEEPSEEK_API_KEY
export LOOM_LIVE_DSH_PROFILE='loom-live-a5-REPLACE_SUFFIX'

export LOOM_LIVE_MAX_TOKENS_PER_TICKET='REPLACE_WITH_CALIBRATED_INTEGER'
# 可选独立日 Token 上限；未设置时只读累计 daily_tokens 不会按单票上限熔断。
export LOOM_LIVE_MAX_DAILY_TOKENS='REPLACE_WITH_CALIBRATED_INTEGER'
export LOOM_LIVE_MAX_COST_PER_TICKET_USD='REPLACE_WITH_CALIBRATED_USD'
export LOOM_LIVE_MAX_DAILY_COST_USD='REPLACE_WITH_CALIBRATED_USD'
export LOOM_LIVE_MAX_TOOL_TURNS='REPLACE_WITH_CALIBRATED_INTEGER'
export LOOM_LIVE_MAX_RETRIES='REPLACE_WITH_CALIBRATED_INTEGER'
export LOOM_LIVE_MAX_WALL_CLOCK_SECONDS='REPLACE_WITH_CALIBRATED_INTEGER'
export LOOM_LIVE_MAX_MODEL_CALLS='REPLACE_WITH_CALIBRATED_INTEGER'

export LOOM_LIVE_PREREQUISITE_REPORT="$PWD/tests/live/results/prerequisites/result.json"
node tests/live/driver.mjs --scenario=all
# 也可单独选择：--scenario=document 或 --scenario=git-worktree
```

`--from-default-profile sdk-minimal` 仅在新的测试自有 Profile 首次准备时使用。Profile 准备会通过正式 CLI 安装当前 `@loom/dsh-loom` 的测试副本及现有离线 Schemastery forwarding fixture；不安装 Stub Provider。实际 Provider inference 只会在完整 gate 后由 Ticket 链触发。临时 Git seed 的 baseline commit 只属于已忽略的运行目录；不改 Loom commit 历史、不 push。

`DSH_NODE_EXECUTABLE`、`DSH_INSTALL_DIR`、`DSH_PROFILE=desktop` 仅用于选择已验证安装的运行时；实际启动 Profile 是 `LOOM_LIVE_DSH_PROFILE`。不会借用 desktop Profile 的 Sessions、credentials 或配置。

## 3. Slack 与物理移动记录

真实 Slack、iOS/Android、lock screen/network switch/process kill/expired auth/Artifact/非敏感审批、手机离线时桌面继续执行的清单见 `checklists/slack-mobile.md`。从 `scenario-record.template.json` 复制一份到 `tests/live/results/<run>/result.json` 并按实际结果填写；结构由 `result.schema.json` 定义。

Slack secret 和私有 event/thread 原始标识不进公开报告；使用 SHA-256 或测试自有 evidence reference。物理设备记录 `device_class:physical`、平台、设备 ID hash、OS/browser 和同一 Ticket ID。桌面 390px 单独记 `desktop_390px`，不会填补任何真机检查项。

## 4. 已补生产前置与仍未执行的验收

以下三项生产前置已经有零 Provider 证据，`node tests/live/prerequisite-report.mjs` 会在同一次调用中重新执行并生成结构化汇总；它们都不是付费 Live 证据：

1. **Worker 预算执行（A-2 已完成，本轮未改）**：中心与 Worker 的 `budget_guard`、Token/cost/tool-turn/retry 熔断、结构化 `budget_exceeded` 和用量证据保持原路径；真实付费 Live 仍为 NOT RUN。
2. **通用资料 Artifact（本前置已落地，Live NOT RUN）**：`loom.read-evidence.v2` 只绑定安装版普通 `read` 的实际 ToolCall/ToolResult、同 Assignment/Session 的 assistant 摘要与 Grant root 内单链接源文件。适配器独立二次读取真实 bytes 并核对完整行窗口/路径/SHA/size；中央 Artifact/Report 同验 source、Assignment、已接受同票 Session link、调用与摘要顺序，摘要 hash 从实际 Artifact 正文重算。私有 arguments、绝对路径、完整 transcript 不进入 source proof。零网络公开事件负例覆盖无读取、截断、路径不符、symlink、bytes 变化、缺摘要/结果和源文件不可读；真实隔离 DSH 前置见上文。中央不会跨主机再次读取源文件，它核验的是 Worker 独立读取产生的有界公共证明，单独的客户端 hash 声明不构成 v2 签收。
3. **通用代码证据（本前置已落地，Live NOT RUN）**：`ordinary-code-evidence.js` 只绑定普通 `edit`/`write`/`bash` 的同 Assignment/Session ToolCall/ToolResult，不接受固定 fixture trigger/tool。独立 `ordinary_code_evidence.rs` 同验存储 Artifact bytes、Ticket/Assignment/Grant/Lease/ProjectBinding/Effect/Session/lineage 与 objective 命令；完整 diff 可重建原始/最终 bytes。test Artifact 同时保留普通 Bash 退出与适配器直接 argv 复验退出；不一致即 Unknown。取消/工具错误可保留 confirmed source Effect，却不会被提升为 succeeded/cancelled。
4. **Web Planner 预算确认（已补齐）**：`PlanDraftEditor` 在最终显式确认时提供独立的有界预算编辑，`ticketRequestFromDraft` 只把确认时的 `budget_policy` 附加到权威 `POST /tickets`；草案生成、编辑和拒绝仍不携带或启用 Live 调用，未设置预算继续由中央预算门禁处理。

真实 Slack 部署还缺外部测试 App、凭据、映射和公网 HTTPS 回调；真机矩阵还缺物理 iOS/Android 与设备可信 LAN-HTTPS。这些外部条件在报告中独立保留 NOT RUN，不混为生产代码 PASS。
