<script setup lang="ts">
import { computed } from 'vue'
import type { DiscoveredWorkspace, LoomNode, Project, ProjectInventory } from '../api/types'
import { formatTime, shortId } from '../lib/format'
import { nodeWorkspaceEntries, pendingCandidates, workspaceBadge, workspaceMarkerLabel, workspaceNodeTitle, workspaceSourceLabel } from '../lib/workspaceDiscovery'
import AppIcon from '../components/AppIcon.vue'
import EmptyState from '../components/EmptyState.vue'
import ConsolePageHeader from '../components/ConsolePageHeader.vue'

const props = defineProps<{ projects: Project[]; nodes: LoomNode[]; expanded: boolean; preferencesBusy?: boolean; bindingBusy?: boolean; notice?: string; probeBusy?: Record<string, boolean>; probeErrors?: Record<string, string> }>()
const emit = defineEmits<{ add: []; bind: [project: Project]; probe: [project: Project]; 'create-grant': []; preference: [expanded: boolean, sender: string]; 'adopt-workspace': [{ node: LoomNode; workspace: DiscoveredWorkspace }] }>()

// Pending candidates are grouped by exact online installation; empty groups
// hide automatically so the page keeps its primary project list in view.
const pendingGroups = computed(() => props.nodes
  .filter(node => !node.revoked_at && node.online !== false)
  .map(node => ({
    key: `${node.node_id ?? node.id}/${node.installation_id ?? ''}`,
    title: workspaceNodeTitle(node),
    installation_id: node.installation_id ?? '',
    node,
    workspaces: pendingCandidates(node).map(candidate => candidate.workspace),
  }))
  .filter(group => group.workspaces.length > 0))
function isRemoteProject(project: Project): boolean {
  return Boolean(project.origin_node_id)
    && (project.inventory?.location_kind === 'host_discovered_workspace' || project.inventory?.source === 'host_discovered_workspace')
}
const keyFor = (id: string) => `project-probe:${id}`
const isWorking = (id: string) => props.probeBusy?.[keyFor(id)] === true
const probeError = (id: string) => props.probeErrors?.[keyFor(id)] || ''
function formLabel(inventory: ProjectInventory): string {
  return inventory.form === 'working_tree' ? 'Git 工作树' : inventory.form === 'documents' ? '普通资料目录（非 Git）' : inventory.form === 'generated_workspace' ? '生成的工作区' : `未知记录形式：${inventory.form}`
}
function revisionLabel(inventory: ProjectInventory): string {
  return inventory.revision ?? '未获取有效的 HEAD revision'
}
function dirtyLabel(inventory: ProjectInventory): string {
  if (typeof inventory.dirty !== 'boolean') return '本次未获得工作树修改状态'
  return inventory.dirty ? '有未提交的修改' : 'git status 未显示未提交修改'
}
function remoteLabel(inventory: ProjectInventory): string {
  if (inventory.canonical_remote) return inventory.canonical_remote
  return inventory.canonical_remote_status === 'unsupported_or_redacted' || inventory.needs_review
    ? '已排除不安全或含凭据的远端地址，不以原文替代'
    : '没有可公开的远端地址（不等于远端已连通或不存在）'
}
function credentialLabel(inventory: ProjectInventory): string {
  const location = inventory.credential_location === 'host_credential_store' ? '系统凭据库引用' : inventory.credential_location === 'node_credential_broker' ? '节点凭据 Broker 引用' : (!inventory.credential_location || inventory.credential_location === 'none') ? '未声明凭据存储引用' : '未识别的存储类别（不含密钥内容）'
  const lookup = inventory.credential_lookup_performed
  if (lookup === true) return `${location}；存在凭据查询记录，这不代表已验证凭据或授予访问权`
  if (lookup === false) return `${location}；未执行凭据读取，远端与可用性仍未验证`
  return `${location}；凭据查询状态未知，不推断已可访问远端`
}
function sourceLabel(inventory: ProjectInventory): string {
  return inventory.source === 'controller_probe' ? '控制器本地只读检查' : `来源：${inventory.source ?? '未提供'}（不自动视为当前状态）`
}
</script>

