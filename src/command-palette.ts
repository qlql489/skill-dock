// Global command palette (⌘K / Ctrl+K): jump between views, trigger quick actions,
// or search skills across the library and jump straight to details.

import { api } from "./api";
import { openAddPicker } from "./add-picker";
import { paintIcons } from "./icon";
import { openModal, type ModalHandle } from "./modal";
import { confirmRouteLeave } from "./nav-guard";
import { sourceById, store, tildePath } from "./store";
import { toast } from "./toast";
import { openSkillDetail } from "./views/skill";

interface PaletteItem {
  group: string;
  title: string;
  subtitle?: string;
  icon: string;
  shortcut?: string;
  keywords?: string;
  run: () => void | Promise<void>;
}

let activeHandle: ModalHandle | null = null;

export function isCommandPaletteOpen(): boolean {
  return activeHandle !== null;
}

export function openCommandPalette(): void {
  if (activeHandle) {
    activeHandle.close();
    return;
  }

  const isMac = /mac/i.test(navigator.platform || navigator.userAgent);
  const mod = isMac ? "⌘" : "Ctrl+";

  const body = document.createElement("div");
  body.className = "cmdp";
  body.innerHTML = `
    <div class="cmdp__head">
      <span class="cmdp__searchicon" data-icon="search" data-size="15"></span>
      <input class="cmdp__input" type="text" data-autofocus placeholder="搜索技能、切换页面或执行操作…" />
      <kbd class="cmdp__esc">Esc</kbd>
    </div>
    <div class="cmdp__list" role="listbox" data-list></div>
    <div class="cmdp__foot">
      <span>↑↓ 选择</span>
      <span>↵ 打开</span>
      <span>Esc 关闭</span>
    </div>
  `;

  const input = body.querySelector<HTMLInputElement>(".cmdp__input")!;
  const listEl = body.querySelector<HTMLElement>("[data-list]")!;

  const navItems: PaletteItem[] = [
    { group: "页面", title: "中央技能库", subtitle: "管理全部技能与来源", icon: "library", keywords: "library skills", run: () => { location.hash = "#/library"; } },
    { group: "页面", title: "本机skill管理", subtitle: "扫描本机 Agent 目录并纳入管理", icon: "search", keywords: "discover local", run: () => { location.hash = "#/discover"; } },
    { group: "页面", title: "项目skill管理", subtitle: "管理代码仓库项目级 skills", icon: "folder", keywords: "projects repo", run: () => { location.hash = "#/projects"; } },
    { group: "页面", title: "市场", subtitle: "从 skills.sh / SkillHub / ClawHub 安装", icon: "sparkles", keywords: "market store", run: () => { location.hash = "#/market"; } },
    { group: "页面", title: "agents", subtitle: "启用、排序与配置目标 Agent", icon: "target", keywords: "agents targets", run: () => { location.hash = "#/targets"; } },
    { group: "页面", title: "待办", subtitle: "失效链接、远端更新与未安装清单", icon: "check", keywords: "pending todo", run: () => { location.hash = "#/pending"; } },
    { group: "页面", title: "设置", subtitle: "主题色、网络代理、仓库目录与更新", icon: "settings", shortcut: `${mod},`, keywords: "settings preferences", run: () => { location.hash = "#/settings/general"; } },
  ];

  const actionItems: PaletteItem[] = [
    { group: "操作", title: "添加来源 / 导入技能", subtitle: "本地文件夹、Git 仓库或 .zip/.skill 压缩包", icon: "add", shortcut: `${mod}N`, keywords: "add source import zip git", run: () => openAddPicker() },
    {
      group: "操作",
      title: "重新扫描全部来源",
      subtitle: "刷新中央技能库里的全部本地与 Git 来源",
      icon: "refresh",
      keywords: "rescan refresh all",
      run: async () => {
        try {
          await api.rescanAll();
          toast("已启动全量扫描", "info");
        } catch (err) {
          toast(`扫描失败：${err}`, "error");
        }
      },
    },
  ];

  const snap = store.get();
  const skillItems: PaletteItem[] = [...snap.skills]
    .sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()))
    .map((skill) => {
      const srcName = sourceById(skill.source_id)?.name ?? "";
      return {
        group: "技能",
        title: skill.name,
        subtitle: srcName ? `${srcName} · ${tildePath(skill.absolute_path)}` : tildePath(skill.absolute_path),
        icon: "package",
        keywords: `${skill.description ?? ""} ${skill.relative_path ?? ""} ${srcName}`,
        run: () => openSkillDetail(skill.id),
      };
    });

  let flatVisible: PaletteItem[] = [];
  let activeIndex = 0;

  function filterItems(query: string): PaletteItem[] {
    const q = query.trim().toLowerCase();
    const match = (item: PaletteItem) =>
      !q ||
      item.title.toLowerCase().includes(q) ||
      (item.subtitle?.toLowerCase().includes(q) ?? false) ||
      (item.keywords?.toLowerCase().includes(q) ?? false);

    const matchedNav = navItems.filter(match);
    const matchedAct = actionItems.filter(match);
    const matchedSkills = skillItems.filter(match).slice(0, 24);
    return q ? [...matchedSkills, ...matchedNav, ...matchedAct] : [...matchedNav, ...matchedAct, ...matchedSkills.slice(0, 12)];
  }

  function syncActive() {
    const rows = Array.from(listEl.querySelectorAll<HTMLButtonElement>(".cmdp__row"));
    rows.forEach((row, idx) => {
      const on = idx === activeIndex;
      row.classList.toggle("is-active", on);
      row.setAttribute("aria-selected", String(on));
    });
    if (activeIndex >= 0 && rows[activeIndex]) {
      rows[activeIndex].scrollIntoView({ block: "nearest" });
    }
  }

  async function executeItem(item: PaletteItem) {
    if (!(await confirmRouteLeave())) return;
    activeHandle?.close();
    await item.run();
  }

  function paintList() {
    flatVisible = filterItems(input.value);
    activeIndex = flatVisible.length > 0 ? 0 : -1;
    listEl.innerHTML = "";
    if (flatVisible.length === 0) {
      listEl.innerHTML = `<div class="cmdp__empty">没有匹配的结果</div>`;
      return;
    }
    let lastGroup = "";
    flatVisible.forEach((item, idx) => {
      if (item.group !== lastGroup) {
        lastGroup = item.group;
        const g = document.createElement("div");
        g.className = "cmdp__group";
        g.textContent = lastGroup;
        listEl.append(g);
      }
      const row = document.createElement("button");
      row.type = "button";
      row.className = `cmdp__row${idx === activeIndex ? " is-active" : ""}`;
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", String(idx === activeIndex));

      const iconEl = document.createElement("span");
      iconEl.className = "cmdp__row-icon";
      iconEl.setAttribute("data-icon", item.icon);
      iconEl.setAttribute("data-size", "15");

      const main = document.createElement("span");
      main.className = "cmdp__row-main";
      const titleEl = document.createElement("span");
      titleEl.className = "cmdp__row-title";
      titleEl.textContent = item.title;
      main.append(titleEl);
      if (item.subtitle) {
        const subEl = document.createElement("span");
        subEl.className = "cmdp__row-sub";
        subEl.textContent = item.subtitle;
        main.append(subEl);
      }

      row.append(iconEl, main);
      if (item.shortcut) {
        const kbd = document.createElement("kbd");
        kbd.className = "cmdp__kbd";
        kbd.textContent = item.shortcut;
        row.append(kbd);
      }
      row.addEventListener("mouseenter", () => {
        activeIndex = idx;
        syncActive();
      });
      row.addEventListener("click", () => {
        void executeItem(item);
      });
      listEl.append(row);
    });
    paintIcons(listEl);
  }

  input.addEventListener("input", paintList);
  body.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") {
      if (flatVisible.length === 0) return;
      e.preventDefault();
      activeIndex = (activeIndex + 1) % flatVisible.length;
      syncActive();
    } else if (e.key === "ArrowUp") {
      if (flatVisible.length === 0) return;
      e.preventDefault();
      activeIndex = (activeIndex - 1 + flatVisible.length) % flatVisible.length;
      syncActive();
    } else if (e.key === "Enter") {
      if (activeIndex >= 0 && flatVisible[activeIndex]) {
        e.preventDefault();
        void executeItem(flatVisible[activeIndex]);
      }
    }
  });

  paintIcons(body);
  paintList();

  activeHandle = openModal({
    title: "快速搜索与跳转",
    hideHeader: true,
    className: "modal--cmdp",
    width: 560,
    body,
    onClose: () => {
      activeHandle = null;
    },
  });
}
