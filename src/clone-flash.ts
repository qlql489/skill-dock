// Remembers GitHub sources whose background clone just finished, so the
// 按来源 list can flash the row and keep a「克隆完成 · 查看」chip until the
// user acknowledges it. In-memory on purpose: a restart drops the highlight,
// which is exactly what we want for a transient success cue.

const justCloned = new Set<string>();

export function markCloneSucceeded(sourceId: string): void {
  justCloned.add(sourceId);
}

export function isCloneSucceeded(sourceId: string): boolean {
  return justCloned.has(sourceId);
}

/** Drop the highlight once the user opened the source (row or chip click). */
export function clearCloneSucceeded(sourceId: string): void {
  justCloned.delete(sourceId);
}