<template>
  <section class="page-view projects-view console-page">
    <ConsolePageHeader title="项目" :count="`${projects.length} 个项目`" note="受控的工作目录，不是通往整台机器的钥匙">
      <template #actions>
        <button class="button primary" @click="emit('add')"><AppIcon name="plus" :size="16" />注册项目</button>
      </template>
    </ConsolePageHeader>
    <details v-if="pendingGroups.length" class="card pending-workspaces" data-pending-workspaces open>
      <summary><AppIcon name="projects" :size="16" /><strong>待纳管机器工作区</strong><span class="muted small">{{ pendingGroups.reduce((total, group) => total + group.workspaces.length, 0) }} 个候选 · 只读发现，不代表已授权</span></summary>
      <div v-for="group in pendingGroups" :key="group.key" class="pending-group" :data-pending-group="group.key">
        <header class="pending-group-head"><strong>{{ group.title }}</strong><span class="mono muted small">{{ group.installation_id }}</span></header>
        <ul class="workspace-list">
          <li v-for="workspace in group.workspaces" :key="workspace.workspace_id" class="workspace-row" :data-workspace-id="workspace.workspace_id">
            <div class="workspace-row-main">
              <div class="workspace-row-title">
                <strong>{{ workspace.name }}</strong>
                <span class="status-indicator" :data-status="workspaceBadge(workspace).status" :data-workspace-badge="workspaceBadge(workspace).kind">{{ workspaceBadge(workspace).label }}</span>
                <span class="workspace-source">{{ workspaceSourceLabel(workspace.source) }}</span>
                <span v-for="marker in workspace.markers ?? []" :key="marker" class="workspace-marker">{{ workspaceMarkerLabel(marker) }}</span>
              </div>
              <code class="workspace-path mono" :title="workspace.canonical_path">{{ workspace.canonical_path }}</code>
            </div>
            <div class="workspace-row-actions">
              <button class="button secondary small-button" data-adopt-workspace :data-workspace-id="workspace.workspace_id" @click="emit('adopt-workspace', { node: group.node, workspace })">纳管为项目…</button>
            </div>
          </li>
        </ul>
      </div>
    </details>
    <p v-if="notice" class="inline-note" role="status"><AppIcon name="check" :size="16" /><span>{{ notice }}</span><button class="text-link" @click="emit('create-grant')">前往权限页<AppIcon name="arrow" :size="14" /></button></p>
    <EmptyState v-if="!projects.length" class="card" icon="projects" title="从一个真实项目开始" description="输入你已有的目录，并选择最小访问范围。空空的工作空间，不需要用示例填满。"><button class="button primary" @click="emit('add')"><AppIcon name="plus" :size="16" />创建第一个项目</button></EmptyState>
    <div v-else class="project-grid"><article v-for="project in projects" :key="project.id" class="project-card card"><div class="project-card-top"><span class="project-folder"><AppIcon name="projects" :size="22" /></span><span class="status-indicator" :data-status="project.mode === 'read_write' ? 'proposed' : project.mode === 'read_only' ? 'succeeded' : 'unknown'" :data-status-kind="project.mode">{{ project.mode === 'read_write' ? '受控读写' : project.mode === 'read_only' ? '只读项目' : `未知模式：${project.mode}` }}</span></div><h2>{{ project.name }}</h2><span class="mono project-id" :title="project.id">{{ shortId(project.id) }}</span><p class="project-scope-line">{{ project.mode === 'read_write' ? '可以申请目录内的文件写入，仍需要独立 Grant。' : '只允许授权范围内的读取，不改变原文件。' }}</p><div v-if="project.inventory" class="project-inventory">
  <div class="evidence-heading"><AppIcon name="eye" :size="14" /><strong>本地目录观测</strong><span>{{ sourceLabel(project.inventory) }}</span></div>
  <p class="evidence-time">{{ project.inventory.probed_at ? `观测于 ${formatTime(project.inventory.probed_at, true)}` : '未提供检查时间；不据此推断当前状态' }}</p>
  <dl class="inventory-facts">
    <div><dt>目录形态</dt><dd>{{ formLabel(project.inventory) }}</dd></div>
    <template v-if="project.inventory.form === 'working_tree'">
      <div><dt>HEAD（基线，不代表当前工作树与之相同）</dt><dd class="mono wrap-value">{{ revisionLabel(project.inventory) }}</dd></div>
      <div><dt>修改状态</dt><dd>{{ dirtyLabel(project.inventory) }}</dd></div>
    </template>
    <div><dt>远端地址</dt><dd class="mono wrap-value">{{ remoteLabel(project.inventory) }}</dd></div>
    <div><dt>凭据与远端</dt><dd>{{ credentialLabel(project.inventory) }}</dd></div>
  </dl>
  <p class="hint">此处的远端、root和HEAD都是本地受控观测，不是联网通信证明、凭据授权或新 Grant。</p>
