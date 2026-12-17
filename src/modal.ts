// Modal utility — open/close a content panel in #modal-mount.
//
// 支持多层独立遮罩隔离、busy 锁定防误关、ARIA 语义、焦点陷阱与关闭回位。

import { paintIcons } from "./icon";

export interface ModalOptions {
  title: string;
  body: HTMLElement;
  footer?: HTMLElement;
  onClose?: () => void;
  width?: number;
  ariaLabel?: string;
  hideHeader?: boolean;
  className?: string;
}

export interface ModalHandle {
  close: () => void;
  setBusy: (busy: boolean) => void;
}

interface ModalEntry {
  backdrop: HTMLElement;
  el: HTMLElement;
  busy: boolean;
  closeBtn: HTMLButtonElement | null;
  previousActive: HTMLElement | null;
  close: () => void;
}

const FOCUSABLE_SELECTOR = [
  'a[href]',
  'button:not([disabled])',
  'input:not([disabled]):not([type="hidden"])',
  'textarea:not([disabled])',
  'select:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(",");

const stack: ModalEntry[] = [];
let wired = false;
let titleSeq = 0;

function mountEl(): HTMLElement {
  return document.getElementById("modal-mount")!;
}

export function isModalOpen(): boolean {
  return stack.length > 0;
}

function getFocusable(root: HTMLElement): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
    (el) => !el.hasAttribute("disabled") && el.offsetParent !== null,
  );
}

function focusModalInitial(entry: ModalEntry): void {
  const auto = entry.el.querySelector<HTMLElement>("[data-autofocus]");
  if (auto && !auto.hasAttribute("disabled")) {
    auto.focus();
    return;
  }
  const bodyFocus = entry.el.querySelector<HTMLElement>(".modal__body");
  if (bodyFocus) {
    const inside = getFocusable(bodyFocus);
    if (inside.length > 0) {
      inside[0].focus();
      return;
    }
  }
  const all = getFocusable(entry.el);
  if (all.length > 0) {
    all[0].focus();
  } else {
    entry.el.focus();
  }
}

function onDocumentKeyDown(e: KeyboardEvent) {
  if (stack.length === 0) return;
  const top = stack[stack.length - 1];

  if (e.key === "Escape") {
    e.stopPropagation();
    if (!top.busy) {
      top.close();
    }
    return;
  }

  if (e.key === "Tab") {
    const focusables = getFocusable(top.el);
    if (focusables.length === 0) {
      e.preventDefault();
      top.el.focus();
      return;
    }
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    const active = document.activeElement as HTMLElement | null;
    if (!active || !top.el.contains(active)) {
      e.preventDefault();
      (e.shiftKey ? last : first).focus();
      return;
    }
    if (e.shiftKey && active === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && active === last) {
      e.preventDefault();
      first.focus();
    }
  }
}

function wireMount() {
  if (wired) return;
  wired = true;
  document.addEventListener("keydown", onDocumentKeyDown);
}

export function openModal(opts: ModalOptions): ModalHandle {
  const mount = mountEl();
  wireMount();
  mount.hidden = false;

  const previousActive =
    document.activeElement instanceof HTMLElement ? document.activeElement : null;

  const backdrop = document.createElement("div");
  backdrop.className = "modal-backdrop";

  const modal = document.createElement("div");
  modal.className = opts.className ? `modal ${opts.className}` : "modal";
  modal.setAttribute("role", "dialog");
  modal.setAttribute("aria-modal", "true");
  modal.tabIndex = -1;
  if (opts.width) modal.style.width = `${opts.width}px`;

  let closeBtn: HTMLButtonElement | null = null;
  if (opts.hideHeader) {
    modal.setAttribute("aria-label", opts.ariaLabel ?? opts.title);
  } else {
    const titleId = `modal-title-${++titleSeq}`;
    modal.setAttribute("aria-labelledby", titleId);
    const head = document.createElement("div");
    head.className = "modal__head";
    const title = document.createElement("h2");
    title.className = "modal__title";
    title.id = titleId;
    title.textContent = opts.title;
    closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "btn btn--ghost btn--icon";
    closeBtn.setAttribute("aria-label", "关闭");
    const closeIcon = document.createElement("span");
    closeIcon.setAttribute("data-icon", "close");
    closeIcon.setAttribute("data-size", "16");
    closeBtn.appendChild(closeIcon);
    head.append(title, closeBtn);
    modal.append(head);
  }

  const body = document.createElement("div");
  body.className = "modal__body";
  body.append(opts.body);
  modal.append(body);

  if (opts.footer) {
    const foot = document.createElement("div");
    foot.className = "modal__foot";
    foot.append(opts.footer);
    modal.append(foot);
  }

  backdrop.append(modal);
  mount.append(backdrop);
  paintIcons(modal);

  let closed = false;
  const entry: ModalEntry = {
    backdrop,
    el: modal,
    busy: false,
    closeBtn,
    previousActive,
    close: () => {
      if (closed) return;
      closed = true;
      const i = stack.findIndex((e) => e.el === modal);
      if (i >= 0) stack.splice(i, 1);
      backdrop.remove();
      if (stack.length === 0) {
        mount.hidden = true;
        mount.innerHTML = "";
      }
      opts.onClose?.();
      // Restore focus to next topmost modal or original trigger.
      const nextTop = stack[stack.length - 1];
      if (nextTop) {
        focusModalInitial(nextTop);
      } else if (previousActive && previousActive.isConnected) {
        previousActive.focus();
      }
    },
  };

  backdrop.addEventListener("click", (e) => {
    if (e.target === backdrop && !entry.busy) {
      entry.close();
    }
  });
  if (closeBtn) {
    closeBtn.onclick = () => {
      if (!entry.busy) entry.close();
    };
  }

  stack.push(entry);
  queueMicrotask(() => {
    if (!closed && stack[stack.length - 1] === entry) {
      focusModalInitial(entry);
    }
  });

  return {
    close: entry.close,
    setBusy: (busy: boolean) => {
      entry.busy = busy;
      if (entry.closeBtn) entry.closeBtn.disabled = busy;
      if (busy) modal.dataset.busy = "true";
      else delete modal.dataset.busy;
    },
  };
}

/** 关闭最上面的弹窗（叠加时只关一层；busy 时忽略）。 */
export function closeModal() {
  const top = stack[stack.length - 1];
  if (top && !top.busy) top.close();
}
