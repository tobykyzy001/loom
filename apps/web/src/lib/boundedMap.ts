export const WORKSPACE_CACHE_LIMIT = 64

/** Bounded insertion-ordered LRU for settled workspace metadata only. */
export class BoundedMap<K, V> extends Map<K, V> {
  constructor(readonly limit = WORKSPACE_CACHE_LIMIT) {
    super()
    if (!Number.isInteger(limit) || limit < 1) throw new RangeError('Cache limit must be a positive integer')
  }

  override get(key: K): V | undefined {
    const value = super.get(key)
    if (value !== undefined && super.has(key)) {
      super.delete(key)
      super.set(key, value)
    }
    return value
  }

  override set(key: K, value: V): this {
    super.delete(key)
    super.set(key, value)
    while (super.size > this.limit) {
      const oldest = super.keys().next().value as K
      super.delete(oldest)
    }
    return this
  }
}
