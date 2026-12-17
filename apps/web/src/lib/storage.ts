export const TOKEN_KEY = 'loom.client-token'
export const TICKET_KEY = 'loom.selected-ticket'
export const PAGE_KEY = 'loom.selected-page'
/** Only a local selection hint. Conversation payloads and authority never use this key. */
export const CONVERSATION_KEY = 'loom.selected-conversation'
const PREF_PREFIX = 'loom.preferences:'

export function localRead(key: string): string | null {
  try { return window.localStorage.getItem(key) } catch { return null }
}

export function localWrite(key: string, value: string | null): void {
  try {
    if (value === null) window.localStorage.removeItem(key)
    else window.localStorage.setItem(key, value)
  } catch { /* A connection may be useful in a storage-restricted browser. */ }
}

const PREF_TIMESTAMP_PREFIX = 'loom.preference-updated:'

export const LOCAL_PREFERENCE_LIMIT = 64
export function trimLocalPreferences(limit = LOCAL_PREFERENCE_LIMIT, scope?: Storage): void {
  if (!Number.isInteger(limit) || limit < 1) throw new RangeError('Preference limit must be positive')
  try {
    const storage = scope ?? window.localStorage
    const entries: Array<{ key: string; touchedAt: number }> = []
    for (let index = 0; index < storage.length; index++) {
      const key = storage.key(index)
      if (!key?.startsWith(PREF_PREFIX) || key === PREF_PREFIX + 'global') continue
      const raw = storage.getItem(PREF_TIMESTAMP_PREFIX + key)
      const parsed = raw === null ? 0 : Number(raw)
      entries.push({ key, touchedAt: Number.isFinite(parsed) ? parsed : 0 })
    }
    entries.sort((left, right) => right.touchedAt - left.touchedAt || left.key.localeCompare(right.key))
    for (const entry of entries.slice(limit)) {
      storage.removeItem(entry.key)
      storage.removeItem(PREF_TIMESTAMP_PREFIX + entry.key)
    }
  } catch { /* Restricted storage must not disable an authenticated workspace. */ }
}

/** A missing timestamp is a hint only; the normal workspace does not fabricate one. */
export function recordLocalPreference(ticketId?: string): void {
  if (typeof ticketId !== 'string') return
  localWrite(PREF_TIMESTAMP_PREFIX + PREF_PREFIX + ticketId, String(Date.now()))
  trimLocalPreferences()
}

/** Implicit cache cleanup does not stamp every already-seen ticket as touched. */
export function writeLocalPreference(ticketId: string | undefined, value: string | null): void {
  localWrite(PREF_PREFIX + (ticketId ?? 'global'), value)
  if (value === null && ticketId) localWrite(PREF_TIMESTAMP_PREFIX + PREF_PREFIX + ticketId, null)
  else if (ticketId) recordLocalPreference(ticketId)
}

export function cachedExpanded(ticketId?: string): boolean {
  return localRead(PREF_PREFIX + (ticketId ?? 'global')) === 'true'
}
