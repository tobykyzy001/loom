(() => {
  // Loom node configuration, delivered to DSH's supported Client module loader.
  // Generated from this view, client-config.mjs, client-requests.mjs and client-locales.json.
  window.__ModuleLoader__.load({
    id: "@loom/dsh-loom",
    factory(require2) {
      const React = require2("react");
      const { z } = require2("zod");
      const h = React.createElement;
const { LOOM_ENTRY_ID, LOOM_LOCALE_NAMESPACE, LOOM_DEFAULTS_ID, readFormDefaults, connectionTest, isAbsoluteDirectory, validateForm, formOperations } = (() => {
const LOOM_ENTRY_ID = 'loom-local-node'
const LOOM_LOCALE_NAMESPACE = 'loomDshNode'
const LOOM_DEFAULTS_ID = 'loom-configuration-defaults'

function readFormDefaults(value, defaults = {}) {
  return {
    enabled: Boolean(value.enabled),
    base_url: value.base_url || 'http://127.0.0.1:8787',
    enrollment_code: value.enrollment_code || '',
    mode: value.executor === 'local' ? 'local' : 'dsh',
    reuse_agent: !value.allow_dsh_agent_creation && Boolean(value.agent_session_id),
    agent_session_id: value.agent_session_id || '',
    state_dir: value.state_dir || defaults.state_dir || '',
    artifact_dir: value.artifact_dir || defaults.artifact_dir || '',
    project_roots_text: JSON.stringify(value.project_roots || {}, null, 2),
  }
}

async function connectionTest(controller, signal) {
  if (typeof controller?.testConnection !== 'function') return { state: 'unavailable', code: 'connection_action_unavailable' }
  const result = await controller.testConnection(signal)
  if (result?.ok === true) return result.value
  if (result?.ok === false) return { state: 'failed', code: result.error?.code || 'remote_failed', message: result.error?.message }
  return result
}

const platform = typeof process === 'undefined' ? 'browser' : process.platform
function isAbsoluteDirectory(value) {
  const input = value.trim()
  if (!input) return false
  if (platform === 'win32') return /^(?:[A-Za-z]:[\\/]|\\\\)/.test(input) && !/^[A-Za-z]:[\\/]?$/.test(input)
  return input.startsWith('/') && input !== '/'
}

function validateForm(draft, t) {
  let url
  try { url = new URL(draft.base_url.trim()) } catch { return t('errorUrl') }
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.pathname !== '/' || url.search || url.hash) return t('errorUrl')
  if (draft.enabled) {
    if (!isAbsoluteDirectory(draft.state_dir)) return t('errorStateDir')
    if (!isAbsoluteDirectory(draft.artifact_dir)) return t('errorArtifactDir')
    if (draft.state_dir.trim().replace(/[\\/]+$/, '') === draft.artifact_dir.trim().replace(/[\\/]+$/, '')) return t('errorDistinctDirs')
    if (draft.mode === 'dsh' && draft.reuse_agent && !draft.agent_session_id.trim()) return t('errorAgentSession')
  }
  try {
    const roots = JSON.parse(draft.project_roots_text)
    if (!roots || typeof roots !== 'object' || Array.isArray(roots)) return t('errorRoots')
    for (const [id, root] of Object.entries(roots)) if (!id.trim() || typeof root !== 'string' || !isAbsoluteDirectory(root)) return t('errorRoots')
  } catch { return t('errorRootsJson') }
  return ''
}

function formOperations(before, draft) {
  const next = {
    ...(draft.enabled !== Boolean(before.enabled) ? {
      enabled: draft.enabled,
      ...(!draft.enabled ? { allow_workers: false, executor: 'unsupported' } : {}),
    } : {}),
    ...(draft.enabled ? { allow_workers: true, executor: draft.mode } : {}),
    base_url: draft.base_url.trim().replace(/\/+$/, ''),
    enrollment_code: draft.enrollment_code.trim(),
    allow_dsh_agent_creation: draft.mode === 'dsh' ? !draft.reuse_agent : before.allow_dsh_agent_creation,
    agent_session_id: draft.mode === 'dsh' ? draft.agent_session_id.trim() : before.agent_session_id,
    state_dir: draft.state_dir.trim(),
    artifact_dir: draft.artifact_dir.trim(),
    project_roots: JSON.parse(draft.project_roots_text),
  }
  return Object.entries(next).flatMap(([key, value]) => JSON.stringify(before[key]) === JSON.stringify(value) ? [] : [{ op: 'set', path: [key], value }])
}

return { LOOM_ENTRY_ID, LOOM_LOCALE_NAMESPACE, LOOM_DEFAULTS_ID, readFormDefaults, connectionTest, isAbsoluteDirectory, validateForm, formOperations };
})();const { createConnectionRequests } = (() => {
function createConnectionRequests() {
  const request = { current: undefined }
  const reconnectRequest = { current: undefined }
  const statusSequence = { current: 0 }
  const testSequence = { current: 0 }
  const reconnectSequence = { current: 0 }
  return {
    request,
    reconnectRequest,
    refresh(connection, accept, failure, isActive = () => false) {
      const ticket = ++statusSequence.current
      if (isActive()) return Promise.resolve(false)
      if (!connection) { failure(undefined); return Promise.resolve(false) }
      return connection.getConnectionStatus().then(result => {
        if (ticket === statusSequence.current && !isActive()) accept(result)
        return true
      }, error => {
        if (ticket === statusSequence.current && !isActive()) failure(error)
        return false
      })
    },
    test(connection, signal, accept, failure, isActive = () => false) {
      const ticket = ++testSequence.current
      const controller = new AbortController()
      request.current = controller
      if (signal?.aborted) controller.abort(signal.reason)
      else signal?.addEventListener('abort', () => controller.abort(signal.reason), { once: true })
      return connection.testConnection(controller.signal).then(value => {
        if (ticket === testSequence.current && !isActive()) accept(value)
        return value
      }, error => {
        if (ticket === testSequence.current && !isActive()) failure(error)
        return undefined
      }).finally(() => {
        if (request.current === controller) request.current = undefined
      })
    },
    reconnect(connection, accept, failure, isActive = () => false) {
      const ticket = ++reconnectSequence.current
      if (isActive()) return Promise.resolve(false)
      if (!connection?.reconnectWorker) { failure(new Error('Reconnect service unavailable')); return Promise.resolve(false) }
      const pending = {}
      reconnectRequest.current = pending
      return connection.reconnectWorker().then(value => {
        if (ticket === reconnectSequence.current && !isActive()) accept(value)
        return value
      }, error => {
        if (ticket === reconnectSequence.current && !isActive()) failure(error)
        return undefined
      }).finally(() => {
        if (reconnectRequest.current === pending) reconnectRequest.current = undefined
      })
    },
    dispose() {
      statusSequence.current++
      testSequence.current++
      reconnectSequence.current++
      request.current?.abort()
      request.current = undefined
      reconnectRequest.current = undefined
    },
  }
}

return { createConnectionRequests };
})();
      const dictionaries = /* LOOM_CLIENT_LOCALES_INJECTION */{"en":{"title":"Connect to Loom","intro":"Configure this node directly in the Plugins page. No DSH configuration file editing needed.","connection":"Connection","statusConnected":"Connected","statusFailed":"Connection failed","statusDisconnected":"Not connected","statusChecking":"Checking connection…","statusWaiting":"Saved identity, waiting for heartbeat","testPassed":"The Concierge accepted the enrollment preflight; the main Worker remains separate","state_heartbeat_ok":"The main Worker registered successfully and its latest heartbeat was accepted. This confirms connectivity, not a ProjectBinding or Grant.","state_registered":"The temporary test identity registered and completed its initial heartbeat. This did not register the main Worker; enabling the main identity needs a fresh one-time code.","state_identity_saved":"A saved node identity exists, but no current Worker heartbeat has been received yet. This is not proof of a current connection.","state_not_enabled":"The main Worker is off. Enable it above, fill in the connection settings, and select Save connection. Saving configuration alone does not register the node.","state_not_registered":"No main Worker registration has been confirmed. Enable it and save, or use the connection check to read the precise registration error.","state_failed":"The local Worker could not connect to the Concierge. Review the error code and server response below.","state_checking":"Reading the current Host registration or heartbeat state…","state_starting":"The configuration is saved. The main Worker is starting and waiting for registration and its first heartbeat.","state_busy":"A connection check is already running. Wait for its result before trying again.","state_cancelled":"The read-only enrollment preflight was cancelled; this is not a successful connection.","state_enrollment_required":"Enter a fresh one-time enrollment code and save before testing. An existing main identity still requires its saved credentials and a real heartbeat.","state_invalid_url":"The saved Concierge URL is invalid. Enter an HTTP(S) origin without a path, query, fragment, or embedded credentials.","state_invalid_state_dir":"Choose a specific absolute state directory owned by Loom first. The test never writes into your main identity directory.","state_unavailable":"The Host has not loaded this connection service yet. Reopen DSH after the updated bundle is loaded.","state_configuration_changed":"The saved configuration changed. Review and save it before testing.","failureCode":"Code","nodeId":"Node","workerEnabled":"Connect to the center and accept work","workerHint":"Enable this Worker, check the connection and Agent settings, then select Save connection. The bundle's top switch separately controls whether this plugin runs.","baseUrl":"Concierge address","baseUrlHint":"The origin only, such as http://127.0.0.1:8787. Omit /api/v1.","enrollmentCode":"One-time enrollment code","enrollmentHint":"Create the code on Loom's Devices page. For an existing identity, leave its saved code unchanged to resume without enrolling again.","advanced":"Advanced settings","advancedHint":"Execution style, session and directories. The suggestions for this Profile are enough for a first connection.","execution":"Execution","stateDir":"Node state directory","artifactDir":"Artifact directory","directoriesHint":"Persistent absolute directories owned by Loom. Keep the same state directory across upgrades to retain this installation's identity.","createAgent":"Create an Agent with the host's default model","existingAgent":"Reuse an existing Agent Session instead","sessionId":"Agent Session id","localMode":"Use only the bounded file executor, without an Agent or model requests","projectRoots":"Published project roots (JSON)","projectHints":"A map of Loom Project ID to absolute local root. Not a Grant: bind the Worker in Projects and create a minimal Grant in Permissions afterward.","optionalCapabilities":"Model providers, Agent tools and test fixtures retain your existing values. They are off by default; common Agent tasks need no additional switches.","testTitle":"Troubleshooting: enrollment preflight","test":"Check connection and enrollment code (non-destructive)","testing":"Checking Concierge connectivity and enrollment code…","testHint":"This read-only preflight checks whether the code is currently eligible. It creates no identity or Node, consumes no code, sends no heartbeat and creates no Grant. The saved main Worker still needs to register and heartbeat.","saveBeforeTest":"Save your edits before testing the saved connection.","reconnect":"Reconnect","reconnecting":"Reconnecting…","saveBeforeReconnect":"Save your edits before reconnecting the saved Worker.","reconnectUnavailable":"The Host connection service is unavailable. Load the updated plugin and check the connection status before reconnecting.","testUnavailable":"This Host does not offer the connection check. Reopen DSH after loading the updated bundle.","testFailed":"The Host connection check failed.","testFailure":"The enrollment preflight did not complete. Read the code and server response below.","notEnabled":"This node's Worker is not enabled. Saving alone has not started registration.","save":"Save connection","cancel":"Reset changes","saving":"Saving…","saved":"Saved. Open the status above for the actual registration or heartbeat result.","unchanged":"There are no changes to save.","loading":"Reading this node's settings…","errorUrl":"Enter a valid HTTP(S) origin without credentials, a path, query or fragment.","errorStateDir":"Enter a full absolute state directory.","errorArtifactDir":"Enter a full absolute Artifact directory.","errorDistinctDirs":"Choose different directories for state and Artifacts.","errorAgentSession":"Enter an existing Session id, or leave this off to create a new Agent.","errorRoots":"Each mapping must contain a Project ID and an absolute directory string.","errorRootsJson":"Project roots must be a valid JSON object.","saveRejected":"This Profile did not accept your settings because of a conflict or validation error. Your draft is preserved; compare the latest settings before saving again.","saveFailed":"The Host could not save settings. Your draft remains here. Check the Profile connection and try again.","readOnly":"The Host is read-only: configuration editing may be unavailable here, but your stored values can still run.","hostSwitchHint":"Before connecting, enable both this bundle and the Worker above. Saving connection settings alone never starts a Worker.","nextStep":"After registration, bind the exact Worker in Loom Projects, create a minimal Grant in Permissions, then submit the task. Connection is not file-access permission.","directoryTitle":"Identity and project storage","optionalTitle":"Optional model and test capabilities","state_ready":"The Concierge and current enrollment code passed the read-only preflight. No identity was created, the code was not consumed, and the main Worker has not registered. Saving and a real heartbeat are still required."},"zh":{"title":"连接到 Loom","intro":"直接在插件页中配置此节点，不必再打开或修改 DSH 的配置文件。","connection":"基础连接","statusConnected":"连接成功","statusFailed":"连接失败","statusDisconnected":"未连接","statusChecking":"正在检查连接…","statusWaiting":"已保存身份，等待心跳","testPassed":"中心与配对码只读预检通过；主 Worker 仍需单独连接","state_heartbeat_ok":"主 Worker 已注册，最近一次心跳已被中心接受。这里只确认连接，不代表已有项目绑定或 Grant。","state_registered":"临时测试身份已完成注册和初次心跳，但主 Worker 尚未因此注册。请用新的一次性配对码启用并保存主 Worker；测试不启动任务轮询，也不创建 Grant。","state_identity_saved":"找到已保存的节点身份，但尚未收到本次 Worker 的心跳，不能据此确认当前连接。","state_not_enabled":"主 Worker 已关闭。打开上方开关，检查连接设置，再点击「保存连接」；仅保存配置不会注册节点。","state_not_registered":"尚未确认主 Worker 注册成功。请启用并保存主 Worker，或点击连接测试查看具体的注册错误。","state_failed":"本地 Worker 未能连接到中心，请查看以下错误代码和中心返回。","state_checking":"正在从 Host 读取本次注册或心跳状态…","state_starting":"配置已保存，主 Worker 正在启动，等待注册和初次心跳。","state_busy":"另一次连接检查尚未结束，请等待结果后再试。","state_cancelled":"只读预检已取消，未确认连接成功。","state_enrollment_required":"需要有效的一次性配对码。输入新配对码并保存后再测试。已有主身份会沿用保存的凭据，并通过实际心跳确认连接。","state_invalid_url":"中心地址格式有误，只填写 HTTP(S) 根地址，不包含路径、查询参数、片段或账号密码。","state_invalid_state_dir":"请先选择 Loom 专属的绝对状态目录。测试不会写主 Worker 的身份目录。","state_unavailable":"Host 尚未加载连接服务。加载新版插件包后，请重新打开 DSH。","state_configuration_changed":"保存的配置已变化，请检查并保存后再测试。","failureCode":"错误代码","nodeId":"节点","workerEnabled":"连接中心并领取任务","workerHint":"打开 Worker，检查连接及 Agent 设置后，点击「保存连接」。上方总开关另用于控制整个插件是否运行。","baseUrl":"中心地址","baseUrlHint":"只填根地址，例如 http://127.0.0.1:8787，不必加 /api/v1。","enrollmentCode":"一次性配对码","enrollmentHint":"在 Loom「设备」页生成。已有节点身份时保留原内容，后续沿用保存的凭据恢复，不必重新配对。","advanced":"高级设置","advancedHint":"执行方式、Session 与目录。首次连接采用已给出的 Profile 专用目录建议即可。","execution":"执行方式","stateDir":"节点状态目录","artifactDir":"产物目录","directoriesHint":"Loom 专属的持久绝对目录。升级时保留同一状态目录，才能继续使用此安装身份的凭据。","createAgent":"创建 Agent，沿用 Host 默认模型","existingAgent":"改为复用已有 Agent Session","sessionId":"已有 Agent Session ID","localMode":"仅使用受限文件执行器，不创建 Agent、不调用模型","projectRoots":"声明的项目根目录（JSON）","projectHints":"把 Loom 的 Project ID 映射到本机绝对目录。这不是 Grant：注册后仍需在「项目」绑定 Worker，再到「权限」创建最小 Grant。","optionalCapabilities":"模型、Agent 工具和测试功能保留现有设置，默认关闭。普通 Agent 任务无须额外打开。","testTitle":"故障排查：配对码只读预检","test":"检查中心与配对码（不消耗配对码）","testing":"正在检查中心与配对码…","testHint":"只读预检检查目前可用于注册的配对码，不创建身份或节点、不消耗配对码、不发心跳、不创建授权。主 Worker 仍须通过保存注册并完成心跳。","saveBeforeTest":"先保存修改，再测试已保存的连接。","reconnect":"重新连接","reconnecting":"正在重连…","saveBeforeReconnect":"有未保存的修改，请先保存，再按已保存配置重新连接 Worker。","reconnectUnavailable":"Host 连接服务不可用。请加载更新后的插件并检查连接状态，然后重试重新连接。","testUnavailable":"Host 尚未加载连接测试。加载新版插件包后请重开 DSH。","testFailed":"Host 连接检查失败。","testFailure":"预检未完成，请查看以下错误代码和中心返回。","notEnabled":"此节点的 Worker 未启用。仅保存配置尚未开始注册。","save":"保存连接","cancel":"放弃修改","saving":"保存中…","saved":"配置已保存，请在上方查看实际注册或心跳结果。","unchanged":"没有需要保存的修改。","loading":"正在读取此节点的配置…","errorUrl":"请输入有效的 HTTP(S) 根地址，不能包含凭据、路径、查询参数或片段。","errorStateDir":"请填写节点状态目录的完整绝对路径。","errorArtifactDir":"请填写 Artifact 产物目录的完整绝对路径。","errorDistinctDirs":"节点状态与 Artifact 请使用两个不同的目录。","errorAgentSession":"请填写已有 Session ID，或不勾选复用并创建新的 Agent。","errorRoots":"每个映射的 Project 不能为空，目录必须为绝对路径。","errorRootsJson":"项目根目录不是有效的 JSON 对象。","saveRejected":"此 Profile 因配置冲突或校验错误未接受保存，草稿已保留。请核对最新配置后再保存，而不会覆盖其他人的修改。","saveFailed":"Host 未能保存配置。草稿仍保留，请检查 Profile 连接后重试。","readOnly":"当前 Host 为只读状态，不能编辑节点配置；已有配置仍可照常运行。","hostSwitchHint":"连接前请开启页面顶部的插件总开关及这里的 Worker 开关。仅保存连接配置不会启动 Worker。","nextStep":"注册后在 Loom「项目」页绑定实际 Worker，再到「权限」页创建最小 Grant，随后提交任务。连接成功不代表已获目录访问权。","directoryTitle":"身份与项目存储","optionalTitle":"可选模型与测试功能","state_ready":"中心与当前配对码通过了只读预检。没有创建身份或节点、没有消耗配对码，也没有发送心跳；主 Worker 尚未注册，仍需保存和真实心跳。"}}/* LOOM_CLIENT_LOCALES_END */;
      const styleText = String.raw`
.loom-form{display:flex;flex-direction:column;gap:18px;max-width:680px}
.loom-form h3,.loom-form h4{font-size:14px;line-height:20px;font-weight:500;margin:0}
.loom-form p{font-size:12px;line-height:20px;color:var(--dsw-alias-label-secondary);margin:0;overflow-wrap:anywhere}
.loom-intro,.loom-section{display:flex;flex-direction:column;gap:12px}.loom-intro{gap:5px}
.loom-enable{display:flex;align-items:flex-start;justify-content:space-between;gap:16px;padding:8px 0}.loom-enable-copy{display:flex;flex-direction:column;gap:5px}.loom-enable strong{font-size:13px;line-height:20px}
.loom-switch{position:relative;flex:none;width:36px;height:20px;padding:0;border:0;border-radius:999px;background:var(--dsw-alias-brand-primary);cursor:pointer}.loom-switch>span{position:absolute;top:2px;left:2px;width:16px;height:16px;border-radius:50%;background:var(--dsw-alias-bg-base);box-shadow:0 1px 2px var(--dsw-alias-border-l3)}.loom-switch[aria-checked=false]{background:var(--dsw-alias-border-l3)}.loom-switch[aria-checked=true]>span{transform:translateX(16px)}.loom-switch:disabled{opacity:.5;cursor:default}
.loom-field{display:flex;flex-direction:column;gap:6px}.loom-field>label,.loom-radio{font-size:13px;line-height:20px}.loom-field input:not([type=radio]):not([type=checkbox]),.loom-form textarea{width:100%;min-width:0;box-sizing:border-box;padding:9px 10px;font:inherit;font-size:13px;line-height:20px;color:var(--dsw-alias-label-primary);background:var(--dsw-alias-bg-base);border:.5px solid var(--dsw-alias-border-l3);border-radius:var(--dsw-radius-md)}
.loom-form textarea{min-height:86px;resize:vertical;font-family:var(--dsw-font-mono,ui-monospace,monospace)}.loom-form input:disabled{opacity:.6;cursor:default;background:var(--dsw-alias-bg-layer-1)}
.loom-details{border-top:.5px solid var(--dsw-alias-border-l2);padding-top:16px}.loom-details>summary{cursor:pointer;padding:4px 0}.loom-details>summary h4{display:inline}.loom-summary{margin-top:6px!important}.loom-details[open] .loom-summary{display:none}.loom-advanced-fields{display:flex;flex-direction:column;gap:20px;margin-top:20px}
.loom-radio{display:flex;align-items:flex-start;gap:8px}.loom-radio input{flex:none;margin:5px 0 0;accent-color:var(--dsw-alias-brand-primary)}
.loom-actions{display:flex;gap:12px;align-items:center;flex-wrap:wrap}.loom-button{display:inline-flex;align-items:center;justify-content:center;min-height:32px;padding:6px 14px;font:inherit;font-size:13px;border:.5px solid var(--dsw-alias-border-l3);border-radius:var(--dsw-radius-md);background:var(--dsw-alias-bg-base);color:var(--dsw-alias-label-primary);cursor:pointer}.loom-button.primary{background:var(--dsw-alias-brand-primary);border-color:var(--dsw-alias-brand-primary);color:var(--dsw-alias-bg-base)}.loom-button:disabled{opacity:.5;cursor:default}
.loom-note{padding:12px 14px;background:var(--dsw-alias-bg-layer-1);border-radius:var(--dsw-radius-md)}.loom-error{color:var(--dsw-alias-state-error-primary)!important}.loom-success{color:var(--dsw-alias-state-success-primary)!important}.loom-next{border-top:.5px solid var(--dsw-alias-border-l2);padding-top:16px}
.loom-status{display:flex;flex-direction:column;gap:5px;padding:14px;border:.5px solid var(--dsw-alias-border-l2);border-radius:var(--dsw-radius-md);background:var(--dsw-alias-bg-layer-1)}.loom-status-heading{display:flex;align-items:center;gap:8px}.loom-status-dot{width:8px;height:8px;border-radius:50%;background:var(--dsw-alias-label-secondary);flex:none}.loom-status.is-success .loom-status-dot{background:var(--dsw-alias-state-success-primary)}.loom-status.is-success .loom-status-heading{color:var(--dsw-alias-state-success-primary)}.loom-status.is-failure .loom-status-dot{background:var(--dsw-alias-state-error-primary)}.loom-status.is-failure .loom-status-heading{color:var(--dsw-alias-state-error-primary)}.loom-status-detail{font-size:12px!important;line-height:18px!important}
.loom-form :is(button,summary,input,textarea):focus-visible{outline:2px solid var(--dsw-alias-state-business-primary);outline-offset:2px}
`;
      function Field({ id, label, hint, type = "text", value, disabled, onChange }) {
        return h(
          "div",
          { className: "loom-field" },
          h("label", { htmlFor: id }, label),
          h("input", { id, type, value: value ?? "", disabled, autoComplete: "off", onInput: (event) => onChange(event.currentTarget.value) }),
          hint ? h("p", null, hint) : null
        );
      }
      function AdvancedEditor({ draft, edit, disabled, t }) {
        return h(
          "div",
          { className: "loom-advanced-fields" },
          h(
            "section",
            { className: "loom-section", "aria-labelledby": "loom-executor-title" },
            h("h4", { id: "loom-executor-title" }, t("execution")),
            h("label", { className: "loom-radio" }, h("input", { type: "radio", name: "loom-executor", checked: draft.mode === "dsh", disabled, onChange: () => edit("mode", "dsh") }), h("span", null, t("createAgent"))),
            h("label", { className: "loom-radio" }, h("input", { type: "radio", name: "loom-executor", checked: draft.mode === "local", disabled, onChange: () => edit("mode", "local") }), h("span", null, t("localMode"))),
            draft.mode === "dsh" ? h("label", { className: "loom-radio" }, h("input", { type: "checkbox", checked: draft.reuse_agent, disabled, onChange: () => edit("reuse_agent", !draft.reuse_agent) }), h("span", null, t("existingAgent"))) : null,
            draft.mode === "dsh" && draft.reuse_agent ? h(Field, { id: "loom-session", label: t("sessionId"), value: draft.agent_session_id, disabled, onChange: (value) => edit("agent_session_id", value) }) : null
          ),
          h(
            "section",
            { className: "loom-section", "aria-labelledby": "loom-directories-title" },
            h("h4", { id: "loom-directories-title" }, t("directoryTitle")),
            h("p", null, t("directoriesHint")),
            h(Field, { id: "loom-state-dir", label: t("stateDir"), value: draft.state_dir, disabled, onChange: (value) => edit("state_dir", value) }),
            h(Field, { id: "loom-artifact-dir", label: t("artifactDir"), value: draft.artifact_dir, disabled, onChange: (value) => edit("artifact_dir", value) }),
            h("div", { className: "loom-field" }, h("label", { htmlFor: "loom-project-roots" }, t("projectRoots")), h("p", null, t("projectHints"))),
            h("textarea", { id: "loom-project-roots", rows: 4, value: draft.project_roots_text, disabled, onInput: (event) => edit("project_roots_text", event.currentTarget.value) })
          ),
          h(
            "section",
            { className: "loom-section", "aria-labelledby": "loom-optional-title" },
            h("h4", { id: "loom-optional-title" }, t("optionalTitle")),
            h("p", null, t("optionalCapabilities"))
          )
        );
      }
      function ConnectionStatus({ result, testing, reconnecting, canReconnect, connectionAvailable, dirty, onReconnect, t }) {
        const value = result || { state: "checking", code: "checking_status" };
        const success = value.state === "heartbeat_ok";
        const failure = ["failed", "not_enabled", "not_registered", "enrollment_required", "invalid_url", "invalid_state_dir", "busy", "cancelled", "configuration_changed", "unavailable"].includes(value.state);
        const tone = success ? "success" : failure ? "failure" : "neutral";
        const title = success ? t("statusConnected") : failure ? value.state === "not_enabled" || value.state === "not_registered" ? t("statusDisconnected") : t("statusFailed") : value.state === "identity_saved" ? t("statusWaiting") : t("statusChecking");
        const known = ["heartbeat_ok", "registered", "identity_saved", "not_enabled", "not_registered", "failed", "checking", "starting", "busy", "cancelled", "enrollment_required", "invalid_url", "invalid_state_dir", "unavailable", "configuration_changed"].includes(value.state);
        const raw = String(value.message || "").slice(0, 280);
        return h("section", { className: `loom-status is-${tone}`, "data-loom-connection-state": value.state, role: failure ? "alert" : "status", "aria-live": "polite", "aria-atomic": "true" },
          h("div", { className: "loom-status-heading" }, h("span", { className: "loom-status-dot", "aria-hidden": "true" }), h("strong", null, title), testing ? h("span", { className: "loom-status-detail" }, t("testing")) : null, reconnecting ? h("span", { className: "loom-status-detail" }, t("reconnecting")) : null),
          h("p", { className: "loom-status-detail" }, known ? t(`state_${value.state}`) : t("testFailure")),
          value.code && value.state !== "heartbeat_ok" && !["checking", "starting"].includes(value.state) ? h("p", { className: "loom-status-detail" }, `${t("failureCode")}: ${value.code}${value.status ? ` (HTTP ${value.status})` : ""}`) : null,
          raw && raw !== value.code ? h("p", { className: "loom-status-detail" }, raw) : null,
          value.node_id ? h("p", { className: "loom-status-detail" }, `${t("nodeId")}: ${value.node_id}`) : null,
          canReconnect ? h("div", { className: "loom-actions" },
            h("button", { type: "button", className: "loom-button", "data-loom-action": "reconnect", disabled: !connectionAvailable || reconnecting || Boolean(dirty), onClick: onReconnect }, reconnecting ? t("reconnecting") : t("reconnect")),
            dirty === true ? h("p", { role: "status" }, t("saveBeforeReconnect")) : null,
            !connectionAvailable ? h("p", { role: "status" }, t("reconnectUnavailable")) : null) : null);
      }
      function NodeForm({ controller, defaults, t, connection }) {
        const [dirty, setDirty] = React.useState(false);
        const [draft, setDraft] = React.useState(null);
        const [base, setBase] = React.useState(null);
        const [feedback, setFeedback] = React.useState(null);
        const [testing, setTesting] = React.useState(false);
        const [statusResult, setStatusResult] = React.useState(null);
        const [testResult, setTestResult] = React.useState(null);
        const [reconnecting, setReconnecting] = React.useState(false);
        const requests = React.useRef();
        const busySequence = React.useRef(0);
        const reconnectSequence = React.useRef(0);
        const mounted = React.useRef(true);
        const active = () => !mounted.current;
        React.useEffect(() => {
          mounted.current = true;
          requests.current ||= createConnectionRequests();
          return () => {
            mounted.current = false;
            requests.current?.dispose();
          };
        }, []);
        const remoteFailure = (error) => ({
          state: "failed", stage: "remote", code: error?.code || "connection_test_unavailable",
          message: String(error?.message || error || t("testFailed")).slice(0, 280),
        });
        const unpack = (result) => result?.ok === true ? result.value : result?.ok === false ? remoteFailure(result.error) : result;
        const refreshStatus = () => {
          if (!mounted.current) return Promise.resolve(false);
          return requests.current.refresh(connection, value => setStatusResult(unpack(value)), error => {
            console.error("[loom-config] status failed", error);
            setStatusResult(remoteFailure(error));
          }, active);
        };
        const reconnectWorker = async () => {
          if (!mounted.current || reconnecting || !connection?.reconnectWorker || dirty) return;
          const ticket = ++reconnectSequence.current;
          setReconnecting(true);
          setStatusResult({ state: "starting", code: "worker_starting" });
          try {
            await requests.current.reconnect(connection, value => setStatusResult(unpack(value)), error => {
              console.error("[loom-config] reconnect failed", error);
              setStatusResult(remoteFailure(error));
            }, active);
            if (mounted.current && reconnectSequence.current === ticket) await refreshStatus();
          } finally {
            if (mounted.current && reconnectSequence.current === ticket) setReconnecting(false);
          }
        };
        const testConnection = async () => {
          if (!mounted.current || testing) return;
          if (dirty) { setTestResult({ state: "configuration_changed", code: "configuration_changed", message: t("saveBeforeTest") }); return; }
          const ticket = ++busySequence.current;
          setTesting(true);
          setTestResult({ state: "checking", code: "checking_preflight" });
          try {
            const accept = value => setTestResult(unpack(value));
            const failure = error => {
              console.error("[loom-config] test failed", error);
              setTestResult(remoteFailure(error));
            };
            if (!connection) {
              if (mounted.current) accept(await connectionTest(null));
            } else {
              await requests.current.test(connection, undefined, accept, failure, active);
            }
          } finally {
            // An old settlement cannot clear busy/result state for a newer caller, nor update an unmounted view.
            if (mounted.current && busySequence.current === ticket) setTesting(false);
          }
        };
        const state = controller?.state;
        React.useEffect(() => {
          if (!state?.value || dirty) return;
          setDraft(readFormDefaults(state.value, defaults));
          setBase({ value: structuredClone(state.value), revision: state.revision });
        }, [state?.revision, state?.value, defaults.state_dir, defaults.artifact_dir]);
        React.useEffect(() => {
          if (!draft || dirty) return;
          void refreshStatus();
          const timer = setInterval(async () => {
            if (requests.current.request.current || requests.current.reconnectRequest.current) return;
            await refreshStatus();
          }, 5000);
          return () => { clearInterval(timer); };
        }, [state?.revision, Boolean(draft), Boolean(dirty), Boolean(connection)]);
        const edit = (key, value) => {
          if (!state?.writable) return;
          setDraft((old) => ({ ...old, [key]: value }));
          setDirty(true);
          setFeedback(null);
        };
        const save = async (event) => {
          event.preventDefault();
          if (!controller || !base || !draft || dirty === "saving") return;
          const error = validateForm(draft, t);
          if (error) {
            setFeedback({ kind: "error", text: error });
            return;
          }
          const operations = formOperations(base.value, draft);
          if (!operations.length) {
            setFeedback({ kind: "info", text: t("unchanged") });
            return;
          }
          setDirty("saving");
          setFeedback(null);
          try {
            const accepted = await controller.mutate(operations, base.revision);
            if (!mounted.current) return;
            if (!accepted) {
              setDirty(true);
              setFeedback({ kind: "error", text: t("saveRejected") });
              if (controller.state?.value) setBase({ value: structuredClone(controller.state.value), revision: controller.state.revision });
              return;
            }
            if (controller.state?.value) setBase({ value: structuredClone(controller.state.value), revision: controller.state.revision });
            setDirty(false);
            setStatusResult({ state: "checking", code: "worker_starting" });
            setFeedback({ kind: "info", text: t("saved") });
            // Save lifecycle is deliberately independent of a running test's request identity.
            void refreshStatus();
          } catch (error2) {
            console.error("[loom-config] save failed", error2);
            if (!mounted.current) return;
            setDirty(true);
            setFeedback({ kind: "error", text: t("saveFailed") });
            if (controller.state?.value) setBase({ value: structuredClone(controller.state.value), revision: controller.state.revision });
          }
        };
        if (!controller || !state || state.status === "loading") return h("div", { className: "loom-form", role: "status" }, h("style", null, styleText), h("p", null, t("loading")));
        if (!state.value) return null;
        const disabled = !state.writable || dirty === "saving" || !draft || !base;
        return h(
          "form",
          { className: "loom-form", "data-loom-config": LOOM_ENTRY_ID, onSubmit: save },
          h("style", null, styleText),
          h(ConnectionStatus, {
            result: statusResult,
            testing,
            reconnecting,
            canReconnect: state.value.enabled && state.value.allow_workers && state.value.executor !== "unsupported",
            connectionAvailable: Boolean(connection?.reconnectWorker),
            dirty,
            onReconnect: reconnectWorker,
            t,
          }),
          h("div", { className: "loom-intro" }, h("h3", null, t("title")), h("p", null, t("intro"))),
          h(
            "section",
            { className: "loom-section", "aria-labelledby": "loom-connection-title" },
            h("h4", { id: "loom-connection-title" }, t("connection")),
            h(
              "div",
              { className: "loom-enable" },
              h("div", { className: "loom-enable-copy" }, h("strong", null, t("workerEnabled")), h("p", null, t("workerHint"))),
              h("button", { type: "button", role: "switch", className: "loom-switch", "aria-checked": draft?.enabled === true, "aria-label": t("workerEnabled"), disabled, onClick: () => edit("enabled", !draft.enabled) }, h("span", { "aria-hidden": true }))
            ),
            draft ? h(Field, { id: "loom-base-url", label: t("baseUrl"), hint: t("baseUrlHint"), value: draft.base_url, disabled, onChange: (value) => edit("base_url", value) }) : null,
            draft ? h(Field, { id: "loom-enrollment", label: t("enrollmentCode"), hint: t("enrollmentHint"), value: draft.enrollment_code, type: "password", disabled, onChange: (value) => edit("enrollment_code", value) }) : null
          ),
          draft ? h(
            "details",
            { className: "loom-details" },
            h("summary", null, h("h4", null, t("advanced")), h("p", null, t("advancedHint"))),
            h(AdvancedEditor, { draft, edit, disabled, t })
          ) : null,
          feedback ? h("p", { className: feedback.kind === "error" ? "loom-error" : "loom-feedback", role: feedback.kind === "error" ? "alert" : "status" }, feedback.text) : null,
          !state.writable ? h("div", { className: "loom-note" }, h("p", null, t("readOnly"))) : null,
          !state.value.enabled ? h("div", { className: "loom-note" }, h("p", null, t("hostSwitchHint"))) : null,
          h(
            "div",
            { className: "loom-actions" },
            h("button", { type: "submit", className: "loom-button primary", disabled }, dirty === "saving" ? t("saving") : t("save")),
            h("button", {
              type: "button",
              className: "loom-button",
              disabled: disabled || dirty !== true,
              onClick: () => {
                setDraft(readFormDefaults(base.value, defaults));
                setDirty(false);
                setFeedback(null);
              }
            }, t("cancel"))
          ),
          h("details", { className: "loom-details" },
            h("summary", null, h("h4", null, t("testTitle")), h("p", null, t("testHint"))),
            h("section", { className: "loom-section loom-troubleshoot", "aria-labelledby": "loom-test-description" },
              h("p", { id: "loom-test-description" }, t("testHint")),
              h("button", { type: "button", className: "loom-button", "data-loom-test": "connection", disabled: disabled || testing || Boolean(dirty), onClick: testConnection }, testing ? t("testing") : t("test")),
              Boolean(dirty) ? h("p", { role: "status" }, t("saveBeforeTest")) : null,
              testResult ? h("div", { className: `loom-note ${testResult.state === "failed" ? "loom-error" : ""}`, role: testResult.state === "failed" ? "alert" : "status", "data-loom-test-state": testResult.state },
                h("strong", null, testResult.state === "ready" || testResult.state === "heartbeat_ok" ? t("testPassed") : testResult.state === "checking" ? t("statusChecking") : testResult.state === "failed" ? t("statusFailed") : t("testFailure")),
                testResult.message ? h("p", null, testResult.message) : null,
                testResult.code ? h("p", null, `${t("failureCode")}: ${testResult.code}${testResult.status ? ` (HTTP ${testResult.status})` : ""}`) : null,
                testResult.node_id ? h("p", null, `${t("nodeId")}: ${testResult.node_id}`) : null) : null)),
          h("p", { className: "loom-next" }, t("nextStep"))
        );
      }
      function RegisteredForm({ configForms, t, connection }) {
        const [, force] = React.useReducer((value) => value + 1, 0);
        const form = configForms.get(LOOM_ENTRY_ID);
        const suggested = configForms.get(LOOM_DEFAULTS_ID);
        React.useEffect(() => {
          const unlistenForm = form.subscribe(force);
          const unlistenDefaults = suggested.subscribe(force);
          return () => {
            unlistenForm();
            unlistenDefaults();
          };
        }, [form, suggested]);
        const snapshot = form.getSnapshot();
        const defaults = suggested.getSnapshot().value || { state_dir: "", artifact_dir: "" };
        const controller = { state: snapshot, mutate: (...args) => form.mutate(...args) };
        return h(NodeForm, { controller, defaults, t, connection });
      }
      return {
        inject: ["slots", "locale", "configForms", "remote"],
        async apply(ctx) {
          ctx.effect(() => ctx.locale.register("loomDshNode", dictionaries), "loom-config-locale");
          const schema = z.object({ state: z.string().min(1), code: z.string().min(1), stage: z.string().optional(), status: z.number().optional(), message: z.string().optional(), node_id: z.string().optional(), installation_id: z.string().optional(), expires_at: z.string().optional() });
          const descriptors = ["testConnection", "getConnectionStatus", "reconnectWorker"].map((method) => ({ id: `@loom/dsh-loom/connection-client#loomNodeConnection/${method}`, service: "loomNodeConnection", namespace: "loomNodeConnection", method, invocation: { kind: "direct" }, parameters: [], result: { mode: "strict", typeSymbol: "@loom/dsh-loom/connection#ConnectionResult", create: () => schema }, ...(method === "testConnection" ? { cancellation: { parameter: "signal" } } : {}) }));
          let unmount;
          try {
            unmount = await ctx.remote.$mount({ package: "@loom/dsh-loom/connection-client", descriptors });
          } catch (error) { console.error("[loom-config] connection check service unavailable", error); }
          const register = (scope, connection) => {
            const t = scope.locale.bind("loomDshNode");
            scope.effect(() => scope.slots.inject("plugins.bundle.config", () => {
              const registration = scope.slots.register({
                name: "plugins.bundle.config",
                key: "@loom/dsh-loom",
                locale: "loomDshNode"
              }, (props) => h(RegisteredForm, { configForms: scope.configForms, t, connection, ...props }));
              return registration;
            }), "loom-config-ui");
          };
          const ui = unmount
            ? ctx.inject(["remote.loomNodeConnection", "slots", "locale", "configForms"], scope => register(scope, scope.remote.loomNodeConnection))
            : ctx.inject(["slots", "locale", "configForms"], scope => register(scope, undefined));
          return async () => {
            await ui.dispose();
            await unmount?.();
          };
        }
      };
    }
  });
})();
