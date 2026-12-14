# Loom

> 你的 Agent，你的机器，一个统一的工作入口。

Loom 是一个仍在开发中的个人 Agent 协作平台。它用一个经过身份认证的 Rust Concierge，协调任务、显式授权、Assignment / Lease、执行效果（Effect）和产物（Artifact）。

现有执行环境保留自己的 Session、文件与权限。Loom 的聊天消息不会自动变成文件访问权限，发现一台设备或一个项目目录也不等于获得执行权。

## 当前包含什么

- **Rust Concierge**：SQLite 单写者持久化、客户端认证、一次性节点配对、签名身份挑战、任务与租约、结构化 Report、Effect 对账、Artifact 索引和哈希链审计。
- **Vue 3 + TypeScript Web / PWA**：对话、任务证据、项目、权限、设备、活动与显式记忆界面；过程默认折叠，可按任务展开。
- **Local Node**：TypeScript 确定性文件任务客户端，以及独立 Rust Bare Host 实现，用于边界明确的本机任务和恢复验证。
- **DSH Loom Plugin（`plugins/dsh-loom`）**：Host-only TypeScript bundle，主动注册到 Concierge，复用 DSH Agent / Session 执行工作，不要求同一台 DSH 机器另装 Rust Agent。
- **当前已验证的局部场景**：确定性文件读写、取消与恢复；隔离 DSH Profile 中的插件安装、注册、Agent / Tool / Artifact、取消和原 Session 恢复；一个受限代码修改示例及父子 Agent 委派。

这是一份**开发基线，而不是已完成验收的生产发行版**。当前路线状态仍以 [roadmap.md](roadmap.md) 和 [实现状态](docs/IMPLEMENTATION_STATUS.md) 为准：完整 M0、真实 iOS / Android、Linux / Windows Host、生产安装器、通用 Provider / Live LLM、第二个物理 Host 和全 DAG 不在已验证承诺内。

## 环境要求

| 组件 | 要求 |
| --- | --- |
| 操作系统 | 当前主要验证环境为 macOS arm64 |
| Rust | 最低支持版本 **1.89**；仓库工具链文件当前固定 **1.99.0** |
| Node.js | Web 要求 **20.19+ 或 22.12+**；推荐当前 LTS。DSH 宿主以对应版本的运行时要求为准 |
| pnpm | `packageManager` 固定为 **12.21.0**，建议通过 Corepack 使用 |
| DSH | 只有运行 DSH Agent 任务时需要；当前兼容语义范围为 **`>=0.3.0-rc.1 <0.4.0-0`**（目标适配版本 **0.3.0-rc.1**，不再兼容 `0.2.x`）。仅启动 Web 不需要 DSH |
| SQLite | 使用 Rust `rusqlite` bundled 功能，无需另装系统 SQLite 服务 |

## 快速开始：启动 Web 与本机协调器

以下命令都在**仓库根目录**执行。首次体验推荐使用全新的专用状态目录和测试项目；这里以 `./tmp/loom-dev` 为例，不使用个人 DSH Profile、凭据或私有资料。

### 1. 安装依赖并构建 Web

```sh
corepack enable
corepack pnpm@12.21.0 install --frozen-lockfile
corepack pnpm@12.21.0 --dir apps/web build
```

`build` 会先执行 Vue / TypeScript 类型检查，再生成 `apps/web/dist`。示例显式使用 `corepack pnpm@12.21.0 --dir apps/web ...`，避免根目录脚本中的 `pnpm run` 与本机的 Corepack 项目版本选择互相冲突。已经用 Corepack 激活并确认 `pnpm --version` 为 `12.21.0` 时，也可以把命令前缀简化为 `pnpm`。

### 2. 启动 Rust Concierge

```sh
cargo run --locked -p loom-concierge --bin loom -- \
  --data-dir ./tmp/loom-dev/center \
  serve --listen 127.0.0.1:8787 --web-dir apps/web/dist
```

首次启动会在终端打印：

```text
First-run administrative client token: ...
```

请保存本次的 **Client Token**。它也写入该数据目录中的 `bootstrap-client-token`；SQLite 只保存 token 的哈希。请把凭据保留在当前开发环境，不要提交到仓库或粘贴进任务内容。

