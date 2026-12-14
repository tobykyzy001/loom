(() => {
  // Loom node configuration, delivered to DSH's supported Client module loader.
  // Generated from this view, client-config.mjs, client-requests.mjs and client-locales.json.
  window.__ModuleLoader__.load({
    id: "@loom/dsh-loom",
    factory(require2) {
      const React = require2("react");
      const { z } = require2("zod");
      const h = React.createElement;
      // LOOM_CLIENT_CONFIG_INJECTION
      // LOOM_CLIENT_REQUESTS_INJECTION
      const dictionaries = /* LOOM_CLIENT_LOCALES_INJECTION */null/* LOOM_CLIENT_LOCALES_END */;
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
