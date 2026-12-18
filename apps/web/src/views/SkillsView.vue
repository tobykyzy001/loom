<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import AppIcon from '../components/AppIcon.vue'
import EmptyState from '../components/EmptyState.vue'
import ConsolePageHeader from '../components/ConsolePageHeader.vue'
import { candidateContent, replayRequirement, saveRecordedProof, skillSourceRefs } from '../lib/skillProof'
import { formatTime, shortId, statusLabel } from '../lib/format'
import {
  agentSkillIsEnabled,
  agentSkillMatchesFilter,
  agentSkillMatchesQuery,
  agentSkillScopeLabel,
  exportSkillMd,
  normalizeAgentSkillSlug,
  parseSkillMd,
} from '../lib/agentSkills'
import type { AgentSkill, CreateAgentSkillInput, Project, SkillCandidate, SkillWorkspaceData, Ticket } from '../api/types'

const props = defineProps<{
  data: SkillWorkspaceData | null
  projects: Project[]
  tickets: Ticket[]
  loading?: boolean
  busy?: boolean
  error?: string
  loadError?: string
  /** Optional; absent in legacy SSR callers. Playbook Skills (agent_skills). */
  agentSkills?: AgentSkill[]
}>()
const emit = defineEmits<{
  refresh: []
  replay: [candidate: SkillCandidate, sourceTicketId: string]
  review: [candidate: SkillCandidate, decision: 'accept' | 'reject' | 'undo']
  ticket: [ticketId: string]
  'save-skill': [value: { id?: string } & CreateAgentSkillInput]
  'toggle-skill': [payload: { id: string; enabled: boolean }]
  'delete-skill': [id: string]
  'use-skill': [slug: string]
}>()

/* ------------------------------ Playbook Skill Library ------------------------------ */

const skills = computed<AgentSkill[]>(() => props.agentSkills ?? [])
const enabledSkills = computed(() => skills.value.filter(agentSkillIsEnabled))

function emptySkillForm() {
  return {
    id: '',
    mode: 'form' as 'form' | 'import',
    name: '',
    slug: '',
    description: '',
    scope: 'user' as 'user' | 'project',
    project_id: '',
    instructions: '',
    skill_md: '',
    enabled: true,
  }
}
const sform = reactive(emptySkillForm())
const editingSkill = ref(false)
const skillFilter = ref('all')
const skillSearch = ref('')
const expandedInstructions = reactive<Record<string, boolean>>({})
const skillNotice = ref('')

watch(skillFilter, () => {
  sform.id = ''
  editingSkill.value = false
})
watch(() => props.agentSkills, list => {
  if (!editingSkill.value || !sform.id) return
  if (!(list ?? []).some(skill => skill.id === sform.id)) {
    sform.id = ''
    editingSkill.value = false
  }
})

const filteredSkills = computed(() => skills.value
  .filter(skill => agentSkillMatchesFilter(skill, skillFilter.value) && agentSkillMatchesQuery(skill, skillSearch.value)))

function startCreate() {
  Object.assign(sform, emptySkillForm())
  editingSkill.value = false
  skillNotice.value = ''
}
function startEdit(skill: AgentSkill) {
  Object.assign(sform, {
    id: skill.id,
    mode: 'form' as const,
    name: skill.name,
    slug: skill.slug,
    description: skill.description,
    scope: skill.scope === 'project' ? 'project' as const : 'user' as const,
    project_id: skill.project_id ?? '',
    instructions: skill.instructions,
    skill_md: '',
    enabled: agentSkillIsEnabled(skill),
  })
  editingSkill.value = true
  skillNotice.value = ''
}
function cancelEdit() {
  editingSkill.value = false
  Object.assign(sform, emptySkillForm())
}
function submitSkill() {
  if (sform.mode === 'import') {
    if (!sform.skill_md.trim()) return
    emit('save-skill', {
      ...(sform.id ? { id: sform.id } : {}),
      skill_md: sform.skill_md,
      scope: sform.scope,
      ...(sform.scope === 'project' && sform.project_id ? { project_id: sform.project_id } : {}),
      ...(sform.id ? { enabled: sform.enabled } : {}),
      ...(sform.slug.trim() ? { slug: sform.slug.trim() } : {}),
    })
    return
  }
  if (!sform.name.trim() || !sform.description.trim() || !sform.instructions.trim()) return
  const slug = sform.slug.trim() ? normalizeAgentSkillSlug(sform.slug) : ''
  emit('save-skill', {
    ...(sform.id ? { id: sform.id } : {}),
    name: sform.name.trim(),
    ...(slug ? { slug } : {}),
    description: sform.description.trim(),
    instructions: sform.instructions,
    scope: sform.scope,
    ...(sform.scope === 'project' ? { project_id: sform.project_id } : {}),
    ...(sform.id ? { enabled: sform.enabled } : {}),
  })
}
const importPreview = computed(() => sform.mode === 'import' && sform.skill_md.trim() ? parseSkillMd(sform.skill_md) : null)
const formCanSubmit = computed(() => {
  if (sform.mode === 'import') return !!sform.skill_md.trim() && !(sform.scope === 'project' && !sform.project_id)
  return !!sform.name.trim() && !!sform.description.trim() && !!sform.instructions.trim() && !(sform.scope === 'project' && !sform.project_id) && (!sform.slug.trim() || !!normalizeAgentSkillSlug(sform.slug))
})
function toggleSkill(skill: AgentSkill) { emit('toggle-skill', { id: skill.id, enabled: !agentSkillIsEnabled(skill) }) }
function useInChat(skill: AgentSkill) { emit('use-skill', skill.slug) }
function lastUsedLabel(skill: AgentSkill): string { return skill.last_used_at ? `最近使用：${formatTime(skill.last_used_at, true)}` : '尚未使用' }
async function copySkillMd(skill: AgentSkill) {
  const markdown = skill.skill_md ?? exportSkillMd(skill)
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(markdown)
      skillNotice.value = `已复制 ${skill.slug} 的 SKILL.md`
    } else {
      skillNotice.value = '当前环境不支持剪贴板，请使用导出内容。'
    }
  } catch {
    skillNotice.value = '复制失败，请手动导出 SKILL.md。'
  }
}
function skillScope(skill: AgentSkill) { return agentSkillScopeLabel(skill.scope, skill.project_id, props.projects) }