### 3. 打开界面

访问：

```text
http://127.0.0.1:8787
```

在连接设置中输入刚才的 Client Token。没有内置默认 token。

此时由 Rust 同源提供 Web 和 `/api/v1`，**不需要再启动 Vite**。服务健康检查：

```sh
curl http://127.0.0.1:8787/api/v1/health
```

### 4. 使用同一数据目录重启

带初始 bootstrap token 文件的同一数据目录可直接重启。也可显式提供环境变量：

```sh
LOOM_CLIENT_TOKEN='<本地 Client Token>' \
  cargo run --locked -p loom-concierge --bin loom -- \
  --data-dir ./tmp/loom-dev/center \
  serve --listen 127.0.0.1:8787 --web-dir apps/web/dist
```

`LOOM_CLIENT_TOKEN` 至少需要 24 个字符。对于已经初始化、且不再保留 bootstrap token 文件的数据目录，必须提供同一个 token；服务不会在恢复时静默换一个新的管理员凭据。

`--data-dir` 默认是 `.loom`。如果不传 `--web-dir`，服务只提供 API。`--web-dir` 必须指向已存在的静态构建目录。

> 初始 HTTP 入口面向 `127.0.0.1` 本机开发。绑定其他网络地址前，需要单独完成 HTTPS、反向代理和访问信任边界；这不是当前已验收的部署能力。

## 可选：使用 Vite 开发界面

只修改前端、希望使用 Vite 开发服务时：

1. 先运行上面的 Concierge，保持监听 `127.0.0.1:8787`；这次可不传 `--web-dir`。
2. 打开第二个终端，在仓库根目录执行：

```sh
corepack pnpm@12.21.0 --dir apps/web dev
```

3. 打开 Vite 输出的本机地址（通常是 `http://127.0.0.1:5173`），输入 Client Token。

Vite 将 `/api` 代理到 `http://127.0.0.1:8787`。这里 Concierge 仍负责真实持久化与权限判断；Vite 不会生成 Mock Agent、预置项目、假审批或假 Artifact。

## 启动后，怎样才能真正执行任务？

**Web 已打开 ≠ Worker 已启动 ≠ 已获授权。** 最小路径是：

```text
启动 Concierge
  → 接入并配对 Node
  → 注册一个真实项目目录
  → 明确确认 ProjectBinding
  → 创建最小 Grant
  → 提交任务并查看 Report / Artifact / Effect
```

### DSH 任务

当前目标是使用 DSH Loom Plugin 作为 Local Node：

1. **安装插件（当前源码包 `0.2.0`）**：在仓库根目录执行 `dsh plugin --profile <profile> add ./plugins/dsh-loom`，优先使用独立测试 Profile。安装后按[插件接入说明](plugins/dsh-loom/README.md)填写中心地址、一次性配对码、独立状态 / Artifact 目录和项目根目录，再显式启用 Worker；安装包默认保持关闭。
2. **配对节点**：在 Web「设备」页生成一次性配对码，供已隔离配置的 DSH Node 主动注册。安装成功不等于注册、授权或执行成功。
3. **创建项目**：在「项目」页登记一个已存在的测试目录。注册只检查目录，不会 Clone、上传或自动扫描私有项目。
4. **明确绑定**：Node 先声明实际 Project ID → root 映射和 Worker，再在「项目」页选择准确的 Node / Installation / Worker 并确认绑定。
5. **创建 Grant**：在「权限」页单独给出最小操作权限，并确认影响。只读摘要使用 `read_summary`；写入任务使用明确的读写权限。Capability、Registration、Discovery 都不能替代 Grant。
6. **提交任务**：回到「对话」，选择项目与允许的任务类型，查看 Ticket、状态、Artifact 下载、Effect 与审计。
7. **结果不确定时不盲重试**：`Unknown Effect / reconciling` 需要先核对实际文件和结果；只有明确 `failed` 且没有停止意图的 Ticket 才走公共重试。

当前 DSH 验证使用临时 Profile、零网络的确定性 Stub 和受控工具。它们证明真实宿主 API 与任务生命周期的**局部**行为，不是 Live LLM、通用自然语言能力或生产 Profile 安装证明。插件适配与验证边界见 [`plugins/dsh-loom/README.md`](plugins/dsh-loom/README.md) 及 [`tests/harness/COMPOSER_LIFECYCLE.md`](tests/harness/COMPOSER_LIFECYCLE.md)。

