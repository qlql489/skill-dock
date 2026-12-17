// Main entry — wire up navigation, store load, and update banner.

import { store, tildePath } from "./store";
import { api } from "./api";
import { bindSafeMarkdownLinks, renderSafeMarkdown } from "./markdown";
import { renderLibrary, requestFocusSource } from "./views/library";
import { renderMarket } from "./views/market";
import { renderDiscover } from "./views/discover";
import { renderTargets } from "./views/targets";
import { renderProjects, renderProjectDetail } from "./views/projects";
import { renderAgentSkills } from "./views/agent-skills";
import { renderSourceSkills } from "./views/source-skills";
import { renderPending } from "./views/pending";
import { renderSettings, type SettingsSectionId } from "./views/settings";
import { renderSkillPage, renderLocalSkillPage } from "./views/skill";
import type { SkillForm, ManagedFilter } from "./types";
import { initAppearance } from "./appearance";
import { loadAddDefaultInstallTargets, loadMarketTarget, loadProxySettings, loadShowLinkedAgents, loadVaultPath, loadVaultSyncManifest } from "./prefs";
import { downloadAndInstallUpdate, getAppVersion, getUpdateState, initAutoUpdateCheck, onUpdateState, relaunchToUpdate } from "./updater";
import { paintIcons } from "./icon";
import { toast } from "./toast";
import { listen } from "@tauri-apps/api/event";
import { maybePromptPostAdd, cancelPendingPostAdd, markPendingPostAdd, openPostAddForSource } from "./post-add";
import { maybePromptBuiltinSkill } from "./builtin-skill";
import { fileToBase64, MAX_DROP_ZIP_BYTES, openAddPicker } from "./add-picker";
import { markCloneSucceeded } from "./clone-flash";
import { summarizeCloneError } from "./lib/git-url";
import { isCommandPaletteOpen, openCommandPalette } from "./command-palette";
import { isModalOpen } from "./modal";
import { confirmRouteLeave } from "./nav-guard";

/** A parsed route. Flat routes are simple strings; sub-routes carry params. */
type Route =
  | "library"
  | "market"
  | "discover"
  | "targets"
  | "pending"
  | "projects"
  | { name: "project"; projectId: string }
  | { name: "settings"; section: SettingsSectionId }
  | { name: "agent-skills"; targetId: string; form?: SkillForm; managed?: ManagedFilter }
  | { name: "source-skills"; sourceId: string }
  | { name: "skill"; skillId: string }
  | { name: "local-skill"; path: string };

const mount = () => document.getElementById("view-mount")!;
const railButtons = () => Array.from(document.querySelectorAll<HTMLButtonElement>(".rail__btn[data-route]"));
let currentHash = "";
let revertingHash = false;

