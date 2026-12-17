// 本地仓库与中央仓库的 Git 绑定 & 双向同步弹窗。
// 职责：只同步目录内的纯 Skill 文件（状态文件不进 Git）。

import { api } from "./api";
import { paintIcons } from "./icon";
import { openModal } from "./modal";
import { openImportStateModal } from "./migration-modal";
import { store, tildePath } from "./store";
import { toast } from "./toast";
import type { LocalGitStatus } from "./types";

function esc(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function statusBadge(state: string): { text: string; tone: "ok" | "warn" | "bad" | "dim" } {
  switch (state) {
    case "synced":
      return { text: "已同步", tone: "ok" };
    case "local_changes":
      return { text: "有本地修改待推送", tone: "warn" };
    case "remote_ahead":
      return { text: "远端有新提交", tone: "warn" };
    case "diverged":
      return { text: "双端均有变更", tone: "warn" };
    case "conflict":
      return { text: "存在冲突", tone: "bad" };
    case "error":
      return { text: "连接远端失败", tone: "bad" };
    default:
      return { text: "未绑定远端", tone: "dim" };
  }
}

function fileStatusTag(status: string): { label: string; color: string } {
  switch (status) {
    case "added":
    case "untracked":
      return { label: "新增", color: "var(--ok, #16a34a)" };
    case "deleted":
      return { label: "删除", color: "var(--danger, #dc2626)" };
    case "renamed":
      return { label: "重命名", color: "var(--accent)" };
    case "conflict":
      return { label: "冲突", color: "var(--danger, #dc2626)" };
    default:
      return { label: "修改", color: "var(--warn, #d97706)" };
  }
}

/**
 * 打开「绑定 Git 同步地址」弹窗。
 * `sourceId` 可传具体本地来源 UUID 或 `"vault"`（中央仓库）。
 */
export function openGitBindModal(
  sourceId: string,
  titleName: string,
  initialRemote = "",
  initialBranch = "main",
  onDone?: () => void,
): void {
  const isVault = sourceId === "vault";
  const body = document.createElement("div");
  body.className = "col";
  body.style.gap = "14px";
  body.innerHTML = `
    <p class="field__hint" style="margin:0;line-height:1.6">
      为「<strong>${esc(titleName)}</strong>」绑定远端 Git 仓库。
      ${
        isVault
          ? "中央仓库默认同步纯 Skill 文件及可移植状态清单（<code>.skilldock-sync.json</code>，不含本机路径），建议使用私有仓库；首次初始化会自动写 <code>.gitignore</code> 忽略内置 <code>skilldock/</code>。"
          : "仅同步目录中的纯 Skill 文件（不写入任何 SkillDock 运行状态）。"
      }
    </p>
    <div class="field">
      <label class="field__label">远端 Git 地址（HTTPS / SSH）</label>
      <input class="input" data-git-url value="${esc(initialRemote)}"
             placeholder="git@github.com:yourname/my-skills.git 或 https://github.com/..." spellcheck="false" />
      <div class="field__hint">可使用空仓库（首次同步推送本地技能），或已有技能仓库（首次同步拉取合并）。</div>
    </div>
    <div class="field">
      <label class="field__label">同步分支</label>
      <input class="input" data-git-branch value="${esc(initialBranch || "main")}"
             placeholder="main" spellcheck="false" />
    </div>
  `;

  const footer = document.createElement("div");
  footer.style.cssText = "display:flex;gap:8px;justify-content:space-between;align-items:center;width:100%";
  footer.innerHTML = `
    <div>
      ${
        initialRemote
          ? `<button class="btn btn--ghost" data-act="unbind" style="color:var(--danger);white-space:nowrap;flex-shrink:0">解除绑定</button>`
          : ""
      }
    </div>
    <div style="display:flex;gap:8px;align-items:center">
      <button class="btn btn--ghost" data-act="cancel" style="white-space:nowrap;flex-shrink:0">取消</button>
      <button class="btn btn--primary" data-act="save" style="white-space:nowrap;flex-shrink:0">保存并检查连接</button>
    </div>
  `;

  const modal = openModal({
    title: `配置 Git 同步 · ${titleName}`,
    body,
    footer,
    width: 560,
  });

  footer.querySelector("[data-act='cancel']")?.addEventListener("click", () => modal.close());

  footer.querySelector<HTMLButtonElement>("[data-act='unbind']")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget as HTMLButtonElement;
    btn.disabled = true;
    try {
      await api.unbindLocalGitRemote(sourceId);
      await store.refresh();
      toast("已解除同步绑定（本地 .git 目录未删除）", "success");
      modal.close();
      onDone?.();
    } catch (err) {
      toast(`解除绑定失败：${err}`, "error");
      btn.disabled = false;
    }
  });

  const submit = async () => {
    const urlInput = body.querySelector<HTMLInputElement>("[data-git-url]")!;
    const branchInput = body.querySelector<HTMLInputElement>("[data-git-branch]")!;
    const saveBtn = footer.querySelector<HTMLButtonElement>("[data-act='save']")!;
    const url = urlInput.value.trim();
    const branch = branchInput.value.trim() || "main";
    if (!url) {
      toast("请填写远端 Git 地址", "error");
      urlInput.focus();
      return;
    }
    saveBtn.disabled = true;
    saveBtn.textContent = "正在绑定…";
    try {
      const res = await api.bindLocalGitRemote(sourceId, url, branch);
      await store.refresh();
      toast(res.note, res.status.error ? "info" : "success");
      modal.close();
      onDone?.();
      // 绑定成功后直接打开同步预览，方便立即首次推送或拉取。
      openGitSyncModal(res.source_id || sourceId, titleName, onDone);
    } catch (err) {
      toast(`绑定失败：${err}`, "error");
      saveBtn.disabled = false;
      saveBtn.textContent = "保存并检查连接";
    }
  };

  footer.querySelector("[data-act='save']")?.addEventListener("click", submit);
  body.querySelector<HTMLInputElement>("[data-git-url]")?.addEventListener("keydown", (e) => {
    if (e.key === "Enter") void submit();
  });
  setTimeout(() => body.querySelector<HTMLInputElement>("[data-git-url]")?.focus(), 50);
}

