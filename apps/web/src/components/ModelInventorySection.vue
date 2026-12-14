<script setup lang="ts">
import type { ModelInventoryData, ModelCatalogObservation } from '../api/types'
import { confidenceLabel, findingLabel, resourceUnknown } from '../lib/modelInventory'
import { formatTime } from '../lib/format'
import AppIcon from './AppIcon.vue'
import EmptyState from './EmptyState.vue'

defineProps<{ inventory?: ModelInventoryData | null; loading?: boolean; error?: string }>()
const emit = defineEmits<{ refresh: [] }>()
function findingTime(observation: ModelCatalogObservation, index: number): string {
  const time = observation.findings[index]?.observed_at
  return time ? formatTime(time, true) : '未提供观察时间'
}
</script>

<template>
  <section class="card model-inventory-section" aria-labelledby="model-inventory-heading">
    <div class="resource-heading"><div><h2 id="model-inventory-heading">模型资源观察</h2><p class="muted small">模型目录观察不等于执行 Grant。不提供下载或激活。</p></div><button class="button secondary" :disabled="loading" @click="emit('refresh')" aria-label="刷新资源观察"><span v-if="loading" class="spinner dark" /><AppIcon v-else name="refresh" :size="14" />刷新资源观察</button></div>
    <p v-if="error" class="inline-note danger-note" role="alert">{{ error }}。无法确认最新模型资源；不将其解释为模型不存在。</p>
    <div v-if="!inventory && loading" class="inline-note" role="status"><span class="spinner dark" />读取已认证节点上报的资源观察…</div>
    <EmptyState v-else-if="!inventory && !error" icon="sparkle" title="尚未读取模型观察" description="没有已加载的目录证据。这不是“模型不存在”的结论。" />
    <template v-else-if="inventory">
      <div v-if="inventory.models.length" class="catalog-list">
        <article v-for="model in inventory.models" :key="model.id" class="catalog-row" :data-model-id="model.id" :data-node-id="model.node_id" :data-worker-id="model.worker_id">
          <div class="catalog-row-heading"><span class="catalog-provider">{{ model.provider }} / {{ model.model }}</span><span class="status-badge" :class="resourceUnknown(model) ? 'neutral' : 'synthetic'">{{ resourceUnknown(model) ? '仅历史观察 · 当前不可用' : '观察已关联（未激活）' }}</span></div>
          <dl class="catalog-facts">
            <div><dt>当前状态</dt><dd>{{ model.resource_state === 'adapter_observed' ? '已观察文本适配器（未激活）' : '不可用（保留历史证据）' }}</dd></div>
            <div><dt>输入与窗口</dt><dd>{{ model.input_modalities.join('、') }}<template v-if="model.context_window"> · {{ model.context_window.toLocaleString('en-US') }} tokens 的声明窗口；不代表可执行能力</template><template v-else> · 上下文窗口未知</template></dd></div>
            <div><dt>来源与观察时间</dt><dd><span>主机上报 · 已认证心跳</span><time :datetime="model.observed_at">{{ formatTime(model.observed_at, true) }}</time></dd></div>
          </dl>
          <p class="catalog-provenance"><span>资源范围：Node <code class="wrap-value mono-pill">{{ model.node_id }}</code> · Worker <code class="wrap-value mono-pill">{{ model.worker_id }}</code></span><span>目录 ID <code class="wrap-value mono-pill">{{ model.id }}</code> · {{ model.freshness === 'fresh' ? '最新观察' : '上次已知（陈旧）' }}。对应已认证的安装/Worker，而不是全局 Provider 或安装许可。</span></p>
        </article>
      </div>
      <p v-else class="inline-note">未知 / 尚未有适配器证据。请只依据节点 findings 判断，不推断模型已经安装或不存在。</p>
      <div v-if="inventory.observations.length" class="node-findings">
        <h3 class="node-findings-heading">节点心跳原始上报记录</h3>
        <div class="finding-list">
          <article v-for="observation in inventory.observations" :key="`${observation.node_id}-${observation.worker_id}`" class="finding-row" :data-workspace-node-id="observation.node_id">
            <div class="finding-heading"><strong>Node <code class="wrap-value mono-pill">{{ observation.node_id }}</code> · Worker <code class="wrap-value mono-pill">{{ observation.worker_id || '未声明' }}</code></strong><span class="status-badge" :class="observation.confidence === 'fresh_observation' ? 'synthetic' : 'neutral'">{{ confidenceLabel(observation.confidence) }}</span></div>
            <div v-if="observation.findings.length" class="finding-lines"><div v-for="(finding, index) in observation.findings" :key="`${finding.state}-${index}`" class="finding-line"><span>{{ findingLabel(finding.state) }}</span><time>{{ findingTime(observation, index) }}</time><code v-if="finding.provider || finding.model" class="wrap-value mono-pill">{{ [finding.provider, finding.model].filter(Boolean).join(' / ') }}</code></div></div>
            <p v-else class="muted small">没有已知的 findings。不能推断安装、激活或可执行能力。</p>
            <p class="finding-source"><span>{{ observation.read_source === 'authenticated_node_heartbeat' ? '主机上报 · 已认证心跳' : observation.read_source }}<template v-if="observation.lookup_source !== 'unverified_or_missing'"> · {{ observation.lookup_source }}</template></span><span class="permission-badge">permission_granted: false</span></p>
          </article>
        </div>
      </div>
      <div v-else-if="!inventory.models.length"><EmptyState icon="help" title="尚无节点目录观察" description="没有已注册的实际目录观察。不是通用模型或 Provider 的就绪清单。" /></div>
      <p class="inventory-limit">仅只读目录 / host_reported。安装、下载、激活、生成与远程交付均未实现，不因本页显示授予新的运行权限。</p>
    </template>
  </section>
