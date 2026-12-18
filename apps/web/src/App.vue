<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import AppIcon, { type IconName } from './components/AppIcon.vue'
import TicketList from './components/TicketList.vue'
import TicketComposer from './components/TicketComposer.vue'
import PlanDraftEditor, { type PlanResourceOption } from './components/PlanDraftEditor.vue'
import ProjectDialog from './components/ProjectDialog.vue'
import ProjectBindingDialog from './components/ProjectBindingDialog.vue'
import ConnectionDialog from './components/ConnectionDialog.vue'
import LlmSettingsDialog from './components/LlmSettingsDialog.vue'
import ConfirmDialog, { type Confirmation } from './components/ConfirmDialog.vue'
import SourceWorkPanel, { eligibleSourceGrant } from './components/SourceWorkPanel.vue'
import EmptyState from './components/EmptyState.vue'
import TicketDetail from './views/TicketDetail.vue'
import ConversationList from './components/ConversationList.vue'
import ConversationThread from './components/ConversationThread.vue'
import ContextInspector from './components/ContextInspector.vue'
import ActivityView from './views/ActivityView.vue'
import DevicesView from './views/DevicesView.vue'
import WorkspaceAdoptDialog, { type AdoptTarget } from './components/WorkspaceAdoptDialog.vue'
import ProjectsView from './views/ProjectsView.vue'
import { memoryCandidates, memoryText, type MemoryCandidate, type ReviewDecision } from './lib/memoryCandidate'
import { IMAGE_HARDWARE_EXAMPLE, imageGrantCandidates, placementResult, type ImageEvaluationState } from './lib/imageAvailability'
import { publishedSourceRoot } from './lib/projectRoot'
import { skillSourceRefs } from './lib/skillProof'
import { editMemoryCandidateText, reviewMemoryCandidate } from './state/workspace'
import MemoriesView from './views/MemoriesView.vue'
import InstallPlansView from './views/InstallPlansView.vue'
import SkillsView from './views/SkillsView.vue'
import AccessView from './views/AccessView.vue'
import HelpView from './views/HelpView.vue'
import { useWorkspace, refresh, reconnect, navigate, readPreferences, startNewTicket, selectTicket, createTicket, createProject, updatePreferences, cancelTicket, retryTicket, extendBudget, decideApproval, loadArtifact, downloadArtifact, createEnrollmentCode, createGrant, createProjectBinding, adoptWorkspace, revokeGrant, revokeNode, startPolling, stopPolling, saveMemory, toggleMemoryEnabled, deleteMemory, acceptMemorySuggestion, dismissMemorySuggestion, loadResources, loadAgentSkills, saveAgentSkill, toggleAgentSkillEnabled, deleteAgentSkill, requestSkillInConversation, loadSkillEvidence, startSkillReplay, reviewSkill, loadInstallPlans, createInstallPlan, approveInstallTarget, rollbackInstallTarget, observeInstallTarget, loadModelInventory, loadSshDeploymentBinaries, loadSshDeployments, selectSshDeploymentBatch, refreshSshDeployment, preflightSshDeploymentBatch, confirmSshDeploymentBatch, retrySshDeploymentTargetAction, createSourceWorkTransport, createTicketFromSource, sourceOperationError, evaluatePlacement, probeProject, createPlanDraft, editPlanDraft, discardPlanDraft, confirmPlanDraft, conversationState, selectedConversationRun, refreshConversations, selectConversation, selectConversationRun, startNewConversationDraft, sendConversationMessage, retryPendingMessage, resendUnconfiguredDraft, renameConversation, setConversationArchived, approveConversationRun, discardConversationRun, cancelConversationRun, startConversationPolling, stopConversationPolling, llmState, llmModelLabel, loadLlmConfig, saveLlmConfig, testLlmConfig } from './state/workspace'
import type { ConciergeLlmTestInput, ConciergeLlmUpdateInput, DispatchStageOverrides, PlannerMode } from './api/conversations'
import type { AdoptWorkspaceInput, CreateAgentSkillInput } from './api/types'
import type { MemorySuggestion, MemorySuggestionAcceptInput } from './api/types'
import { localRead, localWrite } from './lib/storage'
import { nodeOnline, shortId } from './lib/format'
import { nodeRevocationConfirmation } from './lib/nodeRevocation'
import type { LoomNode } from './api/types'
import { grantOperationsSummary } from './lib/permissions'
import { canRetryTicket } from './lib/retryControl'
import type { Grant, GrantOperation, NewTicket, Page, Project, ProjectBindingInput, ProjectMode, SkillCandidate, InstallOutcome, InstallPlan, InstallTarget, SourceWorkDraft, Ticket, SshAcpAgentKey } from './api/types'

const { state, ticket, projects, tickets, nodes, bootstrap, expanded } = useWorkspace()
const showProjects = ref(false)
const showConnection = ref(false)
const showLlmSettings = ref(false)
const llmConfigured = computed(() => llmState.config?.configured === true)
const llmStatusLabel = computed(() => llmConfigured.value ? `大脑：${llmModelLabel()}` : '配置模型大脑')
async function onSaveLlm(input: ConciergeLlmUpdateInput) {
  if (await saveLlmConfig(input)) {
    showLlmSettings.value = false
    void refresh()
  }
}
function onTestLlm(input: ConciergeLlmTestInput) { void testLlmConfig(input) }
function closeLlmSettings() {
  showLlmSettings.value = false
  llmState.testResult = null
}
const bindingProject = ref<Project | null>(null)
const adoptTarget = ref<AdoptTarget | null>(null)
const adoptNotice = ref('')
const adoptError = computed(() => state.errors['workspace-adopt'] || '')
function setAdoptError(message: string) { state.errors['workspace-adopt'] = message }
const sourcePanelOpen = ref(false)
const planningOpen = ref(false)
const sourceTransport = createSourceWorkTransport('browser-source', 'browser-thread')
const sourceSubmitting = ref(false)
const sourceFeedback = ref('')
const bindingNotice = ref('')
const storedConversationMode = localRead('loom.conversation-mode')
const conversationMode = ref<'conversation' | 'precise'>(storedConversationMode === 'precise' ? 'precise' : 'conversation')
const exactConversationMode = computed(() => ticketOpen.value || conversationMode.value === 'precise')
const conversationReadBusy = computed(() => Object.entries(state.busy).some(([key, value]) => value && (key === 'conversation-list' || key.startsWith('conversation-detail:'))))
const sidebarCollapsed = ref(localRead('loom.sidebar') === 'collapsed')
watch(sidebarCollapsed, collapsed => localWrite('loom.sidebar', collapsed ? 'collapsed' : 'expanded'))
const healthCollapsed = ref(localRead('loom.sidebar-health') === 'collapsed')
watch(healthCollapsed, collapsed => localWrite('loom.sidebar-health', collapsed ? 'collapsed' : 'expanded'))
const inspectorOpen = ref(false)
const inspectorTab = ref<'dag' | 'detail' | 'activity'>('dag')
const selectedStageId = ref<string | null>(null)
function toggleSidebar() { sidebarCollapsed.value = !sidebarCollapsed.value }
function toggleInspector() { inspectorOpen.value = !inspectorOpen.value }
function closeInspector() { inspectorOpen.value = false }
function openInspector(tab: 'dag' | 'detail' | 'activity') { inspectorTab.value = tab; inspectorOpen.value = true }
const ticketOpen = computed(() => state.page === 'conversation' && !!state.selectedTicketId)
watch(() => selectedConversationRun.value?.id, runId => {
  if (runId) { inspectorOpen.value = true; inspectorTab.value = 'dag'; selectedStageId.value = null }
}, { immediate: true })
watch(() => ticketOpen.value, open => {
  if (open) { inspectorOpen.value = true; inspectorTab.value = 'activity' }
})
function openTicketInspector(ticketId: string) { openInspector('detail') }

