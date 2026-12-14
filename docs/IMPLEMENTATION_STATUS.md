# Implementation status

Updated: 2026-12-13. The DSH host compatibility range across `@loom/dsh-loom`, Rust Concierge, Web evidence verification and harness/live fixtures has been cut over to `>=0.3.0-rc.1 <0.4.0-0` (targeting `@deepseek-ai/dsh@0.3.0-rc.1` with `@deepseek-ai/cordis@4.2.0`, `@deepseek-ai/schemastery@3.20.0`, `@deepseek-ai/cosmokit@1.10.0`, and `engines.node` `^24.22.3 || >=26.13.1`, dropping `0.2.x` compatibility). Live runtime re-verification on an installed `0.3.0-rc.1` Host remains **NOT RUN** until executed in a local environment with DSH `0.3.0-rc.1` installed. Complete M0/M0.5 acceptance remains open and is governed by [the M0.5 gate plan](M0_5_GATE_PLAN.md).

This document is the current implementation summary and verification navigator. It is not the protocol specification, milestone definition, or a per-commit journal. Formal contracts remain in [architecture.md](../architecture.md), milestone scope in [roadmap.md](../roadmap.md), and test selection in [testing.md](../testing.md). Historical implementation increments, their original version/count context, and their safety/NOT RUN limits are preserved in [the implementation history](archive/2026-12-04_IMPLEMENTATION_HISTORY.md). The accepted defect checklist is separately preserved in [the resolved issue snapshot](archive/2026-11-28_RESOLVED_ISSUES.md).

## Current position

- **Deterministic single-host baseline:** the maintained entry is `node scripts/verify-baseline.mjs`. It uses a real Rust Concierge, authenticated HTTP, signed TypeScript and Rust Bare Local Nodes, actual files and durable records rather than `SyntheticCoordinator` as completion authority. The recorded macOS arm64 run passed 12 scenes and seven selected suites. This is bounded deterministic evidence, not Live DSH, Live LLM, mobile, other-OS, second-Host, or signed-deployment proof. See [DETERMINISTIC_BASELINE](DETERMINISTIC_BASELINE.md).
- **Accepted defect batch:** connection enrollment preflight is read-only and does not consume a code or create a Node/Grant/Ticket; shared and vendored JavaScript sources have a checked generation boundary; exact Installation identity, write/audit atomicity, timeout and stale-response handling, public Artifact/file fencing, and offline-shell update preservation retain their existing safety rules. The accepted verification record included Rust format/Clippy/workspace tests, shared Node, plugin, bundle preflight, Web/build and ServiceWorker tests, real Edge/native/Dsh scenarios, and the full deterministic baseline. Its detailed counts and commands are historical scoped evidence, not a claim that this documentation-only increment reran them.
- **Production Composer → DSH lifecycle:** `node tests/harness/composer-lifecycle.mjs` has a recorded 7-PASS, zero-network isolated rc.5 run through production Vue and Rust Concierge. It proved bounded read, traversal refusal, real cancellation, Host/Edge/center reopen and same-Session follow-up, ending with 4 Tickets / 4 Assignments / 4 Reports / 2 Artifacts / 1 Grant. This is not general natural-language quality, Live LLM, mobile, second-Host, or overall M0 acceptance. See [COMPOSER_LIFECYCLE](../tests/harness/COMPOSER_LIFECYCLE.md).
- **Native Bare direct handoff:** `node tests/direct/bare-handoff.mjs` has a recorded 9-check PASS for the selected direct trim path between two logical identities on one physical macOS host. It verifies signed bytes, exact parent lineage, cancellation, Grant fences, Unknown preservation, source nonce reuse rejection and center reopen. It is not arbitrary handoff topology, remote/TLS, a second physical Host, another OS, or global exactly-once. See [tests/direct](../tests/direct/README.md).
- **Accepted follow-up corrections:** exact revoked-Installation replay retains the original identity/timestamp without a new audit; poll notification is registered before synchronized state inspection to close the missed-wakeup gap; PWA fingerprints include recursive public inputs and byte-identical restoration reproduces the same version; HTTP deadlines remain active during response-body decoding and remain distinct from caller cancellation.

## 2026-12-04 M0.5 implementation increments