/* ------------------------------ Legacy replay proof audit ------------------------------ */

const selections = reactive<Record<string, string>>({})
const entries = computed(() => (props.data?.candidates ?? []).filter(item => item.kind === 'skill').map(candidate => {
  const replay = props.data?.skill_replays.find(row => row.candidate_id === candidate.id) ?? null
  const saved = props.data?.skills.find(skill => skill.candidate_id === candidate.id)
  const proof = saved ? saveRecordedProof(saved) : null
  const refs = skillSourceRefs(candidate.source_refs)
  const content = candidateContent(candidate)
  const chosen = selections[candidate.id] && refs.includes(selections[candidate.id]) ? selections[candidate.id] : refs[0]
  const source = props.tickets.find(ticket => ticket.id === chosen)
  const validSource = source && source.kind === 'read_summary' && source.status === 'succeeded' && !source.cancel_requested && source.project_id === candidate.scope && source.artifacts?.length === 1
  const replaySourceTicket = props.tickets.find(ticket => ticket.id === replay?.source_ticket_id)
  const replaySourceArtifact = replaySourceTicket?.artifacts?.find(artifact => artifact.artifact_id === replay?.source_artifact_id)
  const replayTicket = props.tickets.find(ticket => ticket.id === replay?.replay_ticket_id)
  const replayArtifact = replayTicket?.artifacts?.find(artifact => artifact.artifact_id === replay?.replay_artifact_id)
  let rejection = replayRequirement(replay, candidate)
  if (replay && !rejection) {
    if (!replayTicket || replayTicket.kind !== 'read_summary' || replayTicket.id === replaySourceTicket?.id || !replaySourceTicket || replaySourceTicket.kind !== 'read_summary' || !replaySourceArtifact || !replayArtifact) rejection = '普通原任务或回放 Artifact 关系不完整'
    else if (!replay.grant_id || replaySourceArtifact.sha256 !== replay.expected_sha256 || replayArtifact.sha256 !== replay.expected_sha256) rejection = '原产物、回放产物与预期哈希不一致'
    else if (replaySourceTicket.project_id !== candidate.scope || replayTicket.project_id !== candidate.scope || replaySourceTicket.project_id !== replayTicket.project_id) rejection = '来源和回放的项目范围不一致'
    else if (!proof && saved) rejection = '已保存证明的关联不完整'
  }
  const canReplay = candidate.status === 'pending' && !replay && !!content && refs.length > 0 && !!validSource
  return { candidate, refs, content, replay, saved, proof, source, validSource, rejection, canReplay }
}))
watch(() => props.data, data => {
  for (const candidate of data?.candidates.filter(item => item.kind === 'skill') ?? []) {
    const refs = skillSourceRefs(candidate.source_refs)
    if (refs.length && !refs.includes(selections[candidate.id])) selections[candidate.id] = refs[0]
  }
}, { immediate: true })
const pending = computed(() => entries.value.filter(entry => entry.candidate.status !== 'accepted'))
const accepted = computed(() => entries.value.filter(entry => entry.candidate.status === 'accepted'))
const legacyOpen = computed(() => pending.value.length > 0 || accepted.value.length > 0 || !!props.loading || !!props.loadError || !!props.error || props.data === null)
const statusTitle: Record<string, string> = { awaiting_execution: '等待真实执行', verified: '回放证据已通过', sample_mismatch: '回放样本不一致', failed: '回放已失败', reconciling: '结果需要对账' }
function projectName(scope: string) { return props.projects.find(project => project.id === scope)?.name ?? '项目范围（不可映射）' }
function badge(status: string) { return status === 'verified' ? 'success' : status === 'sample_mismatch' || status === 'failed' ? 'danger' : 'waiting' }
</script>

