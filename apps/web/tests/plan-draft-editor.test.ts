import { createSSRApp } from 'vue'
import { renderToString } from '@vue/server-renderer'
import { describe, expect, it } from 'vitest'
import PlanDraftEditor, { planProvenanceLabel } from '../src/components/PlanDraftEditor.vue'
import { POST_TICKETS_AUTHORITY, type PlanDraft, type PlanSelection } from '../src/api/plans'

const selection: PlanSelection = { project_id: 'project-a', grant_id: 'grant-a', node_id: 'node-a', installation_id: 'installation-a', worker_id: 'worker-a' }
function draft(): PlanDraft {
  const steps = [{ step_number: 1, description: 'Read only the selected input' }]
  return {
    schema: 'loom.plan-draft.v1', revision: 7, generated_at: '2027-01-01T00:00:00Z', status: 'draft', objective: 'Bounded read', steps,
    selection: { ...selection }, confirmed_memory_ids: ['memory-a'],
    ticket: { schema: 'loom.ticket-draft.v1', objective: 'Bounded read', steps, selection: { ...selection }, project_binding_id: 'binding-a', kind: 'read_summary', relative_path: 'README.md', required_permission: 'read', ready_for_confirmation: true, creation_authority: POST_TICKETS_AUTHORITY },
    project_inventory: { project_id: 'project-a', name: 'Selected only', mode: 'read_only', version: 1, provenance: 'observed' },
    node_inventory: { node_id: 'node-a', installation_id: 'installation-a', reachability: 'online', freshness: 'fresh', worker: { worker_id: 'worker-a', reachability: 'online', capabilities: ['read_summary'], provenance: 'self_reported' }, provenance: 'self_reported' },
    memories: [{ memory_id: 'memory-a', project_id: 'project-a', scope: 'project', version: 4, provenance: 'self_reported' }],
    facts: [{ key: 'project.inventory', resource_id: 'project-a', provenance: 'observed' }, { key: 'worker.inventory', resource_id: 'worker-a', provenance: 'self_reported' }, { key: 'grant.authority', resource_id: 'grant-a', provenance: 'unknown' }],
    gaps: [],
  }
}
async function render(props: Record<string, unknown>): Promise<string> {
  return renderToString(createSSRApp(PlanDraftEditor, props))
}

describe('PlanDraftEditor static interaction contract (SSR, not a browser test)', () => {
  it('starts every generation selector blank rather than choosing the first props resource', async () => {
    const html = await render({
      draft: null,
      projectOptions: [{ id: 'project-first' }, { id: 'project-second' }],
      grantOptions: [{ id: 'grant-first' }, { id: 'grant-second' }],
      nodeOptions: [{ id: 'node-first' }], installationOptions: [{ id: 'installation-first' }], workerOptions: [{ id: 'worker-first' }],
    })
    expect(html).toContain('请选择 Grant（不自动签发）')
    expect(html).toContain('请选择 Worker（不使用替补）')
    expect(html).toContain('生成草案（不创建 Ticket）')
    for (const selected of [...html.matchAll(/<option[^>]*selected[^>]*>(.*?)<\/option>/gu)].map(match => match[1]).filter(text => !['read_summary', 'edit_file', 'model_descriptor'].includes(text))) expect(selected).toContain('请选择')
    expect(html).not.toContain('POST /tickets 创建并选择新 Ticket')
  })
  it('shows all three fact provenances, the exact binding and read-only Memory metadata without private payloads', async () => {
    const html = await render({ draft: draft(), bindingOptions: [{ id: 'binding-a', label: 'Existing exact binding' }] })
    for (const text of ['observed · 权威存储/控制器实测', 'self_reported · 用户确认或 Host 自报', 'unknown · 当前未知']) expect(html).toContain(text)
    expect(html).toContain('value="binding-a" readonly')
    expect(html).toContain('Grant 派生的精确 ProjectBinding ID')
    expect(html).toContain('scope=project · version=4')
    expect(html).toContain('已确认 Memory 元数据（只读）')
    expect(html).toContain('revision=7')
    expect(html).toContain('不创建 Ticket、Grant、Assignment 或 Effect')
    for (const absent of ['PRIVATE_MEMORY_BODY', '/private/ROOT', 'PRIVATE_TRANSCRIPT']) expect(html).not.toContain(absent)
  })
  it('renders capability/authority gaps and gates confirmation behind the explicit revision checkbox', async () => {
    const gapped = draft()
    gapped.ticket.ready_for_confirmation = false
    gapped.gaps = [
      { code: 'capability_missing', message: 'The exact Worker did not report read_summary', provenance: 'self_reported' },
      { code: 'grant_expired', message: 'The current Grant expired; no replacement is selected', provenance: 'observed' },
    ]
    const html = await render({ draft: gapped })
    expect(html).toContain('capability_missing')
    expect(html).toContain('grant_expired')
    expect(html).toContain('缺能力说明')
    expect(html).toContain('显式确认后创建 Ticket')
    const checkbox = html.match(/<input[^>]*id="plan-explicit-confirm"[^>]*>/)?.[0]
    const submit = [...html.matchAll(/<button[^>]*>[^<]*POST \/tickets[^<]*<\/button>/gu)].map(match => match[0]).join('')
    expect(checkbox).toContain('disabled')
    expect(submit).toContain('disabled')
  })
  it('exposes bounded add/remove step controls and explicit edit content without root or transcript fields', async () => {
    const editable = draft(); editable.ticket.kind = 'edit_file'; editable.ticket.required_permission = 'write'
    const html = await render({ draft: editable })
    expect(html).toContain('步骤（1/32）')
    expect(html).toContain('增加步骤')
    expect(html).toContain('删除步骤 1')
    expect(html).toContain('POST /tickets content')
    for (const forbidden of ['name="root"', 'Memory 正文</textarea>', 'transcript</label>']) expect(html).not.toContain(forbidden)
  })
})

describe('provenance labels preserve machine names', () => {
  it('does not collapse observed, self-reported and unknown into one confidence label', () => {
    expect(planProvenanceLabel('observed')).toContain('observed')
    expect(planProvenanceLabel('self_reported')).toContain('self_reported')
    expect(planProvenanceLabel('unknown')).toContain('unknown')
  })
})