- **A-1 / fixture isolation and host negotiation:** production model routes use exact registered descriptors, fresh public adapter observations and the `>=0.3.0-rc.1 <0.4.0-0` semantic range (cut over from `>=0.2.2-rc.3 <0.3.0-0`, dropping `0.2.x` compatibility) plus capability checks and Cordis 4.2 uninjected-service property guards. Fixed Stub/tools remain explicit fixtures, not production defaults. The active ticket path uses the same route as immutable registration and current placement. Historical isolated `0.2.2-rc.5` checks passed on 2026-12-04; re-running isolated DSH suites against an installed `0.3.0-rc.1` Host remains **NOT RUN**.
- **A-2 / central and Worker budgets:** schema 17 adds exact decimal Ticket/UTC-day usage, idempotent facts and extension history. Turn, Token, daily Token, cost, retry and unknown-cost guards stop new Provider/Tool calls, preserve real Effects and expose `budget_exceeded` independently. Usage can be zero-delta without duplicate charging; daily aggregates are central-only projections. Explicit extension and subsequent explicit retry preserve scope/history and use transactionally audited admission. Web budget editing, display and extension are connected.
- **A-3 / read-only Planner:** versioned `PlanDraft/TicketDraft`, three authenticated routes and a Web editor generate/edit/discard drafts without writing Ticket, Grant, Binding, Assignment, Message, Effect or Audit. Planner only reads explicitly selected scopes and confirmed Memory metadata, marks gaps rather than rebinding, and confirms through ordinary `POST /tickets`. Confirmation can add a bounded Live budget; it never starts a Provider by itself.
- **A-4 / first Slack Connector:** `packages/im-slack` verifies Slack v0 raw-byte HMAC, explicit Principal/Source/Thread mappings and bounded commands. It implements duplicate/out-of-order/restart handling, approve/reject, restricted execution, outbox replies and artifact references without automatic Grants. Deterministic unit tests and a real Rust loopback pass; the actual Slack App/public HTTPS/API acceptance is NOT RUN.
- **A-5 production prerequisites:** `loom.read-evidence.v2` binds ordinary `read`, actual source bytes/path/hash, complete read window, same-Assignment Session and summary. Generic Worktree `change/test/provenance/effect v2` independently rebuilds real baseline/final bytes and binds Git/Grant/Lease/test evidence; success, failure, cancellation, budget and Unknown remain distinct. `node tests/live/document-prerequisite.mjs`, `node tests/live/git-prerequisite.mjs` and the combined `node tests/live/prerequisite-report.mjs` are the maintained zero-Provider proof entries. Live Provider, real Slack, physical iOS/Android and full A-5 remain NOT RUN.
- **B-1 / B-2 / B-3 engineering governance:** `api.rs` is a 485-line composition layer with 12 route domains, `workspace.ts` a 25-line aggregate preserving 53 public exports, and `maintenance.rs` a 16-line domain module entry. Status and roadmap documents retain current facts and navigation while snapshots preserve historical detail; temporary-evidence Markdown links were removed from the main documents.

Current regression exits are recorded under **Verification and limits** below. Local deterministic, offline-isolated DSH and loopback proofs do not become Live/physical-device evidence.

## Current domain evidence and contracts

The following are the stable entry points for the implementation facts that remain in force. Their negative cases and limitations are part of the contract; do not replace them with a summary badge or a historical temporary proof path.