</div>
<div v-else class="inline-note"><AppIcon name="help" :size="15" /><span>暂未获得可展示的本地观测。缺少信息不是“目录干净”或“非 Git”的证明；不会虚构 HEAD。</span></div>
<div class="project-actions">
  <div class="project-refresh">
    <p v-if="probeError(project.id)" class="form-error" role="alert">刷新未完成，保留原已知观测。{{ probeError(project.id) }}</p>
    <template v-if="isRemoteProject(project)">
      <p class="hint">该项目的本地目录位于远端主机，协调器无法在本机执行 git 探测；其路径与状态由所属节点心跳持续观测。</p>
      <button class="button secondary" disabled :data-project-probe="project.id" :aria-label="`${project.name} 由所属节点心跳持续观测，无法在协调器本机探测`" title="远端主机目录不能由协调器本机 git probe"><AppIcon name="refresh" :size="14" />由所属节点心跳持续观测</button>
    </template>
    <template v-else>
      <p class="hint">只读检查既有目录，不 clone/fetch、不运行项目、不检查 Credential Store。</p>
      <button class="button secondary" :disabled="isWorking(project.id)" :data-project-probe="project.id" :aria-label="`只读重新读取 ${project.name} 的本地 Git 事实`" @click="emit('probe', project)"><AppIcon name="refresh" :size="14" />{{ isWorking(project.id) ? '正在读取本地事实…' : '重新读取本地事实' }}</button>
    </template>
  </div>
  <div class="project-binding-action">
    <p v-if="project.root && nodes.length" class="hint">请核对项目根目录，并明确选择节点；绑定后才能创建 Grant。</p>
    <p v-else-if="!project.root" class="hint">服务端未返回项目根目录，无法建立精确绑定。请通过明确配置补齐，不要改选其他目录。</p>
    <p v-else class="hint">尚无已注册节点。请先在设备页注册节点，再进行资源绑定。</p>
    <button class="button secondary" :disabled="!project.root?.trim() || !nodes.length || bindingBusy" @click="emit('bind', project)"><AppIcon name="devices" :size="15" />绑定本地节点资源</button>
  </div>
</div>
<div class="project-card-bottom"><span v-if="project.created_at">注册于 {{ formatTime(project.created_at) }}</span><span>{{ project.root ? '本地工作目录' : '目录受服务端保护' }}</span></div></article></div>
    <div class="card preference-card"><div class="preference-symbol"><AppIcon name="eye" :size="18" /></div><div><h2>默认保持清爽</h2><p>全局折叠执行过程。也可以在单个 Ticket 的 Activity 中单独覆盖。</p></div><label class="switch-label"><input type="checkbox" :checked="expanded" :disabled="preferencesBusy" @change="emit('preference', ($event.target as HTMLInputElement).checked, '')" /><span class="switch" /><span class="sr-only">默认展开过程消息</span></label></div>
    <p v-if="expanded" class="preference-caption">当前为默认展开。仅影响显示，不删除或隐藏审计与执行证据。</p>
  </section>
</template>

