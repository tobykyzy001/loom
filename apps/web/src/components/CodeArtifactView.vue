<script setup lang="ts">
import { computed } from 'vue'
import type { ArtifactContent, Ticket } from '../api/types'
import { codeArtifactPresentation } from '../lib/codeEvidence'

const props = defineProps<{ ticket: Ticket; artifact: ArtifactContent; artifacts?: ArtifactContent[] }>()
const view = computed(() => codeArtifactPresentation(props.ticket, props.artifact, props.artifacts))
</script>

<template>
  <section class="code-artifact" aria-label="已下载产物内容；结构关联不替代中心权威校验">
    <header class="artifact-heading">
      <div><span class="label">已下载内容</span><code class="artifact-name">{{ view.name ?? '未命名 Artifact' }}</code></div>
      <span v-if="view.kind === 'change'" class="label">源码 Diff · 固定 fixture</span>
      <span v-else-if="view.kind === 'verification'" class="label">固定 node:test 验证</span>
      <span v-else-if="view.kind === 'read'" class="label">固定受限读取证据</span>
      <span v-else class="label">原始文本</span>
    </header>
    <p v-if="view.kind === 'unsupported' && view.reason === 'incomplete_relation'" class="incomplete" role="note">证据关联不完整；仅提供当前原始内容，未确认到对应Attempt或验证状态。</p>
    <p class="boundary">{{ view.kind === 'unsupported' ? '未识别为关联代码证据；仅展示当前内容。' : '仅结构化关联已下载的授权内容；权威校验中心仍为最终依据，此处不独立验证 Artifact 字节摘要。' }}</p>

    <template v-if="view.kind === 'read'">
      <dl class="facts" aria-label="Bounded source read evidence">
        <div><dt>来源文件</dt><dd><code>{{ view.path }}</code></dd></div>
        <div><dt>来源 SHA-256</dt><dd><code>{{ view.sha256 }}</code></dd></div>
        <div><dt>DSH Session</dt><dd><code>{{ view.sessionId }}</code></dd></div>
        <div><dt>公开范围</dt><dd>读取已核验；不公开源文件原文、工具参数或助手转录。</dd></div>
      </dl>
      <p class="boundary">该证据来自认证 Node 与实际来源字节的关系，不是通用转录脱敏器，也不证明未授权内容可见。完整宿主原文不属于此交付。</p>
    </template>

    <template v-if="view.kind === 'change'">
      <dl class="facts" aria-label="Source change and association">
        <div><dt>路径</dt><dd><code>{{ view.path }}</code></dd></div>
        <div><dt>Attempt</dt><dd>{{ view.relation.attempt }}</dd></div>
        <div><dt>Assignment / Effect</dt><dd><code>{{ view.relation.assignmentId }}</code><br><code>{{ view.relation.effectId }}</code></dd></div>
        <div><dt>Report</dt><dd>{{ view.relation.reportStatus }}</dd></div>
        <div><dt>Previous source SHA-256</dt><dd><code>{{ view.previousSha256 }}</code></dd></div>
        <div><dt>Current source SHA-256</dt><dd><code>{{ view.sha256 }}</code></dd></div>
        <div><dt>Verification Artifact</dt><dd><code>{{ view.relation.verificationArtifactId }}</code></dd></div>
        <div><dt>Session</dt><dd><code>{{ view.relation.sessionId }}</code></dd></div>
      </dl>
      <div class="code-diff" role="group" aria-label="Unified diff as literal text" aria-live="polite">
        <div v-for="(line, index) in view.lines" :key="index" :class="['code-diff-line', line.kind]"><span class="line-number" aria-hidden="true">{{ index + 1 }}</span><span>{{ line.text || ' ' }}</span></div>
      </div>
    </template>

    <template v-else-if="view.kind === 'verification'">
      <dl class="facts" aria-label="Verification result and association">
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
      <section class="code-verification-result test-output" :class="view.passed ? 'output-passed' : 'output-failed'" aria-label="Fixed node test result" :data-exit-code="view.exitCode" :data-report-status="view.relation.reportStatus" :data-assignment-id="view.relation.assignmentId" aria-live="polite">
        <h3>stdout <span class="label">bounded plain text</span></h3><pre>{{ view.stdout }}</pre>
        <h3>stderr <span class="label">bounded plain text</span></h3><pre>{{ view.stderr }}</pre>
      </section>
    </template>
    <details v-if="view.kind !== 'unsupported' && view.kind !== 'read'" class="original-bytes"><summary>当前 Artifact 原文（未修改）</summary><pre class="artifact-content" aria-label="Original downloaded artifact bytes">{{ artifact.content }}</pre></details>
    <pre v-else-if="view.kind === 'unsupported'" class="artifact-content" aria-label="Original artifact text" aria-live="polite">{{ view.content }}</pre>
    <details v-else-if="view.kind === 'read'" class="original-bytes"><summary>公开的结构化证明（已裁剪）</summary><pre class="artifact-content" aria-label="Bounded public read proof">{{ view.originalContent }}</pre></details>
  </section>
