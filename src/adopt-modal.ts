// 纳入管理弹窗 —— 「本机skill管理」与 Agent 技能列表共用的收编入口：
// 选择复制目的地（默认中央仓库 / 任一本地来源），复制后把现有软链原地
// 改指向新副本，完成迁移（过程不断链）。支持单个与批量收编。

import { api } from "./api";
import { store, sourceById, isHealthy, tildePath } from "./store";
import { paintIcons } from "./icon";
import { toast } from "./toast";
import { escapeHtml } from "./views/library";
import { openModal } from "./modal";
import { bindButtonKeys } from "./dom";
import { getVaultPath } from "./prefs";
import type { MigrateSkillResult, Skill } from "./types";

export interface AdoptCandidate {
  name: string;
  realPath: string;
}

type Dest = { id: string | null; title: string; desc: string };

function normalizePath(p: string): string {
  return p.trim().replace(/[\\/]+$/, "");
}

/** 构造去重后的目的地列表：若中央仓库已注册为本地来源，合并为首项不重复出现。 */
function buildDestOptions(): Dest[] {
  const localSources = store.get().sources.filter((s) => s.kind === "local");
  const vaultPath = getVaultPath();
  const vaultNorm = normalizePath(vaultPath);
  const existingVault = localSources.find((s) => normalizePath(s.location) === vaultNorm);
  const otherLocals = localSources.filter((s) => normalizePath(s.location) !== vaultNorm);

  return [
    existingVault
      ? {
          id: existingVault.id,
          title: `${existingVault.name}（默认）`,
          desc: tildePath(existingVault.location),
        }
      : {
          id: null,
          title: "中央仓库（默认）",
          desc: `${tildePath(vaultPath)} —— 未注册来源时会自动注册`,
        },
    ...otherLocals.map((s) => ({
      id: s.id,
      title: s.name,
      desc: tildePath(s.location),
    })),
  ];
}

function mountDestRadios(host: Element, dests: Dest[], onChange: (id: string | null) => void): void {
  host.setAttribute("role", "radiogroup");
  const rows: HTMLElement[] = [];
  for (const d of dests) {
    const row = document.createElement("div");
    row.className = "ip-row dest-row";
    row.setAttribute("role", "radio");
    row.setAttribute("aria-checked", "false");
    row.tabIndex = 0;
    bindButtonKeys(row);
    row.innerHTML = `
      <span class="dest-radio" data-checked="false"></span>
      <div class="ip-row__main">
        <div class="ip-row__name">${escapeHtml(d.title)}</div>
        <div class="ip-row__path">${escapeHtml(d.desc)}</div>
      </div>
    `;
    row.addEventListener("click", () => {
      onChange(d.id);
      rows.forEach((r) => {
        const on = r === row;
        r.setAttribute("data-checked", on ? "true" : "false");
        r.setAttribute("aria-checked", on ? "true" : "false");
      });
    });
    rows.push(row);
    host.append(row);
  }
  rows[0]?.click();
}

/** 打开单个收编弹窗。realPath = 技能的真实目录；onDone = 收编成功后的刷新回调。 */
export function openAdoptModal(name: string, realPath: string, onDone: () => void | Promise<void>): void {
  const dests = buildDestOptions();
  let chosen: string | null = dests[0]?.id ?? null;

  const body = document.createElement("div");
  body.innerHTML = `
    <p class="field__hint" style="margin-bottom:12px">
      将 <b style="color:var(--ink)">${escapeHtml(name)}</b> 复制到目的地，
      并把它在所有落点上的软链改指向新副本（迁移过程不断链）。
    </p>
    <div class="col" style="gap:8px" data-dest-list></div>
  `;
  mountDestRadios(body.querySelector("[data-dest-list]")!, dests, (id) => {
    chosen = id;
  });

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
    modal.setBusy(true);
    try {
      const r = await api.adoptLocalSkill(realPath, chosen);
      await store.refresh();
      modal.setBusy(false);
      modal.close();
      toast(
        `已纳入管理至 ${tildePath(r.new_path)}${r.repointed ? `，改指 ${r.repointed} 个软链` : ""}${r.moved_original ? `，迁移 ${r.moved_original} 个原目录` : ""}`,
        "success",
      );
      await onDone();
    } catch (err) {
      modal.setBusy(false);
      toast(`纳入管理失败：${err}`, "error");
      btn.disabled = false;
      btn.innerHTML = `<span data-icon="upload" data-size="13"></span>纳入管理`;
      paintIcons(btn);
    }
  });
}

