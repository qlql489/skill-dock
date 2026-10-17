// 纳入管理弹窗 —— 「本机skill管理」与 Agent 技能列表共用的收编入口：
// 选择复制目的地（默认中央仓库 / 任一本地来源），复制后把现有软链原地
// 改指向新副本，完成迁移（过程不断链）。

import { api } from "./api";
import { store, tildePath } from "./store";
import { paintIcons } from "./icon";
import { toast } from "./toast";
import { escapeHtml } from "./views/library";
import { openModal } from "./modal";
import { getVaultPath } from "./prefs";

/** 打开收编弹窗。realPath = 技能的真实目录；onDone = 收编成功后的刷新回调。 */
export function openAdoptModal(name: string, realPath: string, onDone: () => void | Promise<void>): void {
  const localSources = store.get().sources.filter((s) => s.kind === "local");

  const body = document.createElement("div");
  body.innerHTML = `
    <p class="field__hint" style="margin-bottom:12px">
      将 <b style="color:var(--ink)">${escapeHtml(name)}</b> 复制到目的地，
      并把它在所有落点上的软链改指向新副本（迁移过程不断链）。
    </p>
    <div class="col" style="gap:8px" data-dest-list></div>
  `;
  const destList = body.querySelector("[data-dest-list]")!;

  type Dest = { id: string | null; title: string; desc: string };
  const dests: Dest[] = [
    { id: null, title: "中央仓库（默认）", desc: `${tildePath(getVaultPath())} —— 未注册来源时会自动注册` },
    ...localSources.map((s) => ({
      id: s.id,
      title: s.name,
      desc: tildePath(s.location),
    })),
  ];
  let chosen: string | null = null; // null = 中央仓库
  const rows: HTMLElement[] = [];
  for (const d of dests) {
    const row = document.createElement("div");
    row.className = "ip-row dest-row";
    row.innerHTML = `
      <span class="dest-radio" data-checked="false"></span>
      <div class="ip-row__main">
        <div class="ip-row__name">${escapeHtml(d.title)}</div>
        <div class="ip-row__path">${escapeHtml(d.desc)}</div>
      </div>
    `;
    row.addEventListener("click", () => {
      chosen = d.id;
      rows.forEach((r) => r.setAttribute("data-checked", r === row ? "true" : "false"));
    });
    rows.push(row);
    destList.append(row);
  }
  // 默认选中中央仓库
  rows[0]?.click();

  const footer = document.createElement("div");
  footer.style.cssText = "display:flex;gap:8px;justify-content:flex-end;width:100%";
  footer.innerHTML = `
    <button class="btn btn--ghost" data-act="cancel">取消</button>
    <button class="btn btn--primary" data-act="go" title="复制到所选技能库，并接管后续安装、更新与同步管理"><span data-icon="upload" data-size="13"></span>纳入管理</button>
  `;
  const modal = openModal({ title: `纳入管理「${name}」`, body, footer, width: 560 });
  paintIcons(footer);
  footer.querySelector("[data-act='cancel']")!.addEventListener("click", () => modal.close());

  footer.querySelector("[data-act='go']")!.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    btn.disabled = true;
    btn.textContent = "迁移中…";
    try {
      const r = await api.adoptLocalSkill(realPath, chosen);
      await store.refresh();
      modal.close();
      toast(
        `已纳入管理至 ${tildePath(r.new_path)}${r.repointed ? `，改指 ${r.repointed} 个软链` : ""}${r.moved_original ? `，迁移 ${r.moved_original} 个原目录` : ""}`,
        "success",
      );
      await onDone();
    } catch (err) {
      toast(`纳入管理失败：${err}`, "error");
      btn.disabled = false;
      btn.innerHTML = `<span data-icon="upload" data-size="13"></span>纳入管理`;
      paintIcons(btn);
    }
  });
}
