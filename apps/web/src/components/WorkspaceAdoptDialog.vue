<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { AdoptWorkspaceInput, LoomNode, NodeWorkerSummary, ProjectMode } from '../api/types'
import AppIcon from './AppIcon.vue'

export interface AdoptTarget {
  node: LoomNode
  workspace: {
    workspace_id: string
    name: string
    canonical_path: string
    source: string
    status: string
    markers?: string[]
    git_detected?: boolean | null
    managed_project_id?: string | null
    bound_worker_ids?: string[]
    has_active_grant?: boolean
  }
}

const props = defineProps<{ target: AdoptTarget; busy?: boolean; error?: string; obscured?: boolean }>()
const ssr = typeof document === 'undefined'
const emit = defineEmits<{ close: []; submit: [value: AdoptWorkspaceInput] }>()

// Discovery is never permission: the dialog always starts in the safe state.
// read_only is the default mode, every Worker starts unchecked (the caller
// may pre-select a single-worker installation only through explicit props),
// and both minimal-Grant checkboxes are unchecked by default.
const initialWorkers = (): string[] => props.target.node.workers?.length === 1
  ? [workerIdOf(props.target.node.workers[0])].filter((id): id is string => Boolean(id))
  : []

function workerIdOf(worker: NodeWorkerSummary): string {
  return (worker.worker_id ?? worker.id ?? '').trim()
}

const form = ref({
  name: props.target.workspace.name,
  mode: 'read_only' as ProjectMode,
  workers: initialWorkers(),
  grantRead: false,
  grantWrite: false,
})
const dialog = ref<HTMLElement>()
const nameInput = ref<HTMLInputElement>()

const nodeId = computed(() => props.target.node.node_id ?? props.target.node.id)
const installationId = computed(() => props.target.node.installation_id ?? '')
const nodeTitle = computed(() => props.target.node.name?.trim() || nodeId.value)
const workspace = computed(() => props.target.workspace)
const workers = computed(() => props.target.node.workers ?? [])
const sourceLabel = computed(() => workspace.value.source === 'dsh_workspace_registry'
  ? 'DSH 工作区'
  : workspace.value.source === 'directory_scan'
    ? '目录扫描'
    : workspace.value.source === 'explicit_project_root'
      ? '显式配置'
      : workspace.value.source)
const modeLabel = computed(() => form.value.mode === 'read_write' ? '受控读写（仍需单独写 Grant）' : '只读项目（仅允许授权范围内读取）')
const selectedWorkers = computed(() => workers.value
  .map(workerIdOf)
  .filter((id): id is string => Boolean(id) && form.value.workers.includes(id)))
const grantOperations = computed<Array<'read' | 'write'>>(() => {
  const operations: Array<'read' | 'write'> = []
  if (form.value.grantRead) operations.push('read')
  if (form.value.grantWrite && form.value.mode === 'read_write') operations.push('write')
  return operations
})
const nameError = computed(() => {
  const name = form.value.name.trim()
  if (!name) return '请填写项目名称。'
  if (name.length > 200) return '项目名称不能超过 200 个字符。'
  if (/[\u0000-\u001f\u007f]/.test(name) || name.includes('/') || name.includes('\\')) return '项目名称不能包含控制字符或路径分隔符。'
  return ''
})
const grantError = computed(() => (grantOperations.value.length > 0 && selectedWorkers.value.length === 0)
  ? '如需同时创建 Grant，请至少勾选一个执行 Worker。'
  : '')
const canSubmit = computed(() => !props.busy && !nameError.value && !grantError.value
  && Boolean(nodeId.value) && Boolean(installationId.value) && workspace.value.status === 'ok'
  && !props.target.node.revoked_at)

const payload = computed<AdoptWorkspaceInput>(() => ({
  node_id: nodeId.value,
  installation_id: installationId.value,
  workspace_id: workspace.value.workspace_id,
  expected_canonical_path: workspace.value.canonical_path,
  name: form.value.name.trim(),
  mode: form.value.mode,
  bind_worker_ids: selectedWorkers.value,
  grant_operations: grantOperations.value,
}))

function toggleWorker(workerId: string, checked: boolean) {
  if (checked) {
    if (!form.value.workers.includes(workerId)) form.value.workers = [...form.value.workers, workerId]
  } else {
    form.value.workers = form.value.workers.filter(id => id !== workerId)
  }
}
function onKeydown(event: KeyboardEvent) {
  if (props.obscured) return
  if (event.key === 'Escape' && !props.busy) emit('close')
  if (event.key === 'Tab' && dialog.value) {
    const focusable = [...dialog.value.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled)')]
    if (!focusable.length) return
    if (event.shiftKey && document.activeElement === focusable[0]) { event.preventDefault(); focusable.at(-1)?.focus() }
    if (!event.shiftKey && document.activeElement === focusable.at(-1)) { event.preventDefault(); focusable[0].focus() }
  }
}
function submit() {
  if (!canSubmit.value) return
  // Freeze the exact reviewed identity and path; nothing is re-derived later.
  emit('submit', {
    ...payload.value,
    bind_worker_ids: [...(payload.value.bind_worker_ids ?? [])],
    grant_operations: [...(payload.value.grant_operations ?? [])],
  })
}
onMounted(() => document.addEventListener('keydown', onKeydown))
onBeforeUnmount(() => document.removeEventListener('keydown', onKeydown))
watch(() => props.busy, value => { if (value === false) void nextTick(() => nameInput.value?.focus()) }, { immediate: true })
defineExpose({ form, payload, canSubmit })
</script>

