// 首启引导：告诉用户 SkillDock 自带一个「怎么用 CLI」的 skill，并可选地
// 直接装到已启用的 Agents。只提示一次（点「暂不」也算提示过），之后可在
// 设置页随时重新写入 / 安装。

import { api } from "./api";
import { store } from "./store";
import { openModal } from "./modal";
import { toast } from "./toast";
import { installationTargets } from "./targets-links";
import { agentIconMarkup, paintAgentIcons } from "./agent-icons";
import { escapeHtml } from "./views/library";
import { getAddDefaultInstallTargets } from "./prefs";
import type { AgentTarget } from "./types";

const SKILL_NAME = "skilldock";

function existingBuiltinSkill() {
  return store.get().skills.find((s) => s.name === SKILL_NAME);
}

/** 已经装进任何 Agent 了吗？（入库是启动时自动做的，所以只问安装） */
function installedAnywhere(): boolean {
  const skill = existingBuiltinSkill();
  if (!skill) return false;
  return store.get().installations.some((i) => i.skill_id === skill.id);
}

/** 启动时调用：没提示过、也还没装进任何 Agent，才弹一次。 */
export async function maybePromptBuiltinSkill(): Promise<boolean> {
  let prompted = true;
  try {
    prompted = await api.getSkilldockSkillPrompted();
  } catch {
    return false; // 旧后端：不打扰
  }
  if (prompted) return false;
  if (installedAnywhere()) return false;
  // 先落标记：用户点「暂不」、按 Esc 甚至直接关窗口都只提示这一次。
  void api.setSkilldockSkillPrompted(true).catch(() => {});
  openBuiltinSkillModal();
  return true;
}

/** 设置页「重新写入」入口：写盘 + 可选安装，不弹首次引导。 */
export async function reinstallBuiltinSkill(): Promise<void> {
  try {
    const outcome = await api.installBuiltinSkill();
    await store.refresh();
    const hint =
      outcome.status === "skipped-modified"
        ? "检测到你改过 SKILL.md，未覆盖"
        : outcome.status === "foreign"
          ? "中央仓库里已有同名 skill，未覆盖"
          : `已${outcome.status === "up-to-date" ? "是最新版本" : "更新"}`;
    toast(`skilldock 指令说明：${hint}`, outcome.status === "foreign" ? "error" : "success");
  } catch (error) {
    toast(`写入失败：${error}`, "error");
  }
}

