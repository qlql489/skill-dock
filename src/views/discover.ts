// 本机skill管理 —— 以 Skill 为中心的全局扫描页。
//
// 双 tab：
// - 全局视角：扫描所有启用 Agent 的 skills 目录，按"真实文件"聚合；
// - agents 视角：可多选任意 Agent（含未启用的），看所选范围内聚合出的
//   skill 并同样可纳入管理。
//
// 两个 tab 各有独立搜索框。纳入管理：选择复制目的地（默认中央仓库 / 任一
// 本地来源），复制后把现有软链原地改指向新副本，完成迁移。

import { api } from "../api";
import { store, tildePath } from "../store";
import { paintIcons } from "../icon";
import { agentIconMarkup, paintAgentIcons } from "../agent-icons";
import { toast } from "../toast";
import { escapeHtml } from "./library";
import { openSkillDetail, openLocalSkillDetail } from "./skill";
import { openAdoptModal, openBatchAdoptModal } from "../adopt-modal";
import { preserveScroll } from "../dom";
import { ask } from "@tauri-apps/plugin-dialog";
import type { DiscoveredSkillGroup, DiscoveredLink } from "../types";

type DiscoverTab = "global" | "agents";
const TAB_KEY = "skill-dock:discover-tab";

function loadTab(): DiscoverTab {
  try {
    return localStorage.getItem(TAB_KEY) === "agents" ? "agents" : "global";
  } catch {
    return "global";
  }
}

function normalizeDirPath(p: string): string {
  return (p || "").replace(/\\/g, "/").replace(/\/+$/, "");
}

function isUnderDir(filePath: string, dirPath: string): boolean {
  const dir = normalizeDirPath(dirPath);
  if (!dir) return false;
  const file = normalizeDirPath(filePath);
  return file === dir || file.startsWith(`${dir}/`);
}

