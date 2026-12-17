// Toast notification system — supports hover pause, manual close, action button,
// copyable error details, and capped stack height.

import { paintIcons } from "./icon";

export type ToastKind = "info" | "success" | "error";

export interface ToastAction {
  label: string;
  onClick: () => void;
}

export interface ToastOptions {
  ttl?: number;
  action?: ToastAction;
  copyable?: boolean;
}

const MAX_TOASTS = 4;

interface ActiveToast {
  el: HTMLElement;
  dismiss: () => void;
}

const activeToasts: ActiveToast[] = [];

function ensureStack(): HTMLElement {
  let el = document.getElementById("toast-stack");
  if (!el) {
    el = document.createElement("div");
    el.id = "toast-stack";
    el.className = "toast-stack";
    document.body.appendChild(el);
  }
  return el;
}

export function toast(
  message: string,
  kind: ToastKind = "info",
  ttlOrOpts?: number | ToastOptions,
): () => void {
  const opts: ToastOptions =
    typeof ttlOrOpts === "number" ? { ttl: ttlOrOpts } : (ttlOrOpts ?? {});
  const defaultTtl = opts.action ? 10000 : kind === "error" ? 7000 : 3600;
  const ttl = opts.ttl ?? defaultTtl;
  const copyable = opts.copyable ?? kind === "error";

  while (activeToasts.length >= MAX_TOASTS) {
    activeToasts[0]?.dismiss();
  }

  const stack = ensureStack();
  const el = document.createElement("div");
  el.className = `toast toast--${kind}`;
  el.setAttribute("role", kind === "error" ? "alert" : "status");

  const msgEl = document.createElement("span");
  msgEl.className = "toast__msg";
  msgEl.textContent = message;
  el.append(msgEl);

  const actionsEl = document.createElement("div");
  actionsEl.className = "toast__actions";

  let dismissed = false;
  let timer: number | null = null;
  let startedAt = Date.now();
  let remaining = ttl;

  const clearTimer = () => {
    if (timer !== null) {
      window.clearTimeout(timer);
      timer = null;
    }
  };

  const dismiss = () => {
    if (dismissed) return;
    dismissed = true;
    clearTimer();
    const idx = activeToasts.findIndex((t) => t.el === el);
    if (idx >= 0) activeToasts.splice(idx, 1);
    el.style.transition = "opacity 200ms, transform 200ms";
    el.style.opacity = "0";
    el.style.transform = "translateX(20px)";
    window.setTimeout(() => el.remove(), 220);
  };

  const armTimer = (delay: number) => {
    clearTimer();
    if (delay <= 0) return;
    startedAt = Date.now();
    remaining = delay;
    timer = window.setTimeout(dismiss, delay);
  };

  if (opts.action) {
    const actBtn = document.createElement("button");
    actBtn.type = "button";
    actBtn.className = "toast__btn toast__btn--action";
    actBtn.textContent = opts.action.label;
    actBtn.addEventListener("click", () => {
      opts.action!.onClick();
      dismiss();
    });
    actionsEl.append(actBtn);
  }

  if (copyable) {
    const copyBtn = document.createElement("button");
    copyBtn.type = "button";
    copyBtn.className = "toast__btn";
    copyBtn.textContent = "复制";
    copyBtn.title = "复制详情";
    copyBtn.addEventListener("click", () => {
      void navigator.clipboard?.writeText(message).then(
        () => {
          copyBtn.textContent = "已复制";
          window.setTimeout(() => {
            if (!dismissed) copyBtn.textContent = "复制";
          }, 1400);
        },
        () => {},
      );
    });
    actionsEl.append(copyBtn);
  }

  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "toast__close";
  closeBtn.setAttribute("aria-label", "关闭通知");
  closeBtn.innerHTML = `<span data-icon="close" data-size="12"></span>`;
  closeBtn.addEventListener("click", dismiss);
  actionsEl.append(closeBtn);

  el.append(actionsEl);
  paintIcons(el);

  el.addEventListener("mouseenter", () => {
    if (timer !== null) {
      remaining = Math.max(1500, remaining - (Date.now() - startedAt));
      clearTimer();
    }
  });
  el.addEventListener("mouseleave", () => {
    if (!dismissed) armTimer(remaining);
  });

  stack.appendChild(el);
  activeToasts.push({ el, dismiss });
  armTimer(ttl);

  return dismiss;
}