| Domain | Stable source | Current bounded fact |
| --- | --- | --- |
| Ticket/Grant/Lease, admission, replay, cancellation, Unknown Effect | [architecture.md](../architecture.md), [tests/runner/README.md](../tests/runner/README.md) | Rust Concierge is authoritative. ACK is admission, not completion; stop/reconcile and ordinary replay stay separate; unknown effects require reconciliation rather than blind retry. |
| Deterministic integration and native recovery | [DETERMINISTIC_BASELINE](DETERMINISTIC_BASELINE.md), [BASELINE.md](../BASELINE.md) | Real process exits, artifacts, hashes, durable facts, replay and restart checks define PASS. An opt-in probe or unselected suite remains NOT RUN. |
| DSH package, Host lifecycle and Composer | [tests/harness/BUNDLE_PREFLIGHT.md](../tests/harness/BUNDLE_PREFLIGHT.md), [tests/harness/BUNDLE_LIFECYCLE.md](../tests/harness/BUNDLE_LIFECYCLE.md), [COMPOSER_LIFECYCLE](../tests/harness/COMPOSER_LIFECYCLE.md) | Source preflight, isolated installation/update/restart, actual SDK tool behavior and Session resume are separate evidence layers. Production defaults remain safe/off unless explicitly configured. |
| Browser, Source approval and PWA | [tests/browser/README.md](../tests/browser/README.md), [tests/sources/README.md](../tests/sources/README.md) | Desktop Edge covers real Vue/Rust/Local Node flows, explicit approval/retry/revocation, stale-read disclosure, bounded Artifact bytes and public static-shell offline recovery. A 390px desktop viewport is not a physical phone. |
| Restricted code and sensitive-read evidence | [CODE_TASK](../tests/harness/CODE_TASK.md), [SENSITIVE_READ](../tests/harness/SENSITIVE_READ.md) | Fixed DSH fixtures have byte-backed edit/test provenance and explicit failed/cancelled/unknown distinctions. Public projections exclude private transcripts, tool arguments and raw proof columns. This is not generic coding, shell, DLP, or Live-provider support. |
| Projects and local device/model observations | [tests/projects/README.md](../tests/projects/README.md), [tests/model-inventory/README.md](../tests/model-inventory/README.md), [tests/models/README.md](../tests/models/README.md) | Git/non-Git and hardware/model facts retain source, freshness and unknown states. Read-only probes disable configured `core.fsmonitor`; observations do not create activation, installation, invocation, or Grant. |
| Memory, observations and Skill replay | [tests/observations/README.md](../tests/observations/README.md), [tests/skills/README.md](../tests/skills/README.md) | Explicit Memory and its audit are atomic; source/scope relations are checked. Candidates remain reviewable/editable/withdrawable and Saved Skill is not a standing Grant. Automatic habit learning is not established. |
| Document pipeline and direct Artifact handoff | [tests/pipeline/README.md](../tests/pipeline/README.md), [tests/direct/README.md](../tests/direct/README.md) | The supported pipeline is bounded, with immutable parent identity and cancellation recovery. Direct transfer is limited to the selected small text path and current Grant/Lease/signature fences. |
| Bare package and synthetic install planning | [BARE_PACKAGE](BARE_PACKAGE.md), [tests/install/README.md](../tests/install/README.md) | Current macOS arm64 package bytes/manifests can be checked without execution or registration. Synthetic plans, approvals, Unknown and rollback do not imply physical deployment. |

## Still-effective safety boundaries

- Registration, discovery, capability reports, priority, reachability, online/offline state and model catalogs are facts, not Grants. Installation, activation, registration and execution eligibility remain separate.
- Grant and Lease are versioned and exact for Node/Installation/Worker/root/scope. A sibling identity or another apparently usable Worker is not an automatic substitute. Revoked or stale authority cannot be revived by replay, retry, cache, approval, or a new UI selection.
- Side effects use at-least-once delivery plus reconciliation. HTTP 200, an empty outbox, a saved local completion, or a visible UI status alone is not end-to-end success. Unknown Outcome/Effect is not silently converted to success, failure, cancellation, or rollback.
- Retry is allowed only by the formal state contract and retains the original Grant/digest/physical scope. Waiting approval cannot use ordinary retry as an approval bypass. Historical Source text and frozen specs are not continuing authorization.
- Business writes and their owning audits must commit atomically. Additive migrations preserve old Tickets, Grants, Artifacts, Effects, lineage and audit history. Public DTOs use explicit projections rather than private SQL fields, prompts, credentials, tool arguments, or transcripts.
- Artifact access verifies owner, real bytes, hash, safe storage path, encoding and lineage. Display filtering or process folding changes visibility only; it does not delete messages or change authority. Offline public-shell availability does not provide offline Ticket/Grant/Artifact permission.
- Tests use owned isolated roots, databases, ports, browsers and DSH Profiles. They do not modify production Profiles, OS credential stores, private user projects, or unrelated processes. Secrets and private keys stay out of reports and logs.

## Verification navigation

Use [testing.md](../testing.md) to choose the smallest relevant suite. Frequently used maintained entries are:

```sh
node scripts/verify-baseline.mjs
node tests/harness/composer-lifecycle.mjs
node tests/direct/bare-handoff.mjs
node tests/runner/durable-fence.mjs
node tests/browser/run.mjs --keep-evidence
node tests/sources/browser.mjs
```

