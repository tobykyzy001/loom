# Loom DSH 节点：高级参考

普通连接直接使用插件详情的「连接到 Loom」即可。DSH 的 `ConfigForm` 仅保存 `loom-local-node` 的配置，不需要手工查找或编辑整个 DSH Profile。

## 高级项对应正式上线配置

以下内容仅供高级部署与审查，实际保存请使用页面字段。其完整范围是部署时的 `cordis.patch.yml` 行：

```yaml
- id: loom-local-node
  config:
    enabled: true
    allow_workers: true
    executor: dsh
    base_url: 'http://127.0.0.1:8787'
    state_dir: '/ABSOLUTE/PATH/loom/state'
    artifact_dir: '/ABSOLUTE/PATH/loom/artifacts'
    enrollment_code: '<从 Loom 设备页生成的一次码>'
    allow_dsh_agent_creation: true
    agent_session_id: ''
    project_roots:
      '<Project ID>': '/ABSOLUTE/PATH/PROJECT'
```

- `enabled` 是整体开关，`allow_workers` 与 `executor` 是允许领取工作的独立选择。新组合包默认均为关闭。
- `base_url` 仅为 HTTP(S) 源地址，不包含 `/api/v1`。
- `state_dir` 与 `artifact_dir` 必须是两个专用的绝对目录，不应放在 DSH Profile 中。状态目录参与节点身份、Assignment、outbox 和 Session 映射的恢复；变更目录属于部署操作。
- `agent_session_id` 为空表示允许创建受管 Agent；想看看已有的 Session 时可以勾选高级设置的复用选项，填写原 ID。仅停止 Worker 不删除身份。文件模式无需 Agent。
- 若无 `host` 默认模型需求，可以保持 `provider`、`model`、`reasoning_effort` 不变。目录声明不是 Grant，许可与绑定仍单独完成。

## 可选任务能力

这些开关各自保留原始高级设置与默认关闭状态，普通 Agent 任务不需要额外开启：

| 设置 | 边界 |
| --- | --- |
| `model_text_tasks` | 仅用于明确固定的 `loom-stub` 适配器观察/文本路线，并需独立 Grant。 |
| `model_descriptor_tasks` | 只读模型描述文件任务，不加载模型。 |
| `fixture_code_tools` | 限定测试 Fixture 的源码编辑与验证，不是一般源码访问。 |
| `credential_broker_tasks` | 指定的凭据记录元数据检查/撤销，不读取 Secret。 |
| `delegation_tools` | 定向测试项目的父子委派。 |
| `bounded_fixture_effects` | 受控 synthetic fixture 的边界效果验证，不启用一般远端副作用。 |

## 开发与验收

```sh
node scripts/sync-node-client.mjs
corepack pnpm@12.21.0 --dir plugins/dsh-loom/test/host install --ignore-workspace
corepack pnpm@12.21.0 --dir plugins/dsh-loom test
node tests/harness/bundle-preflight.mjs
node tests/harness/real-bundle-lifecycle.mjs
ELECTRON_RUN_AS_NODE=1 "$DSH_NODE_EXECUTABLE" --import ./plugins/dsh-loom/test/installed-modules.mjs --test plugins/dsh-loom/test/installed-smoke.mjs
ELECTRON_RUN_AS_NODE=1 "$DSH_NODE_EXECUTABLE" --import ./plugins/dsh-loom/test/installed-modules.mjs plugins/dsh-loom/test/connection-gateway.integration.mjs
ELECTRON_RUN_AS_NODE=1 "$DSH_NODE_EXECUTABLE" --import ./plugins/dsh-loom/test/installed-modules.mjs plugins/dsh-loom/test/connection-client.integration.mjs
node --test plugins/dsh-loom/test/connection-controller.test.mjs plugins/dsh-loom/test/client-config.test.mjs
```

前两项使用隔离的正式 Registry / Gateway 和一次性测试中心账户，不向当前 DSH 配置写入测试身份。`connection-client` 使用同进程 owner fixture 的正式 `$mount` 返回契约，不是实际浏览器页面截图。界面文本的单一可编辑来源是 `client-locales.json`，浏览器的 `client.js` 嵌入字典需要与该来源同步。

注册与心跳的有效证明来自当前真实 Worker。一次性检查通过不等于当前 Worker 连接成功；如果页面更新后仍显示旧详情，可重新打开插件详情或刷新当前页面。现有浏览器无法使用时，源码和 Host 级检查不能替代可见页面、控制台与浅色/深色主题验收。

测试使用独立的 DSH Profile。安装与运行入口见 [README.md](./README.md) 和 [testing.md](../../testing.md)。无通用生产 Profile 自动替换和实时中心连接自动完成的承诺。
