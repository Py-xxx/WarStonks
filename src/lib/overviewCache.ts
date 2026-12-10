/**
 * A per-key cache that knows the order of its writes, so a fetch can't put back a state that was
 * replaced while it was in flight.
 *
 * The case it exists for: a fetch of your orders starts, you create a listing, the write answers
 * with the new order, and only then does the older fetch land — without the order. Written
 * unconditionally, that answer erased the listing from every page reading the cache.
 */
export class OverviewCache<K, V> extends Map<K, V> {
  #writes = 0;

  /** Pass to {@link commitFetched} once the fetch lands. */
  get writeCount(): number {
    return this.#writes;
  }

  override set(key: K, value: V): this {
    this.#writes += 1;
    return super.set(key, value);
  }

  /**
   * Stores a fetched value unless anything was written after the fetch began (`since` is
   * {@link writeCount} read just before it started). Returns what the cache now holds for `key`,
   * which is the newer value when the fetch lost.
   */
  commitFetched(key: K, value: V, since: number): V {
    if (this.#writes === since || !this.has(key)) {
      this.set(key, value);
      return value;
    }
    return this.get(key) as V;
  }
}
