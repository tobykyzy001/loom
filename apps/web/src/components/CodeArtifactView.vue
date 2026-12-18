<script setup lang="ts">
import { computed } from 'vue'
import type { ArtifactContent, Ticket } from '../api/types'
import { codeArtifactPresentation } from '../lib/codeEvidence'

const props = defineProps<{ ticket: Ticket; artifact: ArtifactContent; artifacts?: ArtifactContent[] }>()
const view = computed(() => codeArtifactPresentation(props.ticket, props.artifact, props.artifacts))
</script>

<template>
  <section class="code-artifact" aria-label="已下载产物内容；结构关联不替代中心权威校验">
    <header class="artifact-heading" :data-code-kind="view.kind">
      <div><span class="label">已下载内容</span><code class="artifact-name">{{ view.name ?? '未命名 Artifact' }}</code></div>
      <span v-if="view.kind === 'change'" class="label">源码 Diff · 固定 fixture</span>
      <span v-else-if="view.kind === 'verification'" class="label">固定 node:test 验证</span>
      <span v-else-if="view.kind === 'read'" class="label">固定受限读取证据</span>
      <span v-else class="label">原始文本</span>
    </header>
    <p v-if="view.kind === 'unsupported' && view.reason === 'incomplete_relation'" class="incomplete" role="note">证据关联不完整；仅提供当前原始内容，未确认到对应Attempt或验证状态。</p>
    <p class="boundary">{{ view.kind === 'unsupported' ? '未识别为关联代码证据；仅展示当前内容。' : '仅结构化关联已下载的授权内容；权威校验中心仍为最终依据，此处不独立验证 Artifact 字节摘要。' }}</p>

    <template v-if="view.kind === 'read'">
      <dl class="facts code-provenance-grid" aria-label="Bounded source read evidence">
        <div><dt>来源文件</dt><dd><code>{{ view.path }}</code></dd></div>
        <div><dt>来源 SHA-256</dt><dd><code>{{ view.sha256 }}</code></dd></div>
        <div><dt>DSH Session</dt><dd><code>{{ view.sessionId }}</code></dd></div>
        <div><dt>公开范围</dt><dd>读取已核验；不公开源文件原文、工具参数或助手转录。</dd></div>
      </dl>
      <p class="boundary">该证据来自认证 Node 与实际来源字节的关系，不是通用转录脱敏器，也不证明未授权内容可见。完整宿主原文不属于此交付。</p>
    </template>

    <template v-if="view.kind === 'change'">
      <div class="code-summary-strip">
        <span class="label">源码 Diff · 固定 fixture</span>
        <span class="mono">{{ view.path }}</span>
        <span class="mono">Attempt {{ view.relation.attempt }} · Report {{ view.relation.reportStatus }}</span>
      </div>
      <div class="code-diff" role="group" aria-label="Unified diff as literal text" aria-live="polite">
        <div v-for="(line, index) in view.lines" :key="index" :class="['code-diff-line', line.kind]"><span class="line-number" aria-hidden="true">{{ index + 1 }}</span><span>{{ line.text || ' ' }}</span></div>
      </div>
      <dl class="facts code-provenance-grid" aria-label="Source change and association">
        <div><dt>路径</dt><dd><code>{{ view.path }}</code></dd></div>
        <div><dt>Attempt</dt><dd>{{ view.relation.attempt }}</dd></div>
        <div><dt>Assignment / Effect</dt><dd><code>{{ view.relation.assignmentId }}</code><br><code>{{ view.relation.effectId }}</code></dd></div>
        <div><dt>Report</dt><dd>{{ view.relation.reportStatus }}</dd></div>
        <div><dt>Previous source SHA-256</dt><dd><code>{{ view.previousSha256 }}</code></dd></div>
        <div><dt>Current source SHA-256</dt><dd><code>{{ view.sha256 }}</code></dd></div>
        <div><dt>Verification Artifact</dt><dd><code>{{ view.relation.verificationArtifactId }}</code></dd></div>
        <div><dt>Session</dt><dd><code>{{ view.relation.sessionId }}</code></dd></div>
      </dl>
    </template>

    <template v-else-if="view.kind === 'verification'">
      <div class="code-summary-strip">
        <span class="label">固定 node:test 验证</span>
        <span class="mono">Attempt {{ view.relation.attempt }} · Report {{ view.relation.reportStatus }}</span>
        <span class="mono">Exit <code>{{ view.exitCode }}</code> · <strong :class="view.passed ? 'passed' : 'failed'">{{ view.passed ? 'PASSED' : 'FAILED' }}</strong></span>
      </div>
      <section class="code-verification-result test-output" :class="view.passed ? 'output-passed' : 'output-failed'" aria-label="Fixed node test result" :data-exit-code="view.exitCode" :data-report-status="view.relation.reportStatus" :data-assignment-id="view.relation.assignmentId" aria-live="polite">
        <p class="test-command mono"><code>{{ view.command }}</code></p>
        <h3>stdout <span class="label">bounded plain text</span></h3><pre>{{ view.stdout }}</pre>
        <h3>stderr <span class="label">bounded plain text</span></h3><pre>{{ view.stderr }}</pre>
      </section>
      <dl class="facts code-provenance-grid" aria-label="Verification result and association">
        <div><dt>Fixed command</dt><dd><code>{{ view.command }}</code></dd></div>
        <div><dt>Exit code / result</dt><dd><code>{{ view.exitCode }}</code> · <strong :class="view.passed ? 'passed' : 'failed'">{{ view.passed ? 'PASSED' : 'FAILED' }}</strong></dd></div>
        <div><dt>Previous test exit</dt><dd><code>{{ view.previousTestExitCode }}</code></dd></div>
        <div><dt>Attempt / Report</dt><dd>{{ view.relation.attempt }} · {{ view.relation.reportStatus }}</dd></div>
        <div><dt>Assignment / Effect</dt><dd><code>{{ view.relation.assignmentId }}</code><br><code>{{ view.relation.effectId }}</code></dd></div>
        <div><dt>Source / verification Artifact</dt><dd><code>{{ view.relation.sourceArtifactId }}</code><br><code>{{ view.artifactId }}</code></dd></div>
        <div><dt>Source path</dt><dd><code>{{ view.relation.path }}</code></dd></div>
        <div><dt>Previous source SHA-256</dt><dd><code>{{ view.relation.previousSha256 }}</code></dd></div>
        <div><dt>Current source SHA-256</dt><dd><code>{{ view.relation.sha256 }}</code></dd></div>
        <div><dt>Edit / verification Result</dt><dd><code>{{ view.relation.editResultId }}</code><br><code>{{ view.relation.verificationResultId }}</code></dd></div>
      </dl>
    </template>
    <details v-if="view.kind !== 'unsupported' && view.kind !== 'read'" class="original-bytes"><summary>当前 Artifact 原文（未修改）</summary><pre class="artifact-content" aria-label="Original downloaded artifact bytes">{{ artifact.content }}</pre></details>
    <pre v-else-if="view.kind === 'unsupported'" class="artifact-content" aria-label="Original artifact text" aria-live="polite">{{ view.content }}</pre>
    <details v-else-if="view.kind === 'read'" class="original-bytes"><summary>公开的结构化证明（已裁剪）</summary><pre class="artifact-content" aria-label="Bounded public read proof">{{ view.originalContent }}</pre></details>
  </section>