/** 打开批量收编弹窗。去重后若仅 1 项则复用单条弹窗。 */
export function openBatchAdoptModal(
  items: AdoptCandidate[],
  onDone: () => void | Promise<void>,
): void {
  const unique: AdoptCandidate[] = [];
  const seen = new Set<string>();
  for (const it of items) {
    const key = it.realPath.trim();
    if (!key || seen.has(key)) continue;
    seen.add(key);
    unique.push({ name: it.name, realPath: key });
  }
  if (unique.length === 0) return;
  if (unique.length === 1) {
    openAdoptModal(unique[0].name, unique[0].realPath, onDone);
    return;
  }

  const dests = buildDestOptions();
  let chosen: string | null = dests[0]?.id ?? null;

  const chips = unique
    .map(
      (it) =>
        `<span class="adopt-batch-chip" title="${escapeHtml(tildePath(it.realPath))}">${escapeHtml(it.name)}</span>`,
    )
    .join("");

  const body = document.createElement("div");
  body.innerHTML = `
    <p class="field__hint" style="margin-bottom:10px">
      将以下 <b style="color:var(--ink)">${unique.length}</b> 个 skill 复制到所选目的地，
      并把它们在所有落点上的软链改指向新副本（迁移过程不断链）。
    </p>
    <div class="adopt-batch-list" aria-label="待纳入管理的 skill">${chips}</div>
    <div class="col" style="gap:8px" data-dest-list></div>
  `;
  mountDestRadios(body.querySelector("[data-dest-list]")!, dests, (id) => {
    chosen = id;
  });

  const footer = document.createElement("div");
  footer.style.cssText = "display:flex;gap:8px;justify-content:flex-end;width:100%";
  footer.innerHTML = `
    <button class="btn btn--ghost" data-act="cancel">取消</button>
    <button class="btn btn--primary" data-act="go" title="批量复制到所选技能库，并接管后续安装、更新与同步管理"><span data-icon="upload" data-size="13"></span>纳入管理 (${unique.length})</button>
  `;
  const modal = openModal({
    title: `批量纳入管理（${unique.length} 个 Skill）`,
    body,
    footer,
    width: 560,
  });
  paintIcons(footer);
  footer.querySelector("[data-act='cancel']")!.addEventListener("click", () => modal.close());

  footer.querySelector("[data-act='go']")!.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    btn.disabled = true;
    btn.textContent = `迁移中 (0/${unique.length})…`;
    modal.setBusy(true);
    try {
      btn.textContent = `正在纳入 ${unique.length} 个 skill…`;
      const r = await api.adoptLocalSkills(
        unique.map((it) => it.realPath),
        chosen,
      );
      await store.refresh();
      modal.setBusy(false);
      modal.close();
      const firstErr = r.items.find((x) => !x.ok)?.error;
      if (r.failed === 0) {
        toast(
          `已将 ${r.succeeded} 个 skill 纳入管理${r.repointed ? `，改指 ${r.repointed} 个软链` : ""}${r.moved_original ? `，迁移 ${r.moved_original} 个原目录` : ""}`,
          "success",
        );
      } else if (r.succeeded > 0) {
        toast(
          `已纳入 ${r.succeeded} 个，${r.failed} 个失败${firstErr ? `（${firstErr}）` : ""}`,
          "error",
        );
      } else {
        toast(`纳入管理失败：${firstErr ?? "未知错误"}`, "error");
      }
      await onDone();
    } catch (err) {
      modal.setBusy(false);
      toast(`批量纳入管理失败：${err}`, "error");
      btn.disabled = false;
      btn.innerHTML = `<span data-icon="upload" data-size="13"></span>纳入管理 (${unique.length})`;
      paintIcons(btn);
    }
  });
}

// ---------------------------------------------------------------------------
// 本地仓库间迁移：把已纳管本地来源中的 skill 移动到另一个本地来源，
// 同步改指所有关联软链（Agent 目录 + 已登记项目目录）并更新台账/组合/偏好。
// ---------------------------------------------------------------------------

/** 判断某个库内 skill 是否支持迁移到其他本地仓库。
 *  仅本地来源的非根目录、非软链 skill 支持迁移。 */
export function canMigrateSkill(skill: Pick<Skill, "source_id" | "relative_path" | "is_symlink">): boolean {
  const src = sourceById(skill.source_id);
  if (!src || src.kind !== "local") return false;
  if (skill.is_symlink) return false;
  const rel = String(skill.relative_path ?? "").trim();
  return rel.length > 0 && rel !== ".";
}

/** 迁移后同步替换前端 localStorage 中的 skill id（自定义排序 + 启停记忆）。 */
function rewriteSkillLocalPrefs(oldId: string, newId: string): void {
  try {
    const rawOrder = localStorage.getItem("skill-dock:custom-skill-order");
    if (rawOrder) {
      const parsed = JSON.parse(rawOrder);
      if (Array.isArray(parsed) && parsed.includes(oldId)) {
        const seen = new Set<string>();
        const next: string[] = [];
        for (const id of parsed) {
          if (typeof id !== "string") continue;
          const mapped = id === oldId ? newId : id;
          if (!seen.has(mapped)) {
            seen.add(mapped);
            next.push(mapped);
          }
        }
        localStorage.setItem("skill-dock:custom-skill-order", JSON.stringify(next));
      }
    }
  } catch { /* ignore */ }
  try {
    const rawMem = localStorage.getItem("skill-dock:toggle-memory");
    if (rawMem) {
      const mem = JSON.parse(rawMem);
      if (mem && typeof mem === "object" && Object.prototype.hasOwnProperty.call(mem, oldId)) {
        mem[newId] = mem[oldId];
        delete mem[oldId];
        localStorage.setItem("skill-dock:toggle-memory", JSON.stringify(mem));
      }
    }
  } catch { /* ignore */ }
}

