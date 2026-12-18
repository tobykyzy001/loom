import type { LoomNode, Project } from '../api/types'

/**
 * Compare only the same already declared root, never infer another directory.
 * A Project adopted from the host's discovered workspaces is declared through
 * `discovered_workspaces` entries while their live status is `ok`; a
 * `missing_dir` entry or a mismatched path never resolves to a root.
 */
export function publishedSourceRoot(node: LoomNode | undefined, project: Project | undefined): string {
  if (!node || !project) return ''
  const canonical = node.inventory?.canonical_project_roots?.[project.id]
  if (typeof canonical === 'string') return canonical
  const declared = node.inventory?.project_roots?.[project.id]
  if (typeof declared === 'string' && declared === project.root) return declared
  // The coordinator publishes adopted discovered roots through project_roots
  // as well; when canonical_project_roots is present but null (remote path),
  // fall back to the exact ok discovered workspace entry.
  if (project.origin_node_id && project.origin_node_id !== (node.node_id ?? node.id)) return ''
  if (project.origin_installation_id && project.origin_installation_id !== node.installation_id) return ''
  const discovered = node.inventory?.discovered_workspaces ?? []
  const match = discovered.find(entry => entry.status === 'ok'
    && entry.canonical_path === project.root
    && (entry.managed_project_id === project.id || project.origin_workspace_id === entry.workspace_id))
  if (match) return match.canonical_path
  if (node.inventory?.canonical_project_roots) return ''
  return ''
}