</template>

<style scoped>
.code-artifact { min-width: 0; max-width: 100%; color: var(--text-secondary); font-size: var(--text-sm); line-height: 1.65; }
.code-summary-strip {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px 12px;
  padding: 10px 12px;
  margin-bottom: 12px;
  border: 1px solid var(--border-hairline);
  border-radius: var(--radius-md);
  background: var(--bg-subtle);
  font-size: var(--text-xs);
}
.artifact-heading { display: flex; align-items: center; justify-content: space-between; gap: 8px 12px; flex-wrap: wrap; margin-bottom: 12px; }
.artifact-heading > div { min-width: 0; display: flex; flex-direction: column; gap: 3px; }
.artifact-name, .facts code { min-width: 0; overflow-wrap: anywhere; word-break: break-word; }
.artifact-name { color: var(--text-primary); font-size: var(--text-sm); font-weight: 600; }
.label { color: var(--text-tertiary); font-size: var(--text-xs); line-height: 1.5; margin-left: 7px; }
.artifact-heading > div > .label { margin-left: 0; }
.boundary { color: var(--text-tertiary); font-size: var(--text-xs); line-height: 1.65; margin: 10px 0; overflow-wrap: anywhere; }
.incomplete { background: var(--danger-bg); border: 1px solid var(--danger-border); color: var(--danger-fg); padding: 10px 12px; border-radius: var(--radius-md); margin: 10px 0; font-size: var(--text-sm); }
.facts,
.code-provenance-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(240px, 100%), 1fr));
  gap: 12px 18px;
  margin: 16px 0;
  padding: 14px;
  border: 1px solid var(--border-hairline);
  border-radius: var(--radius-md);
  background: var(--bg-subtle);
}
.facts > div,
.code-provenance-grid > div { min-width: 0; overflow-wrap: anywhere; }
.facts dt,
.code-provenance-grid dt { color: var(--text-tertiary); font-size: var(--text-xs); line-height: 1.5; }
.facts dd,
.code-provenance-grid dd { min-width: 0; margin: 4px 0 0; color: var(--text-primary); font-size: var(--text-sm); overflow-wrap: anywhere; }
.code-diff {
  max-width: 100%;
  border: 1px solid var(--border-code);
  border-radius: var(--radius-md);
  background: var(--bg-code);
  color: var(--text-primary);
  font: 12.5px/1.65 var(--font-mono);
  overflow-x: auto;
}
.code-diff-line { display: flex; min-width: min-content; white-space: pre-wrap; overflow-wrap: anywhere; }
.code-diff-line + .code-diff-line { border-top: 1px solid var(--border-subtle); }
.code-diff-line.removed { background: var(--diff-del-bg); color: var(--diff-del-fg); }
.code-diff-line.added { background: var(--diff-add-bg); color: var(--diff-add-fg); }
.code-diff-line.heading { background: var(--diff-hunk-bg); color: var(--diff-hunk-fg); }
.code-diff-line > span:last-child { min-width: 0; padding: 2px 12px 2px 0; }
.line-number { user-select: none; flex: 0 0 38px; margin-right: 10px; padding: 2px 6px 2px 0; text-align: right; color: var(--text-tertiary); background: var(--bg-subtle); border-right: 1px solid var(--border-code); }
.test-command { display: block; margin-bottom: 8px; padding: 6px 10px; border-radius: var(--radius-sm); background: var(--bg-subtle); border: 1px solid var(--border-subtle); font-family: var(--font-mono); font-size: var(--text-xs); color: var(--text-primary); overflow-wrap: anywhere; }
.test-output { max-width: 100%; max-height: 320px; overflow: auto; border: 1px solid var(--border-code); border-radius: var(--radius-md); background: var(--bg-code); padding: 12px; }
.test-output.output-passed { border-color: var(--success-border); }
.test-output.output-failed { border-color: var(--danger-border); }
.test-output h3 { color: var(--text-primary); font-size: var(--text-sm); margin: 6px 0; }
.test-output h3 .label { margin-left: 5px; }
.test-output pre, .artifact-content {
  min-width: 0;
  max-width: 100%;
  margin: 0;
  border: 1px solid var(--border-code);
  border-radius: var(--radius-md);
  background: var(--bg-code);
  color: var(--text-primary);
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  word-break: break-word;
  font: 12.5px/1.65 var(--font-mono);
}
.test-output pre { padding: 10px 12px; background: var(--bg-surface); }
.artifact-content { max-height: 520px; padding: 16px; overflow: auto; }
.original-bytes { min-width: 0; margin-top: 16px; }
.original-bytes > summary { color: var(--text-secondary); font-size: var(--text-sm); }
.original-bytes[open] > summary { margin-bottom: 10px; }
.passed { color: var(--success-fg); }
.failed { color: var(--danger-fg); }
@media (max-width: 680px) {
  .artifact-heading { align-items: flex-start; }
  .facts, .code-provenance-grid { grid-template-columns: minmax(0, 1fr); gap: 12px; }
  .code-diff, .test-output pre, .artifact-content { font-size: var(--text-xs); }
  .artifact-content { padding: 12px; }
  .line-number { flex-basis: 32px; margin-right: 8px; }
}
</style>