const showMore = ref(false)
const confirmation = ref<Confirmation | null>(null)
const pendingAction = ref<(() => Promise<boolean>) | null>(null)
const devicesView = ref<InstanceType<typeof DevicesView>>()
const confirmationBusy = computed(() => state.busy['ticket-write'] || state.busy['grant-write'] || state.busy['node-write'] || state.busy.resources || state.busy['memory-write'] || state.busy['binding-write'] || state.busy['skill-write'] || sourceSubmitting.value)
const confirmationError = computed(() => state.errors['ticket-write'] || state.errors['grant-write'] || state.errors['node-write'] || state.errors['memory-write'] || state.errors['binding-write'] || state.errors['skill-write'] || state.errors.confirm)
const principalName = computed(() => bootstrap.value?.principal?.display_name ?? bootstrap.value?.principal?.name ?? bootstrap.value?.identity?.name ?? bootstrap.value?.identity?.principal ?? '个人工作空间')
const nodeStatus = computed(() => {
  if (state.credentialState === 'required') return '需要认证'
  if (state.connected === null) return '尚未验证连接'
  return !state.connected ? '未连接' : !nodes.value.length ? '未注册节点' : nodes.value.some(nodeOnline) ? '节点在线' : '节点离线'
})
const currentPageTitle = computed(() => ({
  conversation: '对话工作台', activity: '活动', devices: '设备', projects: '项目', plans: '部署',
  memories: '记忆', skills: '技能', access: '权限', help: '帮助',
}[state.page] ?? 'Loom 工作空间'))
const navItems: { page: Page; label: string; icon: IconName }[] = [
  { page: 'conversation', label: '对话', icon: 'conversation' }, { page: 'activity', label: '活动', icon: 'activity' },
  { page: 'devices', label: '设备', icon: 'devices' }, { page: 'projects', label: '项目', icon: 'projects' },
  { page: 'plans', label: '部署', icon: 'shield' },
  { page: 'access', label: '权限', icon: 'access' }, { page: 'memories', label: '记忆', icon: 'memories' }, { page: 'skills', label: '技能', icon: 'sparkle' },
]
const navGroups: { id: string; label: string; items: typeof navItems }[] = [
  { id: 'workbench', label: '工作台', items: navItems.filter(item => item.page === 'conversation' || item.page === 'activity') },
  { id: 'infrastructure', label: '基础设施', items: ['devices', 'projects', 'access', 'plans'].map(id => navItems.find(item => item.page === id)!) },
  { id: 'proof', label: '知识与复用', items: navItems.filter(item => item.page === 'memories' || item.page === 'skills') },
]
const snapshotState = computed<'live' | 'stale' | 'auth-required'>(() =>
  state.credentialState === 'required' ? 'auth-required' : state.connected === false ? 'stale' : 'live',
)
const showMobileNewTask = computed(() => state.page !== 'conversation' || ticketOpen.value || conversationMode.value === 'precise')
const workspaceOverview = computed(() => ({
  onlineNodes: nodes.value.filter(nodeOnline).length,
  totalNodes: nodes.value.length,
  pendingApprovals: tickets.value.filter(item => item.status === 'waiting_approval').length,
  pendingReconcile: tickets.value.filter(item => item.status === 'reconciling').length,
}))
type NodeHealth = 'online' | 'stale' | 'offline' | 'revoked'
function nodeHealth(node: LoomNode): NodeHealth {
  if (node.revoked_at || node.status === 'revoked') return 'revoked'
  if (nodeOnline(node)) return 'online'
  return node.freshness?.includes('stale') || !node.last_heartbeat && !node.online ? 'stale' : 'offline'
}
const healthNodes = computed(() => nodes.value.map(node => ({
  key: `${node.node_id ?? node.id}-${node.installation_id ?? 'default'}`,
  name: node.name || shortId(node.node_id ?? node.id),
  state: nodeHealth(node),
  workers: ((node as LoomNode & { workers?: Array<{ status?: string }> }).workers ?? []).filter(worker => worker.status !== 'offline').length,
})))
const inspectorBadge = computed(() => {
  const run = selectedConversationRun.value
  const openStages = run ? run.stages.filter(stage => ['proposed', 'running', 'ready'].includes(stage.status)).length : 0
  return openStages || (run ? run.stages.length : 0)
})
const canSwitchWorkbenchMode = computed(() => state.page === 'conversation' && !ticketOpen.value)
const sourceModal = ref<HTMLElement | null>(null)
const sourceTrigger = ref<HTMLElement | null>(null)
const preferenceError = computed(() => state.credentialState === 'required' ? '' : Object.entries(state.errors).filter(([key, message]) => key.startsWith('preferences:') && message).map(([, message]) => message).join(' '))
const sourceError = computed(() => sourceFeedback.value || sourceOperationError())
const planProjectOptions = computed<PlanResourceOption[]>(() => projects.value.map(project => ({ id: project.id, label: project.name, disabled: false })))
const planGrantOptions = computed<PlanResourceOption[]>(() => state.grants.map(grant => ({ id: grant.id, label: `${grant.project_id} · ${grant.worker_id ?? 'worker 未知'} · ${grantOperationsSummary(grant.operations)}`, disabled: !!grant.revoked_at })))
const planBindingOptions = computed<PlanResourceOption[]>(() => [...new Map(state.grants.filter(grant => grant.project_binding_id).map(grant => [grant.project_binding_id!, { id: grant.project_binding_id!, label: `由 Grant ${grant.id} 精确关联` }])).values()])
const planNodeOptions = computed<PlanResourceOption[]>(() => nodes.value.map(node => ({ id: node.id, label: `${node.installation_id ?? 'Installation 未知'} · ${node.status ?? '状态未知'}`, disabled: !!node.revoked_at })))
const planInstallationOptions = computed<PlanResourceOption[]>(() => nodes.value.filter(node => node.installation_id).map(node => ({ id: node.installation_id!, label: `Node ${node.id}`, disabled: !!node.revoked_at })))
const planWorkerOptions = computed<PlanResourceOption[]>(() => nodes.value.flatMap(node => {
  const workers = (node as LoomNode & { workers?: Array<{ worker_id?: string; id?: string; status?: string }> }).workers ?? []
  return workers.flatMap(worker => {
    const id = worker.worker_id ?? worker.id
    return id ? [{ id, label: `${node.id}/${node.installation_id ?? '未知 Installation'} · ${worker.status ?? '状态未知'}`, disabled: !!node.revoked_at || worker.status === 'offline' }] : []
  })
}))
const planMemoryOptions = computed<PlanResourceOption[]>(() => state.memories.map(memory => ({ id: memory.id, label: `${memory.scope}${memory.project_id ? `/${memory.project_id}` : ''} · 已显式保存` })))