export function renderDiscover(mount: HTMLElement): void {
  mount.innerHTML = "";
  const view = document.createElement("div");
  mount.append(view);

  // --- State ---
  let tab: DiscoverTab = loadTab();
  let allGroups: DiscoveredSkillGroup[] = []; // 全量扫描（含未启用 Agent）
  let qGlobal = "";
  let qAgents = "";
  let selectedAgent: string | null = null; // agents 视角当前选中的 agent
  const selectedPaths = new Set<string>(); // 勾选待批量纳入管理的 real_path
  let disposed = false;
  let reqSeq = 0;
  let hasLoaded = false;

  // --- 顶部：tab 切换 + 重新扫描 ---
  const topbar = document.createElement("div");
  topbar.className = "dtop-bar";
  topbar.innerHTML = `
    <div class="tabs" role="group" aria-label="视角切换">
      <button class="tab" data-tab="global">全局视角</button>
      <button class="tab" data-tab="agents">agents视角</button>
    </div>
    <button class="btn btn--ghost btn--sm" data-act="refresh"><span data-icon="refresh" data-size="13"></span>重新扫描</button>
  `;
  for (const b of topbar.querySelectorAll<HTMLButtonElement>("[data-tab]")) {
    b.addEventListener("click", () => {
      tab = b.dataset.tab as DiscoverTab;
      try { localStorage.setItem(TAB_KEY, tab); } catch { /* ignore */ }
      paintTabs();
      paintActive();
    });
  }
  topbar.querySelector("[data-act='refresh']")!.addEventListener("click", load);
  view.append(topbar);

  function paintTabs() {
    for (const b of topbar.querySelectorAll<HTMLButtonElement>("[data-tab]")) {
      b.setAttribute("data-active", String(b.dataset.tab === tab));
    }
  }

  // --- 全局视角 pane ---
  const globalPane = document.createElement("div");
  const globalToolbar = document.createElement("div");
  globalToolbar.className = "discover-toolbar";
  const globalActions = document.createElement("div");
  globalActions.className = "discover-actions";
  const globalList = document.createElement("div");
  globalList.className = "discover-list";
  globalPane.innerHTML = `
    <p class="discover-hint">扫描所有启用 Agent 的 skills 目录，按真实文件聚合。软链指向同一个目录的会归为一组；不在中央技能库里的可以单个或批量纳入管理：复制到中央仓库或本地来源，并自动把软链改指向新副本。</p>
  `;
  const globalSearch = buildSearchBox(qGlobal, (v) => { qGlobal = v; paintGlobal(); });
  globalToolbar.append(globalSearch, globalActions);
  globalPane.append(globalToolbar, globalList);
  view.append(globalPane);

  // --- agents 视角 pane：左 agent 列表（单选，顺序同 agents 页），
  //     右侧该 agent skills 目录下的聚合组卡 ---
  const agentsPane = document.createElement("div");
  agentsPane.className = "dpick-layout";
  const agentSide = document.createElement("div");
  agentSide.className = "dpick-side";
  const agentsMain = document.createElement("div");
  agentsMain.className = "dpick-main";
  const agentsToolbar = document.createElement("div");
  agentsToolbar.className = "discover-toolbar";
  const agentsActions = document.createElement("div");
  agentsActions.className = "discover-actions";
  const agentsList = document.createElement("div");
  agentsList.className = "discover-list";
  const agentsSearch = buildSearchBox(qAgents, (v) => { qAgents = v; paintAgents(); });
  agentsToolbar.append(agentsSearch, agentsActions);
  agentsMain.append(agentsToolbar, agentsList);
  agentsPane.append(agentSide, agentsMain);
  view.append(agentsPane);

  function buildSearchBox(value: string, onInput: (v: string) => void): HTMLElement {
    const box = document.createElement("div");
    box.className = "search discover-search";
    box.innerHTML = `
      <span class="search__icon" data-icon="search" data-size="14"></span>
      <input class="input" placeholder="搜索名称、路径…" />
    `;
    const input = box.querySelector<HTMLInputElement>("input")!;
    input.value = value;
    input.addEventListener("input", () => onInput(input.value));
    return box;
  }

  // --- 数据加载 ---
  async function load() {
    const seq = ++reqSeq;
    if (!hasLoaded) {
      globalList.innerHTML = agentsList.innerHTML = `<div class="empty"><p class="empty__sub">扫描中…</p></div>`;
    }
    try {
      // 一次拉全量（含未启用 Agent），两个 tab 各自前端过滤。
      const next = await api.discoverLocalSkills(true);
      if (disposed || seq !== reqSeq) return;
      allGroups = next;
      hasLoaded = true;
      // 清理已纳管或已消失的勾选项，避免残留过期路径。
      const stillUnmanaged = new Set(
        allGroups.filter((g) => !g.source_id).map((g) => g.real_path),
      );
      for (const p of [...selectedPaths]) {
        if (!stillUnmanaged.has(p)) selectedPaths.delete(p);
      }
    } catch (e) {
      if (disposed || seq !== reqSeq) return;
      globalList.innerHTML = agentsList.innerHTML = `<div class="empty"><p class="empty__sub">扫描失败：${escapeHtml(String(e))}</p></div>`;
      return;
    }
    preserveScroll([mount, agentSide, agentsMain], paintActive);
  }

  function paintActive() {
    paintTabs();
    // 两个 pane 都常驻 DOM（保留各自搜索词/滚动位置），按 tab 切换可见性。
    globalPane.style.display = tab === "global" ? "" : "none";
    agentsPane.style.display = tab === "agents" ? "" : "none";
    if (tab === "global") paintGlobal();
    else paintAgents();
  }

  /** agents 视角下某个目标可见的落点：
   *  - 选中「通用skills目录」本身时，完整展示其目录下的 skill；
   *  - 选中具体 Agent 时，只保留它自己目录的 skill，不显示本体位于通用目录
   *    （~/.agents/skills/）的软链以及来自通用目录本身的落点。 */
  function linksForAgentView(g: DiscoveredSkillGroup, targetId: string): DiscoveredLink[] {
    const targets = store.get().targets;
    const target = targets.find((t) => t.id === targetId);
    const shared = targets.find((t) => t.is_shared_dir);
    const sharedDir = shared?.skills_dir ?? "";
    const excludeShared = !!target && !target.is_shared_dir && !!shared;

    if (excludeShared) {
      const livesInSharedDir =
        (sharedDir && isUnderDir(g.real_path, sharedDir)) ||
        g.links.some((l) => l.target_id === shared.id && !l.is_symlink);
      if (livesInSharedDir) return [];
    }

    return g.links.filter((l) => {
      if (l.target_id !== targetId) return false;
      if (excludeShared && sharedDir && isUnderDir(l.link_path, sharedDir)) return false;
      return true;
    });
  }

  /** 当前 tab 下的 (组, 可见落点) 列表。agents 视角 = 只看选中的那个 agent 自己目录。 */
  function visibleGroups(): { g: DiscoveredSkillGroup; links: DiscoveredLink[] }[] {
    const enabledIds = new Set(store.get().targets.filter((t) => t.enabled).map((t) => t.id));
    const q = (tab === "global" ? qGlobal : qAgents).trim().toLowerCase();

    const out: { g: DiscoveredSkillGroup; links: DiscoveredLink[] }[] = [];
    for (const g of allGroups) {
      const links = tab === "global"
        ? g.links.filter((l) => enabledIds.has(l.target_id))
        : (selectedAgent ? linksForAgentView(g, selectedAgent) : []);
      if (links.length === 0) continue;
      if (q && !g.name.toLowerCase().includes(q) && !g.real_path.toLowerCase().includes(q)) continue;
      out.push({ g, links });
    }
    // 已纳管在前，未纳管紧随（需要处理的更醒目）。
    return out.sort((a, b) => Number(!!a.g.source_id) - Number(!!b.g.source_id));
  }

  function paintBatchActions(
    host: HTMLElement,
    items: { g: DiscoveredSkillGroup; links: DiscoveredLink[] }[],
    repaint: () => void,
  ) {
    const unmanaged = items.filter((it) => !it.g.source_id).map((it) => it.g);
    if (unmanaged.length === 0) {
      host.innerHTML = "";
      host.style.display = "none";
      return;
    }
    host.style.display = "";
    const selectedVisible = unmanaged.filter((g) => selectedPaths.has(g.real_path));
    const selCount = selectedVisible.length;
    const allCount = unmanaged.length;
    const allChecked = selCount === allCount;
    const partial = selCount > 0 && selCount < allCount;

    host.innerHTML = `
      <label class="discover-sel-all" title="勾选/取消当前列表全部未纳管 skill">
        <input type="checkbox" data-act="toggle-all" ${allChecked ? "checked" : ""} />
        <span>${selCount > 0 ? `已选 ${selCount}/${allCount}` : `全选未纳管 (${allCount})`}</span>
      </label>
      ${selCount > 0
        ? `<button class="btn btn--ghost btn--sm" data-act="clear-sel" title="取消当前勾选">清空</button>`
        : ""}
      ${selCount > 0 && selCount < allCount
        ? `<button class="btn btn--primary btn--sm" data-act="adopt-selected" title="将已勾选的 ${selCount} 个 skill 纳入管理"><span data-icon="upload" data-size="13"></span>纳入已选 (${selCount})</button>
           <button class="btn btn--ghost btn--sm" data-act="adopt-all" title="将当前列表全部 ${allCount} 个未纳管 skill 纳入管理"><span data-icon="upload" data-size="13"></span>全部纳入 (${allCount})</button>`
        : `<button class="btn btn--primary btn--sm" data-act="adopt-all" title="将当前列表全部 ${allCount} 个未纳管 skill 纳入管理"><span data-icon="upload" data-size="13"></span>全部纳入 (${allCount})</button>`}
    `;
    const toggleAll = host.querySelector<HTMLInputElement>("[data-act='toggle-all']")!;
    toggleAll.indeterminate = partial;
    toggleAll.addEventListener("change", () => {
      if (toggleAll.checked) {
        for (const g of unmanaged) selectedPaths.add(g.real_path);
      } else {
        for (const g of unmanaged) selectedPaths.delete(g.real_path);
      }
      repaint();
    });
    host.querySelector("[data-act='clear-sel']")?.addEventListener("click", () => {
      for (const g of unmanaged) selectedPaths.delete(g.real_path);
      repaint();
    });
    host.querySelector("[data-act='adopt-selected']")?.addEventListener("click", () => {
      openBatchAdoptModal(
        selectedVisible.map((g) => ({ name: g.name, realPath: g.real_path })),
        load,
      );
    });
    host.querySelector("[data-act='adopt-all']")?.addEventListener("click", () => {
      openBatchAdoptModal(
        unmanaged.map((g) => ({ name: g.name, realPath: g.real_path })),
        load,
      );
    });
    paintIcons(host);
  }

  function paintList(
    host: HTMLElement,
    items: { g: DiscoveredSkillGroup; links: DiscoveredLink[] }[],
    emptyText: string,
    onSelectionChange: () => void,
  ) {
    host.innerHTML = "";
    if (items.length === 0) {
      host.innerHTML = `
        <div class="empty">
          <div class="empty__icon" data-icon="search" data-size="22"></div>
          <h2 class="empty__title">${escapeHtml(emptyText)}</h2>
        </div>`;
      paintIcons(host);
      return;
    }
    for (const it of items) host.append(renderGroup(it.g, it.links, onSelectionChange));
    paintIcons(host);
  }

  function paintGlobal() {
    const items = visibleGroups();
    paintBatchActions(globalActions, items, paintGlobal);
    paintList(globalList, items, qGlobal ? "没有匹配的 Skill" : "没有扫到 Skill", paintGlobal);
  }

  function paintAgents() {
    renderAgentSide();
    const targets = store.get().targets;
    if (!selectedAgent) {
      agentsActions.innerHTML = "";
      agentsActions.style.display = "none";
      agentsList.innerHTML = `<div class="empty"><p class="empty__sub">在左侧选择一个 Agent。</p></div>`;
      return;
    }
    const items = visibleGroups();
    paintBatchActions(agentsActions, items, paintAgents);
    paintList(
      agentsList,
      items,
      targets.length === 0
        ? "还没有 Agent"
        : (qAgents ? "没有匹配的 Skill" : "这个 Agent 目录下没有扫到 Skill"),
      paintAgents,
    );
  }

  /** 每个 agent 目录下扫到的 skill 数（用于左侧列表计数，与右侧过滤口径一致）。 */
  function countFor(targetId: string): number {
    return allGroups.filter((g) => linksForAgentView(g, targetId).length > 0).length;
  }

  // ------------------------------------------------------------------
  // agents 视角：左侧 agent 列表（单选；顺序同 agents 页，含未启用的，
  // 灰色虚线标记；每行显示该目录下扫到的 skill 数）
  // ------------------------------------------------------------------
  function renderAgentSide() {
    const targets = store.get().targets;
    if (selectedAgent === null || !targets.some((t) => t.id === selectedAgent)) {
      selectedAgent = targets[0]?.id ?? null;
    }
    agentSide.innerHTML = targets.map((t) => `
      <div class="dpick-row" data-id="${escapeHtml(t.id)}"
           data-active="${t.id === selectedAgent}" data-enabled="${t.enabled}"
           title="${escapeHtml(tildePath(t.skills_dir))}">
        ${agentIconMarkup(t.id, t.name, "agent-icon--row")}
        <div class="dpick-row__main">
          <div class="dpick-row__name"><span>${escapeHtml(t.name)}</span>${t.enabled ? "" : `<i class="dpick-row__off">未启用</i>`}${t.linked_to ? `<span class="tgt-extra-badge" title="安装落在 ~/.agents/skills（通用skills目录）">共用</span>` : ""}</div>
          <div class="dpick-row__path">${escapeHtml(tildePath(t.skills_dir))}</div>
        </div>
        <span class="dpick-row__count">${countFor(t.id)}</span>
      </div>`).join("");
    paintAgentIcons(agentSide);
    for (const row of agentSide.querySelectorAll<HTMLElement>(".dpick-row")) {
      row.addEventListener("click", () => {
        selectedAgent = row.dataset.id!;
        paintAgents();
      });
    }
  }

  // ------------------------------------------------------------------
  // 组卡片：名称 + 真实路径 + 已纳管/未纳管 + 纳入管理 + 落点 chips
  // ------------------------------------------------------------------
  function renderGroup(
    g: DiscoveredSkillGroup,
    links: DiscoveredLink[],
    onSelectionChange: () => void,
  ): HTMLElement {
    const card = document.createElement("div");
    card.className = "dgroup";
    const managed = !!g.source_id;
    const isChecked = !managed && selectedPaths.has(g.real_path);
    if (isChecked) card.classList.add("is-selected");

    // 两维状态（与 Agent 技能列表页同口径）：
    // · 形态 = 落点是软链还是真实目录（agents 视角的 links 已按所选 Agent
    //   过滤，天然反映该 Agent 里的形态）
    // · 管理 = 技能库是否已收编这个真实目录
    const sourceLinks = links.filter((l) => !l.is_symlink);
    const symlinkLinks = links.filter((l) => l.is_symlink);

    const formBadges = [
      symlinkLinks.length
        ? `<span class="skill-item__badge skill-item__badge--link" title="符号链接，本体在别处">软链</span>`
        : "",
      sourceLinks.length
        ? `<span class="skill-item__badge skill-item__badge--local" title="真实目录，实体文件就在技能目录里">本地</span>`
        : "",
    ].join("");
    const managedBadge = managed
      ? `<span class="skill-item__badge skill-item__badge--managed" title="已收入技能库${g.source_name ? `：来源 ${escapeHtml(g.source_name)}` : ""}">已纳管</span>`
      : `<span class="skill-item__badge skill-item__badge--unmanaged" title="本应用不掌管：可纳入管理，或直接删除">未纳管</span>`;

    const linkChips = symlinkLinks
      .map(
        (l) => `
        <span class="dgroup__link" title="${escapeHtml(l.link_path)}">
          <span data-icon="link" data-size="11"></span>
          ${escapeHtml(l.target_name)}
        </span>`,
      )
      .join("");
    // agents 视角已选定 Agent，"源目录躺在哪个 Agent 里"不言自明，只在
    // 全局视角显示。
    const srcTag = tab === "global"
      ? sourceLinks
        .map((l) => `<span class="dgroup__src" title="${escapeHtml(l.link_path)}">源目录：${escapeHtml(l.target_name)}</span>`)
        .join("")
      : "";

    card.innerHTML = `
      <div class="dgroup__head">
        ${managed
          ? ""
          : `<label class="dgroup__check" title="勾选以批量纳入管理">
               <input type="checkbox" data-select ${isChecked ? "checked" : ""} aria-label="勾选 ${escapeHtml(g.name)}" />
             </label>`}
        <div class="dgroup__title">
          <div class="dgroup__nameline">
            <h3>${escapeHtml(g.name)}</h3>
          </div>
          <div class="dgroup__pathline">${srcTag}<code class="dgroup__path" title="${escapeHtml(g.real_path)}">${escapeHtml(tildePath(g.real_path))}</code></div>
        </div>
        <div class="dgroup__side">
          ${formBadges}
          ${managedBadge}
          ${managed
            ? `<button class="btn btn--danger btn--ghost btn--sm" data-delete title="删除：移除所有 Agent 上的软链，真实目录移入废纸篓"><span data-icon="delete" data-size="13"></span>删除</button>`
            : `<button class="btn btn--primary btn--sm" data-adopt title="复制到中央技能库，并接管后续安装、更新与同步管理"><span data-icon="upload" data-size="13"></span>纳入管理</button>
               <button class="btn btn--danger btn--ghost btn--sm" data-delete title="删除：移除所有 Agent 上的软链，真实目录移入废纸篓"><span data-icon="delete" data-size="13"></span>删除</button>`}
        </div>
      </div>
      ${symlinkLinks.length && tab === "global" ? `<div class="dgroup__links">${linkChips}</div>` : ""}
    `;

    // 整卡可点进详情：已纳管走技能库详情（含 Agents 安装区），未纳管走
    // 路径详情（没有 Agents 区）。复选框与纳入管理/删除按钮单独拦截。
    card.classList.add("is-clickable");
    card.addEventListener("click", () => {
      if (g.skill_id) openSkillDetail(g.skill_id, "#/discover");
      else openLocalSkillDetail(g.real_path, "#/discover");
    });
    const checkWrap = card.querySelector<HTMLElement>(".dgroup__check");
    const checkBox = card.querySelector<HTMLInputElement>("[data-select]");
    checkWrap?.addEventListener("click", (e) => e.stopPropagation());
    checkBox?.addEventListener("change", () => {
      if (checkBox.checked) selectedPaths.add(g.real_path);
      else selectedPaths.delete(g.real_path);
      onSelectionChange();
    });
    card.querySelector("[data-adopt]")?.addEventListener("click", (e) => {
      e.stopPropagation();
      openAdoptModal(g.name, g.real_path, load);
    });
    card.querySelector("[data-delete]")?.addEventListener("click", (e) => {
      e.stopPropagation();
      void confirmAndDelete(g);
    });
    return card;
  }

  /** 删除确认 + 执行。已纳管走 delete_skill_forever（卸台账 + 组内引用
   *  清理 + 进废纸篓）；未纳管走 delete_local_skill（移除软链 + 进废纸篓）。
   *  计数按全量分组（当前视角的 links 可能被 Agent 过滤过）。 */
  async function confirmAndDelete(g: DiscoveredSkillGroup): Promise<void> {
    const full = allGroups.find((x) => x.real_path === g.real_path) ?? g;
    const linkCount = full.links.filter((l) => l.is_symlink).length;
    if (!(await ask(
      `彻底删除「${g.name}」？\n` +
      `· 移除 ${linkCount} 个 Agent 上的软链\n` +
      `· 删除目录：${tildePath(g.real_path)}（移入废纸篓）` +
      `\n应用内不保留副本，确定继续？`,
      { title: "删除 skill", kind: "warning", okLabel: "删除", cancelLabel: "取消" },
    ))) return;
    try {
      if (g.skill_id) {
        const removed = await api.deleteSkillForever(g.skill_id);
        await store.refresh();
        toast(`已删除 ${g.name}（移除 ${removed} 个软链）`, "success");
      } else {
        const removed = await api.deleteLocalSkill(g.real_path);
        toast(`已删除 ${g.name}（移除 ${removed} 个软链）`, "success");
      }
      await load();
    } catch (err) {
      toast(`删除失败：${err}`, "error");
    }
  }

  paintActive();
  load();
  const unsub = store.subscribe(() => { /* 数据经 load() 自刷新；订阅仅为保持与其它页一致的生存期 */ });
  mount.addEventListener("cleanup", () => {
    disposed = true;
    unsub();
  }, { once: true });
}
