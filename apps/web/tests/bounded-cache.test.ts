import { afterEach, describe, expect, it, vi } from 'vitest'
import { BoundedMap } from '../src/lib/boundedMap'
import { LOCAL_PREFERENCE_LIMIT, trimLocalPreferences, writeLocalPreference } from '../src/lib/storage'

function memoryStorage(): Storage {
  const rows = new Map<string, string>()
  return {
    get length() { return rows.size },
    clear: () => { rows.clear() },
    getItem: key => rows.get(key) ?? null,
    key: index => [...rows.keys()][index] ?? null,
    removeItem: key => { rows.delete(key) },
    setItem: (key, value) => { rows.set(key, String(value)) },
  }
}

afterEach(() => { vi.unstubAllGlobals() })

describe('bounded workspace caches', () => {
  it('evicts the least recently used entry while preserving get-and-set recency', () => {
    const cache = new BoundedMap<string, number>(2)
    cache.set('first', 1).set('second', 2)
    expect(cache.get('first')).toBe(1)
    cache.set('third', 3)
    expect([...cache.keys()]).toEqual(['first', 'third'])
    cache.set('first', 4).set('fourth', 4)
    expect(cache.get('third')).toBeUndefined()
    expect(cache.get('first')).toBe(4)
    expect(cache.size).toBe(2)
  })

  it('cleans only its own bounded ticket preferences and never credentials or unrelated values', () => {
    const storage = memoryStorage()
    vi.stubGlobal('window', { localStorage: storage })
    storage.setItem('loom.client-token', 'fixture-token-must-not-be-deleted')
    storage.setItem('loom.selected-ticket', 'selected-is-another-setting')
    storage.setItem('loom.preferences:global', 'true')
    storage.setItem('other.preferences:global', 'keep')
    trimLocalPreferences(1, storage)
    expect(storage.length).toBe(4)
    writeLocalPreference('ticket-a', 'true')
    writeLocalPreference('ticket-b', 'false')
    storage.setItem('loom.preference-updated:loom.preferences:ticket-a', '1')
    storage.setItem('loom.preference-updated:loom.preferences:ticket-b', '2000')
    trimLocalPreferences(1, storage)
    expect(storage.getItem('loom.preferences:ticket-a')).toBeNull()
    expect(storage.getItem('loom.preferences:ticket-b')).toBe('false')
    expect(storage.getItem('loom.preferences:global')).toBe('true')
    expect(storage.getItem('loom.client-token')).toBe('fixture-token-must-not-be-deleted')
    expect(storage.getItem('other.preferences:global')).toBe('keep')
    expect(LOCAL_PREFERENCE_LIMIT).toBeGreaterThan(0)
  })

  it('does not manufacture a recency timestamp while merely bounding legacy local data', () => {
    const storage = memoryStorage()
    vi.stubGlobal('window', { localStorage: storage })
    writeLocalPreference('ticket-a', 'true')
    const timestamp = storage.getItem('loom.preference-updated:loom.preferences:ticket-a')
    trimLocalPreferences(1, storage)
    expect(storage.getItem('loom.preference-updated:loom.preferences:ticket-a')).toBe(timestamp)
    writeLocalPreference('ticket-b', null)
    expect(storage.getItem('loom.preference-updated:loom.preferences:ticket-b')).toBeNull()
  })
})
