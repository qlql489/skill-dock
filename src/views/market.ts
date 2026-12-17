// Market view — Skill 市场(skills.sh / 腾讯 SkillHub / ClawHub)。
//
// 顶部源切换(skills.sh 默认);skills.sh 空搜索词显示榜单(总榜/趋势/热门),
// 另两家各有默认榜单(SkillHub 按下载量、ClawHub 走官方 trending)。
// 点「安装」把该 skill 拉取(GitHub 克隆或 zip 下载→安全解压)并复制进设置里
// 选中的本地仓库(默认中央仓库),之后与其他来源的 skill 一样软链安装到各 agent。
// 「已安装」判定 = 登记表(registry)的「仓库根 + 目录」命中 且 对应来源里还有
// 这个目录。安装前还会检查本地是否已有同名技能，命中时先弹窗确认。

import { api } from "../api";
import { store, tildePath } from "../store";
import { paintIcons } from "../icon";
import { toast } from "../toast";
import { getMarketTargetSourceId, getVaultPath } from "../prefs";
import { ask } from "@tauri-apps/plugin-dialog";
import { openModal } from "../modal";
import { preserveScroll } from "../dom";
import { escapeHtml } from "./library";
import type { MarketEntry, MarketPage, MarketProvider, MarketRecord, Skill } from "../types";

type Board = "all" | "trending" | "hot";
const SEARCH_DEBOUNCE_MS = 450;
/** 前端内存缓存 TTL：榜单/搜索都是低频变化数据，90 秒足够新鲜。 */
const CACHE_TTL_MS = 90_000;
/** key = provider|board|query|page。模块级缓存跨页面切换存活。 */
const marketCache = new Map<string, { at: number; data: MarketPage }>();
function cachePrefix(provider: MarketProvider, board: Board, query: string) {
  return `${provider}|${board}|${query.trim().toLowerCase()}|`;
}
function cacheKey(provider: MarketProvider, board: Board, query: string, page: number) {
  return `${cachePrefix(provider, board, query)}${page}`;
}
function invalidateCache(provider: MarketProvider, board: Board, query: string) {
  const prefix = cachePrefix(provider, board, query);
  for (const k of marketCache.keys()) {
    if (k.startsWith(prefix)) marketCache.delete(k);
  }
}
/** 市场统一每页条数。 */
const PAGE_SIZE = 30;

/** 计算页码按钮序列，超出时以省略号折叠。 */
function buildPageWindow(current: number, totalPages: number): (number | "...")[] {
  if (totalPages <= 7) {
    return Array.from({ length: totalPages }, (_, i) => i + 1);
  }
  const pages: (number | "...")[] = [1];
  let start = Math.max(2, current - 1);
  let end = Math.min(totalPages - 1, current + 1);
  if (current <= 3) {
    start = 2;
    end = 4;
  } else if (current >= totalPages - 2) {
    start = totalPages - 3;
    end = totalPages - 1;
  }
  if (start > 2) pages.push("...");
  for (let p = start; p <= end; p++) pages.push(p);
  if (end < totalPages - 1) pages.push("...");
  pages.push(totalPages);
  return pages;
}
/** 「默认安装位置可配置」提示只在第一次安装时出现一次。 */
const LOCATION_HINT_KEY = "skill-dock:market-location-hint-shown";
let locationHintShownThisSession = false;
/** 后端 git/curl 的下载超时是 120s（稀疏克隆失败后还可能再兜底一次完整克隆），
 *  这里留足余量，防止 IPC 响应丢失后按钮永远转圈。 */
const INSTALL_TIMEOUT_MS = 300_000;

function withTimeout<T>(promise: Promise<T>, ms: number, message: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = window.setTimeout(() => reject(new Error(message)), ms);
    promise.then(
      (value) => {
        window.clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        window.clearTimeout(timer);
        reject(error);
      },
    );
  });
}

