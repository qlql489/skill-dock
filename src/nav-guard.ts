// Route-leave guard for views with unsaved edits (e.g. SKILL.md editor).

let guard: (() => Promise<boolean>) | null = null;

export function setRouteLeaveGuard(fn: (() => Promise<boolean>) | null): void {
  guard = fn;
}

export function hasUnsavedEditor(): boolean {
  return guard !== null;
}

export async function confirmRouteLeave(): Promise<boolean> {
  if (!guard) return true;
  return guard();
}