<template>
  <section class="page-view skills-view console-page">
    <ConsolePageHeader :title="'技能'" :count="`${enabledSkills.length} 个已启用 / 共 ${skills.length} 个 Skill · ${pending.length} 个待审阅回放`" note="保存的 Skill 仅复用流程说明，不携带常驻 Grant 权限">
      <template #actions>
        <button class="button secondary refresh-skills" :disabled="loading || busy" @click="emit('refresh')"><AppIcon name="refresh" :size="15" />{{ loading ? '正在刷新…' : '刷新' }}</button>
      </template>
    </ConsolePageHeader>

    <!-- Playbook Skill Library (agent_skills) -->
    <section class="agent-skill-library" data-testid="agent-skill-library" aria-labelledby="agent-skills-heading">
      <div class="section-heading">
        <h2 id="agent-skills-heading">技能库 <span class="count-pill">{{ enabledSkills.length }} / {{ skills.length }}</span></h2>
        <span class="muted tiny">SKILL.md 兼容 · 仅流程说明，不构成执行授权</span>
      </div>
      <p class="agent-skill-policy">在对话中用 <code>/slug</code> 固定 Skill，或让模型大脑按描述自动匹配：加载后只作为方法指导进入上下文与 Worker 任务，不会创建 Grant、ProjectBinding 或绕过审批。</p>
      <div v-if="skillNotice" class="inline-note" role="status">{{ skillNotice }}</div>
      <div v-if="error" class="inline-note danger-note" role="alert">{{ error }}</div>
      <div class="agent-skill-layout">
        <div class="agent-skill-list">
          <div class="agent-skill-filter-bar" role="search">
            <input v-model="skillSearch" type="search" class="agent-skill-search" aria-label="搜索技能" placeholder="搜索名称、/slug 或描述…" />
            <select v-model="skillFilter" class="console-filter" aria-label="筛选技能范围">
              <option value="all">全部范围</option>
              <option value="user">用户级</option>
              <option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }}</option>
            </select>
          </div>
          <EmptyState v-if="!filteredSkills.length" icon="sparkle" title="技能库还是空的" description="创建一个可复用的 Playbook Skill，或导入标准 SKILL.md 文档。" />
          <article v-for="skill in filteredSkills" :key="skill.id" class="agent-skill-card card" :class="{ 'is-disabled': !agentSkillIsEnabled(skill) }" :data-skill-id="skill.id" :data-skill-slug="skill.slug" :data-skill-enabled="agentSkillIsEnabled(skill) ? 'true' : 'false'">
            <div class="agent-skill-card-top">
              <div class="agent-skill-card-title">
                <h3>{{ skill.name }}</h3>
                <span class="skill-slug-pill mono" :title="`在对话中输入 /${skill.slug}`">/{{ skill.slug }}</span>
                <span class="skill-scope-pill"><AppIcon :name="skill.project_id ? 'projects' : 'memories'" :size="12" />{{ skillScope(skill) }}</span>
                <span v-if="!agentSkillIsEnabled(skill)" class="skill-disabled-pill">已停用</span>
              </div>
              <div class="agent-skill-card-actions">
                <button type="button" class="button primary small-button agent-skill-use" :disabled="busy || !agentSkillIsEnabled(skill)" :title="agentSkillIsEnabled(skill) ? `在对话中插入 /${skill.slug}` : '停用的 Skill 可先启用再在对话中使用'" data-action="use-skill" @click="useInChat(skill)">在对话中使用</button>
                <button type="button" class="button secondary small-button" :aria-label="agentSkillIsEnabled(skill) ? '停用技能' : '启用技能'" :aria-pressed="agentSkillIsEnabled(skill)" :disabled="busy" data-action="toggle-skill" @click="toggleSkill(skill)"><AppIcon :name="agentSkillIsEnabled(skill) ? 'eye' : 'eye-off'" :size="13" /><span>{{ agentSkillIsEnabled(skill) ? '停用' : '启用' }}</span></button>
                <button type="button" class="button secondary small-button" data-action="copy-skill-md" @click="copySkillMd(skill)"><AppIcon name="copy" :size="13" /><span>复制 SKILL.md</span></button>
                <button type="button" class="icon-button small-button" aria-label="编辑技能" :disabled="busy" data-action="edit-skill" @click="startEdit(skill)"><AppIcon name="edit" :size="15" /></button>
                <button type="button" class="icon-button small-button danger-text" aria-label="删除技能" :disabled="busy" data-action="delete-skill" @click="emit('delete-skill', skill.id)"><AppIcon name="trash" :size="15" /></button>
              </div>
            </div>
            <p class="agent-skill-description">{{ skill.description }}</p>
            <details class="agent-skill-instructions" :open="!!expandedInstructions[skill.id]" @toggle="expandedInstructions[skill.id] = ($event.target as HTMLDetailsElement).open">
              <summary>查看流程指令（{{ skill.instructions.length }} 字符）</summary>
              <pre class="agent-skill-instructions-body">{{ skill.instructions }}</pre>
            </details>
            <div class="agent-skill-meta">
              <span class="muted tiny agent-skill-last-used"><AppIcon name="clock" :size="12" />{{ lastUsedLabel(skill) }}</span>
              <span v-if="skill.version" class="muted tiny">v{{ skill.version }}</span>
            </div>
          </article>
        </div>

        <div class="card agent-skill-form">
          <div class="section-heading"><h2>{{ editingSkill ? '编辑技能' : '新建技能' }}</h2><AppIcon name="sparkle" :size="20" /></div>
          <div class="agent-skill-mode-switch" role="group" aria-label="创建方式">
            <button type="button" class="mode-switch-button" :class="{ selected: sform.mode === 'form' }" :aria-pressed="sform.mode === 'form'" data-mode="form" @click="sform.mode = 'form'">表单创建/编辑</button>
            <button type="button" class="mode-switch-button" :class="{ selected: sform.mode === 'import' }" :aria-pressed="sform.mode === 'import'" data-mode="import" @click="sform.mode = 'import'">导入 SKILL.md</button>
          </div>
          <form @submit.prevent="submitSkill">
            <template v-if="sform.mode === 'form'">
              <div class="field"><label for="agent-skill-name">名称</label><input id="agent-skill-name" v-model="sform.name" type="text" maxlength="120" placeholder="例如：代码审查" /></div>
              <div class="field"><label for="agent-skill-slug">短标识（可选，用于 /slug）</label><input id="agent-skill-slug" v-model="sform.slug" type="text" maxlength="64" placeholder="例如：code-review（留空则由名称生成）" /></div>
              <div class="field"><label for="agent-skill-description">触发条件与用途</label><input id="agent-skill-description" v-model="sform.description" type="text" maxlength="500" placeholder="何时使用、适合什么任务" /></div>
              <div class="agent-skill-form-row">
                <div class="field">
                  <label for="agent-skill-scope">作用范围</label>
                  <select id="agent-skill-scope" v-model="sform.scope"><option value="user">用户级 · 适用于当前用户</option><option value="project">仅当前选择的项目</option></select>
                </div>
                <div v-if="sform.scope === 'project'" class="field">
                  <label for="agent-skill-project">项目</label>
                  <select id="agent-skill-project" v-model="sform.project_id" required><option value="" disabled>选择一个真实项目</option><option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }}</option></select>
                </div>
              </div>
              <div class="field"><label for="agent-skill-instructions">Markdown 流程指令</label><textarea id="agent-skill-instructions" v-model="sform.instructions" rows="6" maxlength="32000" placeholder="分步写出流程、检查项与验证命令…" /></div>
            </template>
            <template v-else>
              <div class="field"><label for="agent-skill-md">粘贴 SKILL.md 原文</label><textarea id="agent-skill-md" v-model="sform.skill_md" class="code-input" rows="9" maxlength="64000" placeholder="---\nname: Code Review\ndescription: 审查代码变更\n---\n\n# 步骤\n1. 读取 diff\n2. 指出风险" /></div>
              <div class="agent-skill-form-row">
                <div class="field">
                  <label for="agent-skill-import-scope">作用范围</label>
                  <select id="agent-skill-import-scope" v-model="sform.scope"><option value="user">用户级</option><option value="project">仅当前选择的项目</option></select>
                </div>
                <div v-if="sform.scope === 'project'" class="field">
                  <label for="agent-skill-import-project">项目</label>
                  <select id="agent-skill-import-project" v-model="sform.project_id" required><option value="" disabled>选择一个真实项目</option><option v-for="project in projects" :key="project.id" :value="project.id">{{ project.name }}</option></select>
                </div>
              </div>
              <div v-if="importPreview" class="import-preview">
                <p class="tiny muted">解析预览：</p>
                <p class="small"><strong>名称：</strong>{{ importPreview.name || '（缺少 name，需要在下方填写或补充 frontmatter）' }}</p>
                <p class="small"><strong>短标识：</strong>{{ importPreview.slug || '（未提供，将根据名称生成）' }}</p>
                <p class="small"><strong>描述：</strong>{{ importPreview.description || '（缺少 description）' }}</p>
              </div>
              <div class="field"><label for="agent-skill-import-slug">覆盖短标识（可选）</label><input id="agent-skill-import-slug" v-model="sform.slug" type="text" maxlength="64" placeholder="留空则使用 SKILL.md 中的 slug" /></div>
            </template>
            <label v-if="editingSkill" class="agent-skill-enabled-field" for="agent-skill-enabled"><input id="agent-skill-enabled" v-model="sform.enabled" type="checkbox" /><span>启用这个技能（停用后不会出现在模型大脑目录，也不会被注入）</span></label>
            <p class="hint">加载或应用 Skill 只提供流程说明，不会创建 Grant、ProjectBinding 或绕过审批。</p>
            <div class="modal-actions">
              <button v-if="editingSkill" type="button" class="button secondary" @click="cancelEdit">取消编辑</button>
              <button v-if="editingSkill" type="button" class="button secondary" @click="startCreate">新建技能</button>
              <button type="submit" class="button primary" :disabled="busy || !formCanSubmit"><span v-if="busy" class="spinner" />{{ editingSkill ? '保存修改' : (sform.mode === 'import' ? '导入技能' : '保存技能') }}</button>
            </div>
          </form>
        </div>
      </div>
    </section>

    <!-- Legacy candidate / replay proof audit (preserved contract) -->
    <details class="skill-legacy-audit" data-testid="legacy-skill-audit" :open="legacyOpen">
      <summary><span>历史只读回放审计</span><span class="muted tiny">候选与回放证据 · 不提供执行能力</span></summary>
      <p class="skill-policy">{{ data?.policy || '仅展示 bounded exact read_summary 回放证据；不提供 Skill 运行、安装、Agent 或通用工作流。' }}</p>
      <div v-if="error" class="inline-note danger-note" role="alert">{{ error }}</div>
      <EmptyState v-if="loading && !data" icon="sparkle" title="正在读取证据" description="无自动回放或启动操作。" />
      <EmptyState v-else-if="loadError && !data" icon="warning" title="暂时无法读取 Skill 证据" :description="loadError"><button class="button secondary" @click="emit('refresh')">重新读取</button></EmptyState>
      <template v-else>
        <section class="skill-section" aria-labelledby="pending-skills-heading">
          <div class="section-heading"><h2 id="pending-skills-heading">候选与回放 <span class="count-pill">{{ pending.length }}</span></h2><span class="muted tiny">READ-ONLY PROOF</span></div>
          <EmptyState v-if="!pending.length" icon="sparkle" title="没有待审阅的 Skill 候选" description="只有真实的 Skill 候选出现在这里，不改变 Memory。" />
          <article v-for="entry in pending" :key="entry.candidate.id" class="skill-card card" :data-candidate-id="entry.candidate.id">
            <div class="skill-card-heading"><h3>{{ entry.content ?? '候选内容未提供可安全读取的摘要' }}</h3><span class="status-badge" :class="entry.candidate.status === 'pending' ? 'waiting' : 'neutral'">{{ entry.candidate.status === 'pending' ? '等待证据或审阅' : entry.candidate.status === 'rejected' ? '已拒绝' : entry.candidate.status === 'later' ? '稍后审阅' : '当前状态不可用' }}</span></div>
            <span class="muted small skill-scope"><AppIcon name="projects" :size="13" />{{ projectName(entry.candidate.scope) }} · <code :title="entry.candidate.scope">{{ shortId(entry.candidate.scope) }}</code> · v{{ entry.candidate.version }}</span>
            <div v-if="!entry.refs.length" class="inline-note warning-note"><AppIcon name="warning" :size="16" />缺少合法的实际 source_ticket_id。无法启动回放，不会猜测原任务。</div>
            <template v-else-if="!entry.replay && entry.candidate.status === 'pending'">
              <div class="skill-source-field"><label :for="`source-${entry.candidate.id}`">选择已列出的原始任务</label><select :id="`source-${entry.candidate.id}`" v-model="selections[entry.candidate.id]" :aria-label="`${entry.candidate.id} 的原始任务`"><option v-for="ticketId in entry.refs" :key="ticketId" :value="ticketId">{{ shortId(ticketId) }} · {{ ticketId }}</option></select></div>
              <p v-if="!entry.validSource" class="inline-note warning-note">原 Ticket 不存在、缺少唯一 Artifact、项目不匹配，或不是未取消的成功 read_summary。不能用于回放。</p>
              <p v-else class="source-note">真实原任务 {{ selections[entry.candidate.id] || entry.refs[0] }} · {{ entry.source?.status ? statusLabel(entry.source.status) : '不可确认' }}</p>
              <button class="ticket-link" @click="emit('ticket', selections[entry.candidate.id] || entry.refs[0])"><AppIcon name="document" :size="14" />查看原始任务</button>
              <button class="button secondary skill-action" :disabled="!entry.canReplay" @click="emit('replay', entry.candidate, selections[entry.candidate.id])">审阅回放影响<AppIcon name="arrow" :size="15" /></button>
            </template>
            <template v-if="entry.replay">
              <div class="replay-associated"><span class="status-badge" :class="badge(entry.replay.status)">{{ statusTitle[entry.replay.status] || '尚未确认的证据' }}</span><template v-if="entry.replay.status === 'awaiting_execution'"><button class="button secondary skill-action" :disabled="loading || busy" @click="emit('refresh')"><AppIcon name="refresh" :size="14" />检查真实结果</button></template></div>
              <p class="replay-reason" :class="{ 'danger-text': entry.rejection }">{{ entry.rejection || '服务端报告已验证；此提示不构成独立验证。再次检查后方可接受。' }}</p>
              <p v-if="entry.replay.reason" class="muted small replay-reason">{{ entry.replay.reason }}</p>
              <dl class="skill-evidence">
                <div><dt>原任务</dt><dd><button class="ticket-link" @click="emit('ticket', entry.replay.source_ticket_id)">{{ entry.replay.source_ticket_id }}</button></dd></div>
                <div><dt>回放任务</dt><dd><button class="ticket-link" @click="emit('ticket', entry.replay.replay_ticket_id)">{{ entry.replay.replay_ticket_id }}</button></dd></div>
                <div><dt>原始 Artifact</dt><dd class="uuid mono-pill">{{ entry.replay.source_artifact_id }}</dd></div>
                <div><dt>回放 Artifact</dt><dd v-if="entry.replay.replay_artifact_id" class="uuid mono-pill">{{ entry.replay.replay_artifact_id }}</dd><dd v-else>尚未产出</dd></div>
                <div><dt>预期 SHA-256</dt><dd class="uuid mono-pill">{{ entry.replay.expected_sha256 }}</dd></div>
                <div><dt>Grant 记录</dt><dd class="uuid mono-pill">{{ entry.replay.grant_id || '未提供' }}</dd></div>
              </dl>
              <p class="muted small">采样 {{ entry.replay.sample?.path ?? '不可用' }} · 行数 {{ entry.replay.sample?.line_count ?? '未知' }}</p>
              <p v-if="entry.replay.grant_revocation_denied_at" class="inline-note warning-note">原 Grant 已撤销，不能用于首次审核；历史可回看。历史任务证据没有被隐藏或删除。</p>
              <div v-if="entry.candidate.status === 'pending'" class="skill-review-actions"><button class="button primary" :disabled="!!entry.rejection" @click="emit('review', entry.candidate, 'accept')">接受已验证证据</button><button class="button secondary" :disabled="busy" @click="emit('review', entry.candidate, 'reject')">拒绝候选</button></div>
            </template>
            <p v-if="!entry.replay && entry.candidate.status === 'pending'" class="muted tiny action-footnote">必须用户确认后才发起一次普通只读 Ticket；不会自行轮询或执行任意代码。</p>
            <p v-if="entry.saved && !entry.proof" class="inline-note warning-note">已保存的 Skill 证明格式不完整，仅保留此不可解析记录，不声明已验证。</p>
          </article>
        </section>

        <section class="skill-section saved-skills" aria-labelledby="saved-skills-heading">
          <div class="section-heading"><h2 id="saved-skills-heading">已保存的证据 <span class="count-pill">{{ accepted.length }}</span></h2><span class="muted tiny">HISTORICAL PROOF ONLY</span></div>
          <EmptyState v-if="!accepted.length" icon="check" title="尚未保存 Skill 证明" description="接受只建立在原 Grant 仍有效、真实回放通过且独立 Artifact 字节匹配的记录上。" />
          <article v-for="entry in accepted" :key="entry.candidate.id" class="skill-card card saved-proof" :data-candidate-id="entry.candidate.id">
            <div class="skill-card-heading"><h3>{{ entry.content ?? '已保存 Skill' }}</h3><span class="status-badge neutral">历史证明 · 非激活</span></div>
            <p class="muted small">{{ projectName(entry.candidate.scope) }} · <code :title="entry.candidate.id">{{ shortId(entry.candidate.id) }}</code></p>
            <template v-if="entry.saved && entry.proof">
              <p class="saved-description">已保存原 read_summary 的只读证据。不是可执行 Skill，不是新授权、provider 或工具；原 Grant 撤销后历史仍可查看。</p>
              <dl class="skill-evidence"><div><dt>原始 Ticket</dt><dd><button class="ticket-link" @click="emit('ticket', entry.proof.source_ticket_id)">{{ entry.proof.source_ticket_id }}</button></dd></div><div><dt>回放 Ticket</dt><dd><button class="ticket-link" @click="emit('ticket', entry.proof.replay_ticket_id)">{{ entry.proof.replay_ticket_id }}</button></dd></div><div><dt>原始 Artifact</dt><dd class="uuid mono-pill">{{ entry.proof.source_artifact_id }}</dd></div><div><dt>回放 Artifact</dt><dd class="uuid mono-pill">{{ entry.proof.replay_artifact_id }}</dd></div><div><dt>记录 SHA-256</dt><dd class="uuid mono-pill">{{ entry.replay?.expected_sha256 || '回放数据缺失，请保留记录并核对' }}</dd></div><div><dt>proof SHA-256</dt><dd class="uuid mono-pill">{{ entry.proof.sha256 }}</dd></div><div><dt>关联 Grant</dt><dd class="uuid mono-pill">{{ entry.proof.grant_id }}</dd></div></dl>
              <button class="button secondary skill-action" :disabled="busy" @click="emit('review', entry.candidate, 'undo')">撤销这次已保存审阅</button>
            </template>
            <div v-else class="inline-note warning-note"><AppIcon name="warning" :size="16" />历史 proof 不可用或引用不一致，不能宣布此 Skill 已验证，也不能运行。</div>
          </article>
        </section>
      </template>
    </details>
  </section>