/**
 * 打开「Git 双向同步预览」弹窗：自动 fetch 远端状态、预览待提交/待拉取内容，确认后执行同步。
 */
export function openGitSyncModal(
  sourceId: string,
  titleName: string,
  onDone?: () => void,
): void {
  const body = document.createElement("div");
  body.className = "col";
  body.style.gap = "14px";

  const footer = document.createElement("div");
  footer.style.cssText = "display:flex;gap:8px;justify-content:space-between;align-items:center;width:100%;flex-wrap:wrap";

  const modal = openModal({
    title: `Git 同步 · ${titleName}`,
    body,
    footer,
    width: 640,
  });

  let currentStatus: LocalGitStatus | null = null;
  let commitMsgDraft = "";
  let busy = false;

  const setLoading = (msg: string) => {
    body.innerHTML = `<div style="padding:28px 12px;text-align:center;color:var(--ink-mute);font-size:var(--fs-sm)">${esc(msg)}</div>`;
    footer.innerHTML = `
      <span></span>
      <button class="btn btn--ghost" data-act="close" style="white-space:nowrap;flex-shrink:0">关闭</button>
    `;
    footer.querySelector("[data-act='close']")?.addEventListener("click", () => modal.close());
  };

  const renderStatus = (st: LocalGitStatus) => {
    currentStatus = st;
    if (!st.remote_url) {
      modal.close();
      openGitBindModal(sourceId, titleName, "", st.branch ?? "main", onDone);
      return;
    }

    const badge = statusBadge(st.state);
    const badgeColor =
      badge.tone === "ok"
        ? "background:rgba(22,163,74,.12);color:#15803d"
        : badge.tone === "warn"
          ? "background:rgba(217,119,6,.12);color:#b45309"
          : badge.tone === "bad"
            ? "background:rgba(220,38,38,.12);color:#b91c1c"
            : "background:var(--surface-2);color:var(--ink-mute)";

    const dirtyHtml = st.dirty_files.length
      ? `
        <div class="col" style="gap:6px">
          <div style="font-size:12px;font-weight:600;color:var(--ink)">本地未提交变更（${st.dirty_files.length} 个文件）</div>
          <div style="max-height:150px;overflow:auto;border:1px solid var(--border);border-radius:8px;padding:6px 10px;background:var(--surface-1);display:flex;flex-direction:column;gap:4px">
            ${st.dirty_files
              .slice(0, 80)
              .map((f) => {
                const tag = fileStatusTag(f.status);
                return `<div style="display:flex;align-items:center;gap:8px;font-size:12px;font-family:var(--font-mono)">
                  <span style="color:${tag.color};font-weight:600;white-space:nowrap;flex-shrink:0;min-width:36px">${tag.label}</span>
                  <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1" title="${esc(f.path)}">${esc(f.path)}</span>
                </div>`;
              })
              .join("")}
            ${st.dirty_files.length > 80 ? `<div style="font-size:11px;color:var(--ink-mute)">… 其余 ${st.dirty_files.length - 80} 个文件已省略</div>` : ""}
          </div>
        </div>
      `
      : "";

    const remoteCommitsHtml = st.remote_commits.length
      ? `
        <div class="col" style="gap:6px">
          <div style="font-size:12px;font-weight:600;color:var(--ink)">远端待拉取提交（${st.behind} 个）</div>
          <div style="max-height:120px;overflow:auto;border:1px solid var(--border);border-radius:8px;padding:6px 10px;background:var(--surface-1);display:flex;flex-direction:column;gap:4px">
            ${st.remote_commits
              .map(
                (c) => `<div style="display:flex;align-items:center;gap:8px;font-size:12px">
                  <code style="font-size:11px;color:var(--ink-mute);flex-shrink:0">${esc(c.sha)}</code>
                  <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1" title="${esc(c.summary)}">${esc(c.summary)}</span>
                </div>`,
              )
              .join("")}
          </div>
        </div>
      `
      : "";

    const localCommitsHtml = st.local_commits.length
      ? `
        <div class="col" style="gap:6px">
          <div style="font-size:12px;font-weight:600;color:var(--ink)">本地待推送提交（${st.ahead} 个）</div>
          <div style="max-height:120px;overflow:auto;border:1px solid var(--border);border-radius:8px;padding:6px 10px;background:var(--surface-1);display:flex;flex-direction:column;gap:4px">
            ${st.local_commits
              .map(
                (c) => `<div style="display:flex;align-items:center;gap:8px;font-size:12px">
                  <code style="font-size:11px;color:var(--ink-mute);flex-shrink:0">${esc(c.sha)}</code>
                  <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1" title="${esc(c.summary)}">${esc(c.summary)}</span>
                </div>`,
              )
              .join("")}
          </div>
        </div>
      `
      : "";

    const needCommit = st.dirty_files.length > 0 || !!st.manifest_pending_update;
    const nothingToDo = st.state === "synced" && !st.manifest_pending_update;
    const isConflict = st.state === "conflict";
    const reconcile = st.manifest_reconcile?.has_pending_changes ? st.manifest_reconcile : null;

    const reconcileBannerHtml = reconcile
      ? `
        <div style="border:1px solid var(--accent);background:var(--accent-soft);border-radius:10px;padding:12px 14px;display:flex;flex-direction:column;gap:8px">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px">
            <strong style="font-size:13px;color:var(--ink)">检测到同步清单（.skilldock-sync.json）有待对齐项</strong>
            <span style="font-size:11px;font-weight:600;padding:2px 8px;border-radius:999px;white-space:nowrap;flex-shrink:0;background:${reconcile.auto_ready ? "rgba(22,163,74,.14);color:#15803d" : "rgba(217,119,6,.16);color:#b45309"}">${reconcile.auto_ready ? "可自动修正路径" : "有路径需确认"}</span>
          </div>
          <div style="font-size:12px;color:var(--ink-dim);line-height:1.55">
            本机将自动适配已安装的 <strong>${reconcile.targets_to_apply}</strong> 个 Agent${reconcile.targets_skipped > 0 ? `（跳过未检测到的 ${reconcile.targets_skipped} 个）` : ""}：
            ${reconcile.sources_to_restore > 0 ? `拉取/关联 <strong>${reconcile.sources_to_restore}</strong> 个仓库 · ` : ""}新建 <strong>${reconcile.pending_links}</strong> 条软链${reconcile.pending_groups > 0 ? ` · 恢复 <strong>${reconcile.pending_groups}</strong> 个组合` : ""}。
          </div>
          <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">
            ${
              reconcile.auto_ready
                ? `<button class="btn btn--primary btn--sm" data-act="reconcile-auto" style="white-space:nowrap;flex-shrink:0">一键自动对齐本机</button>`
                : ""
            }
            <button class="btn ${reconcile.auto_ready ? "btn--ghost" : "btn--primary"} btn--sm" data-act="reconcile-review" style="white-space:nowrap;flex-shrink:0">${reconcile.auto_ready ? "逐项核对 Agent 与来源" : "核对路径并应用"}</button>
          </div>
        </div>
      `
      : "";

    const manifestPendingHtml =
      st.is_vault && st.sync_manifest_enabled && st.manifest_pending_update && !reconcile
        ? `<div style="border:1px solid rgba(59,130,246,.3);background:rgba(59,130,246,.06);border-radius:8px;padding:9px 12px;font-size:12px;color:var(--ink-dim);line-height:1.5">
            本机的来源、Agent 安装或组合状态有更新，点击下方「立即双向同步」将自动刷新 <code>.skilldock-sync.json</code> 并推送（不会抹除其他机器专属 Agent 的记录）。
          </div>`
        : "";

    body.innerHTML = `
      <div style="border:1px solid var(--border);border-radius:10px;padding:12px 14px;background:var(--surface-1);display:flex;flex-direction:column;gap:8px">
        <div style="display:flex;align-items:center;justify-content:space-between;gap:10px">
          <span style="font-size:12px;font-weight:600;color:var(--ink)">同步摘要</span>
          <span style="font-size:11.5px;font-weight:600;padding:2px 9px;border-radius:999px;white-space:nowrap;flex-shrink:0;${badgeColor}">${badge.text}</span>
        </div>
        <div style="display:grid;grid-template-columns:64px 1fr;gap:4px 10px;font-size:12px">
          <span style="color:var(--ink-mute)">远端</span>
          <code style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="${esc(st.remote_url)}">${esc(st.remote_url)}</code>
          <span style="color:var(--ink-mute)">分支</span>
          <span><code>${esc(st.branch ?? "main")}</code>${st.has_upstream ? "" : " <span style='color:var(--ink-mute)'>（远端分支尚未创建，首次同步将推送创建）</span>"}</span>
          <span style="color:var(--ink-mute)">目录</span>
          <code style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="${esc(st.path)}">${esc(tildePath(st.path))}</code>
          ${
            st.is_vault
              ? `<span style="color:var(--ink-mute)">状态清单</span>
                 <span style="color:var(--ink-dim)">${st.sync_manifest_enabled ? "已开启（随中央仓库同步 <code>.skilldock-sync.json</code>）" : "已关闭（仅同步纯 Skill 文件）"}</span>`
              : ""
          }
        </div>
      </div>
      ${reconcileBannerHtml}
      ${manifestPendingHtml}
      ${
        st.error
          ? `<div style="border:1px solid rgba(220,38,38,.35);background:rgba(220,38,38,.06);border-radius:8px;padding:10px 12px;font-size:12px;color:#b91c1c;line-height:1.5;word-break:break-word">
              <strong>连接远端失败：</strong>${esc(st.error)}
            </div>`
          : ""
      }
      ${
        isConflict
          ? `<div style="border:1px solid rgba(220,38,38,.35);background:rgba(220,38,38,.06);border-radius:8px;padding:10px 12px;font-size:12px;color:#b91c1c;line-height:1.5">
              仓库当前处于合并/变基冲突状态，请先点击下方「打开文件夹」手动解决冲突后再刷新同步。
            </div>`
          : ""
      }
      ${dirtyHtml}
      ${localCommitsHtml}
      ${remoteCommitsHtml}
      ${
        !dirtyHtml && !localCommitsHtml && !remoteCommitsHtml && !st.manifest_pending_update && !reconcile && !st.error && !isConflict
          ? `<div style="padding:14px 12px;border:1px dashed var(--border);border-radius:8px;text-align:center;color:var(--ink-mute);font-size:12.5px">本地与远端完全一致，没有需要拉取或推送的变更。</div>`
          : ""
      }
      ${
        needCommit && !isConflict
          ? `<div class="field" style="margin:0">
              <label class="field__label">提交说明（可选）</label>
              <input class="input" data-commit-msg value="${esc(commitMsgDraft)}" placeholder="留空自动生成：sync(skill-dock): update skills (...)" />
            </div>`
          : ""
      }
    `;

    body.querySelector<HTMLInputElement>("[data-commit-msg]")?.addEventListener("input", (e) => {
      commitMsgDraft = (e.currentTarget as HTMLInputElement).value;
    });
    body.querySelector<HTMLButtonElement>("[data-act='reconcile-auto']")?.addEventListener("click", async () => {
      if (!reconcile || busy) return;
      busy = true;
      setLoading("正在按本机环境自动修正路径、克隆关联仓库并重建软链…");
      try {
        const rep = await api.applyVaultManifestAuto(reconcile.manifest_path);
        await store.refresh();
        busy = false;
        const msg = `对齐完成：拉取/恢复 ${rep.sources_restored} 个来源，新建 ${rep.links_installed} 条软链` +
          (rep.conflicts.length > 0 ? `，${rep.conflicts.length} 处冲突未覆盖` : "");
        toast(msg, rep.errors.length || rep.conflicts.length ? "info" : "success");
        onDone?.();
        await loadStatus(false);
      } catch (err) {
        busy = false;
        toast(`自动对齐失败：${err}`, "error");
        await loadStatus(false);
      }
    });
    body.querySelector<HTMLButtonElement>("[data-act='reconcile-review']")?.addEventListener("click", () => {
      if (!reconcile) return;
      modal.close();
      void openImportStateModal(reconcile.manifest_path);
    });

    const canPullOnly = !isConflict && st.behind > 0 && st.dirty_files.length === 0;
    footer.innerHTML = `
      <div style="display:flex;gap:6px;align-items:center">
        <button class="btn btn--ghost btn--sm" data-act="config" style="white-space:nowrap;flex-shrink:0"><span data-icon="edit" data-size="13"></span>配置远端</button>
        <button class="btn btn--ghost btn--sm" data-act="open-dir" style="white-space:nowrap;flex-shrink:0"><span data-icon="folder" data-size="13"></span>打开文件夹</button>
        <button class="btn btn--ghost btn--sm" data-act="refresh" style="white-space:nowrap;flex-shrink:0"><span data-icon="refresh" data-size="13"></span>刷新</button>
      </div>
      <div style="display:flex;gap:8px;align-items:center">
        ${
          canPullOnly
            ? `<button class="btn btn--ghost" data-act="pull" style="white-space:nowrap;flex-shrink:0">仅拉取</button>`
            : ""
        }
        <button class="btn btn--primary" data-act="sync" ${isConflict || nothingToDo ? "disabled" : ""} style="white-space:nowrap;flex-shrink:0">
          ${st.behind > 0 && !needCommit && st.ahead === 0 ? "拉取远端更新" : "立即双向同步"}
        </button>
      </div>
    `;
    paintIcons(footer);

    footer.querySelector("[data-act='config']")?.addEventListener("click", () => {
      modal.close();
      openGitBindModal(
        st.source_id || sourceId,
        titleName,
        st.remote_url ?? "",
        st.branch ?? "main",
        onDone,
      );
    });
    footer.querySelector("[data-act='open-dir']")?.addEventListener("click", async () => {
      try { await api.openPath(st.path); }
      catch (err) { toast(`打开失败：${err}`, "error"); }
    });
    footer.querySelector("[data-act='refresh']")?.addEventListener("click", () => {
      void loadStatus(true);
    });
    footer.querySelector("[data-act='pull']")?.addEventListener("click", () => {
      void runSync("pull");
    });
    footer.querySelector("[data-act='sync']")?.addEventListener("click", () => {
      void runSync("sync");
    });
  };

  const loadStatus = async (fetchRemote: boolean) => {
    if (busy) return;
    busy = true;
    setLoading(fetchRemote ? "正在检查本地改动并拉取远端状态…" : "正在读取 Git 状态…");
    try {
      const st = await api.getLocalGitStatus(sourceId, fetchRemote);
      busy = false;
      renderStatus(st);
    } catch (err) {
      busy = false;
      toast(`获取 Git 状态失败：${err}`, "error");
      modal.close();
    }
  };

  const runSync = async (mode: "sync" | "pull") => {
    if (busy || !currentStatus) return;
    busy = true;
    setLoading(mode === "pull" ? "正在拉取远端更新…" : "正在提交、合并并推送到远端…");
    try {
      const res = await api.syncLocalGit(
        currentStatus.source_id || sourceId,
        commitMsgDraft.trim() || null,
        mode,
      );
      await store.refresh();
      busy = false;
      commitMsgDraft = "";
      const parts: string[] = [];
      if (res.committed) parts.push("已提交本地改动");
      if (res.pulled) parts.push("已拉取远端更新");
      if (res.pushed) parts.push("已推送到远端");
      toast(parts.length ? `同步完成：${parts.join("，")}` : "已是最新状态", "success");
      renderStatus(res.status);
      onDone?.();
    } catch (err) {
      busy = false;
      toast(`同步失败：${err}`, "error");
      await loadStatus(false);
    }
  };

  void loadStatus(true);
}