<style scoped>
.page-view,
.project-card,
.project-grid,
.project-actions,
.project-refresh,
.project-binding-action,
.project-inventory,
.inventory-facts,
.inventory-facts > div {
  min-width: 0;
}
.projects-view .inline-note { margin-bottom: 12px; }
.projects-view .project-scope-line { margin-top: 8px; color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.55; }
.project-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 16px; align-items: stretch; }
.project-card { display: flex; flex-direction: column; }
.project-card-top { gap: 12px; }
.project-folder { color: var(--brand, var(--purple)); background: var(--brand-soft, var(--purple-soft)); border-color: var(--brand-border, var(--line)); }
.project-card h2 { margin-top: 18px; color: var(--text-primary, var(--ink)); font-size: 16px; font-weight: 600; line-height: 1.4; overflow-wrap: anywhere; }
.project-id {
  width: fit-content;
  max-width: 100%;
  margin-top: 8px;
  padding: 2px 6px;
  color: var(--text-secondary, var(--muted));
  background: var(--bg-subtle, #f8f9fb);
  border: 1px solid var(--border-subtle, var(--line));
  border-radius: 4px;
  font-family: var(--font-mono, var(--mono));
  font-size: 12px;
  line-height: 1.45;
  overflow-wrap: anywhere;
  word-break: break-all;
}
.project-inventory { margin-top: 16px; padding-top: 14px; border-color: var(--border-subtle, var(--line)); }
.evidence-heading { align-items: flex-start; flex-wrap: wrap; color: var(--text-primary, var(--ink)); font-size: 12px; line-height: 1.5; }
.evidence-heading strong { font-weight: 600; }
.evidence-heading span { color: var(--text-tertiary, var(--faint)); }
.evidence-time { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.5; }
.inventory-facts { gap: 0; margin: 12px 0; border-top: 1px solid var(--border-subtle, var(--line)); }
.inventory-facts > div { grid-template-columns: minmax(112px, .42fr) minmax(0, 1fr); gap: 12px; padding: 9px 0; border-bottom: 1px solid var(--border-subtle, var(--line)); font-size: 12px; line-height: 1.55; }
.inventory-facts dt { color: var(--text-tertiary, var(--faint)); overflow-wrap: anywhere; }
.inventory-facts dd { color: var(--text-secondary, var(--muted)); overflow-wrap: anywhere; word-break: break-word; }
.inventory-facts .mono {
  width: fit-content;
  max-width: 100%;
  padding: 2px 6px;
  color: var(--text-secondary, var(--muted));
  background: var(--bg-subtle, #f8f9fb);
  border: 1px solid var(--border-subtle, var(--line));
  border-radius: 4px;
  font-family: var(--font-mono, var(--mono));
  font-size: 12px;
  overflow-wrap: anywhere;
  word-break: break-all;
}
.project-inventory .hint,
.project-refresh .hint,
.project-binding-action .hint { color: var(--text-tertiary, var(--faint)); font-size: 12px; line-height: 1.55; }
.project-card .inline-note { color: var(--text-secondary, var(--muted)); font-size: 12px; line-height: 1.55; }
.project-actions { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; margin-top: auto; padding-top: 18px; }
.project-refresh,
.project-binding-action { display: flex; flex-direction: column; align-items: stretch; margin: 0; }
.project-refresh .hint,
.project-binding-action .hint { flex: 1; margin: 0 0 10px; }
.project-refresh .form-error { flex: 1; margin: 0 0 10px; font-size: 12px; }
.project-actions .button { width: 100%; margin-top: auto; padding-inline: 10px; font-size: 13px; white-space: normal; }
.project-card-bottom { flex-wrap: wrap; margin-top: 18px; padding-top: 14px; color: var(--text-tertiary, var(--faint)); border-color: var(--border-subtle, var(--line)); font-size: 12px; line-height: 1.5; }
.pending-workspaces { margin-bottom: 16px; padding: var(--card-padding, 16px); }
.pending-workspaces summary { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; cursor: pointer; color: var(--text-primary, var(--ink)); font-size: 13px; }
.pending-workspaces summary strong { font-weight: 600; }
.pending-group { display: grid; gap: 8px; margin-top: 12px; }
.pending-group + .pending-group { padding-top: 12px; border-top: 1px solid var(--border-subtle, var(--line)); }
.pending-group-head { display: flex; flex-wrap: wrap; align-items: baseline; gap: 8px; color: var(--text-secondary, var(--muted)); font-size: 12px; }
.pending-group-head strong { color: var(--text-primary, var(--ink)); font-size: 12.5px; }
.workspace-list { display: grid; gap: 8px; margin: 0; padding: 0; list-style: none; }
.workspace-row { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 12px; padding: 9px 10px; background: var(--bg-subtle, #f8f9fb); border: 1px solid var(--border-hairline, var(--line)); border-radius: var(--radius-md, 10px); }
.workspace-row-main { display: grid; gap: 5px; min-width: 0; flex: 1 1 260px; }
.workspace-row-title { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 8px; min-width: 0; }
.workspace-row-title strong { min-width: 0; color: var(--text-primary, var(--ink)); font-size: 13px; font-weight: 600; overflow-wrap: anywhere; }
.workspace-path { display: block; max-width: 100%; padding: 2px 6px; color: var(--text-secondary, var(--muted)); background: var(--bg-surface, #fff); border: 1px solid var(--border-subtle, var(--line)); border-radius: 4px; font-size: 11.5px; overflow-wrap: anywhere; word-break: break-all; }
.workspace-source { padding: 2px 6px; color: var(--text-secondary, var(--muted)); background: var(--neutral-bg); border: 1px solid var(--border-subtle, var(--line)); border-radius: var(--radius-sm, 6px); font-size: 11.5px; line-height: 1.45; }
.workspace-marker { padding: 1px 5px; color: var(--text-tertiary, var(--faint)); background: var(--bg-surface, #fff); border: 1px solid var(--border-subtle, var(--line)); border-radius: 4px; font-family: var(--font-mono, var(--mono)); font-size: 11px; line-height: 1.45; }
.workspace-row-actions { display: flex; flex-shrink: 0; align-items: center; gap: 6px; }
.workspace-row-actions .button { white-space: nowrap; }
.preference-card { margin-top: 24px; background: var(--bg-subtle); border-color: var(--border-hairline); box-shadow: none; }
.preference-symbol { color: var(--brand, var(--purple)); background: var(--brand-soft, var(--purple-soft)); }
.preference-card h2 { color: var(--text-primary, var(--ink)); font-size: 15px; }
.preference-card p { color: var(--text-secondary, var(--muted)); font-size: 13px; line-height: 1.55; }
.preference-caption { color: var(--text-tertiary, var(--faint)); font-size: 12px; }
.inline-note { color: var(--text-secondary, var(--muted)); }
@media (max-width: 680px) {
  .project-grid,
  .project-actions { grid-template-columns: minmax(0, 1fr); }
  .inventory-facts > div { grid-template-columns: minmax(0, 1fr); gap: 5px; }
  .project-actions { gap: 16px; }
}
</style>
