// 跨机状态导出与导入向导（状态不进 Git，纯 Skill 文件走 Git）。
//
// 1. 导出弹窗：展示当前管理中的来源、技能、Agent 与安装关系，提醒未绑定 Git 的本地源，导出纯逻辑 JSON 快照。
// 2. 导入向导：
//    步骤 1 — 检测本机所有 Agent 及状态，逐项确认是否为本机已有 Agent 地址（沿用/改路径/映射/跳过）
//    步骤 2 — 确认各来源还原策略（中央仓库同步 Git / 本地源克隆或绑定目录 / 第三方 Git 源克隆）
//    步骤 3 — 执行导入并展示对账报告（成功/已存在/跳过/冲突明细）

import { api } from "./api";
import { paintIcons } from "./icon";
import { openModal } from "./modal";
import { store, tildePath } from "./store";
import { toast } from "./toast";
import type {
  ExportFileSummary,
  ImportExecutionReport,
  ImportPlan,
  ImportSourceDecision,
  ImportSourcePlan,
  ImportTargetDecision,
  ImportTargetPlan,
  StateExportSnapshot,
} from "./types";

function esc(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function roleLabel(role: string): string {
  if (role === "vault") return "中央仓库";
  if (role === "github") return "第三方 Git";
  return "本地仓库";
}

function matchStatusMeta(status: string): { label: string; style: string } {
  switch (status) {
    case "matched_existing":
      return {
        label: "已匹配已有地址",
        style: "background:rgba(22,163,74,.12);color:#15803d",
      };
    case "path_mismatch":
      return {
        label: "路径与本机不一致",
        style: "background:rgba(217,119,6,.14);color:#b45309",
      };
    case "not_detected":
      return {
        label: "本机未检测到",
        style: "background:var(--surface-2);color:var(--ink-mute)",
      };
    default:
      return {
        label: "自定义 Agent",
        style: "background:rgba(59,130,246,.12);color:#2563eb",
      };
  }
}

/** 打开「导出 SkillDock 状态」弹窗。 */
export function openExportStateModal(): void {
  const body = document.createElement("div");
  body.className = "col";
  body.style.gap = "14px";
  body.innerHTML = `<div style="padding:24px;text-align:center;color:var(--ink-mute);font-size:var(--fs-sm)">正在汇总当前管理状态…</div>`;

  const footer = document.createElement("div");
  footer.style.cssText = "display:flex;gap:8px;justify-content:flex-end;align-items:center;width:100%";
  footer.innerHTML = `<button class="btn btn--ghost" data-act="close" style="white-space:nowrap;flex-shrink:0">关闭</button>`;

  const modal = openModal({
    title: "导出 SkillDock 状态快照",
    body,
    footer,
    width: 660,
  });

  footer.querySelector("[data-act='close']")?.addEventListener("click", () => modal.close());

  const renderDone = (summary: ExportFileSummary) => {
    body.innerHTML = `
      <div style="border:1px solid rgba(22,163,74,.3);background:rgba(22,163,74,.06);border-radius:10px;padding:14px 16px;display:flex;flex-direction:column;gap:8px">
        <strong style="color:#15803d;font-size:14px">状态快照导出成功</strong>
        <code style="font-size:12px;word-break:break-all;color:var(--ink)">${esc(tildePath(summary.file_path))}</code>
        <div style="font-size:12.5px;color:var(--ink-dim)">
          已记录 ${summary.source_count} 个来源 · ${summary.skill_count} 个技能 · ${summary.target_count} 个 Agent · ${summary.installation_count} 条安装关系 · ${summary.group_count} 个组合。
        </div>
      </div>
      ${
        summary.unbound_local_sources.length
          ? `<div style="border:1px solid rgba(217,119,6,.35);background:rgba(217,119,6,.07);border-radius:8px;padding:10px 12px;font-size:12px;color:#b45309;line-height:1.55">
              <strong>提示：</strong>以下本地来源尚未绑定 Git 同步地址，导入到另一台机器时无法自动拉取其中的 Skill 文件：
              <strong>${esc(summary.unbound_local_sources.join("、"))}</strong>。建议先为它们绑定同步 Git 仓库并推送。
            </div>`
          : `<p class="field__hint" style="margin:0">所有来源均已关联 Git 地址。把该 JSON 文件传到另一台机器后，通过「设置 → 导入状态」即可核对 Agent 地址并还原环境。</p>`
      }
    `;
    footer.innerHTML = `
      <button class="btn btn--ghost" data-act="reveal" style="white-space:nowrap;flex-shrink:0"><span data-icon="external" data-size="14"></span>在访达中显示</button>
      <button class="btn btn--primary" data-act="close" style="white-space:nowrap;flex-shrink:0">完成</button>
    `;
    paintIcons(footer);
    footer.querySelector("[data-act='reveal']")?.addEventListener("click", () => {
      void api.revealInFinder(summary.file_path);
    });
    footer.querySelector("[data-act='close']")?.addEventListener("click", () => modal.close());
  };

  const renderPreview = (snap: StateExportSnapshot) => {
    const totalSkills = snap.sources.reduce((acc, s) => acc + s.skills.length, 0);
    const unbound = snap.sources.filter(
      (s) => (s.role === "local" || s.role === "vault") && !s.git_remote,
    );

    body.innerHTML = `
      <p class="field__hint" style="margin:0;line-height:1.6">
        导出纯逻辑 JSON 快照（不包含本机运行缓存），记录各仓库绑定的 Git 地址、纳管的技能、已安装的 Agent 目录与组合配置。<strong>Skill 文件本身请通过各自的 Git 仓库同步。</strong>
      </p>
      <div style="display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:10px">
        <div style="border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:var(--surface-1)">
          <div style="font-size:11.5px;color:var(--ink-mute)">来源仓库</div>
          <div style="font-size:20px;font-weight:700;color:var(--ink);margin-top:2px">${snap.sources.length}</div>
        </div>
        <div style="border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:var(--surface-1)">
          <div style="font-size:11.5px;color:var(--ink-mute)">纳管 Skill</div>
          <div style="font-size:20px;font-weight:700;color:var(--ink);margin-top:2px">${totalSkills}</div>
        </div>
        <div style="border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:var(--surface-1)">
          <div style="font-size:11.5px;color:var(--ink-mute)">涉及 Agent</div>
          <div style="font-size:20px;font-weight:700;color:var(--ink);margin-top:2px">${snap.targets.length}</div>
        </div>
        <div style="border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:var(--surface-1)">
          <div style="font-size:11.5px;color:var(--ink-mute)">安装关系 / 组合</div>
          <div style="font-size:20px;font-weight:700;color:var(--ink);margin-top:2px">${snap.installations.length} <span style="font-size:12px;font-weight:500;color:var(--ink-mute)">/ ${snap.groups.length}</span></div>
        </div>
      </div>

      <div class="col" style="gap:6px">
        <div style="font-size:12.5px;font-weight:600;color:var(--ink)">将导出的来源与 Git 同步地址</div>
        <div style="max-height:220px;overflow:auto;border:1px solid var(--border);border-radius:10px;padding:8px 10px;background:var(--surface-1);display:flex;flex-direction:column;gap:8px">
          ${
            snap.sources.length === 0
              ? `<div style="font-size:12px;color:var(--ink-mute);padding:8px 0">当前没有来源记录。</div>`
              : snap.sources
                  .map(
                    (s) => `
                    <div style="display:flex;align-items:center;justify-content:space-between;gap:12px;padding-bottom:6px;border-bottom:1px solid var(--border)">
                      <div style="min-width:0;flex:1">
                        <div style="display:flex;align-items:center;gap:6px">
                          <strong style="font-size:12.5px;color:var(--ink);overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(s.name)}</strong>
                          <span class="src2-chip" style="white-space:nowrap;flex-shrink:0">${roleLabel(s.role)}</span>
                          <span style="font-size:11.5px;color:var(--ink-mute);white-space:nowrap;flex-shrink:0">${s.skills.length} skill</span>
                        </div>
                        <div style="font-size:11.5px;color:var(--ink-mute);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;margin-top:2px" title="${esc(s.git_remote || s.location_hint)}">
                          ${
                            s.git_remote
                              ? `Git: <code>${esc(s.git_remote)}</code>`
                              : `<span style="color:#b45309">未绑定 Git 地址（仅导出路径提示 ${esc(s.location_hint)}）</span>`
                          }
                        </div>
                      </div>
                    </div>
                  `,
                  )
                  .join("")
          }
        </div>
      </div>

      ${
        unbound.length > 0
          ? `<div style="border:1px solid rgba(217,119,6,.35);background:rgba(217,119,6,.07);border-radius:8px;padding:9px 12px;font-size:12px;color:#b45309;line-height:1.5">
              有 <strong>${unbound.length}</strong> 个本地/中央仓库尚未绑定 Git（${esc(unbound.map((u) => u.name).join("、"))}），导入到新机器时需手动准备文件或先绑定 Git。
            </div>`
          : ""
      }
    `;

    footer.innerHTML = `
      <button class="btn btn--ghost" data-act="cancel" style="white-space:nowrap;flex-shrink:0">取消</button>
      <button class="btn btn--primary" data-act="export" style="white-space:nowrap;flex-shrink:0"><span data-icon="download" data-size="14"></span>选择保存位置并导出</button>
    `;
    paintIcons(footer);
    footer.querySelector("[data-act='cancel']")?.addEventListener("click", () => modal.close());
    footer.querySelector<HTMLButtonElement>("[data-act='export']")?.addEventListener("click", async (e) => {
      const btn = e.currentTarget as HTMLButtonElement;
      btn.disabled = true;
      try {
        const dest = await api.pickExportSavePath();
        if (!dest) {
          btn.disabled = false;
          return;
        }
        const summary = await api.exportStateToFile(dest);
        toast("状态快照已导出", "success");
        renderDone(summary);
      } catch (err) {
        toast(`导出失败：${err}`, "error");
        btn.disabled = false;
      }
    });
  };

  void api
    .previewExportState()
    .then(renderPreview)
    .catch((err) => {
      toast(`读取导出预览失败：${err}`, "error");
      modal.close();
    });
}

/** 打开「导入 SkillDock 状态」向导（先选文件 → 预检并确认 Agent 地址 → 确认来源 → 执行）。 */
export async function openImportStateModal(presetFilePath?: string): Promise<void> {
  let filePath = presetFilePath;
  if (!filePath) {
    try {
      const picked = await api.pickImportFile();
      if (!picked) return;
      filePath = picked;
    } catch (err) {
      toast(`选择文件失败：${err}`, "error");
      return;
    }
  }

  const body = document.createElement("div");
  body.className = "col";
  body.style.gap = "14px";
  body.innerHTML = `<div style="padding:32px;text-align:center;color:var(--ink-mute);font-size:var(--fs-sm)">正在解析快照并检测本机 Agent 与目录状态…</div>`;

  const footer = document.createElement("div");
  footer.style.cssText = "display:flex;gap:8px;justify-content:space-between;align-items:center;width:100%";
  footer.innerHTML = `<span></span><button class="btn btn--ghost" data-act="close" style="white-space:nowrap;flex-shrink:0">取消</button>`;

  const modal = openModal({
    title: "导入 SkillDock 状态向导",
    body,
    footer,
    width: 780,
  });
  footer.querySelector("[data-act='close']")?.addEventListener("click", () => modal.close());

  let plan: ImportPlan;
  try {
    plan = await api.inspectImportSnapshot(filePath);
  } catch (err) {
    toast(`无法解析导入文件：${err}`, "error");
    modal.close();
    return;
  }

  // 用户在向导中的决策态（初始化为后端预检推荐值）
  const targetDecisions = new Map<string, ImportTargetDecision>();
  for (const t of plan.targets) {
    targetDecisions.set(t.snapshot_id, {
      snapshot_id: t.snapshot_id,
      action: t.suggested_action,
      custom_dir: t.snapshot_dir,
      map_target_id: t.suggested_map_target_id,
    });
  }

  const sourceDecisions = new Map<string, ImportSourceDecision>();
  for (const s of plan.sources) {
    sourceDecisions.set(s.source_key, {
      source_key: s.source_key,
      action: s.suggested_action,
      target_dir: s.suggested_local_path || null,
    });
  }

  let restoreGroups = true;
  let step: 1 | 2 | 3 = 1;

  const stepHeaderHtml = (active: 1 | 2 | 3) => {
    const items: [number, string][] = [
      [1, "1. 确认本机 Agent 与地址"],
      [2, "2. 确认来源与 Git 拉取"],
      [3, "3. 导入结果对账"],
    ];
    return `
      <div style="display:flex;gap:8px;align-items:center;padding-bottom:10px;border-bottom:1px solid var(--border);flex-wrap:wrap">
        ${items
          .map(([idx, label]) => {
            const isCur = idx === active;
            const isDone = idx < active;
            const st = isCur
              ? "background:var(--accent-soft);color:var(--accent);border-color:var(--accent);font-weight:600"
              : isDone
                ? "background:rgba(22,163,74,.1);color:#15803d;border-color:rgba(22,163,74,.3)"
                : "background:var(--surface-1);color:var(--ink-mute);border-color:var(--border)";
            return `<span style="font-size:12px;padding:4px 10px;border-radius:999px;border:1px solid;white-space:nowrap;flex-shrink:0;${st}">${label}</span>`;
          })
          .join(`<span style="color:var(--ink-mute);font-size:12px">→</span>`)}
      </div>
    `;
  };

  const renderTargetRow = (t: ImportTargetPlan): HTMLElement => {
    const dec = targetDecisions.get(t.snapshot_id)!;
    const badge = matchStatusMeta(t.match_status);

    const card = document.createElement("div");
    card.style.cssText =
      "border:1px solid var(--border);border-radius:10px;padding:12px 14px;background:var(--surface-1);display:flex;flex-direction:column;gap:10px";

    const options: { value: string; label: string }[] = [];
    if (t.local_exists) {
      options.push({
        value: "use_existing",
        label: `沿用本机已有地址（${tildePath(t.local_dir ?? "")}）`,
      });
      if (t.match_status === "path_mismatch") {
        options.push({
          value: "use_snapshot_path",
          label: `改用导入地址（${t.snapshot_dir_hint}）`,
        });
      }
      options.push({ value: "custom_path", label: "指定其他本机目录…" });
    } else {
      options.push({ value: "create_custom", label: "作为自定义 Agent 创建并导入" });
      options.push({ value: "map_to_target", label: "映射到本机已有 Agent…" });
    }
    if (t.local_exists) {
      options.push({ value: "map_to_target", label: "映射到本机其他 Agent…" });
    }
    options.push({ value: "skip", label: "跳过此 Agent（不安装其技能）" });

    card.innerHTML = `
      <div style="display:flex;align-items:center;justify-content:space-between;gap:10px">
        <div style="display:flex;align-items:center;gap:8px;min-width:0">
          <strong style="font-size:13.5px;color:var(--ink);overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(t.name)}</strong>
          <code style="font-size:11px;color:var(--ink-mute);flex-shrink:0">${esc(t.snapshot_id)}</code>
          <span style="font-size:11.5px;color:var(--ink-mute);white-space:nowrap;flex-shrink:0">· ${t.installed_skill_count} 个已装 skill</span>
        </div>
        <span style="font-size:11.5px;font-weight:600;padding:2px 9px;border-radius:999px;white-space:nowrap;flex-shrink:0;${badge.style}">${badge.label}</span>
      </div>

      <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px 14px;font-size:12px;background:var(--bg);border:1px solid var(--border);border-radius:8px;padding:8px 10px">
        <div style="min-width:0">
          <div style="color:var(--ink-mute);font-size:11px;margin-bottom:2px">导入文件中的地址</div>
          <code style="display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="${esc(t.snapshot_dir)}">${esc(t.snapshot_dir_hint)}</code>
        </div>
        <div style="min-width:0">
          <div style="color:var(--ink-mute);font-size:11px;margin-bottom:2px">本机检测状态与已有地址</div>
          ${
            t.local_exists
              ? `<div style="display:flex;align-items:center;gap:6px;min-width:0">
                  <span style="font-size:11px;white-space:nowrap;flex-shrink:0;color:${t.local_detected ? "#15803d" : "var(--ink-mute)"}">${t.local_detected ? "● 已检测到" : "○ 未检测到"}</span>
                  <code style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="${esc(t.local_dir ?? "")}">${esc(tildePath(t.local_dir ?? ""))}</code>
                </div>`
              : `<span style="color:var(--ink-mute)">本机尚未配置此 Agent${t.dir_owner_name ? `（该路径正被「${esc(t.dir_owner_name)}」占用）` : ""}</span>`
          }
        </div>
      </div>

      <div style="display:flex;flex-direction:column;gap:6px">
        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
          <span style="font-size:12px;color:var(--ink-dim);white-space:nowrap;flex-shrink:0">处理方式</span>
          <select class="select" data-t-action style="flex:1;min-width:240px">
            ${options
              .map(
                (o) =>
                  `<option value="${o.value}" ${dec.action === o.value ? "selected" : ""}>${esc(o.label)}</option>`,
              )
              .join("")}
          </select>
        </div>
        <div data-t-extra></div>
        <div style="font-size:11.5px;color:var(--ink-mute)">${esc(t.note)}</div>
      </div>
    `;

    const extraHost = card.querySelector<HTMLElement>("[data-t-extra]")!;
    const renderExtra = () => {
      extraHost.innerHTML = "";
      if (dec.action === "custom_path" || dec.action === "create_custom") {
        extraHost.innerHTML = `
          <div class="row" style="gap:6px">
            <input class="input" data-t-dir value="${esc(tildePath(dec.custom_dir || t.snapshot_dir))}" placeholder="填写本机绝对路径或 ~/..." spellcheck="false" style="flex:1" />
            <button type="button" class="btn btn--ghost btn--sm" data-t-pick style="white-space:nowrap;flex-shrink:0"><span data-icon="folder" data-size="13"></span>选择</button>
          </div>
        `;
        paintIcons(extraHost);
        const inp = extraHost.querySelector<HTMLInputElement>("[data-t-dir]")!;
        inp.addEventListener("input", () => {
          dec.custom_dir = inp.value.trim();
        });
        extraHost.querySelector<HTMLButtonElement>("[data-t-pick]")?.addEventListener("click", async () => {
          const picked = await api.pickFolder();
          if (picked) {
            dec.custom_dir = picked;
            inp.value = tildePath(picked);
          }
        });
      } else if (dec.action === "map_to_target") {
        if (!dec.map_target_id) {
          dec.map_target_id = t.dir_owner_id ?? plan.local_agents[0]?.id ?? "";
        }
        extraHost.innerHTML = `
          <div class="row" style="gap:8px;align-items:center">
            <span style="font-size:12px;color:var(--ink-mute);white-space:nowrap;flex-shrink:0">映射到</span>
            <select class="select" data-t-map style="flex:1">
              ${plan.local_agents
                .map(
                  (la) =>
                    `<option value="${esc(la.id)}" ${dec.map_target_id === la.id ? "selected" : ""}>${esc(la.name)}（${esc(tildePath(la.skills_dir))}${la.detected ? " · 已检测" : ""}）</option>`,
                )
                .join("")}
            </select>
          </div>
        `;
        const mapSel = extraHost.querySelector<HTMLSelectElement>("[data-t-map]")!;
        mapSel.addEventListener("change", () => {
          dec.map_target_id = mapSel.value;
        });
      }
    };

    const actionSel = card.querySelector<HTMLSelectElement>("[data-t-action]")!;
    actionSel.addEventListener("change", () => {
      dec.action = actionSel.value;
      renderExtra();
    });
    renderExtra();

    return card;
  };

  const renderSourceRow = (s: ImportSourcePlan): HTMLElement => {
    const dec = sourceDecisions.get(s.source_key)!;
    const card = document.createElement("div");
    card.style.cssText =
      "border:1px solid var(--border);border-radius:10px;padding:12px 14px;background:var(--surface-1);display:flex;flex-direction:column;gap:8px";

    const opts: { value: string; label: string }[] = [];
    if (s.role === "vault") {
      if (s.git_remote) {
        opts.push({ value: "vault_sync", label: "关联本机中央仓库并拉取该 Git 仓库" });
      }
      opts.push({ value: "reuse_existing", label: "仅复用本机中央仓库现有文件" });
      opts.push({ value: "skip", label: "跳过中央仓库" });
    } else if (s.role === "github") {
      if (s.existing_source_id) {
        opts.push({ value: "reuse_existing", label: `复用本机已有来源（${s.existing_source_name}）` });
      } else {
        opts.push({ value: "clone_github", label: "自动克隆到 SkillDock 缓存目录" });
      }
      opts.push({ value: "skip", label: "跳过此来源" });
    } else {
      if (s.existing_source_id) {
        opts.push({ value: "reuse_existing", label: `复用本机已有来源（${s.existing_source_name}）` });
      }
      if (s.git_remote) {
        opts.push({ value: "clone_local", label: "从 Git 克隆到选定本地目录（支持双向同步）" });
      }
      opts.push({ value: "bind_existing_dir", label: "绑定本机已存在的目录" });
      opts.push({ value: "skip", label: "跳过此来源" });
    }

    card.innerHTML = `
      <div style="display:flex;align-items:center;justify-content:space-between;gap:10px">
        <div style="display:flex;align-items:center;gap:8px;min-width:0">
          <strong style="font-size:13.5px;color:var(--ink);overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(s.name)}</strong>
          <span class="src2-chip" style="white-space:nowrap;flex-shrink:0">${roleLabel(s.role)}</span>
          <span style="font-size:11.5px;color:var(--ink-mute);white-space:nowrap;flex-shrink:0">${s.skill_count} skill</span>
        </div>
        ${
          s.git_remote
            ? `<span style="font-size:11px;padding:2px 8px;border-radius:999px;background:rgba(22,163,74,.12);color:#15803d;white-space:nowrap;flex-shrink:0">已绑 Git</span>`
            : `<span style="font-size:11px;padding:2px 8px;border-radius:999px;background:rgba(217,119,6,.14);color:#b45309;white-space:nowrap;flex-shrink:0">未绑 Git</span>`
        }
      </div>
      ${
        s.git_remote
          ? `<div style="font-size:11.5px;color:var(--ink-dim);overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="${esc(s.git_remote)}">Git: <code>${esc(s.git_remote)}</code>${s.git_branch ? ` (${esc(s.git_branch)})` : ""}</div>`
          : ""
      }
      <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
        <span style="font-size:12px;color:var(--ink-dim);white-space:nowrap;flex-shrink:0">还原方式</span>
        <select class="select" data-s-action style="flex:1;min-width:240px">
          ${opts
            .map(
              (o) =>
                `<option value="${o.value}" ${dec.action === o.value ? "selected" : ""}>${esc(o.label)}</option>`,
            )
            .join("")}
        </select>
      </div>
      <div data-s-extra></div>
      <div style="font-size:11.5px;color:var(--ink-mute)">${esc(s.note)}</div>
    `;

    const extraHost = card.querySelector<HTMLElement>("[data-s-extra]")!;
    const renderExtra = () => {
      extraHost.innerHTML = "";
      if (dec.action === "clone_local" || dec.action === "bind_existing_dir") {
        extraHost.innerHTML = `
          <div class="row" style="gap:6px">
            <input class="input" data-s-dir value="${esc(tildePath(dec.target_dir || s.suggested_local_path))}" placeholder="填写本机目录路径（支持 ~/...）" spellcheck="false" style="flex:1" />
            <button type="button" class="btn btn--ghost btn--sm" data-s-pick style="white-space:nowrap;flex-shrink:0"><span data-icon="folder" data-size="13"></span>选择</button>
          </div>
        `;
        paintIcons(extraHost);
        const inp = extraHost.querySelector<HTMLInputElement>("[data-s-dir]")!;
        inp.addEventListener("input", () => {
          dec.target_dir = inp.value.trim();
        });
        extraHost.querySelector<HTMLButtonElement>("[data-s-pick]")?.addEventListener("click", async () => {
          const picked = await api.pickFolder();
          if (picked) {
            dec.target_dir = picked;
            inp.value = tildePath(picked);
          }
        });
      }
    };

    const actionSel = card.querySelector<HTMLSelectElement>("[data-s-action]")!;
    actionSel.addEventListener("change", () => {
      dec.action = actionSel.value;
      renderExtra();
    });
    renderExtra();
    return card;
  };

  const renderStep1 = () => {
    step = 1;
    const sourceMetaText = plan.exported_at
      ? `快照导出于 <strong>${esc(new Date(plan.exported_at).toLocaleString())}</strong>`
      : `读取自同步清单 <code>${esc(tildePath(plan.file_path))}</code>`;
    body.innerHTML = `
      ${stepHeaderHtml(1)}
      <div style="font-size:12.5px;color:var(--ink-dim);line-height:1.55">
        ${sourceMetaText}，包含
        <strong>${plan.sources.length}</strong> 个来源、<strong>${plan.targets.length}</strong> 个 Agent、<strong>${plan.total_installations}</strong> 条安装关系。
        请先核对本机各 Agent 状态及目录地址（未检测到的 Agent 默认跳过，不会污染未安装工具的目录）：
      </div>
      <div class="col" style="gap:10px;max-height:420px;overflow:auto;padding-right:4px" data-target-list></div>
    `;
    const list = body.querySelector<HTMLElement>("[data-target-list]")!;
    if (plan.targets.length === 0) {
      list.innerHTML = `<div style="padding:18px;text-align:center;color:var(--ink-mute);font-size:12.5px">快照中没有记录任何 Agent 目标。</div>`;
    } else {
      for (const t of plan.targets) {
        list.append(renderTargetRow(t));
      }
    }

    footer.innerHTML = `
      <button class="btn btn--ghost" data-act="cancel" style="white-space:nowrap;flex-shrink:0">取消</button>
      <button class="btn btn--primary" data-act="next" style="white-space:nowrap;flex-shrink:0">下一步：确认来源与 Git</button>
    `;
    footer.querySelector("[data-act='cancel']")?.addEventListener("click", () => modal.close());
    footer.querySelector("[data-act='next']")?.addEventListener("click", renderStep2);
  };

  const renderStep2 = () => {
    step = 2;
    body.innerHTML = `
      ${stepHeaderHtml(2)}
      <div style="font-size:12.5px;color:var(--ink-dim);line-height:1.55">
        确认每个 Skill 仓库在本机的落盘目录或复用策略；已绑定 Git 的仓库将自动克隆或同步纯 Skill 文件：
      </div>
      ${
        plan.warnings.length
          ? `<div style="border:1px solid rgba(217,119,6,.35);background:rgba(217,119,6,.07);border-radius:8px;padding:9px 12px;font-size:12px;color:#b45309;line-height:1.5">
              ${plan.warnings.map((w) => `<div>• ${esc(w)}</div>`).join("")}
            </div>`
          : ""
      }
      <div class="col" style="gap:10px;max-height:380px;overflow:auto;padding-right:4px" data-source-list></div>
      ${
        plan.total_groups > 0
          ? `<label class="row" style="gap:8px;align-items:center;cursor:pointer;font-size:12.5px;color:var(--ink)">
              <input type="checkbox" data-restore-groups ${restoreGroups ? "checked" : ""} />
              <span>同时恢复组合配置（共 ${plan.total_groups} 个组合，同名组合自动合并去重）</span>
            </label>`
          : ""
      }
    `;
    const list = body.querySelector<HTMLElement>("[data-source-list]")!;
    for (const s of plan.sources) {
      list.append(renderSourceRow(s));
    }
    body.querySelector<HTMLInputElement>("[data-restore-groups]")?.addEventListener("change", (e) => {
      restoreGroups = (e.currentTarget as HTMLInputElement).checked;
    });

    footer.innerHTML = `
      <button class="btn btn--ghost" data-act="back" style="white-space:nowrap;flex-shrink:0">上一步</button>
      <div style="display:flex;gap:8px">
        <button class="btn btn--ghost" data-act="cancel" style="white-space:nowrap;flex-shrink:0">取消</button>
        <button class="btn btn--primary" data-act="run" style="white-space:nowrap;flex-shrink:0">确认并开始导入</button>
      </div>
    `;
    footer.querySelector("[data-act='back']")?.addEventListener("click", renderStep1);
    footer.querySelector("[data-act='cancel']")?.addEventListener("click", () => modal.close());
    footer.querySelector("[data-act='run']")?.addEventListener("click", () => void runImport());
  };

  const renderStep3 = (report: ImportExecutionReport) => {
    step = 3;
    const hasIssues = report.conflicts.length > 0 || report.errors.length > 0;
    body.innerHTML = `
      ${stepHeaderHtml(3)}
      <div style="border:1px solid ${hasIssues ? "rgba(217,119,6,.35)" : "rgba(22,163,74,.3)"};background:${hasIssues ? "rgba(217,119,6,.06)" : "rgba(22,163,74,.06)"};border-radius:10px;padding:12px 14px">
        <strong style="font-size:14px;color:${hasIssues ? "#b45309" : "#15803d"}">
          ${hasIssues ? "导入已完成（含部分提醒项）" : "导入全部完成"}
        </strong>
      </div>
      <div style="display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:10px">
        <div style="border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:var(--surface-1)">
          <div style="font-size:11.5px;color:var(--ink-mute)">来源还原 / 复用</div>
          <div style="font-size:18px;font-weight:700;color:var(--ink);margin-top:2px">${report.sources_restored} / ${report.sources_reused}</div>
        </div>
        <div style="border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:var(--surface-1)">
          <div style="font-size:11.5px;color:var(--ink-mute)">Agent 确认 / 跳过</div>
          <div style="font-size:18px;font-weight:700;color:var(--ink);margin-top:2px">${report.targets_confirmed} / ${report.targets_skipped}</div>
        </div>
        <div style="border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:var(--surface-1)">
          <div style="font-size:11.5px;color:var(--ink-mute)">新建 / 已有软链</div>
          <div style="font-size:18px;font-weight:700;color:var(--ink);margin-top:2px">${report.links_installed} / ${report.links_already_ok}</div>
        </div>
        <div style="border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:var(--surface-1)">
          <div style="font-size:11.5px;color:var(--ink-mute)">组合恢复 / 缺失</div>
          <div style="font-size:18px;font-weight:700;color:var(--ink);margin-top:2px">${report.groups_restored} / ${report.links_missing_skill}</div>
        </div>
      </div>
      ${
        report.conflicts.length
          ? `<div class="col" style="gap:6px">
              <div style="font-size:12.5px;font-weight:600;color:#b45309">软链冲突未覆盖（${report.conflicts.length} 项）</div>
              <div style="max-height:130px;overflow:auto;border:1px solid var(--border);border-radius:8px;padding:8px 10px;background:var(--surface-1);font-size:12px;display:flex;flex-direction:column;gap:4px">
                ${report.conflicts
                  .map((c) => `<div><strong>${esc(c.skill_name)}</strong> → ${esc(c.target_name)}：${esc(c.reason)}</div>`)
                  .join("")}
              </div>
            </div>`
          : ""
      }
      ${
        report.errors.length
          ? `<div class="col" style="gap:6px">
              <div style="font-size:12.5px;font-weight:600;color:#b91c1c">异常明细（${report.errors.length} 项）</div>
              <div style="max-height:130px;overflow:auto;border:1px solid rgba(220,38,38,.3);border-radius:8px;padding:8px 10px;background:rgba(220,38,38,.05);font-size:12px;color:#b91c1c;display:flex;flex-direction:column;gap:4px">
                ${report.errors.map((e) => `<div>• ${esc(e)}</div>`).join("")}
              </div>
            </div>`
          : ""
      }
    `;
    footer.innerHTML = `
      <span></span>
      <button class="btn btn--primary" data-act="done" style="white-space:nowrap;flex-shrink:0">完成</button>
    `;
    footer.querySelector("[data-act='done']")?.addEventListener("click", () => modal.close());
  };

  const runImport = async () => {
    body.innerHTML = `
      ${stepHeaderHtml(3)}
      <div style="padding:36px 16px;text-align:center;color:var(--ink-mute);font-size:var(--fs-sm)">
        正在克隆/同步来源仓库、扫描技能并重建 Agent 软链，请稍候…
      </div>
    `;
    footer.innerHTML = `<span></span><span style="font-size:12px;color:var(--ink-mute)">执行中…</span>`;
    modal.setBusy(true);
    try {
      const report = await api.executeImportPlan({
        file_path: plan.file_path,
        target_decisions: Array.from(targetDecisions.values()),
        source_decisions: Array.from(sourceDecisions.values()),
        restore_groups: restoreGroups,
      });
      await store.refresh();
      modal.setBusy(false);
      renderStep3(report);
      toast(
        `导入完成：安装 ${report.links_installed} 条软链，恢复 ${report.sources_restored} 个来源`,
        report.errors.length ? "info" : "success",
      );
    } catch (err) {
      modal.setBusy(false);
      toast(`导入执行失败：${err}`, "error");
      if (step === 2) renderStep2();
      else renderStep1();
    }
  };

  renderStep1();
}