<template>
  <Teleport to="body" :disabled="ssr">
    <div class="modal-backdrop" @click.self="!busy && emit('close')">
      <section id="adopt-dialog" ref="dialog" class="modal adopt-dialog" role="dialog" aria-modal="true" aria-labelledby="adopt-heading" :inert="obscured" :aria-hidden="obscured ? true : undefined">
        <div class="modal-top"><span class="modal-icon"><AppIcon name="projects" :size="22" /></span><button class="icon-button" aria-label="关闭纳管确认" :disabled="busy" @click="emit('close')"><AppIcon name="close" /></button></div>
        <h2 id="adopt-heading">纳管已发现工作区</h2>
        <p class="modal-effect">发现工作区不等于授权。请核对下方只读身份与路径，点击「确认登记并绑定」后才会在当前安装上登记项目与所选 Worker 的绑定；默认不会创建任何 Grant。</p>

        <section class="adopt-identity" aria-label="只读身份核对">
          <h3>只读身份核对</h3>
          <dl class="adopt-identity-list">
            <div><dt>所属设备</dt><dd>{{ nodeTitle }}</dd></div>
            <div><dt>Node ID</dt><dd class="mono wrap-value" data-adopt-node-id>{{ nodeId }}</dd></div>
            <div><dt>Installation ID</dt><dd class="mono wrap-value" data-adopt-installation-id>{{ installationId }}</dd></div>
            <div><dt>已上报的绝对路径</dt><dd class="mono wrap-value" data-adopt-canonical-path>{{ workspace.canonical_path }}</dd></div>
            <div><dt>发现来源</dt><dd><span>{{ sourceLabel }}</span> · <code>{{ workspace.source }}</code></dd></div>
            <div><dt>目录状态</dt><dd><span class="adopt-state" :data-workspace-status="workspace.status">{{ workspace.status === 'ok' ? '目录可读（ok）' : '目录缺失（missing_dir），不可纳管' }}</span></dd></div>
            <div v-if="workspace.markers?.length"><dt>特征标记</dt><dd><span v-for="marker in workspace.markers" :key="marker" class="adopt-marker">{{ marker }}</span></dd></div>
            <div v-if="workspace.git_detected === true"><dt>Git</dt><dd>已观测到 .git（不代表已授权读写）</dd></div>
          </dl>
        </section>

        <form @submit.prevent="submit">
          <div class="field">
            <label for="adopt-name">项目名称</label>
            <input id="adopt-name" ref="nameInput" v-model="form.name" maxlength="200" autocomplete="off" required :disabled="busy" aria-describedby="adopt-name-hint" />
            <p id="adopt-name-hint" class="hint">默认使用发现名称，可编辑为你在 Loom 中想看到的项目名。</p>
          </div>

          <fieldset class="field adopt-fieldset">
            <legend>项目读写边界</legend>
            <label class="adopt-choice"><input type="radio" name="adopt-mode" value="read_only" :checked="form.mode === 'read_only'" :disabled="busy" @change="form.mode = 'read_only'; form.grantWrite = false" /><span><strong>只读项目（默认）</strong><span class="hint">仅允许在授予 read 范围后读取；任何写入 Grant 都会被拒绝。</span></span></label>
            <label class="adopt-choice"><input type="radio" name="adopt-mode" value="read_write" :checked="form.mode === 'read_write'" :disabled="busy" @change="form.mode = 'read_write'" /><span><strong>受控读写</strong><span class="hint">后续可申请目录内文件写入，仍需单独的写 Grant。</span></span></label>
            <p id="adopt-mode-hint" class="hint" aria-live="polite">当前选择：{{ modeLabel }}</p>
          </fieldset>

          <fieldset class="field adopt-fieldset">
            <legend>绑定执行 Worker</legend>
            <p v-if="!workers.length" class="hint">该安装当前未上报任何 Worker，只能登记项目，无法绑定 Worker。</p>
            <label v-for="(worker, index) in workers" :key="workerIdOf(worker) || `worker-${index}`" class="adopt-choice">
              <input type="checkbox" :value="workerIdOf(worker)" :checked="form.workers.includes(workerIdOf(worker))" :disabled="busy" :data-adopt-worker="workerIdOf(worker)" @change="toggleWorker(workerIdOf(worker), ($event.target as HTMLInputElement).checked)" />
              <span><strong>{{ workerIdOf(worker) || '未命名 Worker' }}</strong><span class="hint">{{ worker.harness_kind ?? '未知 harness' }} · {{ worker.profile_id ?? '未提供 profile' }}</span></span>
            </label>
            <p class="hint">只在所选安装已登记的 Worker 中勾选；不会自动改用其它安装或其它 Worker。</p>
          </fieldset>

          <fieldset class="field adopt-fieldset adopt-grants">
            <legend>可选最小初始 Grant（默认不勾选）</legend>
            <label class="adopt-choice">
              <input type="checkbox" :checked="form.grantRead" :disabled="busy" data-adopt-grant="read" @change="form.grantRead = ($event.target as HTMLInputElement).checked" />
              <span><strong>同时为所选 Worker 创建只读 Grant（read）</strong><span class="hint">仅授予读取；不勾选则本次只登记项目和绑定，不创建任何 Grant。</span></span>
            </label>
            <label class="adopt-choice" :class="{ disabled: form.mode !== 'read_write' }">
              <input type="checkbox" :checked="form.grantWrite" :disabled="busy || form.mode !== 'read_write'" data-adopt-grant="write" @change="form.grantWrite = ($event.target as HTMLInputElement).checked" />
              <span><strong>同时为所选 Worker 创建写入 Grant（write）</strong><span class="hint">仅当上方选择「受控读写」时可用；只读项目禁止写入 Grant。</span></span>
            </label>
          </fieldset>

          <div class="inline-note"><AppIcon name="shield" :size="15" /><span>本次操作会登记一个项目、所选 Worker 的精确绑定{{ grantOperations.length ? `，并按你的勾选创建 ${grantOperations.length} 项最小 Grant` : '，不创建 Grant' }}。之后仍可在权限页单独授予、扩大或撤销权限。</span></div>
          <p v-if="nameError" class="form-error" role="alert">{{ nameError }}</p>
          <p v-if="grantError" class="form-error" role="alert">{{ grantError }}</p>
          <p v-if="error" class="form-error" role="alert">{{ error }}</p>
          <div class="modal-actions"><button type="button" class="button secondary" :disabled="busy" @click="emit('close')">取消</button><button class="button primary" type="submit" :disabled="!canSubmit" data-adopt-submit><span v-if="busy" class="spinner" />{{ busy ? '正在登记…' : '确认登记并绑定' }}</button></div>
        </form>
      </section>
    </div>
  </Teleport>