</template>

<style scoped>
.skills-view,
.skill-policy,
.skill-section,
.skill-card,
.skill-card-heading,
.skill-evidence,
.skill-evidence > div,
.saved-skills,
.agent-skill-library,
.agent-skill-card,
.agent-skill-form { min-width: 0; }
.skill-policy { margin: 0 0 16px; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; }
.refresh-skills { flex-shrink: 0; font-size: 13px; }
.skill-section { margin-top: 20px; }
.section-heading h2 { color: var(--text-primary, var(--ink)); font-size: 16px; }
.section-heading .tiny { color: var(--text-tertiary, var(--faint)); font-size: 12px; }
.count-pill { font-size: 12px; }

.agent-skill-library { margin-top: 4px; padding-bottom: 8px; border-bottom: 1px solid var(--border-subtle, var(--line)); }
.agent-skill-policy { margin: 10px 0 14px; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; }
.agent-skill-policy code { padding: 1px 5px; background: var(--bg-subtle, #f8f9fb); border: 1px solid var(--border-subtle, var(--line)); border-radius: 4px; font-family: var(--font-mono, var(--mono)); font-size: 11px; }
.agent-skill-layout { display: grid; grid-template-columns: minmax(0, 1fr) minmax(300px, 400px); gap: 20px; align-items: start; }
.agent-skill-list { min-width: 0; }
.agent-skill-filter-bar { display: flex; flex-wrap: wrap; gap: 8px; margin-bottom: 12px; }
.agent-skill-search { flex: 1 1 180px; min-width: 0; padding: 7px 10px; color: var(--text-primary, var(--ink)); background: var(--bg-surface, var(--card)); border: 1px solid var(--border-subtle, var(--line)); border-radius: var(--radius-md, 8px); font-size: 13px; }
.agent-skill-filter-bar select { width: auto; min-width: 110px; max-width: 200px; padding: 6px 10px; color: var(--text-secondary, var(--muted)); background: var(--bg-surface, var(--card)); border-color: var(--border-subtle, var(--line)); border-radius: var(--radius-md, 8px); font-size: 12px; }
.agent-skill-card { padding: var(--card-padding); margin-bottom: 12px; }
.agent-skill-card.is-disabled { opacity: .68; background: var(--bg-revoked); border-color: var(--border-hairline); box-shadow: none; }
.agent-skill-card-top { display: flex; justify-content: space-between; align-items: flex-start; gap: 10px; flex-wrap: wrap; }
.agent-skill-card-title { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; min-width: 0; }
.agent-skill-card-title h3 { color: var(--text-primary, var(--ink)); font-size: 15px; font-weight: 600; line-height: 1.4; overflow-wrap: anywhere; }
.skill-slug-pill { padding: 1px 7px; color: var(--text-secondary, var(--muted)); background: var(--bg-subtle, #f3f4f6); border: 1px solid var(--border-subtle, var(--line)); border-radius: 999px; font-family: var(--font-mono, var(--mono)); font-size: 12px; line-height: 1.5; }
.skill-scope-pill { display: inline-flex; align-items: center; gap: 4px; max-width: 100%; padding: 1px 8px; color: var(--text-secondary, var(--muted)); background: var(--neutral-bg, #f3f4f6); border: 1px solid var(--border-subtle, var(--line)); border-radius: 999px; font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.skill-disabled-pill { padding: 1px 8px; color: var(--danger-fg); background: var(--danger-bg); border: 1px solid var(--danger-border); border-radius: 999px; font-size: 11px; line-height: 1.5; }
.agent-skill-card-actions { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; }
.agent-skill-card-actions .button { font-size: 12px; padding: 4px 8px; }
.agent-skill-use { display: inline-flex; align-items: center; gap: 4px; }
.agent-skill-description { margin-top: 8px; color: var(--text-primary, var(--ink)); font-size: 13px; line-height: 1.6; overflow-wrap: anywhere; white-space: pre-wrap; }
.agent-skill-instructions { margin-top: 8px; }
.agent-skill-instructions summary { cursor: pointer; color: var(--text-secondary, var(--muted)); font-size: 12px; }
.agent-skill-instructions-body { margin-top: 8px; padding: 10px 12px; max-height: 240px; overflow: auto; color: var(--text-primary, var(--ink)); background: var(--bg-subtle, #f8f9fb); border: 1px solid var(--border-subtle, var(--line)); border-radius: var(--radius-md, 8px); font-family: var(--font-mono, var(--mono)); font-size: 12px; line-height: 1.55; white-space: pre-wrap; overflow-wrap: anywhere; }
.agent-skill-meta { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; margin-top: 10px; }
.agent-skill-last-used { display: inline-flex; align-items: center; gap: 4px; color: var(--text-tertiary, var(--faint)); }
.agent-skill-form { padding: var(--card-padding); position: sticky; top: 8px; }
.agent-skill-form .section-heading { margin-bottom: 12px; }
.agent-skill-mode-switch { display: inline-flex; gap: 2px; padding: 2px; margin-bottom: 4px; background: var(--bg-subtle, #f3f4f6); border: 1px solid var(--border-subtle, var(--line)); border-radius: var(--radius-md, 8px); }
.agent-skill-mode-switch .mode-switch-button { padding: 4px 10px; border: none; background: transparent; color: var(--text-secondary, var(--muted)); font-size: 12px; border-radius: 6px; cursor: pointer; }
.agent-skill-mode-switch .mode-switch-button.selected { background: var(--bg-surface, var(--card)); color: var(--text-primary, var(--ink)); box-shadow: 0 1px 2px rgba(0, 0, 0, .06); }
.agent-skill-form .field { margin-top: 12px; }
.agent-skill-form .field label { color: var(--text-primary, var(--ink)); font-size: 13px; }
.agent-skill-form .field input,
.agent-skill-form .field textarea,
.agent-skill-form .field select { color: var(--text-primary, var(--ink)); background: var(--bg-surface, var(--card)); border-color: var(--border-strong, #d1d5db); border-radius: var(--radius-md, 8px); font-size: 14px; }
.agent-skill-form .field textarea.code-input { font-family: var(--font-mono, var(--mono)); font-size: 12px; background: var(--bg-code, #f8f9fb); }
.agent-skill-form-row { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
.agent-skill-enabled-field { display: flex; align-items: flex-start; gap: 8px; margin-top: 12px; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; }
.agent-skill-enabled-field input { margin-top: 2px; }
.import-preview { margin-top: 10px; padding: 10px 12px; background: var(--bg-subtle, #f8f9fb); border: 1px solid var(--border-subtle, var(--line)); border-radius: var(--radius-md, 8px); }
.import-preview p { margin: 2px 0; overflow-wrap: anywhere; }
.agent-skill-form .modal-actions { flex-wrap: wrap; }
.agent-skill-form .modal-actions .button { font-size: 13px; }

.skill-legacy-audit { margin-top: 22px; }
.skill-legacy-audit > summary { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; cursor: pointer; padding: 8px 0; color: var(--text-primary, var(--ink)); font-size: 14px; font-weight: 600; }
.skill-legacy-audit > summary .tiny { font-weight: 400; }
.skill-legacy-audit .skill-policy { margin-top: 8px; }
.skill-card { padding: var(--card-padding); margin-top: 12px; }
.skill-card-heading { display: flex; gap: 14px; justify-content: space-between; align-items: flex-start; }
.skill-card h3 { color: var(--text-primary, var(--ink)); font-size: 15px; line-height: 1.5; font-weight: 600; overflow-wrap: anywhere; word-break: break-word; }
.skill-card .status-badge { flex-shrink: 0; font-size: 12px; line-height: 1.45; }
.skill-scope { display: flex; gap: 6px; align-items: center; flex-wrap: wrap; margin-top: 10px; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.skill-scope code,
.saved-proof > .small code {
  max-width: 100%;
  padding: 2px 6px;
  color: var(--text-secondary, var(--muted));
  background: var(--bg-subtle, #f8f9fb);
  border: 1px solid var(--border-subtle, var(--line));
  border-radius: 4px;
  font-size: 12px;
  overflow-wrap: anywhere;
  word-break: break-all;
}
.skill-source-field { display: grid; grid-template-columns: 175px minmax(0, 1fr); align-items: center; gap: 12px; margin-top: 16px; }
.skill-source-field label { color: var(--text-secondary, var(--muted)); font-size: 13px; }
.skill-source-field select { min-width: 0; padding: 10px; color: var(--text-primary, var(--ink)); background: var(--bg-surface, var(--card)); border: 1px solid var(--border-strong, #d1d5db); border-radius: var(--radius-md, 8px); font-family: var(--font-mono, var(--mono)); font-size: 12px; }
.replay-associated { display: flex; gap: 10px; align-items: center; justify-content: space-between; margin-top: 18px; flex-wrap: wrap; }
.replay-reason { margin-top: 10px; color: var(--text-secondary, var(--muted)); font-size: 13px; line-height: 1.55; overflow-wrap: anywhere; }
.skill-card > .small { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.skill-evidence { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 14px 16px; margin-top: 16px; padding-top: 16px; border-top: 1px solid var(--border-subtle, var(--line)); }
.skill-evidence > div { display: grid; gap: 6px; align-items: start; font-size: 12px; }
.skill-evidence dt { color: var(--text-tertiary, var(--faint)); font-size: 12px; font-weight: 500; }
.skill-evidence dd { width: fit-content; max-width: 100%; margin: 0; min-width: 0; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; }
.mono-pill {
  padding: 2px 6px;
  color: var(--text-secondary, var(--muted));
  background: var(--bg-subtle, #f8f9fb);
  border: 1px solid var(--border-subtle, var(--line));
  border-radius: 4px;
  font-family: var(--font-mono, var(--mono));
  overflow-wrap: anywhere;
  word-break: break-all;
}
.ticket-link { display: block; max-width: 100%; padding: 2px 0; color: var(--brand, var(--purple)); font-family: var(--font-mono, var(--mono)); font-size: 12px; line-height: 1.5; text-align: left; overflow-wrap: anywhere; word-break: break-all; }
.skill-action,
.source-note { margin-top: 14px; }
.skill-action { font-size: 13px; }
.action-footnote { margin-top: 10px; color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.55; }
.source-note { color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.skill-review-actions { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 18px; }
.skill-review-actions .button { font-size: 13px; }
.saved-proof { border-color: var(--border-subtle, var(--line)); }
.saved-proof > .small { display: block; margin-top: 10px; overflow-wrap: anywhere; }
.saved-description { margin-top: 14px; color: var(--text-secondary, var(--muted)); font-size: 13px; line-height: 1.6; }
.inline-note { color: var(--text-secondary, var(--muted)); font-size: 12px; }
@media (max-width: 760px) {
  .agent-skill-layout { grid-template-columns: minmax(0, 1fr); }
  .agent-skill-form { position: static; order: -1; }
}
@media (max-width: 520px) {
  .skill-card-heading { flex-direction: column; gap: 10px; }
  .skill-source-field { grid-template-columns: minmax(0, 1fr); gap: 7px; }
  .skill-evidence { grid-template-columns: minmax(0, 1fr); gap: 14px; }
  .skill-review-actions .button { flex: 1 1 auto; }
  .agent-skill-form-row { grid-template-columns: minmax(0, 1fr); }
}
</style>