### 普通确定性文件任务

参考 Node 的 `read_summary` 与小文件 `edit_file` 是严格受限的执行夹具，不是任意 Shell 或模型生成代码的通用 Agent。它需要真实配对、项目根目录声明、绑定与 Grant，和 DSH Host 是两类独立验证层。接入说明见 [`packages/node-client/README.md`](packages/node-client/README.md)。

## 日常开发命令

```sh
# 前端类型检查
corepack pnpm@12.21.0 --dir apps/web typecheck

# 构建真实 Web 静态目录
corepack pnpm@12.21.0 --dir apps/web build

# Rust 全工作区测试
cargo test --workspace --locked

# Web、共享 Node 和 DSH 插件源测试（不安装插件）
corepack pnpm@12.21.0 --dir apps/web test
corepack pnpm@12.21.0 --dir packages/node-client test
corepack pnpm@12.21.0 --dir plugins/dsh-loom test
```

## 验证，不等于普通运行

首次查看当前基线是否健康，可以从这个统一入口开始：

```sh
node scripts/verify-baseline.mjs
```

它创建独立的临时中心、Node、文件和数据库，实际执行确定性单机场景并运行选定的 Rust / TypeScript / Web 套件。报告写入新的临时目录；它会为每项记录 PASS / FAIL / NOT RUN，而不是用进程存活或 HTTP 200 代替任务证据。

下面几类验证有不同目的，不能相互代替：

```sh
# 生产普通 TicketComposer + 隔离 DSH + 取消 / 恢复 / Session 复用
corepack pnpm@12.21.0 --dir apps/web build
node tests/harness/composer-lifecycle.mjs

# 受限源码修改：真实 diff / 测试 / 失败重试 / 取消与重开
node tests/harness/real-code-task.mjs

# 真实桌面浏览器流程，使用独立临时浏览器 Profile
node tests/browser/run.mjs --keep-evidence
```

- 确定性基线见 [`docs/DETERMINISTIC_BASELINE.md`](docs/DETERMINISTIC_BASELINE.md)，**不会安装 DSH 或修改真实 Profile**。
- DSH 脚本要求本机已具备对应 DSH、Node 和浏览器测试环境，只应在专用临时 fixture 中运行。
- 浏览器测试的额外 Playwright Core 准备与运行约束见 [`tests/browser/README.md`](tests/browser/README.md)。
- 单元测试或桌面 390px 视口不等于 iOS / Android 真机、Linux / Windows Host、第二个物理 Host 或完整 M0 验收。
- 更多分层、故障注入和 Live LLM 规则见 [`testing.md`](testing.md)。

## 常见问题

### 页面能打开，但任务一直没有执行

确认 Node 已真实注册并有心跳、ProjectBinding 已明确批准、Grant 未撤销且范围匹配。仅启动 Web 不会自动拉起 DSH Worker。

### 重启后提示缺少 Client Token

使用与 `--data-dir` 对应的初始 token，并设置 `LOOM_CLIENT_TOKEN`。不要换一个 token 或指向另一个数据目录来“恢复”旧状态。

### 浏览器断开后，Host 上的任务会停止吗？

客户端与中心断连和 Host / Worker 状态是不同事实。恢复后应重新读取中心的当前任务状态，不要把浏览器里的旧快照当作最新进度。手机定位是查看、沟通与审批客户端，不是长期在线 Worker。

## 继续阅读

- [`vision.md`](vision.md)：产品定位、交互原则与非目标。
- [`architecture.md`](architecture.md)：组件、协议、Grant / Lease、恢复和权限边界。
- [`roadmap.md`](roadmap.md)：里程碑范围、场景验收和暂缓事项。
- [`docs/IMPLEMENTATION_STATUS.md`](docs/IMPLEMENTATION_STATUS.md)：已经验证的实现和明确缺口。
- [`AGENTS.md`](AGENTS.md)：修改代码、接口、文档与验证证据的协作约束。
- [`LICENSE`](LICENSE)：MIT License。
