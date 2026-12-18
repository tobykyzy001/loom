# 单会话多机分发专项

## 确定性双逻辑 Node 闭环

```sh
node tests/dispatch/multi-node-loopback.mjs
```

`multi-node-loopback.mjs` 启动真实 Rust Concierge、两个独立 Ed25519 注册身份和实际 README 文件，驱动同一会话的 `read_summary → model_text` 提案、精确补授权、ACK、Artifact、Report、自动后继与中心重开。它验证上游错误父引用拒绝、中心重新下载 SHA、Usage、Grant/Lease 所有权及零额外执行。

Node A 是共享 `LocalNodeRunner` 的本地文件 Worker；Node B 使用 `createGeminiNode` 的明确注入 `modelExecutor`。这不是第二台物理主机、独立 DSH 桌面 Profile、真实 Gemini API/CLI 或自然语言模型质量证明。结果写入自有、忽略的 `tests/artifacts/dispatch/`，进程与私有状态由脚本清理。

## 真实 Gemini + 隔离 DSH 联调

```sh
LOOM_MULTI_NODE_LIVE=1 node tests/live/multi-node-conversation.mjs
```

这是显式付费/外部模型入口，不是普通改动的默认前置。Concierge 仍使用确定性 `capability_heuristic` 路由，因此编辑/批准过程本身不会额外调用 Planner 模型。默认后端为 `api`，也可设置 `LOOM_GEMINI_BACKEND=cli` 或 `auto:key`；模型默认 `gemini-2.5-flash`。API 模式通过 `LOOM_GEMINI_API_KEY_ENV`（缺省 `GEMINI_API_KEY`）仅按变量名读取本机环境凭据；CLI 模式使用真实安装的 `gemini` 命令、独立 cwd 和文本工具拒绝策略。

实际隔离 DSH 进程使用独立 Profile、`loom-stub` ordinary public-tool fixture，以及真实 `read/edit/bash` 和 detached Worktree。它证明宿主工具、Session、字节和中心接力，不代表 DSH Live 模型语义。真实 Gemini 若没有登录、凭据或返回 Usage，场景必须记录 `FAIL` 或 `NOT_RUN`、实际失败来源及零用量，不能退回到确定性文本冒充成功。

结果写入忽略的 `tests/live/results/`。日志和公开结果不包含 API Key、注册码、Node Token、私钥、原始 Provider 响应或完整 prompt。第二台物理主机、远端部署及其他 OS 不在本专项证明范围内。
