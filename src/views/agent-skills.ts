// Agent skills page — read-only inventory of one target's skills directory.
//
// 只列不读：本页不展示 skill 内容。状态是两个正交维度的组合，顶部筛选条
// 分两组（形态：全部/软链/本地；管理：全部/已纳管/未纳管），行内每条也
// 挂两枚徽章。搜索框按名称过滤。点击任意条目统一跳转到全库的 Skill 详情
// 页（#/skill/:id）；只有不在技能库中的 skill 无法跳转，此时提示去
// 「本机skill管理」页收编。

import { api } from "../api";
import { store, tildePath } from "../store";
import { paintIcons } from "../icon";
import { toast } from "../toast";
import { escapeHtml } from "./library";
import { openSkillDetail } from "./skill";
import { openAdoptModal, openBatchAdoptModal, type AdoptCandidate } from "../adopt-modal";
import { ask } from "@tauri-apps/plugin-dialog";
import type { TargetSkillEntry, SkillForm, ManagedFilter } from "../types";
import { agentIconMarkup } from "../agent-icons";

// ---- 形态维度 ----
const FORM_BADGES: Record<SkillForm, { label: string; className: string; hint: string }> = {
  symlink: {
    label: "软链",
    className: "skill-item__badge--link",
    hint: "符号链接，本体在别处（技能库或来源目录）。",
  },
  local: {
    label: "本地",
    className: "skill-item__badge--local",
    hint: "真实目录，实体文件就在这个 Agent 的技能目录里。",
  },
};

// ---- 管理维度 ----
const MANAGED_BADGES: Record<"yes" | "no", { label: string; className: string; hint: string }> = {
  yes: {
    label: "已纳管",
    className: "skill-item__badge--managed",
    hint: "由 SkillDock 安装并记入台账，可卸载/修复/随来源更新。",
  },
  no: {
    label: "未纳管",
    className: "skill-item__badge--unmanaged",
    hint: "本应用不掌管这个条目：外部软链或散装目录，可在「本机skill管理」页收编。",
  },
};

/**
 * The frontend can hot-reload before Tauri's Rust side restarts. During that
 * short window the old `list_target_skills` DTO has no `managed` field; fall
 * back to the retired `kind` enum so the page never renders wrong states.
 */
function isManaged(entry: TargetSkillEntry): boolean {
  if (typeof entry.managed === "boolean") return entry.managed;
  return (entry as unknown as { kind?: string }).kind === "managed";
}