The 2026-12-04 M0.5 execution run and its final rechecks recorded these exits; counts are scoped to that working tree and are not Live/device claims:

| Command / entry | Recorded result |
| --- | --- |
| `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` | PASS |
| `cargo test --workspace --locked` | Concierge 202 passed + integration 2 passed + one explicit hardware probe ignored; Node 48; Protocol 41; doc-tests PASS |
| `node --test plugins/dsh-loom/test/*.test.js plugins/dsh-loom/test/*.test.mjs` | 168 passed |
| `pnpm --dir packages/node-client test` | 44 passed |
| `pnpm --dir apps/web typecheck && pnpm --dir apps/web test && pnpm --dir apps/web build` | 35 files / 299 tests and production build PASS |
| `node tests/harness/bundle-preflight.mjs` | 31 passed, network_used=false |
| `node scripts/verify-baseline.mjs` | 12 scenes + seven selected suites, OVERALL PASS |
| `node tests/harness/composer-lifecycle.mjs` | 7 lifecycle checks PASS |
| `node tests/harness/real-model-binding.mjs` and `node tests/harness/real-model-text.mjs` | isolated DSH invocation/binding checks PASS with explicit bounded budgets |
| `node tests/live/document-prerequisite.mjs` | ordinary read v2 PASS, live_provider_calls=0, a5_status=NOT_RUN |
| `node tests/live/git-prerequisite.mjs` | success/failure/write/cancel/unknown all PASS, five Attempts / ten real Artifacts, a5_status=NOT_RUN |
| `node tests/live/prerequisite-report.mjs` | three production prerequisites rebuilt and PASS; live_provider_calls=0; output is git-ignored |
| `pnpm --dir packages/im-slack test:unit` and `pnpm --dir packages/im-slack test:integration` | 17 unit tests + one real Rust loopback PASS |

Consult each linked specialty README for prerequisites, output ownership, exact assertions, and cleanup rules.

## Not yet accepted by evidence

The following remain **NOT RUN** or incomplete for overall M0/M0.5 and later milestone acceptance:

- Live LLM/provider daily tasks, including real document work and a real Git Worktree code change with budget/fuse enforcement, success/failure/cancel/restart coverage and measured token/cost evidence.
- A real IM platform with authenticated Principal mapping, idempotent/reordered event handling, explicit approval/refusal, bounded execution, result/Artifact replies and restart recovery. Existing web Source and fixed phrases are not that evidence.
- Physical iOS and Android lockscreen, process kill, network switch, expired authentication, sensitive approval, true push/SSE and background-lifecycle validation. Desktop narrow viewports and public offline-shell tests do not substitute.
- A second physical Host, non-loopback TLS/remote deployment, large/cross-host Artifact transfer and the real `/nodes/effects/reconcile` protocol; Compose 1+3 remains deferred.
- Linux/Windows Host validation, signed installers/background services, production OS Credential Store/Keychain integration, Tauri shells, a second real Harness Adapter and general multi-device lifecycle support.
- Fresh real-GUI visual review outside the specifically recorded desktop/browser fixtures; arbitrary natural-language intent, generic code Agent/Shell, generic transcript DLP, general DAG/model/provider lifecycle, automatic habit learning and independently certified ecosystem support.

The M0.5 A-1–A-5 and B-1/B-2 scope and release gates remain in [M0_5_GATE_PLAN.md](M0_5_GATE_PLAN.md). A-1, A-2, A-3 and B-1/B-2 are checked from the runs above; real Slack (A-4) and the combined real Live/mobile acceptance (A-5) deliberately remain unchecked. Full M0/M0.5 is therefore not declared complete.

## Historical record

Per-commit checkpoints, older suite totals, defect narratives, migration details, superseded RED/PASS sequences and machine-specific diagnostics are retained in:

- [Implementation history through 2026-12-04](archive/2026-12-04_IMPLEMENTATION_HISTORY.md)
- [Roadmap history through 2026-12-04](archive/2026-12-04_ROADMAP_HISTORY.md)
- [Accepted 2026-11-28 defect batch](archive/2026-11-28_RESOLVED_ISSUES.md)

Historical PASS applies only to its recorded source, environment and selected command. It is never inherited as a current run by a later milestone or edit.