const PROVIDERS: { value: MarketProvider; label: string; hint: string }[] = [
  { value: "skillssh", label: "skills.sh", hint: "国际主流,安装量排行(Vercel)" },
  { value: "skillhub", label: "SkillHub", hint: "腾讯云,中文技能,国内直连" },
  { value: "clawhub", label: "ClawHub", hint: "OpenClaw 生态官方市场" },
];

export function renderMarket(mount: HTMLElement): void {
  mount.innerHTML = "";
  const view = document.createElement("div");
  mount.append(view);

  let provider: MarketProvider = "skillssh";
  let board: Board = "all";
  let query = "";
  let page = 1;
  let total = 0;
  let hasMore = false;
  let entries: MarketEntry[] = [];
  let registry: MarketRecord[] = [];
  let loading = false;
  let refreshing = false;
  let errorMsg = "";
  const installing = new Set<string>(); // entry.id
  let reqSeq = 0;
  let debounceTimer: number | null = null;

  // ---- Persistent head:源切换 + 搜索框 + board tab + 外链 ----
  const providerTabs = document.createElement("div");
  providerTabs.className = "tabs";
  providerTabs.style.marginBottom = "14px";
  for (const p of PROVIDERS) {
    const b = document.createElement("button");
    b.className = "tab";
    b.dataset.provider = p.value;
    b.title = p.hint;
    b.textContent = p.label;
    b.addEventListener("click", () => {
      if (provider === p.value) return;
      if (debounceTimer !== null) {
        window.clearTimeout(debounceTimer);
        debounceTimer = null;
      }
      provider = p.value;
      // 换源后原搜索词不通用,清掉回到榜单第 1 页。
      query = "";
      page = 1;
      searchInput.value = "";
      syncTabs();
      void load({ scrollTop: true });
    });
    providerTabs.append(b);
  }
  view.append(providerTabs);

  const head = document.createElement("div");
  head.className = "view-head";
  head.innerHTML = `
    <div class="row" style="flex:1;gap:10px">
      <div class="row" style="flex:1;max-width:460px;gap:8px;position:relative">
        <span class="icon" data-icon="search" data-size="14" style="position:absolute;left:12px;color:var(--ink-mute);pointer-events:none"></span>
        <input class="input" data-input="search" placeholder="搜索当前市场的技能…"
               style="padding-left:32px" spellcheck="false" />
      </div>
      <div class="tabs" data-board-tabs>
        <button class="tab" data-board="all">总榜</button>
        <button class="tab" data-board="trending">趋势</button>
        <button class="tab" data-board="hot">热门</button>
      </div>
    </div>
    <div class="view-head__actions">
      <button class="btn btn--ghost" data-action="refresh" title="立即重新获取（绕过缓存）"><span data-icon="refresh" data-size="14"></span>刷新</button>
      <button class="btn btn--ghost" data-action="open-market" title="在浏览器打开当前市场">
        <span data-icon="external" data-size="14"></span><span data-market-label>skills.sh</span>
      </button>
    </div>
  `;
  view.append(head);

  const note = document.createElement("div");
  note.className = "mkt-note";
  view.append(note);

  const list = document.createElement("div");
  list.className = "mkt-list";
  view.append(list);

  const pager = document.createElement("div");
  pager.className = "mkt-pager";
  view.append(pager);

  const searchInput = head.querySelector<HTMLInputElement>("[data-input='search']")!;
  const refreshBtn = head.querySelector<HTMLButtonElement>("[data-action='refresh']");
  const marketUrl = () =>
    provider === "skillhub" ? "https://skillhub.cloud.tencent.com/skills" : provider === "clawhub" ? "https://clawhub.ai" : "https://www.skills.sh";
  const providerLabel = () => PROVIDERS.find((p) => p.value === provider)?.label ?? provider;
  /** 设置里的市场安装仓库；空 id = 中央仓库。 */
  const marketTarget = (): { name: string; path: string } => {
    const id = getMarketTargetSourceId();
    if (!id) return { name: "中央仓库", path: getVaultPath() };
    const source = store.get().sources.find((s) => s.kind === "local" && s.id === id);
    return source ? { name: source.name, path: source.location } : { name: "所选仓库", path: "" };
  };

  /** 第一次安装时提示「默认安装位置可配置」；已自定义过目标就不再打扰。 */
  function shouldShowLocationHint(): boolean {
    if (getMarketTargetSourceId()) return false;
    if (!marketTarget().path) return false;
    if (locationHintShownThisSession) return false;
    try {
      return localStorage.getItem(LOCATION_HINT_KEY) !== "1";
    } catch {
      return true;
    }
  }

  function markLocationHintShown(): void {
    locationHintShownThisSession = true;
    try {
      localStorage.setItem(LOCATION_HINT_KEY, "1");
    } catch {
      // localStorage 不可用时至少本次会话不再重复提示。
    }
  }

  /** 首次安装前的说明弹窗：取消 / 去设置 / 继续安装。 */
  function openLocationHint(): Promise<"install" | "settings" | "cancel"> {
    const target = marketTarget();
    return new Promise((resolve) => {
      let done = false;
      let modal: { close: () => void } | null = null;
      const finish = (choice: "install" | "settings" | "cancel") => {
        if (done) return;
        done = true;
        modal?.close();
        resolve(choice);
      };

      const body = document.createElement("div");
      body.className = "col";
      body.style.gap = "8px";
      body.innerHTML = `
        <p class="field__hint" style="margin:0">
          市场技能默认安装到「${escapeHtml(target.name)}」（${escapeHtml(tildePath(target.path))}）。
        </p>
        <p class="field__hint" style="margin:0">
          安装位置可以在设置里切换成任意本地仓库。本次安装会进入上面显示的仓库；也可以先去设置改好再回来安装。
        </p>
      `;

      const footer = document.createElement("div");
      footer.style.cssText = "display:flex;gap:8px;justify-content:flex-end;width:100%";
      footer.innerHTML = `
        <button class="btn btn--ghost" data-act="cancel">取消</button>
        <button class="btn btn--ghost" data-act="settings"><span data-icon="settings" data-size="14"></span>去设置</button>
        <button class="btn btn--primary" data-act="install"><span data-icon="download" data-size="14"></span>继续安装</button>
      `;
      footer.querySelector("[data-act='cancel']")!.addEventListener("click", () => finish("cancel"));
      footer.querySelector("[data-act='settings']")!.addEventListener("click", () => finish("settings"));
      footer.querySelector("[data-act='install']")!.addEventListener("click", () => finish("install"));

      modal = openModal({
        title: "默认安装位置可配置",
        body,
        footer,
        width: 520,
        onClose: () => finish("cancel"),
      });
    });
  }

  /** 跳到设置 → 同步，并把「市场安装仓库」滚到视野内。 */
  function goToMarketSettings(): void {
    location.hash = "#/settings/general";
    window.setTimeout(() => {
      const el = document.querySelector<HTMLSelectElement>("[data-market-target]");
      if (!el) return;
      el.scrollIntoView({ block: "center", behavior: "smooth" });
      el.focus({ preventScroll: true });
    }, 120);
  }

  // ------------------------------------------------------------------
  // 数据
  // ------------------------------------------------------------------

  let disposed = false;

  async function loadRegistry() {
    try {
      const next = await api.marketRegistry();
      if (disposed) return;
      registry = next;
    } catch {
      if (disposed) return;
      registry = [];
    }
  }

  /** entry.id 已在库里 = 登记表命中（仓库根 + 目录）且该来源下目录仍存在。 */
  function installedKeys(): Set<string> {
    const snap = store.get();
    const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "");
    const sourceByLocation = new Map<string, string>();
    for (const source of snap.sources) {
      if (source.kind === "local") sourceByLocation.set(norm(source.location), source.id);
    }
    const dirsBySource = new Map<string, Set<string>>();
    const dirsFor = (sourceId: string) => {
      let dirs = dirsBySource.get(sourceId);
      if (!dirs) {
        dirs = new Set(
          snap.skills
            .filter((s) => s.source_id === sourceId)
            .map((s) => s.relative_path.replace(/\/+$/, "")),
        );
        dirsBySource.set(sourceId, dirs);
      }
      return dirs;
    };
    const out = new Set<string>();
    for (const record of registry) {
      const sourceId = sourceByLocation.get(norm(record.root ?? ""));
      if (!sourceId || !dirsFor(sourceId).has(record.dir)) continue;
      out.add(`${record.provider || "skillssh"}:${record.source}/${record.skill_id}`);
    }
    return out;
  }

  /** 本地库里与市场条目同名（显示名或目录名/slug）的技能。 */
  function localNameMatches(entry: MarketEntry): Skill[] {
    const norm = (s: string) => s.trim().toLowerCase();
    const wantedName = norm(entry.name);
    const wantedSlug = norm(entry.skill_id);
    const dirOf = (skill: Skill) => {
      const parts = skill.relative_path.split(/[\\/]/);
      return norm(parts[parts.length - 1] ?? "");
    };
    return store.get().skills.filter((skill) => {
      if (wantedName && norm(skill.name) === wantedName) return true;
      return wantedSlug !== "" && dirOf(skill) === wantedSlug;
    });
  }

  function sourceName(sourceId: string): string {
    return store.get().sources.find((source) => source.id === sourceId)?.name ?? "未知来源";
  }

  function totalPages(): number {
    const byTotal = total > 0 ? Math.ceil(total / PAGE_SIZE) : 1;
    return hasMore ? Math.max(byTotal, page + 1) : Math.max(1, byTotal);
  }

  function goToPage(next: number) {
    const maxPage = totalPages();
    const target = Math.max(1, Math.min(next, maxPage));
    if (target === page) return;
    page = target;
    void load({ scrollTop: true });
  }

  async function load(opts?: { forceRefresh?: boolean; scrollTop?: boolean }) {
    const forceRefresh = opts?.forceRefresh ?? false;
    const seq = ++reqSeq;
    const targetPage = page;
    const key = cacheKey(provider, board, query, targetPage);
    const cached = forceRefresh ? undefined : marketCache.get(key);
    const fresh = cached && Date.now() - cached.at < CACHE_TTL_MS;

    if (opts?.scrollTop) {
      mount.scrollTop = 0;
    }

    if (cached) {
      loading = false;
      refreshing = !fresh;
      errorMsg = "";
      entries = cached.data.entries;
      page = cached.data.page;
      total = cached.data.total;
      hasMore = cached.data.has_more;
      paint();
      if (fresh) return;
    } else {
      // 未命中缓存：立即清空上一个市场/上一页的旧内容，展示明确加载态，
      // 避免切换市场有延迟时一直停留在旧市场内容上。
      entries = [];
      total = 0;
      hasMore = false;
      loading = true;
      refreshing = false;
      errorMsg = "";
      paint();
    }
    try {
      const q = query.trim();
      const result = q
        ? await api.marketSearch(provider, q, targetPage, PAGE_SIZE, forceRefresh)
        : await api.marketLeaderboard(provider, board, targetPage, PAGE_SIZE, forceRefresh);
      if (disposed || seq !== reqSeq) return;
      const actualKey = cacheKey(provider, board, query, result.page);
      marketCache.set(actualKey, { at: Date.now(), data: result });
      entries = result.entries;
      page = result.page;
      total = result.total;
      hasMore = result.has_more;
      loading = false;
      refreshing = false;
      paint();
    } catch (e) {
      if (disposed || seq !== reqSeq) return;
      if (!cached) {
        entries = [];
        total = 0;
        hasMore = false;
        errorMsg = String(e);
      }
      loading = false;
      refreshing = false;
      paint();
    }
  }

  function scheduleSearch() {
    if (debounceTimer !== null) window.clearTimeout(debounceTimer);
    debounceTimer = window.setTimeout(() => {
      debounceTimer = null;
      query = searchInput.value;
      page = 1;
      syncTabs();
      void load({ scrollTop: true });
    }, SEARCH_DEBOUNCE_MS);
  }

  function syncTabs() {
    const searching = !!query.trim();
    // board tab 仅 skillssh 有意义。
    const boardTabs = head.querySelector<HTMLElement>("[data-board-tabs]")!;
    boardTabs.style.display = provider === "skillssh" ? "" : "none";
    for (const b of boardTabs.querySelectorAll<HTMLButtonElement>("[data-board]")) {
      const isBoard = provider === "skillssh" && !searching && b.dataset.board === board;
      if (isBoard) b.setAttribute("data-active", "true");
      else b.removeAttribute("data-active");
      b.disabled = searching || provider !== "skillssh";
    }
    for (const b of providerTabs.querySelectorAll<HTMLButtonElement>("[data-provider]")) {
      if (b.dataset.provider === provider) b.setAttribute("data-active", "true");
      else b.removeAttribute("data-active");
    }
    if (refreshBtn) {
      refreshBtn.disabled = loading || refreshing;
      const icon = refreshBtn.querySelector(".icon");
      icon?.classList.toggle("is-spinning", loading || refreshing);
    }
    const label = head.querySelector<HTMLElement>("[data-market-label]");
    if (label) label.textContent = providerLabel();
    const target = marketTarget();
    note.textContent = target.path
      ? `安装 = 把该 skill 复制到「${target.name}」（${tildePath(target.path)}），之后在「skills」库里软链安装到各 agent；默认中央仓库，可在设置里切换。更新在市场重新点安装即可。`
      : `市场安装仓库已不存在，请到「设置 → 同步 → 市场安装仓库」重新选择。`;
  }

  // ------------------------------------------------------------------
  // 渲染
  // ------------------------------------------------------------------

  function paint() {
    if (disposed) return;
    preserveScroll(mount, () => {
      syncTabs();
      list.innerHTML = "";
      pager.innerHTML = "";
      pager.hidden = true;

      if (loading) {
        const searching = !!query.trim();
        const label = providerLabel();
        const hint = searching
          ? `正在 ${label} 搜索「${query.trim()}」…`
          : page > 1
            ? `正在加载 ${label} 第 ${page} 页…`
            : `正在加载 ${label} 市场数据…`;
        list.innerHTML = `
          <div class="mkt-loading" role="status" aria-live="polite">
            <span class="spinner mkt-loading__spinner" aria-hidden="true"></span>
            <span class="mkt-loading__text">${escapeHtml(hint)}</span>
          </div>`;
        return;
      }
      if (errorMsg) {
        list.innerHTML = `
          <div class="empty">
            <div class="empty__icon" data-icon="alert" data-size="22"></div>
            <h2 class="empty__title">市场数据拉取失败</h2>
            <p class="empty__sub">${escapeHtml(errorMsg)}</p>
            <button class="btn btn--ghost btn--sm" data-action="retry" style="margin-top:12px">
              <span data-icon="refresh" data-size="13"></span>重试
            </button>
          </div>`;
        list.querySelector("[data-action='retry']")?.addEventListener("click", () => {
          invalidateCache(provider, board, query);
          void load({ forceRefresh: true });
        });
        paintIcons(list);
        return;
      }
      if (entries.length === 0) {
        list.innerHTML = `
          <div class="empty">
            <div class="empty__icon" data-icon="search" data-size="22"></div>
            <h2 class="empty__title">没有找到匹配的 skill</h2>
            <p class="empty__sub">换个关键词试试,或清空搜索看榜单。</p>
          </div>`;
        paintIcons(list);
        return;
      }

      const installed = installedKeys();
      const offset = (page - 1) * PAGE_SIZE;
      entries.forEach((entry, i) => list.append(renderRow(entry, offset + i + 1, installed.has(entry.id))));
      paintPager(offset);
      paintIcons(list);
    });
  }

  function paintPager(offset: number) {
    const pages = totalPages();
    const start = offset + 1;
    const end = offset + entries.length;
    const effectiveTotal = Math.max(total, end);

    pager.hidden = false;
    const info = document.createElement("div");
    info.className = "mkt-pager__info";
    info.textContent = `第 ${start}–${end} 条，共 ${effectiveTotal} 条`;
    pager.append(info);

    if (pages <= 1) return;

    const nav = document.createElement("div");
    nav.className = "mkt-pager__nav";
    nav.setAttribute("role", "navigation");
    nav.setAttribute("aria-label", "市场翻页");

    const prevBtn = document.createElement("button");
    prevBtn.className = "mkt-page-btn mkt-page-btn--step";
    prevBtn.textContent = "上一页";
    prevBtn.disabled = page <= 1;
    prevBtn.addEventListener("click", () => goToPage(page - 1));
    nav.append(prevBtn);

    for (const item of buildPageWindow(page, pages)) {
      if (item === "...") {
        const dots = document.createElement("span");
        dots.className = "mkt-page-ellipsis";
        dots.textContent = "…";
        dots.setAttribute("aria-hidden", "true");
        nav.append(dots);
      } else {
        const btn = document.createElement("button");
        btn.className = "mkt-page-btn";
        btn.textContent = String(item);
        if (item === page) {
          btn.setAttribute("data-active", "true");
          btn.setAttribute("aria-current", "page");
        }
        btn.addEventListener("click", () => goToPage(item));
        nav.append(btn);
      }
    }

    const nextBtn = document.createElement("button");
    nextBtn.className = "mkt-page-btn mkt-page-btn--step";
    nextBtn.textContent = "下一页";
    nextBtn.disabled = page >= pages && !hasMore;
    nextBtn.addEventListener("click", () => goToPage(page + 1));
    nav.append(nextBtn);

    pager.append(nav);
  }

  function renderRow(entry: MarketEntry, idx: number, installed: boolean): HTMLElement {
    const row = document.createElement("div");
    row.className = "mkt-row";
    const busy = installing.has(entry.id);
    row.innerHTML = `
      <div class="mkt-idx">${String(idx).padStart(2, "0")}</div>
      <div class="mkt-main">
        <h3 class="mkt-name">
          ${escapeHtml(entry.name)}
          ${entry.is_official ? `<span class="mkt-official" title="官方出品">官方</span>` : ""}
        </h3>
        ${entry.description ? `<div class="mkt-desc" title="${escapeHtml(entry.description)}">${escapeHtml(entry.description)}</div>` : ""}
        ${entry.source ? `<button class="mkt-src" data-action="open-repo" title="打开 ${escapeHtml(entry.source)}">
          <span class="icon" data-icon="git" data-size="11" style="vertical-align:-1px"></span>
          ${escapeHtml(entry.source)}
        </button>` : ""}
      </div>
      <div class="mkt-installs" title="安装/下载量(来自市场)">
        <span class="icon" data-icon="download" data-size="12" style="vertical-align:-1px"></span>
        ${formatInstalls(entry.installs)}
      </div>
      <div class="mkt-action"></div>
    `;
    const action = row.querySelector<HTMLElement>(".mkt-action")!;
    if (installed) {
      action.innerHTML = `<span class="mkt-installed"><span class="icon" data-icon="check" data-size="12"></span>已安装</span>`;
    } else {
      const btn = document.createElement("button");
      btn.className = "btn btn--primary btn--sm";
      btn.disabled = busy;
      btn.innerHTML = busy
        ? `<span class="icon is-spinning" data-icon="refresh" data-size="13"></span>安装中…`
        : `<span class="icon" data-icon="download" data-size="13"></span>安装`;
      btn.addEventListener("click", () => void install(entry));
      action.append(btn);
    }

    row.querySelector("[data-action='open-repo']")?.addEventListener("click", (e) => {
      e.stopPropagation();
      const url = entry.provider === "skillssh"
        ? `https://github.com/${entry.source}`
        : entry.provider === "clawhub"
          ? `https://clawhub.ai/${entry.source}/skills/${entry.skill_id}`
          : `https://skillhub.cloud.tencent.com/skills/${entry.skill_id}`;
      void api.openPath(url).catch((err) => toast(String(err), "error"));
    });
    return row;
  }

  async function install(entry: MarketEntry) {
    if (installing.has(entry.id)) return;

    // 第一次从市场安装：先说明默认安装位置可配置，并给出去设置的入口。
    if (shouldShowLocationHint()) {
      markLocationHintShown();
      const choice = await openLocationHint();
      if (choice === "cancel") return;
      if (choice === "settings") {
        goToMarketSettings();
        return;
      }
    }

    // 本地已有同名技能时先确认：市场安装不会覆盖它，而是再放一份（目录重名
    // 自动加 -N 后缀），两份会同时出现在库里。让用户明确知道这个后果。
    const duplicates = localNameMatches(entry);
    if (duplicates.length > 0) {
      const shown = duplicates
        .slice(0, 3)
        .map((skill) => `「${skill.name}」（${sourceName(skill.source_id)}）`)
        .join("、");
      const more = duplicates.length > 3 ? ` 等 ${duplicates.length} 个` : "";
      const target = marketTarget();
      const ok = await ask(
        `本地已有同名技能：${shown}${more}。\n\n继续安装会在「${target.name}」再放一份（目录重名时自动加 -2 后缀），两份会同时出现在库里。仍要安装吗？`,
        { title: "本地已有同名技能", kind: "warning", okLabel: "仍要安装", cancelLabel: "取消" },
      );
      if (!ok) return;
    }

    installing.add(entry.id);
    paint();
    try {
      const outcome = await withTimeout(
        api.installMarketSkill(entry.provider, entry.source, entry.skill_id),
        INSTALL_TIMEOUT_MS,
        "安装超时：下载 300 秒内未完成，请检查网络后重试",
      );
      await Promise.all([store.refresh(), loadRegistry()]);
      const target = marketTarget();
      toast(
        outcome.replaced
          ? `已更新「${outcome.name}」(${outcome.files} 个文件)`
          : `已安装「${outcome.name}」到${target.name}(${outcome.files} 个文件),可到 skills 页安装到 agent`,
        "success",
      );
    } catch (e) {
      toast(`安装失败:${e}`, "error");
    } finally {
      installing.delete(entry.id);
      paint();
    }
  }

  // ------------------------------------------------------------------
  // 事件绑定
  // ------------------------------------------------------------------

  searchInput.addEventListener("input", scheduleSearch);
  refreshBtn?.addEventListener("click", () => {
    invalidateCache(provider, board, query);
    void load({ forceRefresh: true });
  });
  head.querySelector("[data-action='open-market']")?.addEventListener("click", () => {
    void api.openPath(marketUrl()).catch((err) => toast(String(err), "error"));
  });
  for (const b of head.querySelectorAll<HTMLButtonElement>("[data-board]")) {
    b.addEventListener("click", () => {
      const val = b.dataset.board as Board;
      if (provider !== "skillssh" || query.trim() || val === board) return;
      board = val;
      page = 1;
      syncTabs();
      void load({ scrollTop: true });
    });
  }

  // 路由切换时清理定时器;store 刷新(如后台扫描完成)时重绘按钮状态。
  const unsubscribe = store.subscribe(() => {
    if (!disposed && !loading) paint();
  });
  mount.addEventListener("cleanup", () => {
    disposed = true;
    unsubscribe();
    if (debounceTimer !== null) window.clearTimeout(debounceTimer);
  }, { once: true });

  // 首帧:登记表 + 榜单并行拉。
  void (async () => {
    await loadRegistry();
    await load();
  })();
}

function formatInstalls(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}