function setRoute(r: Route) {
  const isSettings = typeof r !== "string" && r.name === "settings";
  document.querySelector<HTMLElement>(".layout")?.classList.toggle("layout--settings", isSettings);

  // Only highlight rail buttons for top-level routes.
  const topName = typeof r === "string" ? r : isSettings ? "settings" : "";
  railButtons().forEach((b) => {
    b.setAttribute("data-active", String(b.dataset.route === topName));
  });
  const m = mount();
  m.dispatchEvent(new Event("cleanup"));
  m.innerHTML = "";
  // agent-skills / source-skills / settings are full-bleed, self-contained panels (own
  // header + 3-col grid) — they must not inherit the standard `.view` padding,
  // or the content column collapses to near-zero width and text wraps to one
  // char per line.
  m.classList.toggle(
    "view--bleed",
    typeof r !== "string" && (r.name === "agent-skills" || r.name === "source-skills" || r.name === "settings"),
  );
  if (typeof r === "string") {
    switch (r) {
      case "library": renderLibrary(m); break;
      case "market": renderMarket(m); break;
      case "discover": renderDiscover(m); break;
      case "targets": renderTargets(m); break;
      case "pending": renderPending(m); break;
      case "projects": renderProjects(m); break;
    }
  } else if (r.name === "settings") {
    renderSettings(m, r.section);
  } else if (r.name === "agent-skills") {
    renderAgentSkills(m, r.targetId, r.form ?? "", r.managed ?? "");
  } else if (r.name === "source-skills") {
    renderSourceSkills(m, r.sourceId);
  } else if (r.name === "skill") {
    renderSkillPage(m, r.skillId);
  } else if (r.name === "local-skill") {
    renderLocalSkillPage(m, r.path);
  } else if (r.name === "project") {
    renderProjectDetail(m, r.projectId);
  }
  // Update hash without triggering a re-route.
  // skillId 必须与 openSkillDetail 一致地 encodeURIComponent：skill id 形如
  // "source_id:相对路径"（含冒号/中文/斜杠），若此处写原始形式，浏览器会把
  // 编码版与原始版当作两个不同历史条目，返回键就会在等价条目间打转（表现为
  // 点返回没反应）。
  location.hash =
    typeof r === "string"
      ? `#/${r}`
      : r.name === "agent-skills"
        ? `#/agent-skills/${encodeURIComponent(r.targetId)}${r.form || r.managed ? `?${new URLSearchParams({ ...(r.form ? { form: r.form } : {}), ...(r.managed ? { managed: r.managed } : {}) })}` : ""}`
        : r.name === "source-skills"
          ? `#/source-skills/${encodeURIComponent(r.sourceId)}`
          : r.name === "skill"
            ? `#/skill/${encodeURIComponent(r.skillId)}`
            : r.name === "local-skill"
              ? `#/local-skill/${encodeURIComponent(r.path)}`
              : r.name === "project"
                ? `#/projects/${encodeURIComponent(r.projectId)}`
                : `#/settings/${r.section}`;
  currentHash = location.hash;
  paintIcons(m);
}

