/* global process */

import { dshHomePath } from '@deepseek-ai/dsh-home-paths'
import z from '@deepseek-ai/schemastery'

/** Profile-scoped suggestions consumed by this bundle's own Plugins-page editor.
 * A separate profile entry publishes suggestions as a volatile, live-facing
 * schema. It neither writes files nor registers a Worker, even if this row runs.
 * The constructor only derives display strings from the selected DSH home.
 */
export const name = 'loom-configuration-defaults'
function root(profile) {
  return process.env.LOOM_NODE_ROOT || dshHomePath('loom-nodes', profile)
}
export const Config = z.object({
  profile_id: z.string().default(process.env.DSH_PROFILE || 'isolated').volatile(),
  state_dir: z.string().default(root(process.env.DSH_PROFILE || 'isolated') + '/state').volatile(),
  artifact_dir: z.string().default(root(process.env.DSH_PROFILE || 'isolated') + '/artifacts').volatile(),
})
export function apply() {}
