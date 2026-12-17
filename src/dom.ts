// DOM helpers — scroll preservation across full re-renders and keyboard button bindings.

/** Run `fn` while preserving scrollTop/scrollLeft on one or more scrollable containers. */
export function preserveScroll(
  containers: (Element | null | undefined) | (Element | null | undefined)[],
  fn: () => void,
): void {
  const list = Array.isArray(containers) ? containers : [containers];
  const saved = list
    .filter((el): el is Element => !!el)
    .map((el) => ({ el, top: el.scrollTop, left: el.scrollLeft }));

  fn();

  if (saved.length === 0) return;
  for (const s of saved) {
    s.el.scrollTop = s.top;
    s.el.scrollLeft = s.left;
  }
  requestAnimationFrame(() => {
    for (const s of saved) {
      if (!s.el.isConnected) continue;
      if (s.el.scrollTop !== s.top) s.el.scrollTop = s.top;
      if (s.el.scrollLeft !== s.left) s.el.scrollLeft = s.left;
    }
  });
}

/** Bind Enter / Space activation on a `role="button"` / `role="radio"` custom element. */
export function bindButtonKeys(el: HTMLElement, onActivate?: () => void): void {
  el.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      if (onActivate) onActivate();
      else el.click();
    }
  });
}