let confirmationVersion = 0
function ask(confirm: Confirmation, action: () => Promise<boolean>) {
  confirmationVersion++
  confirmation.value = confirm
  pendingAction.value = action
  state.errors.confirm = ''
}
async function confirm() {
  const action = pendingAction.value
  const version = confirmationVersion
  if (!action || confirmationBusy.value) return
  const succeeded = await action()
  if (version !== confirmationVersion) return
  if (succeeded) { confirmation.value = null; pendingAction.value = null; state.errors.confirm = '' }
}
function cancelConfirm() {
  if (confirmationBusy.value) return
  confirmationVersion++
  confirmation.value = null
  pendingAction.value = null
  state.errors.confirm = ''
}
function changePage(page: Page) {
  showMore.value = false
  navigate(page)
  if (page === 'devices') void loadModelInventory()
  if (['devices', 'access', 'memories'].includes(page)) void loadResources()
  if (page === 'projects') { void refresh(); void readPreferences() }
  if (page === 'skills') { void loadSkillEvidence(); void loadAgentSkills() }
  if (page === 'plans') { void loadInstallPlans(); void loadSshDeploymentBinaries(); void loadSshDeployments() }
}
function toggleMore() {
  showMore.value = !showMore.value
  if (showMore.value) void nextTick(() => document.querySelector<HTMLElement>('.mobile-more button')?.focus())
}
function onGlobalKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape' && showMore.value) showMore.value = false
}
function focusNewTask() {
  startNewTicket()
  if (state.page === 'conversation' && conversationMode.value !== 'precise') {
    conversationMode.value = 'precise'
    localWrite('loom.conversation-mode', 'precise')
  }
  void nextTick(() => document.getElementById('task-objective')?.focus())
}
function selectTask(id: string) { void selectTicket(id, 'conversation') }
function setConversationMode(mode: 'conversation' | 'precise') {
  conversationMode.value = mode
  localWrite('loom.conversation-mode', mode)
}
function onSelectRun(runId: string) { selectConversationRun(runId); openInspector('dag') }
function onTicketOpen(id: string) { openInspector('detail'); selectTask(id) }
function newConversation() {
  if (!conversationState.draftNewConversation) startNewConversationDraft()
  if (state.page === 'conversation' && conversationMode.value !== 'conversation') {
    conversationMode.value = 'conversation'
    localWrite('loom.conversation-mode', 'conversation')
  }
  void nextTick(() => (document.getElementById('conversation-message') as HTMLTextAreaElement | null)?.focus())
}
function sendMessage(payload: { content: string; project_id?: string; planner_mode: PlannerMode }) { void sendConversationMessage(payload) }
function retryPending() { void retryPendingMessage() }
function resendSetupDraft() { void resendUnconfiguredDraft() }
function dismissPending() { conversationState.pendingTurn = null }
function onRenameConversation(payload: { id: string; title: string }) { void renameConversation(payload.id, payload.title) }
function onArchiveConversation(payload: { id: string; archived: boolean }) { void setConversationArchived(payload.id, payload.archived) }
function restoreConversation() {
  const id = conversationState.selectedConversationId
  if (id) void setConversationArchived(id, false)
}
function approveRun(payload: { runId: string; expectedRevision: number; provision: boolean; ephemeralGrant?: boolean; stageOverrides: DispatchStageOverrides }) {
  const id = conversationState.selectedConversationId
  if (id) void approveConversationRun(id, payload.runId, payload.expectedRevision, payload.provision, payload.stageOverrides, payload.ephemeralGrant === true)
}
function discardRun(payload: { runId: string; expectedRevision: number }) {
  const id = conversationState.selectedConversationId
  if (id) void discardConversationRun(id, payload.runId, payload.expectedRevision)
}
function cancelRun(payload: { runId: string; expectedRevision: number }) {
  const id = conversationState.selectedConversationId
  if (id) void cancelConversationRun(id, payload.runId, payload.expectedRevision)
}
async function reloadWorkspace() {
  await refresh()
  if (state.credentialState === 'valid') {
    void loadLlmConfig()
    await refreshConversations()
  }
}
function skillReplay(candidate: SkillCandidate, sourceTicketId: string) {
  ask({ title: '确认这次有限回放？', effect: '仅读取相同原始样本，不修改文件，创建一个新的普通 read_summary Ticket。不是运行任意代码，不创建 Grant，也不会由浏览器启动 Worker。', changes: [`原始任务：${sourceTicketId}`, '生成独立 Ticket 与（节点报告后）可能的 Artifact', '提交后回到此候选；需显式刷新以观察真实报告'], confirmLabel: '确认发起普通只读回放' }, () => startSkillReplay(candidate, sourceTicketId))
}
function saveAgentSkillInput(value: { id?: string } & CreateAgentSkillInput) {
  void saveAgentSkill(value)
}
function toggleSkillEnabled(payload: { id: string; enabled: boolean }) {
  void toggleAgentSkillEnabled(payload.id, payload.enabled)
}
function removeAgentSkill(id: string) {
  const skill = state.agentSkills.find(item => item.id === id)
  ask({ title: '删除这个 Skill？', effect: '只删除技能库中的流程说明，不改变 Grant、ProjectBinding、审批或历史任务与审计。', changes: [`Skill：${skill?.name ?? id}（/${skill?.slug ?? '未知'}）`], danger: true, confirmLabel: '删除这个 Skill' }, () => deleteAgentSkill(id))
}
function useSkillInConversation(slug: string) {
  requestSkillInConversation(slug)
  conversationMode.value = 'conversation'
  localWrite('loom.conversation-mode', 'conversation')
  navigate('conversation')
}
function consumeSkillPin() { state.pendingSkillPin = null }
function skillReview(candidate: SkillCandidate, decision: 'accept' | 'reject' | 'undo') {
  const replay = state.skillData?.skill_replays.find(item => item.candidate_id === candidate.id)
  ask({
    title: decision === 'accept' ? '接受这项回放证据？' : decision === 'undo' ? '撤销已保存的审阅？' : '拒绝这个 Skill 候选？',
    effect: decision === 'accept' ? '保存原任务与真实新回放之间的只读证明。不会提供 Skill 运行、激活或后续执行权限。' : decision === 'undo' ? '移除保存的审阅结果，原任务、回放、Grant 和关联审计仍保留，不会删除历史事实。' : '只记录候选的审阅决定，不自动回放、不更改原任务、Memory 或 Grant。',
    changes: decision === 'accept' && replay ? [`原 Ticket：${replay.source_ticket_id}`, `回放 Ticket：${replay.replay_ticket_id}`, `SHA-256：${replay.expected_sha256}`] : [`Candidate：${candidate.id}`],
    danger: decision !== 'accept',
    confirmLabel: decision === 'accept' ? '确认保存证明' : decision === 'undo' ? '确认撤销审阅' : '确认拒绝候选',
  }, () => reviewSkill(candidate, decision))
}
function createPlan(ids: string[]) {
  ask({ title: '创建合成 Inventory 审阅计划？', effect: '只记录 Bare 0.1.0 候选包的审阅计划，不下载、不安装、不注册节点，也不会改变任何授权或真实主机。', changes: [`选中的 fixture：${ids.join('、')}`, '未选目标和不兼容目标分别保留自己的只读状态', '服务端将生成 ID 与不可变 plan_digest，之后再逐目标审阅。'], confirmLabel: '确认创建审阅计划' }, () => createInstallPlan(ids))
}
function approveTarget(plan: InstallPlan, target: InstallTarget) {
  ask({ title: '审阅此一个目标的 apply？', effect: '只为此目标绑定当前计划的快照。不是批准全部目标，也不使合成菜单变成执行授权。', changes: [`目标：${target.host_key} / ${target.id}`, `计划摘要：${plan.plan_digest}`, '签发仅计划用途的操作引用；需单独记录受控 fixture 观察。'], confirmLabel: '确认审阅此目标' }, () => approveInstallTarget(plan, target))
}
function rollbackTarget(plan: InstallPlan, target: InstallTarget) {
  ask({ title: '审阅此合成 apply 的回滚？', effect: '只记录对已有合成 apply 的回滚计划；不会在真实主机上回滚、不会改为已经回退的版本，也不撤销原观察记录。', changes: [`目标：${target.host_key} / ${target.id}`, `已知合成操作：${target.current_operation_id}`, '回滚仍需一次独立的合成观察。失联/未知操作不允许用于此操作。'], danger: true, confirmLabel: '确认审阅回滚' }, () => rollbackInstallTarget(plan, target))
}
function observeTarget(plan: InstallPlan, target: InstallTarget, operation: 'apply' | 'rollback', outcome: InstallOutcome) {
  ask({ title: '提交这条受控 fixture 观察？', effect: '这是一次由用户提供的 fixture 报告，仅服务端在合成模式开启时保存。不是主机遥测、真实安装结果或独立外部验证。', changes: [`目标：${target.host_key} / ${target.id}`, `操作：${operation}；报告：${outcome}`, outcome === 'connection_lost' ? '将保留 Unknown：需具名对账，不能自动再次执行或用另一结果重分类。' : '仅改变服务端此条合成计划的记录；不会安装或激活任何对象。'], danger: outcome !== 'healthy', confirmLabel: '确认记录合成观察' }, () => observeInstallTarget(plan, target, { target_id: target.id, operation, outcome }))
}
function sshPanelBusy(action: () => void) { action() }
function sshPreflight(input: { hosts_text: string; coordinator_url: string; offline_exit_after_days: number; workspace_scan_roots: string[]; enabled_acp_agents: SshAcpAgentKey[] }) {
  void preflightSshDeploymentBatch(input)
}
function sshConfirm(batchId: string, selectedTargetIds: string[] | undefined) {
  const batch = state.sshDeploymentBatches.find(item => item.id === batchId)
  const digest = batch?.plan_digest
  if (!batch || !digest) return
  const count = selectedTargetIds ? selectedTargetIds.length : (batch.targets ?? []).filter(target => target.status === 'preflight_ok').length
  ask({ title: '确认阶段 B：批量 SSH 下发 loom-node？', effect: '将对所选通过预检的主机分别签发一次性配对码，通过 SSH 标准输入流式下发并校验 loom-node 二进制 SHA-256，随后写入 0o600 node-config.json 并拉起服务。不会自动纳管工作区或创建任何 Grant。', changes: [`批次：${batch.id}`, `计划摘要：${digest}`, `将下发：${count} 台通过预检的主机`, '每台主机独立签发 10 分钟一次性配对码；配对码明文不落盘'], danger: false, confirmLabel: `确认批量下发（${count} 台）` }, () => confirmSshDeploymentBatch(batchId, { reviewed_plan_digest: digest, selected_target_ids: selectedTargetIds }))
}
function sshRetry(batchId: string, targetId: string, reconcileUnknownConfirmed: boolean) {
  const batch = state.sshDeploymentBatches.find(item => item.id === batchId)
  const digest = batch?.plan_digest
  const target = batch?.targets.find(item => item.target_id === targetId)
  if (!batch || !digest || !target) return
  if (target.status === 'unknown') {
    ask({ title: '确认对账后重试此未知主机？', effect: '该目标状态为 unknown（远端可能已写入或已拉起进程）。确认前请先核查远端状态；重试会重新签发一次性配对码并再次下发，不会影响同批其他主机。', changes: [`主机：${target.canonical_host}`, `目标：${targetId}`, '对账重试：reconcile_unknown_confirmed=true'], danger: true, confirmLabel: '确认对账并重试' }, () => retrySshDeploymentTargetAction(batchId, targetId, { reviewed_plan_digest: digest, reconcile_unknown_confirmed: true }))
    return
  }
  ask({ title: target.status === 'preflight_failed' ? '重新对此主机执行只读预检？' : '单独重试此主机？', effect: target.status === 'preflight_failed' ? '仅重新对此单台主机执行阶段 A 只读 SSH 预检，不写远端文件、不签发配对码。' : '仅为这一台失败主机重新签发一次性配对码并重跑下发，不影响同批任何其他主机。', changes: [`主机：${target.canonical_host}`, `目标：${targetId}`, `当前状态：${target.status}`], confirmLabel: target.status === 'preflight_failed' ? '确认重新预检' : '确认重试此主机' }, () => retrySshDeploymentTargetAction(batchId, targetId, { reviewed_plan_digest: digest }))
}
function sshPoll(batchId: string) { void refreshSshDeployment(batchId) }
function sshSelectBatch(batchId: string | null) { void selectSshDeploymentBatch(batchId) }
function openDevices() { navigate('devices') }
function openSourceWork() {
  sourceFeedback.value = ''
  sourceTrigger.value = document.activeElement instanceof HTMLElement ? document.activeElement : null
  sourcePanelOpen.value = true
}
function closeSourceWork() {
  sourcePanelOpen.value = false
  const trigger = sourceTrigger.value
  sourceTrigger.value = null
  void nextTick(() => trigger?.focus())
}
function sourceModalFocusables(): HTMLElement[] {
  const root = sourceModal.value
  if (!root) return []
  return [...root.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), a[href], summary, [tabindex]:not([tabindex="-1"])')]
    .filter(element => element.getClientRects().length > 0)
}
function onSourceModalKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    if (!sourceSubmitting.value) closeSourceWork()
    return
  }
  if (event.key === 'Tab') {
    const focusable = sourceModalFocusables()
    if (!focusable.length) return
    const first = focusable[0]
    const last = focusable[focusable.length - 1]
    if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus() }
    if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus() }
  }
}
watch(sourcePanelOpen, open => {
  if (!open) return
  void nextTick(() => {
    const target = sourceModal.value?.querySelector<HTMLElement>('button:not(:disabled), textarea:not(:disabled), select:not(:disabled), input:not(:disabled)')
    target?.focus()
  })
})
const imageEvaluations = reactive<Record<string, ImageEvaluationState>>({})
async function assessImageAvailability(node: LoomNode, selected: Grant) {
  const key = `${node.id}/${node.installation_id}`
  if (imageEvaluations[key]?.busy) return
  const evaluation = reactive<ImageEvaluationState>({ busy: true, error: '', result: imageEvaluations[key]?.result })
  imageEvaluations[key] = evaluation
  try {
    const grant = imageGrantCandidates(node, projects.value, state.grants).find(candidate => candidate.id === selected.id)
    if (!grant) throw new Error('当前授权的 Node / Installation / Worker / 项目根已变化。请重新选择一个已存在的精确读取 Grant；不会借用其它 Grant。')
    const request = { project_id: grant.project_id, capability: 'read_summary' as const,
      worker_id: grant.worker_id, grant_id: grant.id, project_binding_id: grant.project_binding_id,
      node_id: node.id, hardware: IMAGE_HARDWARE_EXAMPLE,
    }
    const response = placementResult(await evaluatePlacement(request))
    if (!response) throw new Error('Controller 返回的评估证据不完整；没有将其解读为能力结论。')
    if (response.selected) {
      const project = projects.value.find(candidate => candidate.id === grant.project_id)
      if (response.selected.node_id !== node.id || response.selected.installation_id !== node.installation_id
        || response.selected.worker_id !== grant.worker_id || response.selected.project_binding_id !== grant.project_binding_id
        || response.selected.root_scope !== publishedSourceRoot(node, project) || !response.existing_grant_matching_passed) {
        throw new Error('评估返回的Node/Installation/Worker/绑定或项目根不符合已选范围；已丢弃，不把它当作新权限。')
      }
    }
    evaluation.result = { decision: response, received_at: new Date().toISOString() }
  } catch (error) {
    evaluation.error = `${error instanceof Error ? error.message : '评估未完成。'}${evaluation.result ? '（仅保留上一次展示，不视为最新评估。）' : ''}`
  } finally { evaluation.busy = false }
}
function reviewSourceWork(draft: SourceWorkDraft) {
  const selected = state.grants.find(candidate => candidate.id === draft.grant_id)
  const grant = selected ? { ...selected, operations: [...selected.operations] } : undefined
  if (!eligibleSourceGrant(grant) || grant.project_id !== draft.project_id || grant.node_id !== draft.node_id || grant.worker_id !== draft.worker_id) {
    sourceFeedback.value = '所选 Grant/Node/Worker 不是同一可持续读取的精确授权，未创建 Ticket。'
    return
  }
  ask({
    title: '根据已保存消息创建只读摘要？',
    effect: '只使用下列已存在的文件读取授权；打开/记录消息本身没有创建任务。只有节点返回并送达 Report/Artifact 后，另行显示交付。',
    changes: [
      `Source event：${draft.source_event_id}`, `原文：${draft.objective}`,
      `Project：${draft.project_id}`, `显式文件：${draft.relative_path}`,
      `Grant / Binding：${grant.id} / ${grant.project_binding_id}`,
      `Node：${grant.node_id} / ${grant.installation_id ?? '由实体 Grant/Node 再次核验'}`,
      `Worker：${grant.worker_id}；kind=${draft.kind}`,
    ],
    confirmLabel: '确认创建只读摘要',
  }, async () => {
    if (sourceSubmitting.value) return false
    sourceSubmitting.value = true
    sourceFeedback.value = ''
    try {
      const result = await createTicketFromSource(draft)
      if (!result) {
        sourceFeedback.value = sourceOperationError()
        return false
      }
      return true
    } finally { sourceSubmitting.value = false }
  })
}
async function openSourceTicketId(ticketId: string) {
  sourceFeedback.value = ''
  // Historical Source links must expose the reopened Ticket, not leave it behind
  // this same modal while the read succeeds in the background.
  sourcePanelOpen.value = false
  await selectTicket(ticketId, 'conversation')
}
async function openSourceTicket(ticket: Ticket) {
  await openSourceTicketId(ticket.id)
}
function ticketCancel() {
  const id = ticket.value?.id
  if (!id) return
  ask({ title: '取消这项任务？', effect: '持久记录取消意图并禁止新执行。已经产生的副作用与对账证据会保留。', changes: ['取消意图与此 Ticket 关联', '未被节点响应前不标记为完成取消'], danger: true, confirmLabel: '确认取消任务' }, () => cancelTicket(id))
}
function ticketRetry() {
  const id = ticket.value?.id
  if (!id || !canRetryTicket(ticket.value)) return
  ask({ title: '创建一次明确的新尝试？', effect: '协调器创建新的 Attempt，系统不会由前端重放任何未知副作用。', changes: ['保留既有报告与证据', '重新核对匹配的 Grant 与 Lease'], confirmLabel: '创建新尝试' }, () => retryTicket(id))
}
function approval(decision: 'approve' | 'reject', reason: string) {
  const current = ticket.value
  if (!current) return
  ask({ title: decision === 'approve' ? '批准这次工作区操作？' : '拒绝这次工作区操作？', effect: decision === 'approve' ? '为当前 Ticket 作出一次性决定。原有项目 Grant 仍然生效，此操作不扩大长期授权。' : '拒绝本次请求，不增加执行权限。', changes: [reason, current.relative_path ? `目标：${current.relative_path}` : '仅限当前 Ticket'], danger: decision === 'reject', confirmLabel: decision === 'approve' ? '确认一次性批准' : '确认拒绝' }, () => decideApproval(current.id, decision, reason))
}
function grantCreate(value: { project_id: string; operations: GrantOperation[]; node_id?: string }) {
  ask({ title: '创建这个项目授权？', effect: '允许协调器在之前确认的精确节点绑定上匹配工作。这只是 Grant，不是执行中的 Lease，不会在前端自动执行任务。', changes: [`项目：${projects.value.find(p => p.id === value.project_id)?.name ?? value.project_id}`, `操作：${grantOperationsSummary(value.operations)}`, `节点：${value.node_id || '由协调器匹配合适的已有绑定'}`], confirmLabel: '确认创建 Grant' }, () => createGrant(value))
}
function bindProject(value: ProjectBindingInput) {
  const node = nodes.value.find(node => node.id === value.node_id
    && (!value.installation_id || node.installation_id === value.installation_id))
  const installation = value.installation_id || node?.installation_id
  const installationFact = installation ? `安装身份：${installation}` : '安装身份：由服务端按唯一可用安装核对'
  ask({ title: '确认这个精确的项目绑定？', effect: '仅确认项目 ID、所选 Node/Worker 与已注册根目录的对应关系，不授予读写权限。服务端会核对 host 的 inventory.project_roots 声明。', changes: [`项目：${bindingProject.value?.name ?? value.project_id}`, `项目根目录：${value.root_scope}`, `节点：${node?.name || value.node_id}（${value.node_id}）`, installationFact, `Worker ID：${value.worker_id}`], confirmLabel: '确认绑定此位置' }, () => createProjectBinding(value)
    .then(succeeded => {
    if (succeeded) {
      bindingNotice.value = `已在节点 ${value.node_id}${installation ? `（安装：${installation}）` : ''} 为「${bindingProject.value?.name ?? value.project_id}」确认 Worker ${value.worker_id} 的资源绑定。下一步请单独创建 Grant；绑定本身不授予读写权限。`
      bindingProject.value = null
    }
    return succeeded
  }))
}
function openWorkspaceAdopt(target: AdoptTarget) {
  adoptTarget.value = target
  adoptNotice.value = ''
  state.errors['workspace-adopt'] = ''
}
function suggestNameFromWorkspace(name: string): string {
  return name.trim() || 'workspace'
}
async function submitWorkspaceAdopt(value: AdoptWorkspaceInput) {
  const target = adoptTarget.value
  if (!target) return
  // Freeze the exact reviewed identity and path; never re-derive on success.
  const reviewed = JSON.stringify([value.node_id, value.installation_id, value.workspace_id, value.expected_canonical_path])
  setAdoptError('')
  const result = await adoptWorkspace({ ...value, name: suggestNameFromWorkspace(value.name) })
  if (!result) {
    setAdoptError(state.errors['workspace-adopt'] || '纳管请求未被服务端确认；当前绑定与授权保持原样。')
    return
  }
  if (target !== adoptTarget.value) return
  if (JSON.stringify([value.node_id, value.installation_id, value.workspace_id, value.expected_canonical_path]) !== reviewed) return
  const project = projects.value.find(entry => entry.id === result.project.id)
  adoptTarget.value = null
  adoptNotice.value = `已登记项目「${project?.name ?? result.project.name}」，绑定 ${result.authority_summary.bindings_created} 个 Worker，创建 ${result.authority_summary.grants_created} 条 Grant。下一步可在权限页查看或撤销授权。`
}
function revokeGrantWithConfirmation(grant: Grant) {
  ask({ title: '撤销这个项目授权？', effect: '拒绝此 Grant 下的新工作并围栏旧执行资格。已有审计、报告和待对账效果不会删除。', changes: [`项目：${projects.value.find(p => p.id === grant.project_id)?.name ?? grant.project_id}`, `操作：${grantOperationsSummary(grant.operations)}`], danger: true, confirmLabel: '确认撤销授权' }, () => revokeGrant(grant.id))
}
function revokeNodeWithConfirmation(node: LoomNode) {
  const nodeId = node.node_id ?? node.id
  const installationId = node.installation_id
  if (!installationId) {
    state.errors['node-write'] = '无法确定此节点的完整 Installation 身份，未发送撤销请求。'
    return
  }
  const confirmation = nodeRevocationConfirmation(node)
  if (!confirmation) {
    state.errors['node-write'] = '所选安装已撤销或身份失效，未发送撤销请求。'
    return
  }
  // The callback closes over the frozen tuple, not a later node-list find().
  ask(confirmation, () => revokeNode(nodeId, installationId))
}
const memoryCandidateData = computed(() => memoryCandidates(state.candidateMemories))
function reviewCandidate(candidate: MemoryCandidate, decision: ReviewDecision) {
  const statusLabel = decision === 'accept' ? '接受后保存这条偏好？' : decision === 'never' ? '不再建议这个项目观察？' : decision === 'undo' && candidate.status === 'never' ? '允许重新审阅这项建议？' : decision === 'undo' ? '撤回由这条候选保存的偏好？' : decision === 'later' ? '稍后再审阅这项建议？' : '拒绝这项来源建议？'
  const sourceCount = skillSourceRefs(candidate.source_refs).length
  ask({
    title: statusLabel,
    effect: decision === 'accept' ? '明确保留一条来自项目观察的 Memory，不生成 Skill，不创建 Grant，不自动执行或学习任何历史会话。' : decision === 'undo' && candidate.status !== 'never' ? '仅撤回候选派生的 Memory，不伪造撤销历史 Ticket、Artifact 或执行权限。' : '只改变这个候选的审阅状态，不自动保存、执行、读取新秘密或生成授权。',
    changes: [`项目：${candidate.scope}`, sourceCount ? `真实来源 Ticket：${sourceCount} 个（可回查最早来源）` : '旧手工候选，未提供真实 Ticket 来源', memoryText(candidate) || '候选内容无效'],
    danger: decision !== 'accept',
    confirmLabel: decision === 'accept' ? '确认保存这条偏好' : decision === 'undo' && candidate.status === 'never' ? '确认恢复候选' : decision === 'undo' ? '确认撤回保存偏好' : decision === 'never' ? '确认不再建议' : decision === 'later' ? '确认稍后审阅' : '确认拒绝建议',
  }, () => reviewMemoryCandidate(candidate.id, decision))
}
function editCandidate(candidate: MemoryCandidate, content: string) {
  // Editing the proposal is deliberately not the independent accept action.
  void editMemoryCandidateText(candidate.id, candidate.version, content)
}
function removeMemory(id: string) {
  ask({ title: '删除这条记忆？', effect: '只删除明确保存的偏好，不改变任务、审计或任何 Grant。', changes: ['该明细偏好不再存在于工作空间中。'], danger: true, confirmLabel: '删除这条记忆' }, () => deleteMemory(id))
}
function toggleMemory(payload: { id: string; enabled: boolean }) {
  void toggleMemoryEnabled(payload.id, payload.enabled)
}
function acceptSuggestion(payload: { suggestion: MemorySuggestion; input: MemorySuggestionAcceptInput }) {
  const conversationId = payload.suggestion.conversation_id || conversationState.selectedConversationId
  void acceptMemorySuggestion(payload.suggestion.id, payload.input, conversationId)
}
function dismissSuggestion(suggestion: MemorySuggestion) {
  const conversationId = suggestion.conversation_id || conversationState.selectedConversationId
  void dismissMemorySuggestion(suggestion.id, conversationId)
}
async function enroll() {
  const result = await createEnrollmentCode()
  if (result) devicesView.value?.setEnrollment(result)
}
async function saveTicket(value: NewTicket) { await createTicket(value) }
async function saveProject(value: { name: string; root: string; mode: ProjectMode; confirm: boolean }) {
  if (await createProject({ name: value.name, root: value.root, mode: value.mode })) showProjects.value = false
}
async function onConnectionSaved(token: string) {
  if (await reconnect(token)) {
    showConnection.value = false
    await refreshConversations()
  }
}
function onVisibility() { if (document.visibilityState === 'visible') void reloadWorkspace() }
onMounted(() => {
  void reloadWorkspace()
  if (state.page === 'skills') { void loadSkillEvidence(); void loadAgentSkills() }
  if (state.page === 'devices') void loadModelInventory()
  if (state.page === 'plans') void loadInstallPlans()
  startPolling()
  startConversationPolling()
  document.addEventListener('visibilitychange', onVisibility)
  document.addEventListener('keydown', onGlobalKeydown)
})
onBeforeUnmount(() => { stopPolling(); stopConversationPolling(); document.removeEventListener('visibilitychange', onVisibility); document.removeEventListener('keydown', onGlobalKeydown) })
</script>