export function renderAgentSkills(
  mount: HTMLElement,
  targetId: string,
  initialForm: SkillForm | "" = "",
  initialManaged: ManagedFilter | "" = "",
): void {
  mount.innerHTML = "";
  const view = document.createElement("div");
  view.className = "agent-detail";
  mount.append(view);

  const snap = store.get();
  const target = snap.targets.find((t) => t.id === targetId);
  if (!target) {
    view.innerHTML = `<div class="empty"><h2>未找到该 agent</h2></div>`;
    return;
  }

  // --- State：两个维度各自独立筛选（"" = 不过滤） ---
  let allSkills: TargetSkillEntry[] = [];
  let filterForm: SkillForm | "" = initialForm;
  let filterManaged: ManagedFilter | "" = initialManaged;
  let searchQuery = "";
  const selectedPaths = new Set<string>();

  // 从详情页返回时还原进入时的筛选状态。
  const backHash = `#/agent-skills/${encodeURIComponent(targetId)}${filterParams(initialForm, initialManaged)}`;

  // --- Header with back button ---
  const head = document.createElement("div");
  head.className = "agent-detail__head";
  head.innerHTML = `
    <button class="btn btn--ghost btn--sm" id="agent-back"><span data-icon="arrowLeft" data-size="14"></span>返回</button>
    <div class="agent-detail__title">${agentIconMarkup(target.id, target.name, "agent-icon--detail")}<span>${escapeHtml(target.name)} 的 skills</span></div>
    <div class="agent-detail__path" title="${escapeHtml(target.skills_dir)}">${escapeHtml(tildePath(target.skills_dir))}</div>
  `;
  view.append(head);
  head.querySelector("#agent-back")!.addEventListener("click", () => {
    location.hash = "#/targets";
  });

  // --- Body: stats bar + skill list ---
  const body = document.createElement("div");
  body.className = "agent-detail__panel";
  view.append(body);
  body.innerHTML = `<div class="agent-detail__loading">加载中…</div>`;

  async function reload(): Promise<void> {
    try {
      const entries = await api.listTargetSkills(targetId);
      allSkills = entries.filter((s) => s.has_skill_md);
      const stillUnmanaged = new Set(
        allSkills.filter((s) => !isManaged(s)).map((s) => s.symlink_target ?? s.path),
      );
      for (const p of [...selectedPaths]) {
        if (!stillUnmanaged.has(p)) selectedPaths.delete(p);
      }
      renderPanel();
    } catch (e) {
      body.innerHTML = `<div class="agent-detail__empty">加载失败：${escapeHtml(String(e))}</div>`;
    }
  }
  void reload();

  function getFilteredSkills(): TargetSkillEntry[] {
    let list = allSkills;
    if (filterForm) list = list.filter((s) => formOf(s) === filterForm);
    if (filterManaged) list = list.filter((s) => isManaged(s) === (filterManaged === "yes"));
    if (searchQuery) {
      const q = searchQuery.toLowerCase();
      list = list.filter((s) => s.name.toLowerCase().includes(q));
    }
    return list;
  }

  function renderPanel() {
    body.innerHTML = "";

    const nSymlink = allSkills.filter((s) => formOf(s) === "symlink").length;
    const nManaged = allSkills.filter(isManaged).length;
    const formPills: { value: SkillForm | ""; label: string; n: number }[] = [
      { value: "", label: "全部", n: allSkills.length },
      { value: "symlink", label: "软链", n: nSymlink },
      { value: "local", label: "本地", n: allSkills.length - nSymlink },
    ];
    const managedPills: { value: ManagedFilter | ""; label: string; n: number }[] = [
      { value: "", label: "全部", n: allSkills.length },
      { value: "yes", label: "已纳管", n: nManaged },
      { value: "no", label: "未纳管", n: allSkills.length - nManaged },
    ];
    const bar = document.createElement("div");
    bar.className = "agent-detail__toolbar";
    bar.innerHTML = `
      <div class="kind-filter" role="group" aria-label="按形态筛选">
        <span class="kind-filter__dim">形态</span>
        ${formPills.map((p) => `
          <button class="kind-filter__pill${p.value ? ` kind-filter__pill--form` : ""}"
                  data-form="${p.value}" data-active="${filterForm === p.value}">
            ${p.value ? `<span class="kind-filter__dot"></span>` : ""}${p.label}
            <span class="kind-filter__num">${p.n}</span>
          </button>`).join("")}
      </div>
      <div class="kind-filter" role="group" aria-label="按管理状态筛选">
        <span class="kind-filter__dim">管理</span>
        ${managedPills.map((p) => `
          <button class="kind-filter__pill${p.value ? ` kind-filter__pill--${p.value === "no" ? "unmanaged" : "managed"}` : ""}"
                  data-managed="${p.value}" data-active="${filterManaged === p.value}">
            ${p.value ? `<span class="kind-filter__dot"></span>` : ""}${p.label}
            <span class="kind-filter__num">${p.n}</span>
          </button>`).join("")}
      </div>
      <div class="skill-search">
        <span class="skill-search__icon" data-icon="search" data-size="13"></span>
        <input class="skill-search__input" data-input="search" type="text" placeholder="搜索 skill…" value="${escapeHtml(searchQuery)}" />
      </div>
    `;
    for (const b of bar.querySelectorAll<HTMLButtonElement>(".kind-filter__pill[data-form]")) {
      b.addEventListener("click", () => {
        filterForm = (b.dataset.form || "") as SkillForm | "";
        syncActive(bar, "[data-form]", b);
        renderRows();
      });
    }
    for (const b of bar.querySelectorAll<HTMLButtonElement>(".kind-filter__pill[data-managed]")) {
      b.addEventListener("click", () => {
        filterManaged = (b.dataset.managed || "") as ManagedFilter | "";
        syncActive(bar, "[data-managed]", b);
        renderRows();
      });
    }
    const input = bar.querySelector<HTMLInputElement>("[data-input='search']")!;
    input.addEventListener("input", () => {
      searchQuery = input.value;
      renderRows();
    });
    body.append(bar);

    const batchBar = document.createElement("div");
    batchBar.className = "agent-detail__batch";
    body.append(batchBar);

    const listHost = document.createElement("div");
    listHost.className = "agent-detail__list";
    body.append(listHost);
    renderRows();
    paintIcons(bar);
  }

  function renderBatchBar(filtered: TargetSkillEntry[]) {
    const batchBar = body.querySelector<HTMLElement>(".agent-detail__batch");
    if (!batchBar) return;
    // 按真实路径去重，收集当前筛选视图下全部未纳管 skill。
    const unmanaged: AdoptCandidate[] = [];
    const seen = new Set<string>();
    for (const s of filtered) {
      if (isManaged(s)) continue;
      const realPath = s.symlink_target ?? s.path;
      if (seen.has(realPath)) continue;
      seen.add(realPath);
      unmanaged.push({ name: s.name, realPath });
    }
    if (unmanaged.length === 0) {
      batchBar.innerHTML = "";
      batchBar.style.display = "none";
      return;
    }
    batchBar.style.display = "";
    const selectedVisible = unmanaged.filter((u) => selectedPaths.has(u.realPath));
    const selCount = selectedVisible.length;
    const allCount = unmanaged.length;
    const allChecked = selCount === allCount;
    const partial = selCount > 0 && selCount < allCount;

    batchBar.innerHTML = `
      <label class="discover-sel-all" title="勾选/取消当前列表全部未纳管 skill">
        <input type="checkbox" data-act="toggle-all" ${allChecked ? "checked" : ""} />
        <span>${selCount > 0 ? `已选 ${selCount}/${allCount}` : `全选未纳管 (${allCount})`}</span>
      </label>
      <div class="discover-actions">
        ${selCount > 0
          ? `<button class="btn btn--ghost btn--sm" data-act="clear-sel" title="取消当前勾选">清空</button>`
          : ""}
        ${selCount > 0 && selCount < allCount
          ? `<button class="btn btn--primary btn--sm" data-act="adopt-selected" title="将已勾选的 ${selCount} 个 skill 纳入管理"><span data-icon="upload" data-size="13"></span>纳入已选 (${selCount})</button>
             <button class="btn btn--ghost btn--sm" data-act="adopt-all" title="将当前列表全部 ${allCount} 个未纳管 skill 纳入管理"><span data-icon="upload" data-size="13"></span>全部纳入 (${allCount})</button>`
          : `<button class="btn btn--primary btn--sm" data-act="adopt-all" title="将当前列表全部 ${allCount} 个未纳管 skill 纳入管理"><span data-icon="upload" data-size="13"></span>全部纳入 (${allCount})</button>`}
      </div>
    `;
    const toggleAll = batchBar.querySelector<HTMLInputElement>("[data-act='toggle-all']")!;
    toggleAll.indeterminate = partial;
    toggleAll.addEventListener("change", () => {
      if (toggleAll.checked) {
        for (const u of unmanaged) selectedPaths.add(u.realPath);
      } else {
        for (const u of unmanaged) selectedPaths.delete(u.realPath);
      }
      renderRows();
    });
    batchBar.querySelector("[data-act='clear-sel']")?.addEventListener("click", () => {
      for (const u of unmanaged) selectedPaths.delete(u.realPath);
      renderRows();
    });
    batchBar.querySelector("[data-act='adopt-selected']")?.addEventListener("click", () => {
      openBatchAdoptModal(selectedVisible, reload);
    });
    batchBar.querySelector("[data-act='adopt-all']")?.addEventListener("click", () => {
      openBatchAdoptModal(unmanaged, reload);
    });
    paintIcons(batchBar);
  }

  function renderRows() {
    const listHost = body.querySelector(".agent-detail__list");
    if (!listHost) return;
    listHost.innerHTML = "";

    const filtered = getFilteredSkills();
    renderBatchBar(filtered);
    if (filtered.length === 0) {
      const empty = document.createElement("div");
      empty.className = "agent-detail__empty";
      empty.textContent = searchQuery
        ? "没有匹配"
        : filterForm || filterManaged
          ? "当前筛选条件下没有 skill"
          : "没有 skill";
      listHost.append(empty);
      return;
    }

    for (const s of filtered) {
      const form = FORM_BADGES[formOf(s)];
      const managed = isManaged(s);
      const managedBadge = MANAGED_BADGES[managed ? "yes" : "no"];
      const realPath = s.symlink_target ?? s.path;
      const isChecked = !managed && selectedPaths.has(realPath);
      const hint = `${form.hint}\n${managedBadge.hint}${s.symlink_target ? `\n实际目标：${s.symlink_target}` : ""}`;

      const item = document.createElement("div");
      item.className = `skill-item skill-item--page${isChecked ? " is-selected" : ""}`;
      item.innerHTML = `
        ${managed
          ? ""
          : `<label class="skill-item__check" title="勾选以批量纳入管理">
               <input type="checkbox" data-select ${isChecked ? "checked" : ""} aria-label="勾选 ${escapeHtml(s.name)}" />
             </label>`}
        <span class="skill-item__icon" data-icon="file" data-size="14"></span>
        <span class="skill-item__name">${escapeHtml(s.name)}</span>
        <span class="skill-item__path" title="${escapeHtml(realPath)}">${escapeHtml(tildePath(realPath))}</span>
        <span class="skill-item__badge ${form.className}" title="${escapeHtml(form.hint)}">${form.label}</span>
        <span class="skill-item__badge ${managedBadge.className}" title="${escapeHtml(hint)}">${managedBadge.label}</span>
        ${managed
          ? `<button class="btn btn--danger btn--ghost btn--sm" data-del title="删除：移除所有 Agent 上的软链，真实目录移入废纸篓"><span data-icon="delete" data-size="13"></span>删除</button>`
          : `<button class="btn btn--primary btn--sm" data-adopt title="复制到中央技能库，并接管后续安装、更新与同步管理"><span data-icon="upload" data-size="13"></span>纳入管理</button>`}
      `;
      const checkWrap = item.querySelector<HTMLElement>(".skill-item__check");
      const checkBox = item.querySelector<HTMLInputElement>("[data-select]");
      checkWrap?.addEventListener("click", (e) => e.stopPropagation());
      checkBox?.addEventListener("change", () => {
        if (checkBox.checked) selectedPaths.add(realPath);
        else selectedPaths.delete(realPath);
        renderRows();
      });
      item.addEventListener("click", () => {
        // 统一跳转到 Skill 详情页；不在库中的 skill（本地散装或指向外部
        // 的软链）没有详情页，提示先纳入管理。
        api.resolveSkillByPath(realPath).then((m) => {
          if (m) openSkillDetail(m.id, backHash);
          else toast("该 skill 不在中央技能库中，可点「纳入管理」收编后再查看", "info");
        }).catch(() => {
          toast("该 skill 不在中央技能库中，可点「纳入管理」收编后再查看", "info");
        });
      });
      // 行内操作与「本机skill管理」同款：未纳管 → 纳入管理；已纳管 → 删除。
      item.querySelector("[data-adopt]")?.addEventListener("click", (e) => {
        e.stopPropagation();
        openAdoptModal(s.name, realPath, reload);
      });
      item.querySelector("[data-del]")?.addEventListener("click", async (e) => {
        e.stopPropagation();
        try {
          const m = await api.resolveSkillByPath(realPath);
          if (!m) {
            toast("该 skill 不在中央技能库中，无法从这里删除", "error");
            return;
          }
          const linkCount = store.get().installations
            .filter((i) => i.skill_id === m.id && (i.status === "ok" || i.status === "")).length;
          if (!(await ask(
            `彻底删除「${s.name}」？\n` +
            `· 移除 ${linkCount} 个 Agent 上的软链\n` +
            `· 删除目录：${escapeHtml(tildePath(realPath))}（移入废纸篓）` +
            `\n应用内不保留副本，确定继续？`,
            { title: "删除 skill", kind: "warning", okLabel: "删除", cancelLabel: "取消" },
          ))) return;
          const removed = await api.deleteSkillForever(m.id);
          await store.refresh();
          toast(`已删除 ${s.name}（移除 ${removed} 个软链）`, "success");
          await reload();
        } catch (err) {
          toast(`删除失败：${err}`, "error");
        }
      });
      listHost.append(item);
    }
    paintIcons(listHost as HTMLElement);
  }

  paintIcons(view);
}

// ---------------------------------------------------------------------------

/** 形态维度：磁盘上是软链还是真实目录。 */
function formOf(entry: TargetSkillEntry): SkillForm {
  return entry.is_symlink ? "symlink" : "local";
}

function syncActive(bar: ParentNode, selector: string, active: Element): void {
  for (const other of bar.querySelectorAll<HTMLButtonElement>(`.kind-filter__pill${selector}`)) {
    if (other === active) other.setAttribute("data-active", "true");
    else other.removeAttribute("data-active");
  }
}

/** 把筛选状态编码成查询串（空筛选返回空串）。 */
function filterParams(form: SkillForm | "", managed: ManagedFilter | ""): string {
  const q = new URLSearchParams();
  if (form) q.set("form", form);
  if (managed) q.set("managed", managed);
  const s = q.toString();
  return s ? `?${s}` : "";
}
