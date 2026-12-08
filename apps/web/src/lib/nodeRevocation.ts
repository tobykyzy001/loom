import type { LoomNode } from '../api/types'
import type { Confirmation } from '../components/ConfirmDialog.vue'

export function nodeRevocationConfirmation(node: LoomNode): Confirmation | null {
  const nodeId = node.node_id ?? node.id
  const installationId = node.installation_id
  // Never let a display name or the first row with a shared Node ID select authority.
  if (!installationId || node.revoked_at) return null
  return {
    title: '撤销这个确切的设备安装？',
    effect: '只撤销所选 Node + Installation 的身份并围栏原有 Lease。已有 Ticket、Artifact、Grant 和对账证据不会删除；未知作业结果仍需独立核对。',
    changes: [`Node ID：${nodeId}`, `Installation ID：${installationId}`, `节点名称：${node.name || node.id}`],
    danger: true,
    confirmLabel: '确认撤销此安装',
  }
}
