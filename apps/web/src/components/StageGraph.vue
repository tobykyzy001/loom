<script setup lang="ts">
import type { DispatchRun } from '../api/conversations'
import type { LoomNode } from '../api/types'
import { placementSource, runPhase, stageStatus, topologicalLayers } from '../lib/dispatchDisplay'
import { shortId } from '../lib/format'

const props = defineProps<{ run: DispatchRun | null; nodes: LoomNode[]; selectedStageId?: string | null }>()
const emit = defineEmits<{ 'open-ticket': [ticketId: string]; 'select-stage': [stageId: string | null] }>()
function nodeName(id: string): string { return props.nodes.find(node => (node.node_id ?? node.id) === id)?.name ?? id }
</script>

<template>
  <section class="stage-graph-panel" aria-label="Dispatch 阶段 DAG" data-testid="dispatch-stage-graph">
    <template v-if="run">
      <div class="stage-graph-heading">
        <div><span class="eyebrow">DISPATCH DAG</span><h2>阶段图</h2></div>
        <span class="status-indicator" :data-status="run.status" :data-status-kind="runPhase(run.status).kind">{{ runPhase(run.status).label }}</span>
      </div>
      <p class="stage-graph-objective">{{ run.objective }}</p>
      <p class="stage-graph-revision mono" :title="run.id">rev #{{ run.revision }} · {{ run.planner_mode }} · {{ shortId(run.id) }}</p>
      <div class="dispatch-dag" :data-run-id="run.id" data-layout="topological-layers">
        <section v-for="(layer, layerIndex) in topologicalLayers(run.stages)" :key="layerIndex" class="dispatch-stage-layer" :data-layer="layerIndex" :data-sibling-count="layer.length" :aria-label="`拓扑层 ${layerIndex}`">
          <div class="dispatch-layer-label"><span>层 {{ layerIndex }}</span><span v-if="layerIndex" aria-hidden="true">↓ 依赖汇聚</span><span v-else>根节点</span></div>
          <div class="dispatch-layer-nodes" :style="{ '--siblings': layer.length }">
            <article
              v-for="stage in layer" :key="stage.stage_id" class="dispatch-stage-node"
              :class="{ 'is-selected': selectedStageId === stage.stage_id }"
              :data-stage-id="stage.stage_id" :data-stage-status="stage.status"
              role="button" tabindex="0" :aria-pressed="selectedStageId === stage.stage_id"
              @click="emit('select-stage', stage.stage_id)"
              @keydown.enter.prevent="emit('select-stage', stage.stage_id)"
              @keydown.space.prevent="emit('select-stage', stage.stage_id)"
            >
              <div class="dispatch-stage-node-heading">
                <code>{{ stage.stage_id }}</code>
                <span class="status-indicator" :data-status="stage.status" :data-status-kind="stageStatus(stage.status).kind">{{ stageStatus(stage.status).label }}</span>
              </div>
              <h3>{{ stage.title }}</h3>
              <p class="dispatch-stage-kind">{{ stage.kind }}</p>
              <dl class="dispatch-stage-target">
                <div><dt>Node / 节点</dt><dd :title="`${nodeName(stage.node_id)} ${stage.node_id}`"><span class="dispatch-target-primary">{{ nodeName(stage.node_id) }}</span><code class="ellipsis-id">{{ stage.node_id }}</code></dd></div>
                <div><dt>Installation</dt><dd class="mono" :title="stage.installation_id"><span class="ellipsis-id">{{ stage.installation_id }}</span></dd></div>
                <div><dt>Worker / Harness</dt><dd :title="`${stage.worker_id} · ${stage.harness_kind ?? '未知（unknown）'}`"><code>{{ stage.worker_id }}</code> · {{ stage.harness_kind ?? '未知（unknown）' }}</dd></div>
                <div><dt>Project</dt><dd class="mono" :title="stage.project_id"><span class="ellipsis-id">{{ stage.project_id }}</span></dd></div>
              </dl>
              <div v-if="stage.depends_on.length" class="dispatch-dependencies" :data-depends-on="stage.depends_on.join(',')">
                <span>依赖（depends_on）</span><code v-for="dependency in stage.depends_on" :key="dependency">↑ {{ dependency }}</code>
              </div>
              <p class="dispatch-placement">{{ stage.placement_reason || '未提供选点理由（unknown）' }}</p>
              <span class="dispatch-source-tag">{{ placementSource(stage.placement_reason_source) }}</span>
              <div v-if="stage.authorization_gap.missing_project_binding || stage.authorization_gap.missing_grant_operations.length" class="dispatch-authorization-gap">
                <strong>授权缺口（AuthorizationGap）</strong>
                <span v-if="stage.authorization_gap.missing_project_binding">缺 ProjectBinding（missing_project_binding）</span>
                <span v-if="stage.authorization_gap.missing_grant_operations.length">缺操作：<code>{{ stage.authorization_gap.missing_grant_operations.join(', ') }}</code></span>
              </div>
              <details class="dispatch-stage-budget"><summary>BudgetPolicy（当前 Stage）</summary><pre>{{ JSON.stringify(stage.budget_policy, null, 2) }}</pre></details>
              <button v-if="stage.ticket_id" class="button secondary dispatch-ticket-link" type="button" :data-ticket-id="stage.ticket_id" @click.stop="emit('open-ticket', stage.ticket_id)">查看底层 Ticket<template v-if="stage.ticket"> · {{ stage.ticket.status }}</template></button>
              <span v-if="stage.output_artifact" class="dispatch-artifact-chip mono" :title="stage.output_artifact.sha256">Artifact · {{ stage.output_artifact.name ?? stage.output_artifact.artifact_id }}</span>
            </article>
          </div>
        </section>
      </div>
    </template>
    <div v-else class="stage-graph-empty"><h3>暂无分发提案</h3><p>发消息只会产生 proposed 草案；拓扑分支、依赖和授权缺口会在这里展开。</p></div>
  </section>
</template>
