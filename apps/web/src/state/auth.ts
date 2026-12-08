import { TOKEN_KEY, localWrite } from '../lib/storage'
import { advanceCredentialEpoch, currentAuthentication, setAuthentication, setCredentialCandidate, state } from './core'
import { resetSourceIdentity } from './sources'
import { refresh, refreshInFlight } from './tickets'

/** Validate a candidate using actual protected reads before committing it to local storage.
 * After the previous read settles, the candidate must pass actual protected reads before saving.
 * Verified write receipts remain controller facts even if credentials change while refreshing them.
 */
function credentialIsValid(): boolean { return state.credentialState === 'valid' }

export function reconnect(token: string): Promise<boolean> {
  const existing = currentAuthentication()
  if (existing) return existing
  const pending = (async () => {
    const candidate = token.trim()
    advanceCredentialEpoch()
    resetSourceIdentity()
    state.sourceTicketToOpen = null
    state.sourceTicketReceipt = null
    setCredentialCandidate(candidate)
    state.credentialState = 'checking'
    state.connected = null
    if (refreshInFlight) await refreshInFlight
    try {
      await refresh()
      if (!credentialIsValid()) return false
      localWrite(TOKEN_KEY, candidate || null)
      state.errors.workspace = ''
      return true
    } finally {
      setCredentialCandidate(null)
      advanceCredentialEpoch()
    }
  })().finally(() => { setAuthentication(null) })
  setAuthentication(pending)
  return pending
}