/** 构造可迁入的目标本地仓库列表（排除当前所在来源及其同路径别名）。 */
function buildMigrateDestOptions(currentSourceId: string): Dest[] {
  const sources = store.get().sources;
  const current = sources.find((s) => s.id === currentSourceId);
  const currentNorm = current ? normalizePath(current.location) : "";
  const localSources = sources.filter(
    (s) =>
      s.kind === "local" &&
      s.id !== currentSourceId &&
      normalizePath(s.location) !== currentNorm,
  );
  const vaultPath = getVaultPath();
  const vaultNorm = normalizePath(vaultPath);
  const currentIsVault = currentNorm !== "" && currentNorm === vaultNorm;
  const existingVault = localSources.find((s) => normalizePath(s.location) === vaultNorm);
  const otherLocals = localSources.filter((s) => normalizePath(s.location) !== vaultNorm);

  const out: Dest[] = [];
  if (!currentIsVault) {
    out.push(
      existingVault
        ? {
            id: existingVault.id,
            title: `${existingVault.name}（中央仓库）`,
            desc: tildePath(existingVault.location),
          }
        : {
            id: null,
            title: "中央仓库",
            desc: `${tildePath(vaultPath)} —— 未注册来源时会自动注册`,
          },
    );
  }
  for (const s of otherLocals) {
    out.push({
      id: s.id,
      title: s.name,
      desc: tildePath(s.location),
    });
  }
  return out;
}

/** 打开单个本地 skill 的迁移弹窗。 */
export function openMigrateSkillModal(
  skill: Skill,
  onDone?: (res: MigrateSkillResult) => void | Promise<void>,
): void {
  const snap = store.get();
  const curSrc = snap.sources.find((s) => s.id === skill.source_id);
  const dests = buildMigrateDestOptions(skill.source_id);
  const linkCount = snap.installations.filter(
    (i) => i.skill_id === skill.id && isHealthy(i),
  ).length;
  let chosen: string | null = dests[0]?.id ?? null;

  const body = document.createElement("div");
  if (dests.length === 0) {
    body.innerHTML = `
      <p class="field__hint" style="margin:0;line-height:1.6">
        当前没有其他可用的本地仓库。请先点击左侧「+ 添加skills」添加一个本地文件夹来源，再执行迁移。
      </p>
    `;
  } else {
    body.innerHTML = `
      <p class="field__hint" style="margin-bottom:12px;line-height:1.6">
        将 <b style="color:var(--ink)">${escapeHtml(skill.name)}</b> 从
        <b style="color:var(--ink)">${escapeHtml(curSrc?.name ?? "当前仓库")}</b> 迁移到所选本地仓库，
        同步改指全部关联软链${linkCount > 0 ? `（当前已装 ${linkCount} 个 Agent，含外部与项目软链）` : "（含所有 Agent 与项目目录软链）"}，
        并自动更新组合引用；原目录会移入废纸篓。目标仓库存在同名目录时将阻止迁移。
      </p>
      <div class="col" style="gap:8px" data-dest-list></div>
    `;
    mountDestRadios(body.querySelector("[data-dest-list]")!, dests, (id) => {
      chosen = id;
    });
  }

  const footer = document.createElement("div");
  footer.style.cssText = "display:flex;gap:8px;justify-content:flex-end;width:100%";
  footer.innerHTML = `
    <button class="btn btn--ghost" data-act="cancel">取消</button>
    <button class="btn btn--primary" data-act="go"${dests.length === 0 ? " disabled" : ""} title="移动到目标本地仓库并改指关联软链"><span data-icon="migrate" data-size="13"></span>开始迁移</button>
  `;
  const modal = openModal({ title: `迁移「${skill.name}」`, body, footer, width: 560 });
  paintIcons(footer);
  footer.querySelector("[data-act='cancel']")!.addEventListener("click", () => modal.close());

  footer.querySelector("[data-act='go']")!.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    if (btn.disabled) return;
    btn.disabled = true;
    btn.textContent = "迁移中…";
    modal.setBusy(true);
    try {
      const r = await api.migrateLocalSkill(skill.id, chosen);
      rewriteSkillLocalPrefs(r.old_skill_id, r.new_skill_id);
      await store.refresh();
      modal.setBusy(false);
      modal.close();
      toast(
        `已迁移「${skill.name}」至 ${tildePath(r.new_path)}${r.repointed ? `，同步改指 ${r.repointed} 个软链` : ""}`,
        "success",
      );
      await onDone?.(r);
    } catch (err) {
      modal.setBusy(false);
      toast(`迁移失败：${err}`, "error");
      btn.disabled = false;
      btn.innerHTML = `<span data-icon="migrate" data-size="13"></span>开始迁移`;
      paintIcons(btn);
    }
  });
}