function readRoute(): Route {
  const h = (location.hash || "").replace(/^#\/?/, "");
  const segments = h.split("/");
  const name = segments[0];
  if (name === "agent-skills" && segments[1]) {
    // 可带 ?form=&managed= 两维筛选（从 Agents 页的统计 chip 点进来）。
    // target id 是 slugify 产物，不会含 "?"，直接在段内切分即可。
    const [rawId, query = ""] = decodeURIComponent(segments[1]).split("?");
    const params = new URLSearchParams(query);
    const form = params.get("form");
    const managed = params.get("managed");
    return {
      name: "agent-skills",
      targetId: rawId,
      form: form === "symlink" || form === "local" ? form : undefined,
      managed: managed === "yes" || managed === "no" ? managed : undefined,
    };
  }
  if (name === "source-skills" && segments[1]) {
    return { name: "source-skills", sourceId: decodeURIComponent(segments[1]) };
  }
  if (name === "skill" && segments[1]) {
    return { name: "skill", skillId: decodeURIComponent(segments.slice(1).join("/")) };
  }
  if (name === "local-skill" && segments[1]) {
    // 磁盘路径整体 encodeURIComponent 后放进单个段。
    return { name: "local-skill", path: decodeURIComponent(segments.slice(1).join("/")) };
  }
  if (name === "projects") {
    // #/projects = 列表；#/projects/<id> = 项目详情。
    if (segments[1]) return { name: "project", projectId: decodeURIComponent(segments[1]) };
    return "projects";
  }
  if (name === "settings") {
    // 旧哈希 #/settings/agents 也落到通用（Agent 管理已合并到 Agents 页）。
    return { name: "settings", section: "general" };
  }
  // 「来源」页已合并进技能库的「按来源」tab；旧 #/sources 哈希落回技能库。
  if (["library", "discover", "market", "targets", "pending"].includes(name)) return name as Route;
  if (name === "sources") return "library";
  return "library";
}

function refreshNavCounts() {
  const s = store.get();
  setText("nav-count-library", s.skills.length);
  setText("nav-count-targets", s.targets.filter((t) => t.enabled).length);
  // 待办数只统计"问题"类事项（失效/冲突链接 + 有更新来源 + 未检测 agent），
  // 未安装的 skill 太常见，放进去数字会永远很大。
  const broken = s.installations.filter((i) => i.status === "missing" || i.status === "conflict").length;
  const outdated = s.update_report?.updates?.length ?? 0;
  const undetected = s.targets.filter((t) => t.enabled && !t.detected).length;
  setText("nav-count-pending", broken + outdated + undetected);
}

function setText(id: string, n: number) {
  const el = document.getElementById(id);
  if (el) el.textContent = String(n);
}

async function boot() {
  try {
    await store.load();
  } catch (e) {
    console.error(e);
    toast(`加载状态失败：${e}`, "error");
    return;
  }
  // 恢复持久化的主题色 —— 必须在首次页面渲染之前。
  await initAppearance();
  // 预载「添加来源默认勾选 Agents」开关（异步即可，设置页/添加弹窗读缓存）。
  void loadAddDefaultInstallTargets();
  // 预载「显示已关联的 Agent」开关（Agents 页/设置页读缓存）。
  void loadShowLinkedAgents();
  // 预载「中央仓库路径」（发现页收编弹窗/设置页读缓存）。
  void loadVaultPath();
  void loadVaultSyncManifest();
  // 预载「市场安装仓库」（市场页提示/设置页读缓存）。
  void loadMarketTarget();
  // 预载「网络代理」（设置页显示 + 更新检查传给 updater 插件）。
  void loadProxySettings();

  // 首启引导：库里还没有 skilldock 说明时提示一次（预勾选口径依赖上面
  // 的默认安装开关，所以等它落定再弹）。
  void loadAddDefaultInstallTargets().then(() => maybePromptBuiltinSkill());

  // 侧栏底部版本号用真实应用版本(单一来源 package.json),避免两处硬编码。
  // 有可用更新时，版本号原位变成「完成更新」按钮：点一下下载、安装并重启。
  let appVersion = "";
  const railVersion = document.getElementById("rail-version") as HTMLButtonElement | null;

  function paintRailVersion(): void {
    if (!railVersion) return;
    const s = getUpdateState();
    const actionable =
      s.status === "available" ||
      s.status === "downloading" ||
      s.status === "ready" ||
      (s.status === "error" && !!s.version);
    railVersion.dataset.update = String(actionable);
    railVersion.disabled = s.status === "downloading";
    if (s.status === "available") {
      railVersion.innerHTML = `<span class="icon" data-icon="download" data-size="12"></span>完成更新`;
      // 悬停浮层已经展示版本变更，不再让原生 title tooltip 抢镜。
      railVersion.setAttribute("aria-label", `完成更新到 v${s.version}：点击下载、安装并重启`);
      railVersion.removeAttribute("title");
    } else if (s.status === "downloading") {
      // 进度事件很密集：只改文字，避免每次重建图标让动画反复重启。
      railVersion.textContent = `更新中 ${s.progress}%`;
      railVersion.title = "正在下载更新…";
    } else if (s.status === "ready") {
      railVersion.innerHTML = `<span class="icon" data-icon="refresh" data-size="12"></span>重启更新`;
      railVersion.title = "更新已安装，点击重启应用";
    } else if (s.status === "error" && s.version) {
      railVersion.innerHTML = `<span class="icon" data-icon="alert" data-size="12"></span>重试更新`;
      railVersion.title = s.message ?? "更新失败，点击重试";
    } else {
      railVersion.textContent = appVersion || "…";
      railVersion.title = appVersion ? `${appVersion} · 打开设置` : "版本号";
    }
    paintIcons(railVersion);
    if (s.status !== "available") railVersion.removeAttribute("aria-label");
    // 悬停/聚焦时显示更新日志；状态变化（开始下载、已是最新等）立即收起。
    if (s.status !== "available") {
      hideUpdatePopover();
    } else if (railVersion.matches(":hover") || document.activeElement === railVersion) {
      showUpdatePopover();
    } else if (updatePopover && !updatePopover.hidden) {
      paintUpdatePopover();
    }
  }

  async function runRailUpdate(): Promise<void> {
    await downloadAndInstallUpdate();
    let s = getUpdateState();
    if (s.status === "ready") {
      await relaunchToUpdate();
      s = getUpdateState();
    }
    if (s.status === "error") {
      toast(s.message ?? "更新失败", "error");
    }
  }

  // ---- 侧栏「完成更新」悬停浮层：版本号 + 日期 + 发布说明 ----
  let updatePopover: HTMLElement | null = null;
  let updatePopoverBody: HTMLElement | null = null;
  let updatePopoverVersion: HTMLElement | null = null;
  let updatePopoverDate: HTMLElement | null = null;
  let updatePopoverHideTimer: number | null = null;

  function formatReleaseDate(raw: string | null): string {
    if (!raw) return "";
    const date = new Date(raw);
    if (Number.isNaN(date.getTime())) return raw;
    return `${date.getFullYear()}年${date.getMonth() + 1}月${date.getDate()}日`;
  }

  /** 发布说明来自 GitHub Release，按 Markdown 渲染；经统一消毒后再挂载。 */
  function renderReleaseNotes(markdown: string): DocumentFragment {
    return renderSafeMarkdown(markdown);
  }

  function ensureUpdatePopover(): void {
    if (updatePopover) return;
    const pop = document.createElement("div");
    pop.className = "rail-update-popover";
    pop.hidden = true;
    pop.setAttribute("role", "tooltip");
    pop.innerHTML = `
      <div class="rail-update-popover__head">
        <div class="rail-update-popover__title" data-pop-version></div>
        <div class="rail-update-popover__date" data-pop-date></div>
      </div>
      <div class="rail-update-popover__body" data-pop-body></div>
      <div class="rail-update-popover__foot">点击左下角「完成更新」下载并安装</div>
    `;
    document.body.append(pop);
    updatePopover = pop;
    updatePopoverBody = pop.querySelector("[data-pop-body]")!;
    updatePopoverVersion = pop.querySelector("[data-pop-version]")!;
    updatePopoverDate = pop.querySelector("[data-pop-date]")!;

    pop.addEventListener("mouseenter", () => {
      if (updatePopoverHideTimer !== null) {
        window.clearTimeout(updatePopoverHideTimer);
        updatePopoverHideTimer = null;
      }
    });
    pop.addEventListener("mouseleave", scheduleHideUpdatePopover);
    bindSafeMarkdownLinks(updatePopoverBody);
  }

  function paintUpdatePopover(): void {
    if (!updatePopover || !updatePopoverBody || !updatePopoverVersion || !updatePopoverDate) {
      return;
    }
    const s = getUpdateState();
    if (s.status !== "available" || !s.version) {
      hideUpdatePopover();
      return;
    }
    updatePopoverVersion.textContent = `v${s.version} 更新日志`;
    const date = formatReleaseDate(s.date);
    updatePopoverDate.textContent = date;
    updatePopoverDate.hidden = !date;
    updatePopoverBody.innerHTML = "";
    if (s.notes && s.notes.trim()) {
      updatePopoverBody.append(renderReleaseNotes(s.notes));
    } else {
      const empty = document.createElement("p");
      empty.className = "rail-update-popover__empty";
      empty.textContent = "这个版本没有提供变更说明。";
      updatePopoverBody.append(empty);
    }
    if (!updatePopover.hidden) positionUpdatePopover();
  }

  function positionUpdatePopover(): void {
    if (!updatePopover || !railVersion) return;
    const rect = railVersion.getBoundingClientRect();
    const margin = 12;
    const width = Math.min(360, Math.max(260, window.innerWidth - margin * 2));
    updatePopover.style.width = `${width}px`;
    let left = rect.right + 10;
    if (left + width > window.innerWidth - margin) {
      left = Math.max(margin, window.innerWidth - width - margin);
    }
    updatePopover.style.left = `${left}px`;
    updatePopover.style.bottom = `${Math.max(margin, window.innerHeight - rect.bottom)}px`;
    updatePopover.style.maxHeight = `${Math.min(440, window.innerHeight - margin * 2)}px`;
  }

  function showUpdatePopover(): void {
    const s = getUpdateState();
    if (s.status !== "available" || !s.version) return;
    if (updatePopoverHideTimer !== null) {
      window.clearTimeout(updatePopoverHideTimer);
      updatePopoverHideTimer = null;
    }
    ensureUpdatePopover();
    if (!updatePopover) return;
    paintUpdatePopover();
    updatePopover.hidden = false;
    positionUpdatePopover();
  }

  function hideUpdatePopover(): void {
    if (updatePopoverHideTimer !== null) {
      window.clearTimeout(updatePopoverHideTimer);
      updatePopoverHideTimer = null;
    }
    if (updatePopover) updatePopover.hidden = true;
  }

  function scheduleHideUpdatePopover(): void {
    if (updatePopoverHideTimer !== null) window.clearTimeout(updatePopoverHideTimer);
    updatePopoverHideTimer = window.setTimeout(() => {
      updatePopoverHideTimer = null;
      if (updatePopover) updatePopover.hidden = true;
    }, 160);
  }

  void getAppVersion().then((v) => {
    appVersion = `v${v}`;
    paintRailVersion();
  });
  // 应用自更新:启动延迟首查 + 每 10 分钟静默复查;更新源未配置时自动跳过。
  initAutoUpdateCheck();
  onUpdateState(paintRailVersion);
  paintRailVersion();
  railVersion?.addEventListener("click", () => {
    hideUpdatePopover();
    const s = getUpdateState();
    if (s.status === "available" || (s.status === "error" && !!s.version)) {
      void runRailUpdate();
    } else if (s.status === "ready") {
      void relaunchToUpdate();
    } else {
      // 没有更新时保持原行为：版本号区域仍然通向设置页。
      void (async () => {
        if (await confirmRouteLeave()) {
          setRoute({ name: "settings", section: "general" });
        }
      })();
    }
  });
  railVersion?.addEventListener("mouseenter", showUpdatePopover);
  railVersion?.addEventListener("focus", showUpdatePopover);
  railVersion?.addEventListener("mouseleave", scheduleHideUpdatePopover);
  railVersion?.addEventListener("blur", scheduleHideUpdatePopover);
  window.addEventListener("resize", hideUpdatePopover);

  for (const btn of railButtons()) {
    btn.addEventListener("click", () => {
      const route = btn.dataset.route;
      void (async () => {
        if (!(await confirmRouteLeave())) return;
        if (route === "settings") setRoute({ name: "settings", section: "general" });
        else setRoute(route as Route);
      })();
    });
  }
  // Global "+" button — opens the add-source picker from any page.
  document.getElementById("rail-add-btn")?.addEventListener("click", () => openAddPicker());

  // Global Command Palette button + platform shortcut label.
  const isMac = /mac/i.test(navigator.platform || navigator.userAgent);
  const railCmdBtn = document.getElementById("rail-cmd-btn");
  const railCmdKbd = document.getElementById("rail-cmd-kbd");
  if (railCmdKbd) railCmdKbd.textContent = isMac ? "⌘K" : "Ctrl+K";
  if (railCmdBtn) railCmdBtn.title = `快速搜索与跳转 (${isMac ? "⌘K" : "Ctrl+K"})`;
  railCmdBtn?.addEventListener("click", () => openCommandPalette());

  // Global keyboard shortcuts: ⌘K command palette, ⌘N add source, ⌘, settings.
  window.addEventListener("keydown", (e) => {
    if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return;
    const key = e.key.toLowerCase();
    if (key === "k") {
      e.preventDefault();
      if (isModalOpen() && !isCommandPaletteOpen()) return;
      openCommandPalette();
      return;
    }
    if (isModalOpen()) return;
    if (key === "n") {
      e.preventDefault();
      openAddPicker();
    } else if (key === ",") {
      e.preventDefault();
      void (async () => {
        if (await confirmRouteLeave()) {
          setRoute({ name: "settings", section: "general" });
        }
      })();
    }
  });

  // Window-level HTML5 external file drag-drop (coexists with in-app draggable reordering).
  let dropOverlay: HTMLElement | null = null;
  let dragDepth = 0;
  const hasExternalFiles = (e: DragEvent): boolean =>
    Array.from(e.dataTransfer?.types ?? []).includes("Files");
  const showDropOverlay = () => {
    if (!dropOverlay) {
      dropOverlay = document.createElement("div");
      dropOverlay.className = "drop-overlay";
      dropOverlay.innerHTML = `
        <div class="drop-overlay__card">
          <span data-icon="package" data-size="24"></span>
          <div class="drop-overlay__title">松手导入 .zip / .skill 压缩包</div>
          <div class="drop-overlay__sub">将安全解压到数据目录并自动扫描</div>
        </div>
      `;
      document.body.append(dropOverlay);
      paintIcons(dropOverlay);
    }
    dropOverlay.hidden = false;
  };
  const hideDropOverlay = () => {
    dragDepth = 0;
    if (dropOverlay) dropOverlay.hidden = true;
  };
  window.addEventListener("dragenter", (e) => {
    if (!hasExternalFiles(e)) return;
    e.preventDefault();
    dragDepth++;
    showDropOverlay();
  });
  window.addEventListener("dragover", (e) => {
    if (!hasExternalFiles(e)) return;
    e.preventDefault();
  });
  window.addEventListener("dragleave", (e) => {
    if (!hasExternalFiles(e) && dragDepth === 0) return;
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0) hideDropOverlay();
  });
  window.addEventListener("drop", (e) => {
    if (!hasExternalFiles(e)) return;
    hideDropOverlay();
    const target = e.target as HTMLElement | null;
    // Let add-picker's own dropzone handle drops directly onto it.
    if (target?.closest?.("[data-drop='zip']")) return;
    e.preventDefault();
    const item = e.dataTransfer?.items?.[0];
    const entry = item?.webkitGetAsEntry?.();
    if (entry?.isDirectory) {
      toast("请在弹窗中选择本地文件夹导入", "info");
      openAddPicker();
      return;
    }
    const file = e.dataTransfer?.files?.[0];
    if (!file) return;
    if (!/\.(zip|skill)$/i.test(file.name)) {
      toast("拖拽导入支持 .zip / .skill 压缩包；文件夹请用添加弹窗选取", "info");
      openAddPicker();
      return;
    }
    if (file.size > MAX_DROP_ZIP_BYTES) {
      toast("压缩包超过 50 MB，请在添加弹窗按路径导入", "error");
      openAddPicker();
      return;
    }
    void (async () => {
      const dismissBusy = toast(`正在导入「${file.name}」…`, "info", { ttl: 15000 });
      try {
        const b64 = await fileToBase64(file);
        const src = await api.addZipBytes("", file.name, b64);
        markPendingPostAdd(src.id, "local");
        await store.refresh();
        dismissBusy();
        toast(`「${src.name}」解压完成，扫描中…`, "info");
      } catch (err) {
        dismissBusy();
        toast(`导入失败：${err}`, "error");
      }
    })();
  });

  window.addEventListener("hashchange", () => {
    if (revertingHash) {
      revertingHash = false;
      return;
    }
    if (location.hash === currentHash) return;
    void (async () => {
      if (!(await confirmRouteLeave())) {
        revertingHash = true;
        location.hash = currentHash || "#/library";
        return;
      }
      hideUpdatePopover();
      setRoute(readRoute());
    })();
  });

  await listen<unknown>("skill-dock://updates", async () => {
    await store.refresh();
    toast("有可用更新", "info");
  });

  // Background scan completed for a single source. If this was a source the
  // user just added (tracked via markPendingPostAdd), either open config
  // immediately (local/zip) or surface an actionable non-intrusive toast
  // when a background GitHub clone finishes so we don't interrupt active work.
  await listen<string>("skill-dock://source-scanned", async (e) => {
    const sourceId = e.payload;
    const wasCloning = store.get().sources.find((s) => s.id === sourceId)?.clone_status === "cloning";
    if (wasCloning) markCloneSucceeded(sourceId);
    const prompted = await maybePromptPostAdd(sourceId, { deferToToast: wasCloning });
    if (!prompted) {
      await store.refresh();
    }
    if (wasCloning && !prompted) {
      const src = store.get().sources.find((s) => s.id === sourceId);
      toast(
        `「${src?.name ?? "来源"}」克隆完成${src ? ` · ${src.skill_count} 个 skill` : ""}`,
        "success",
        {
          ttl: 12000,
          action: {
            label: "去配置",
            onClick: () => {
              void openPostAddForSource(sourceId);
            },
          },
        },
      );
    }
  });

  // Background GitHub clone failed — refresh so the row flips to the
  // failed state with the error message + edit/retry buttons, drop any
  // pending post-add marker, and surface a toast with one-click jump so
  // failures are never silent when the user is on the flat tab or another page.
  await listen<{ source_id: string; error: string }>(
    "skill-dock://source-clone-failed",
    async (e) => {
      const { source_id, error } = e.payload;
      cancelPendingPostAdd(source_id);
      await store.refresh();
      const src = store.get().sources.find((s) => s.id === source_id);
      const label = src?.name ?? "Git 来源";
      const summary = summarizeCloneError(error);
      toast(`「${label}」克隆失败：${summary}`, "error", {
        ttl: 12000,
        action: {
          label: "去查看",
          onClick: () => {
            requestFocusSource(source_id);
            if (!location.hash.startsWith("#/library")) {
              setRoute("library");
            }
          },
        },
      });
    },
  );

  // Auto-sync completed (either from the initial add-local scan, or from the
  // filesystem watcher detecting a change). Refresh the store and toast the
  // result so the user knows skills were linked without a manual click.
  await listen<{ source_id: string; installed: number; failed: string[] }>(
    "skill-dock://auto-synced",
    async (e) => {
      await store.refresh();
      const { installed, failed } = e.payload;
      if (installed > 0 || failed.length > 0) {
        toast(
          failed.length
            ? `自动同步：${installed} 成功，${failed.length} 失败`
            : `已自动同步 ${installed} 个 skill`,
          failed.length ? "error" : "success",
        );
      }
    },
  );

  // Background rescan-all completed
  await listen<unknown>("skill-dock://rescan-all-done", async () => {
    await store.refresh();
    toast("扫描完成", "info");
  });

  // Background scan-all completed
  await listen<unknown>("skill-dock://scan-all-done", async () => {
    await store.refresh();
  });

  // CLI 通过控制 socket 改完了状态（install/uninstall）。GUI 内存里的状态
  // 已经是新的，界面只需要重新拉一次快照重绘。
  await listen<unknown>("skill-dock://state-changed", async () => {
    await store.refresh();
  });

  const statePath = document.getElementById("state-path")!;
  const snap = store.get();
  statePath.textContent = tildePath(snap.state_path);
  statePath.title = snap.state_path;

  store.subscribe(refreshNavCounts);
  store.subscribe(() => {
    const sp = document.getElementById("state-path")!;
    sp.textContent = tildePath(store.get().state_path);
  });
  refreshNavCounts();

  paintIcons(); // icons in rail + banner
  setRoute(readRoute());
}

// 未捕获的前端异常直接以 toast 浮出，避免"页面空白但毫无线索"。
window.addEventListener("error", (e) => {
  console.error(e.error ?? e.message);
  toast(`前端错误：${e.message}`, "error");
});
window.addEventListener("unhandledrejection", (e) => {
  console.error(e.reason);
  toast(`前端错误：${e.reason}`, "error");
});

boot();