function openBuiltinSkillModal(): void {
  const snap = store.get();
  const targets = installationTargets(snap);
  const precheck = getAddDefaultInstallTargets();

  const body = document.createElement("div");
  body.style.cssText = "display:flex;flex-direction:column;gap:16px";
  body.innerHTML = `
    <p style="margin:0;font-size:13px;line-height:1.7;color:var(--ink-soft)">
      装上这份 skill，你的 Agent 就能直接帮你操作 SkillDock，不用你在窗口里一个个点。
      装了它的 Agent（Claude Code、Codex、Cursor…）可以帮你：
    </p>
    <ul style="margin:-8px 0 0;padding-left:20px;font-size:12.5px;line-height:1.9;color:var(--ink-soft)">
      <li>看看技能库里有哪些 skill、分别是干什么的</li>
      <li>把某个 skill 装到你指定的 Agent</li>
      <li>查一个 skill 现在装到了哪些 Agent、链接指向哪里</li>
      <li>从某个 Agent 里卸载（只删链接，不动技能库里的原文件）</li>
      <li>检查 App 和各 Agent 目录的状态是否正常</li>
    </ul>
    <div style="font-size:12.5px;color:var(--ink-mute);padding:10px 12px;background:var(--bg-elev);border-radius:8px;line-height:1.6">
      只入中央仓库不会改动任何 Agent；勾选并安装后，才会把这份说明装进对应 Agent 的技能目录。
    </div>
    <div style="display:flex;align-items:center;margin-bottom:-6px">
      <div style="font-size:13px;font-weight:600;color:var(--ink)">安装到哪些 Agent</div>
      <span style="flex:1"></span>
      <button class="btn btn--ghost btn--sm" data-act="all">全选</button>
      <button class="btn btn--ghost btn--sm" data-act="none">清空</button>
    </div>
    <div class="col" style="gap:6px" data-target-list></div>
  `;
  const list = body.querySelector<HTMLElement>("[data-target-list]")!;
  if (targets.length === 0) {
    list.innerHTML = `<div style="font-size:12px;color:var(--ink-mute);padding:4px 0">还没有启用的 Agent——可以先只入库，之后到 Agents 页启用再装。</div>`;
  } else {
    for (const t of targets) {
      const row = document.createElement("label");
      row.style.cssText = "display:flex;align-items:center;gap:12px;padding:10px 12px;border:1px solid var(--border);background:var(--bg);cursor:pointer";
      row.innerHTML = `
        <input type="checkbox" data-tid="${t.id}" ${precheck ? "checked" : ""} style="accent-color:var(--accent)" />
        ${agentIconMarkup(t.id, t.name, "agent-icon--row")}
        <div style="flex:1;min-width:0">
          <div style="font-family:var(--font-display);color:var(--ink);font-size:15px">${escapeHtml(t.name)}</div>
          <div style="font-family:var(--font-mono);font-size:12px;color:var(--ink-mute);letter-spacing:0.04em">${escapeHtml(t.skills_dir)}</div>
        </div>
      `;
      list.append(row);
    }
    paintAgentIcons(list);
  }
  const boxes = () => Array.from(list.querySelectorAll<HTMLInputElement>("input[data-tid]"));
  body.querySelector("[data-act='all']")?.addEventListener("click", () => boxes().forEach((b) => (b.checked = true)));
  body.querySelector("[data-act='none']")?.addEventListener("click", () => boxes().forEach((b) => (b.checked = false)));

  const footer = document.createElement("div");
  footer.style.cssText = "display:flex;gap:8px;justify-content:flex-end;width:100%";
  footer.innerHTML = `
    <button class="btn btn--ghost" data-act="later">暂不</button>
    <button class="btn btn--ghost" data-act="vault-only">只入中央仓库</button>
    <button class="btn btn--primary" data-act="install" ${targets.length === 0 ? "disabled" : ""}>写入并安装</button>
  `;

  const modal = openModal({
    title: "让 Agent 用上 SkillDock",
    body,
    footer,
    width: 560,
  });

  footer.querySelector("[data-act='later']")!.addEventListener("click", () => modal.close());

  const run = async (chosen: AgentTarget[] | null): Promise<void> => {
    footer.querySelectorAll("button").forEach((b) => ((b as HTMLButtonElement).disabled = true));
    try {
      const outcome = await api.installBuiltinSkill();
      await store.refresh();
      if (outcome.status === "foreign") {
        toast("中央仓库里已有同名 skill，未覆盖；请改名后重试", "error");
        modal.close();
        return;
      }
      if (!chosen || chosen.length === 0) {
        toast("已写入中央仓库，可在库页手动安装", "success");
        modal.close();
        return;
      }
      const skill = existingBuiltinSkill();
      if (!skill) {
        toast("已写入，但索引尚未刷新——请到库页手动安装一次", "info");
        modal.close();
        return;
      }
      const failed: string[] = [];
      for (const t of chosen) {
        try {
          await api.installSkill(skill.id, t.id, "fail");
        } catch {
          failed.push(t.name);
        }
      }
      await store.refresh();
      const ok = chosen.length - failed.length;
      if (failed.length === 0) toast(`已安装到 ${ok} 个 Agent`, "success");
      else toast(`已安装 ${ok} 个，失败：${failed.join("、")}`, "error");
      modal.close();
    } catch (error) {
      toast(`写入失败：${error}`, "error");
      footer.querySelectorAll("button").forEach((b) => ((b as HTMLButtonElement).disabled = false));
    }
  };

  footer.querySelector("[data-act='vault-only']")!.addEventListener("click", () => void run(null));
  footer.querySelector("[data-act='install']")!.addEventListener("click", () => {
    const picked = boxes()
      .filter((b) => b.checked)
      .map((b) => targets.find((t) => t.id === b.dataset.tid))
      .filter((t): t is AgentTarget => !!t);
    void run(picked);
  });
}