</template>

<style scoped>
.model-inventory-section,
.resource-heading > div,
.catalog-list,
.catalog-row,
.catalog-row-heading,
.catalog-facts,
.catalog-facts > div,
.catalog-provenance,
.finding-list,
.finding-row,
.finding-heading,
.finding-line { min-width: 0; }
.model-inventory-section { padding: 20px; margin-top: 20px; border-color: var(--border-subtle); border-radius: var(--radius-lg); }
.resource-heading { display: flex; align-items: center; gap: 14px; justify-content: space-between; }
.resource-heading h2 { color: var(--text-primary); font-size: 16px; font-weight: 600; }
.resource-heading p { margin-top: 5px; color: var(--text-secondary); font-size: 12px; line-height: 1.5; }
.resource-heading .button { flex-shrink: 0; font-size: 13px; }
.catalog-list { display: grid; gap: 12px; margin-top: 16px; }
.catalog-row { padding: 16px; background: var(--bg-subtle); border: 1px solid var(--border-subtle); border-radius: var(--radius-md); }
.catalog-row-heading { display: flex; align-items: flex-start; gap: 12px; justify-content: space-between; }
.catalog-provider { color: var(--text-primary); font-size: 14.5px; font-weight: 600; line-height: 1.5; overflow-wrap: anywhere; word-break: break-word; }
.catalog-row .status-badge,
.finding-row .status-badge { flex-shrink: 0; font-family: var(--font-sans); font-size: 12px; }
.catalog-row .status-badge.synthetic,
.finding-row .status-badge.synthetic { color: var(--warning-fg); background: var(--warning-bg); border: 1px solid var(--warning-border); }
.catalog-facts { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 10px; margin: 14px 0 0; }
.catalog-facts > div { padding: 11px; background: var(--bg-surface); border: 1px solid var(--border-subtle); border-radius: var(--radius-sm); font-size: 12px; line-height: 1.55; }
.catalog-facts dt { color: var(--text-tertiary); font-size: 12px; }
.catalog-facts dd { display: flex; flex-direction: column; gap: 5px; margin: 5px 0 0; min-width: 0; color: var(--text-secondary); overflow-wrap: anywhere; }
.catalog-facts time { color: var(--text-tertiary); }
.catalog-provenance { display: flex; flex-direction: column; gap: 8px; margin-top: 12px; padding-top: 10px; color: var(--text-tertiary); border-top: 1px dashed var(--border-subtle); font-size: 12px; line-height: 1.7; overflow-wrap: anywhere; }
.mono-pill { max-width: 100%; padding: 2px 6px; color: var(--text-secondary); background: var(--neutral-bg); border: 1px solid var(--border-subtle); border-radius: 4px; font-family: var(--font-mono); font-size: 12px; line-height: 1.45; }
.wrap-value { overflow-wrap: anywhere; word-break: break-all; }
.node-findings { margin-top: 20px; padding-top: 16px; border-top: 1px solid var(--border-subtle); }
.node-findings-heading { color: var(--text-tertiary); font-size: 12px; font-weight: 600; letter-spacing: .03em; }
.finding-list { display: grid; gap: 10px; margin-top: 10px; }
.finding-row { padding: 14px; background: var(--bg-surface); border: 1px solid var(--border-subtle); border-radius: var(--radius-md); }
.finding-heading { display: flex; gap: 12px; align-items: flex-start; justify-content: space-between; }
.finding-heading strong { color: var(--text-secondary); font-weight: 500; font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; }
.finding-lines { margin-top: 12px; display: grid; gap: 8px; }
.finding-line { display: flex; gap: 10px; flex-wrap: wrap; align-items: center; padding: 8px 10px; color: var(--text-secondary); background: var(--bg-subtle); border-radius: var(--radius-sm); font-size: 12px; line-height: 1.55; }
.finding-line time { margin-left: auto; color: var(--text-tertiary); }
.finding-source { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 10px; margin-top: 12px; color: var(--text-tertiary); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere; }
.permission-badge { display: inline-flex; padding: 3px 7px; color: var(--text-secondary); background: var(--neutral-bg); border: 1px solid var(--border-subtle); border-radius: 999px; font-family: var(--font-mono); font-size: 12px; }
.inventory-limit { margin-top: 16px; padding-top: 12px; color: var(--text-tertiary); border-top: 1px solid var(--border-subtle); font-size: 12px; line-height: 1.6; }
.inline-note,
.node-findings .small { color: var(--text-secondary); font-size: 12px; }
@media (max-width: 680px) {
  .model-inventory-section { padding: 16px; }
  .resource-heading { flex-direction: column; align-items: flex-start; gap: 10px; }
  .resource-heading .button { font-size: 13px; }
  .catalog-row { padding: 14px; }
  .catalog-row-heading,
  .finding-heading { flex-wrap: wrap; gap: 8px; }
  .catalog-facts { grid-template-columns: minmax(0, 1fr); gap: 8px; }
  .finding-line { gap: 8px; }
  .finding-line time { margin-left: 0; }
}
</style>