<template>
  <div class="loom-app" :data-sidebar-collapsed="sidebarCollapsed ? 'true' : 'false'" :data-inspector-open="inspectorOpen ? 'true' : 'false'" :data-page="state.page">
    <a class="skip-link" href="#workspace-content">跳到主要内容</a>
    <aside class="sidebar" :data-collapsed="sidebarCollapsed ? 'true' : 'false'" aria-label="主导航">
      <div class="sidebar-brand">
        <button class="brand-mark" aria-label="Loom 对话首页" @click="changePage('conversation')"><svg viewBox="0 0 32 32" aria-hidden="true"><path d="M10 6v20h13M10 16h10M17 6v20" fill="none" stroke="currentColor" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round" /></svg></button>
        <span class="brand-name">loom<span>.</span></span>
        <button class="icon-button sidebar-collapse-toggle" type="button" :aria-label="sidebarCollapsed ? '展开侧边栏' : '收起侧边栏'" :aria-expanded="!sidebarCollapsed" :title="sidebarCollapsed ? '展开侧边栏' : '收起侧边栏'" @click="toggleSidebar"><AppIcon name="sidebar-collapse" :size="16" /></button>
      </div>
      <nav class="main-nav" aria-label="工作空间">
        <template v-for="group in navGroups" :key="group.id">
          <div class="nav-group" role="group" :aria-label="group.label" :data-nav-group="group.id">
            <span class="nav-group-label" aria-hidden="true">{{ group.label }}</span>
            <template v-for="item in group.items" :key="item.page">
              <template v-if="item.page === 'conversation'">
                <div class="nav-item-row">
                  <button class="nav-item" :class="{ active: state.page === item.page }" :aria-current="state.page === item.page ? 'page' : undefined" @click="changePage(item.page)"><AppIcon :name="item.icon" :size="20" /><span class="nav-item-label">{{ item.label }}</span></button>
                  <button class="icon-button nav-item-new-conversation" type="button" aria-label="新建会话" title="新建会话" :disabled="conversationReadBusy || !!state.busy['conversation-write']" @click.stop="newConversation"><AppIcon name="plus" :size="15" /></button>
                </div>
                <ConversationList
                  v-if="state.page === 'conversation' && !exactConversationMode && !sidebarCollapsed"
                  :conversations="conversationState.conversations" :selected-id="conversationState.selectedConversationId"
                  :busy="conversationReadBusy || !!state.busy['conversation-write']" :error="state.errors['conversation-list'] || state.errors['conversation-write']"
                  @select="id => void selectConversation(id)" @create="newConversation"
                  @rename="onRenameConversation" @archive="onArchiveConversation"
                />
              </template>
              <button v-else class="nav-item" :class="{ active: state.page === item.page }" :aria-current="state.page === item.page ? 'page' : undefined" @click="changePage(item.page)"><AppIcon :name="item.icon" :size="20" /><span class="nav-item-label">{{ item.label }}</span></button>
            </template>
          </div>
          <section v-if="group.id === 'workbench'" class="sidebar-health" :class="{ 'is-collapsed': healthCollapsed }" :data-collapsed="healthCollapsed ? 'true' : 'false'" aria-label="机器健康">
            <div class="sidebar-health-heading">
              <button type="button" class="sidebar-health-toggle" :aria-expanded="!healthCollapsed" :title="healthCollapsed ? '展开机器健康' : '收起机器健康'" @click="healthCollapsed = !healthCollapsed">
                <span class="status-dot" :class="workspaceOverview.onlineNodes === workspaceOverview.totalNodes && workspaceOverview.totalNodes ? 'active' : 'waiting'" />
                <span class="sidebar-health-label">机器健康</span>
                <span class="sidebar-health-count">{{ workspaceOverview.onlineNodes }}/{{ workspaceOverview.totalNodes }}</span>
              </button>
              <button type="button" class="icon-button sidebar-health-more" aria-label="查看设备健康详情" title="前往设备" @click="changePage('devices')"><AppIcon name="arrow" :size="14" /></button>
            </div>
            <ul v-show="!healthCollapsed" class="sidebar-health-list">
              <li v-for="node in healthNodes" :key="node.key" class="sidebar-health-node" :data-health="node.state">
                <button type="button" class="sidebar-health-node-button" @click="changePage('devices')">
                  <span class="status-indicator" :data-status="node.state === 'online' ? 'succeeded' : node.state === 'stale' ? 'reconciling' : node.state === 'revoked' ? 'revoked' : 'offline'" :data-health="node.state" :aria-label="node.state" />
                  <span class="sidebar-health-node-name">{{ node.name }}</span>
                  <span class="sidebar-health-node-workers muted small">{{ node.workers }} Worker</span>
                </button>
              </li>
              <li v-if="!healthNodes.length" class="sidebar-health-empty muted small">尚未注册节点</li>
            </ul>
          </section>
        </template>
      </nav>
      <button class="nav-item help-nav" :class="{ active: state.page === 'help' }" :aria-current="state.page === 'help' ? 'page' : undefined" @click="changePage('help')"><AppIcon name="help" :size="20" /><span class="nav-item-label">帮助</span></button>
      <button class="sidebar-avatar" aria-label="个人工作空间与连接设置" @click="showConnection = true"><span class="sidebar-avatar-circle">{{ principalName.slice(0, 1).toUpperCase() }}</span><span>{{ principalName }}</span><AppIcon name="settings" :size="15" /></button>
    </aside>
    <header class="workspace-header workspace-topbar">
      <div class="workspace-heading">
        <button v-if="sidebarCollapsed" class="icon-button sidebar-expand-topbar" type="button" aria-label="展开侧边栏" title="展开侧边栏" @click="toggleSidebar"><AppIcon name="menu" :size="16" /></button>
        <h1>{{ currentPageTitle }}</h1>
        <div v-if="canSwitchWorkbenchMode" class="workbench-mode-switch" data-testid="workbench-mode-switch" role="group" aria-label="工作台模式">
          <button type="button" class="mode-switch-button" :class="{ selected: conversationMode === 'conversation' }" :aria-pressed="conversationMode === 'conversation'" @click="setConversationMode('conversation')">会话编排</button>
          <button type="button" class="mode-switch-button" :class="{ selected: conversationMode === 'precise' }" :aria-pressed="conversationMode === 'precise'" @click="setConversationMode('precise')">单票精确</button>
        </div>
      </div>
      <div class="workspace-status-cluster">
        <button type="button" class="brain-pill header-brain-pill" :class="{ 'is-configured': llmConfigured, 'is-unconfigured': !llmConfigured }" data-testid="header-brain-pill" :aria-label="llmConfigured ? `模型大脑：${llmModelLabel()}，点击设置` : '配置模型大脑'" @click="showLlmSettings = true">
          <AppIcon :name="llmConfigured ? 'sparkle' : 'warning'" :size="13" /><span>{{ llmStatusLabel }}</span>
        </button>
        <span class="connection-pill" :class="{ offline: nodeStatus !== '节点在线' }"><span class="status-dot" :class="nodeStatus === '节点在线' ? 'active' : 'neutral'" />{{ nodeStatus }}</span>
        <button class="icon-button workspace-refresh-button" :disabled="!!state.busy.workspace || state.credentialState === 'required'" @click="void reloadWorkspace()" aria-label="重新读取工作空间"><AppIcon name="refresh" :size="16" /></button>
        <button v-if="state.page === 'conversation'" type="button" class="button secondary inspector-toggle" :class="{ 'is-active': inspectorOpen }" :aria-pressed="inspectorOpen" :aria-expanded="inspectorOpen" aria-controls="context-inspector" data-testid="toggle-inspector" @click="toggleInspector"><AppIcon name="panel" :size="15" /><span>检视器</span><span v-if="inspectorBadge" class="inspector-badge" aria-label="活跃阶段数">{{ inspectorBadge }}</span></button>
      </div>
    </header>
    <div v-if="state.credentialState === 'required'" class="connection-banner system-status-strip auth-warning" data-status-priority="credential" role="alert"><AppIcon name="lock" :size="16" /><span><strong>需要更新客户端凭据。</strong>这里显示的任务和列表只是上次读取的数据，未验证为最新；不能凭此创建、授权、审批或重新执行。更新连接不会结束原处正在运行的Worker。</span><button class="button secondary small-button" @click="showConnection = true">更新凭据</button></div>
    <div v-else-if="state.connected === false" class="connection-banner system-status-strip" data-status-priority="stale" data-testid="client-read-stale" role="alert">
      <AppIcon name="warning" :size="16" />
      <span><strong>与中心的读取已中断。</strong>若已加载，以下为此前快照，不保证是最新状态。这里指的是客户端与中心的连接，不等同于Worker离线或桌面任务已停止；恢复后请核对任务，不盲目重提结果不确定的操作。</span>
      <button class="text-link" :disabled="!!state.busy.workspace" @click="void reloadWorkspace()">重新读取最新状态</button>
    </div>
    <div v-else-if="state.errors.workspace || preferenceError" class="connection-banner system-status-strip" data-status-priority="error" role="alert"><AppIcon name="warning" :size="16" /><span>{{ state.errors.workspace || preferenceError }}</span><button v-if="state.errors.workspace" class="text-link" @click="void reloadWorkspace()">重试</button><button class="button secondary small-button" @click="showConnection = true">连接设置</button></div>
    <main id="workspace-content" class="workspace-content" :data-snapshot-state="snapshotState" :class="{ 'is-conversation-layout': state.page === 'conversation', 'has-selected-ticket': ticketOpen, 'conversation-workbench-active': state.page === 'conversation' && !ticketOpen && conversationMode === 'conversation' }" tabindex="-1">
      <div v-if="state.busy.workspace && !state.bootstrap" class="workspace-loading" role="status"><span class="logo-loader">l.</span><span class="spinner dark" /><p>正在连接你的工作空间…</p></div>
      <template v-else-if="state.page === 'conversation'">
        <section class="conversation-column" :class="{ 'is-workbench-column': !ticketOpen && !exactConversationMode, 'is-exact-stage': !ticketOpen && !!exactConversationMode }" aria-label="任务对话">
          <div v-if="!ticketOpen && !exactConversationMode" class="conversation-workbench" data-testid="conversation-workbench" :data-has-run="!!selectedConversationRun">
            <ConversationThread
              :detail="conversationState.detail" :projects="projects" :nodes="nodes"
              :draft-mode="conversationState.draftNewConversation" :busy="!!state.busy['conversation-write']" :read-busy="conversationReadBusy" :error="state.errors['conversation-write']"
              :approvals="conversationState.approvals" :llm-config="llmState.config"
              :agent-skills="state.agentSkills" :pending-skill-pin="state.pendingSkillPin"
              :pending-turn="conversationState.pendingTurn" :streaming-turn="conversationState.streamingTurn" :last-unconfigured-draft="conversationState.lastUnconfiguredDraft"
              @message="sendMessage" @approve="approveRun" @discard="discardRun" @cancel="cancelRun"
              @select-run="onSelectRun" @open-ticket="onTicketOpen" @manual-mode="setConversationMode('precise')"
              @new-conversation="newConversation" @open-llm-settings="showLlmSettings = true"
              @accept-suggestion="acceptSuggestion" @dismiss-suggestion="dismissSuggestion"
              @consume-skill-pin="consumeSkillPin"
              @retry-pending="retryPending" @dismiss-pending="dismissPending" @send-draft="sendMessage"
              @restore-conversation="restoreConversation"
              @resend-setup-draft="resendSetupDraft"
            />
          </div>
          <template v-else-if="!ticketOpen">
            <div class="precise-workbench" data-testid="precise-workbench">
              <div class="precise-workbench-composer">
                <div v-if="!projects.length && !state.busy.workspace" class="first-project-callout"><AppIcon name="projects" :size="18" /><div><strong>先认识你的一个真实项目</strong><p>从已存在的目录开始，默认只读。不会用假数据填满这里。</p></div><button class="button secondary" @click="showProjects = true">添加项目<AppIcon name="arrow" :size="15" /></button></div>
                <TicketComposer v-if="projects.length" :projects="projects" :is-new="true" :busy="state.busy.composer" :error="state.errors.composer" @submit="saveTicket" @add-project="showProjects = true" />
                <div class="composer-secondary-bar"><button class="button secondary planner-entry" :aria-expanded="planningOpen" @click="planningOpen = !planningOpen"><AppIcon name="sparkle" :size="15" />{{ planningOpen ? '收起 Plan 草案' : '先制作只读 Plan 草案' }}</button><button class="button secondary source-open-button" @click="openSourceWork"><AppIcon name="conversation" :size="15" />打开受限 Source</button><span class="muted small">仅查看或规划，不会自行创建授权</span></div>
                <section v-if="planningOpen" class="composer planner-composer" aria-label="只读规划">
                  <PlanDraftEditor :draft="state.planDraft" :busy="state.busy['plan-write']" :error="state.errors['plan-write']" :project-options="planProjectOptions" :grant-options="planGrantOptions" :binding-options="planBindingOptions" :node-options="planNodeOptions" :installation-options="planInstallationOptions" :worker-options="planWorkerOptions" :memory-options="planMemoryOptions" @generate="createPlanDraft" @edit="editPlanDraft" @discard="discardPlanDraft" @confirm="confirmPlanDraft" />
                </section>
              </div>
              <div class="precise-workbench-queue">
                <TicketList :tickets="tickets.slice(0, 20)" :projects="projects" :selected-id="state.selectedTicketId" @select="onTicketOpen" />
              </div>
            </div>
          </template>
          <template v-else>
            <div v-if="state.busy.detail" class="workspace-loading" role="status"><span class="spinner dark" /><p>正在读取任务与授权证据…</p></div>
            <EmptyState v-if="!state.busy.detail && state.errors.detail" icon="warning" title="暂时无法读取这个任务" :description="state.errors.detail"><button class="button primary" @click="state.selectedTicketId && selectTask(state.selectedTicketId)">重新读取</button></EmptyState>
            <TicketDetail v-if="ticket && !state.busy.detail" :ticket="ticket" :projects="projects" :artifacts="state.artifacts" :busy="state.busy['ticket-write']" :artifact-busy="Object.keys(state.busy).some(k => k.startsWith('artifact:') && state.busy[k])" :errors="state.errors" :download-busy="state.busy" @cancel="ticketCancel" @retry="ticketRetry" @extend-budget="extendBudget" @approve="approval" @artifact="artifact => ticket && void loadArtifact(ticket.id, artifact)" @download="artifact => ticket && void downloadArtifact(ticket.id, artifact)" @close="startNewTicket" />
          </template>
        </section>
        <ContextInspector
          id="context-inspector"
          class="mobile-inline-inspector"
          :open="inspectorOpen" :tab="inspectorTab" :run="selectedConversationRun" :nodes="nodes"
          :ticket="ticketOpen ? ticket : null" :audit="state.audit" :expanded="ticketOpen ? state.preferences.expanded : expanded"
          :preferences="state.preferences"
          :preferences-busy="!!state.busy[state.selectedTicketId ? `preferences:ticket:${state.selectedTicketId}` : 'preferences:global']"
          :audit-error="state.errors.audit" :projects="projects" :selected-stage-id="selectedStageId" :ticket-open="ticketOpen"
          @close="closeInspector" @update:tab="value => inspectorTab = value" @select-stage="id => selectedStageId = id"
          @open-ticket="id => ticketOpen ? selectTask(id) : openTicketInspector(id)" @expand-ticket="id => { selectTask(id); inspectorTab = 'activity' }"
          @save="(value, sender) => { const id = state.selectedTicketId ?? undefined; void updatePreferences(value, sender, id) }"
        />
      </template>
      <InstallPlansView v-else-if="state.page === 'plans'" :plans="state.installPlans" :policy="state.installPlanPolicy" :loading="state.busy.plans" :busy="state.busy['plan-write']" :error="state.errors['plan-write']" :read-error="state.errors.plans" :ssh-batches="state.sshDeploymentBatches" :ssh-policy="state.sshDeploymentPolicy" :ssh-binaries="state.sshDeploymentBinaries" :ssh-selected-batch-id="state.sshDeploymentSelectedBatchId" :ssh-loading="state.busy['ssh-deploy-read']" :ssh-busy="state.busy['ssh-deploy-write']" :ssh-error="state.errors['ssh-deploy-write']" :ssh-read-error="state.errors['ssh-deploy-read']" @create="createPlan" @approve="approveTarget" @rollback="rollbackTarget" @observe="observeTarget" @refresh="void loadInstallPlans()" @ssh-refresh="() => { void loadSshDeploymentBinaries(); void loadSshDeployments() }" @ssh-preflight="sshPreflight" @ssh-confirm="sshConfirm" @ssh-retry="sshRetry" @ssh-poll="sshPoll" @ssh-select-batch="sshSelectBatch" @open-devices="openDevices" />
      <ActivityView v-else-if="state.page === 'activity'" :tickets="tickets" :projects="projects" :audit="state.audit" @select="onTicketOpen" />
      <template v-else-if="state.page === 'devices'">
        <DevicesView ref="devicesView" :nodes="nodes" :projects="projects" :grants="state.grants" :evaluations="imageEvaluations" :busy="state.busy.enrollment" :revoke-busy="!!state.busy['node-write'] || !!state.busy.resources" :revoke-error="state.errors['node-write']" :loading="state.busy.resources" :inventory="state.modelInventory" :inventory-loading="state.busy.models" :inventory-error="state.errors.models" @enroll="void enroll()" @revoke="revokeNodeWithConfirmation" @refresh-inventory="void loadModelInventory()" @assess-image="args => void assessImageAvailability(args.node, args.grant)" @adopt-workspace="openWorkspaceAdopt" />
        <p v-if="state.errors.enrollment" class="form-error" role="alert">{{ state.errors.enrollment }}</p>
      </template>
      <ProjectsView v-else-if="state.page === 'projects'" :projects="projects" :nodes="nodes" :expanded="expanded" :preferences-busy="state.busy['preferences:global']" :binding-busy="state.busy['binding-write']" :notice="adoptNotice || bindingNotice" :probe-busy="state.busy" :probe-errors="state.errors" @add="showProjects = true" @bind="bindingProject = $event; state.errors.confirm = ''" @probe="project => void probeProject(project.id)" @create-grant="adoptNotice = ''; bindingNotice = ''; changePage('access')" @preference="value => void updatePreferences(value, '')" @adopt-workspace="openWorkspaceAdopt" />
      <SkillsView v-else-if="state.page === 'skills'" :data="state.skillData" :tickets="tickets" :projects="projects" :agent-skills="state.agentSkills" :loading="state.busy.skills" :busy="state.busy['skill-write'] || !!state.busy['agent-skill-write']" :error="!state.busy.skills ? (state.errors.skills || state.errors['agent-skill-write']) : ''" :load-error="state.errors.skills" @refresh="void loadSkillEvidence()" @replay="skillReplay" @review="skillReview" @ticket="selectTask" @save-skill="saveAgentSkillInput" @toggle-skill="toggleSkillEnabled" @delete-skill="removeAgentSkill" @use-skill="useSkillInConversation" />
      <MemoriesView v-else-if="state.page === 'memories'" :memories="state.memories" :suggestions="state.memorySuggestions" :candidates="memoryCandidateData" :projects="projects" :busy="state.busy['memory-write']" :error="state.errors['memory-write'] || (!state.busy.resources ? state.errors.resources : '')" @save="value => void saveMemory(value)" @delete="removeMemory" @toggle="toggleMemory" @accept="acceptSuggestion" @dismiss="dismissSuggestion" @review="reviewCandidate" @edit="editCandidate" @source="selectTask" />
      <AccessView v-else-if="state.page === 'access'" :grants="state.grants" :projects="projects" :nodes="nodes" :busy="state.busy['grant-write']" :error="state.errors['grant-write'] || (!state.busy.resources ? state.errors.resources : '')" @create="grantCreate" @revoke="revokeGrantWithConfirmation" />
      <HelpView v-else @connect="showConnection = true" />
    </main>
    <button v-if="showMobileNewTask" class="mobile-new-task button primary" aria-label="新建任务" @click="focusNewTask"><AppIcon name="plus" :size="20" /></button>
    <nav class="mobile-tabs" aria-label="移动端工作空间"><button v-for="item in navItems.slice(0, 4)" :key="item.page" :class="{ active: state.page === item.page }" :aria-current="state.page === item.page ? 'page' : undefined" @click="changePage(item.page)"><AppIcon :name="item.icon" :size="20" /><span>{{ item.label }}</span></button><button :class="{ active: showMore || ['memories', 'skills', 'plans', 'access', 'help'].includes(state.page) }" :aria-expanded="showMore" @click="toggleMore"><AppIcon name="menu" :size="20" /><span>更多</span></button></nav>
    <div v-if="showMore" class="mobile-more-backdrop" aria-hidden="true" @click="showMore = false" />
    <nav v-if="showMore" class="mobile-more" aria-label="更多工作空间"><button v-for="item in navItems.slice(4)" :key="item.page" :class="{ active: state.page === item.page }" :aria-current="state.page === item.page ? 'page' : undefined" @click="changePage(item.page)"><AppIcon :name="item.icon" :size="18" />{{ item.label }}</button><button :class="{ active: state.page === 'help' }" :aria-current="state.page === 'help' ? 'page' : undefined" @click="changePage('help')"><AppIcon name="help" :size="18" />帮助</button><button @click="showMore = false; showConnection = true"><AppIcon name="settings" :size="18" />连接设置</button></nav>
    <ProjectDialog v-if="showProjects" :busy="state.busy.project" :error="state.errors.project" @close="showProjects = false" @submit="saveProject" />
    <ConnectionDialog v-if="showConnection" :checking="state.credentialState === 'checking'" :error="state.errors.workspace" @saved="token => void onConnectionSaved(token)" @close="showConnection = false" />
    <LlmSettingsDialog v-if="showLlmSettings" :config="llmState.config" :busy="!!state.busy['llm-write']" :testing="!!state.busy['llm-test']" :error="state.errors['llm-write'] || state.errors['llm-test']" :test-result="llmState.testResult" @save="onSaveLlm" @test="onTestLlm" @close="closeLlmSettings" />
    <ConfirmDialog :confirmation="confirmation" :busy="confirmationBusy" :error="confirmationError" @confirm="void confirm()" @cancel="cancelConfirm" />
    <ProjectBindingDialog v-if="bindingProject" :project="bindingProject" :nodes="nodes" :obscured="!!confirmation" :busy="state.busy['binding-write']" :error="confirmation ? '' : state.errors['binding-write']" @close="bindingProject = null" @submit="bindProject" />
    <WorkspaceAdoptDialog v-if="adoptTarget" :target="adoptTarget" :obscured="!!confirmation" :busy="!!state.busy['workspace-adopt']" :error="confirmation ? '' : adoptError" @close="adoptTarget = null; state.errors['workspace-adopt'] = ''" @submit="submitWorkspaceAdopt" />
    <Teleport to="body"><div v-if="sourcePanelOpen" class="modal-backdrop">
      <section ref="sourceModal" class="modal source-work-modal" role="dialog" aria-modal="true" aria-labelledby="source-work-heading" tabindex="-1" @keydown="onSourceModalKeydown">
        <SourceWorkPanel :result="state.sourceTicketReceipt" :transport="sourceTransport" source-key="browser-source" thread-id="browser-thread" :projects="projects" :grants="state.grants" :nodes="nodes" :busy="sourceSubmitting || !!state.busy['source-write'] || !!state.busy['source-read']" :error="sourceError" @submit="reviewSourceWork" @open="ticket => void openSourceTicket(ticket)" @open-ticket="openSourceTicketId" @closed="closeSourceWork" />
      </section>
    </div></Teleport>
  </div>
</template>