</template>

<style scoped>
.code-artifact { min-width: 0; max-width: 100%; color: #334155; font-size: 13px; line-height: 1.65; }
.artifact-heading { display: flex; align-items: center; justify-content: space-between; gap: 8px 12px; flex-wrap: wrap; margin-bottom: 12px; }
.artifact-heading > div { min-width: 0; display: flex; flex-direction: column; gap: 3px; }
.artifact-name, .facts code { min-width: 0; overflow-wrap: anywhere; word-break: break-word; }
.artifact-name { color: #0f172a; font-size: 13px; }
.label { color: #526075; font-size: 12px; line-height: 1.5; margin-left: 7px; }
.artifact-heading > div > .label { margin-left: 0; }
.boundary { color: #526075; font-size: 12px; line-height: 1.65; margin: 10px 0; overflow-wrap: anywhere; }
.incomplete { background: #fef2f2; border: 1px solid #fecaca; color: #991b1b; padding: 10px 12px; border-radius: 8px; margin: 10px 0; font-size: 13px; }
.facts { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(260px, 100%), 1fr)); gap: 14px 22px; margin: 18px 0; }
.facts > div { min-width: 0; overflow-wrap: anywhere; }
.facts dt { color: #526075; font-size: 12px; line-height: 1.5; }
.facts dd { min-width: 0; margin: 4px 0 0; color: #1e293b; font-size: 13px; overflow-wrap: anywhere; }
.code-diff {
  max-width: 100%;
  border: 1px solid #e2e8f0;
  border-radius: 8px;
  background: #f8fafc;
  color: #0f172a;
  font: 12.5px/1.65 var(--mono, ui-monospace, SFMono-Regular, Consolas, monospace);
  overflow-x: auto;
}
.code-diff-line { display: flex; min-width: min-content; white-space: pre-wrap; overflow-wrap: anywhere; }
.code-diff-line + .code-diff-line { border-top: 1px solid rgba(226, 232, 240, .45); }
.code-diff-line.removed { background: #fee2e2; color: #991b1b; }
.code-diff-line.added { background: #dcfce7; color: #166534; }
.code-diff-line.heading { background: #eef2f7; color: #475569; }
.code-diff-line > span:last-child { min-width: 0; padding: 2px 12px 2px 0; }
.line-number { user-select: none; flex: 0 0 38px; margin-right: 10px; padding: 2px 0; text-align: right; color: #64748b; }
.test-output { max-width: 100%; max-height: 320px; overflow: auto; border: 1px solid #e2e8f0; border-radius: 8px; background: #f8fafc; padding: 12px; }
.test-output.output-passed { border-color: #a7f3d0; }
.test-output.output-failed { border-color: #fecaca; }
.test-output h3 { color: #334155; font-size: 13px; margin: 6px 0; }
.test-output h3 .label { margin-left: 5px; }
.test-output pre, .artifact-content {
  min-width: 0;
  max-width: 100%;
  margin: 0;
  border: 1px solid #e2e8f0;
  border-radius: 8px;
  background: #f8fafc;
  color: #0f172a;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  word-break: break-word;
  font: 12.5px/1.65 var(--mono, ui-monospace, SFMono-Regular, Consolas, monospace);
}
.test-output pre { padding: 10px 12px; background: #fff; }
.artifact-content { max-height: 520px; padding: 16px; overflow: auto; }
.original-bytes { min-width: 0; margin-top: 16px; }
.original-bytes > summary { color: #334155; font-size: 13px; }
.original-bytes[open] > summary { margin-bottom: 10px; }
.passed { color: #15803d; }
.failed { color: #b91c1c; }
@media (max-width: 520px) {
  .artifact-heading { align-items: flex-start; }
  .facts { grid-template-columns: minmax(0, 1fr); gap: 12px; }
  .code-diff, .test-output pre, .artifact-content { font-size: 12px; }
  .artifact-content { padding: 12px; }
  .line-number { flex-basis: 32px; margin-right: 8px; }
}
</style>