</template>

<style scoped>
.adopt-dialog { max-width: 620px; width: calc(100vw - 32px); max-height: min(86vh, 820px); overflow: auto; }
.adopt-identity { margin-top: 14px; padding: 12px; background: var(--bg-subtle, #f8f9fb); border: 1px solid var(--border-subtle, var(--line)); border-radius: var(--radius-md, 10px); }
.adopt-identity h3 { margin: 0 0 8px; color: var(--text-primary, var(--ink)); font-size: 13px; font-weight: 600; }
.adopt-identity-list { display: grid; gap: 6px; margin: 0; font-size: 12px; }
.adopt-identity-list > div { display: grid; grid-template-columns: 118px minmax(0, 1fr); gap: 10px; align-items: start; }
.adopt-identity-list dt { color: var(--text-tertiary, var(--faint)); }
.adopt-identity-list dd { min-width: 0; margin: 0; color: var(--text-secondary, var(--muted)); overflow-wrap: anywhere; word-break: break-word; }
.adopt-identity-list dd.mono { font-family: var(--font-mono, var(--mono)); }
.adopt-marker { display: inline-block; margin: 0 4px 4px 0; padding: 1px 6px; font-family: var(--font-mono, var(--mono)); font-size: 11px; background: var(--bg-surface, #fff); border: 1px solid var(--border-subtle, var(--line)); border-radius: 4px; }
.adopt-fieldset { display: grid; gap: 8px; padding: 0; margin: 14px 0 0; border: 0; }
.adopt-fieldset legend { padding: 0; margin-bottom: 2px; color: var(--text-secondary, var(--muted)); font-size: 12px; font-weight: 500; }
.adopt-choice { display: flex; gap: 8px; align-items: flex-start; cursor: pointer; }
.adopt-choice.disabled { opacity: .55; cursor: not-allowed; }
.adopt-choice > span { display: grid; gap: 2px; min-width: 0; }
.adopt-choice strong { color: var(--text-primary, var(--ink)); font-size: 13px; font-weight: 600; line-height: 1.45; }
.adopt-choice .hint { margin: 0; }
.adopt-grants { padding: 10px 12px; margin-top: 14px; background: var(--bg-subtle, #f8f9fb); border: 1px solid var(--border-subtle, var(--line)); border-radius: var(--radius-md, 10px); }
.adopt-grants legend { padding: 0 4px; }
.adopt-state[data-workspace-status="missing_dir"] { color: var(--text-tertiary, var(--faint)); }
@media (max-width: 680px) {
  .adopt-identity-list > div { grid-template-columns: minmax(0, 1fr); gap: 2px; }
}
</style>
