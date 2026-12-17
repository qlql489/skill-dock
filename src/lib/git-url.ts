// Git web URL parsing & normalization helpers — mirrors `parse_git_url` and
// `canonical_git_url_key` in `src-tauri/src/sources.rs` so the UI gives instant
// feedback and deduplicates consistently with the backend.

export interface ParsedGitWebUrl {
  /** Clean cloneable repository URL (e.g. `https://github.com/owner/repo`). */
  repoUrl: string;
  /** Branch extracted from `/tree/<branch>/...` or `/blob/<branch>/...`, if any. */
  branch: string | null;
  /** True when a browser subpath (`/tree/...`, `/blob/...`, etc.) was stripped. */
  strippedWebPath: boolean;
  /** Derived default repository display name. */
  repoName: string;
}

const HEX_40_RE = /^[0-9a-f]{40}$/i;

function branchFromRefSegment(seg: string | undefined): string | null {
  const trimmed = (seg ?? "").trim();
  if (!trimmed || HEX_40_RE.test(trimmed)) return null;
  try {
    return decodeURIComponent(trimmed);
  } catch {
    return trimmed;
  }
}

export function repoNameFromUrl(url: string): string {
  const trimmed = url.trim().replace(/\/+$/, "").replace(/\.git$/i, "");
  const parts = trimmed.split("/");
  return parts[parts.length - 1] || trimmed;
}

function normalizeGithubHost(raw: string): string {
  const lower = raw.toLowerCase();
  for (const prefix of [
    "http://github.com",
    "http://www.github.com",
    "https://www.github.com",
  ]) {
    if (lower.startsWith(prefix)) {
      const rest = raw.slice(prefix.length);
      if (rest === "" || rest.startsWith("/")) {
        return `https://github.com${rest}`;
      }
    }
  }
  return raw;
}

/**
 * Parse a user-supplied Git URL (possibly a GitHub/GitLab/Gitee/Gitea browser
 * link pointing to a subdirectory or file) into a cloneable root repo URL +
 * optional inferred branch.
 */
export function parseGitWebUrl(raw: string): ParsedGitWebUrl {
  const trimmed = raw.trim();
  const base = normalizeGithubHost(trimmed);
  const lower = base.toLowerCase();

  let schemeLen = 0;
  if (lower.startsWith("https://")) schemeLen = "https://".length;
  else if (lower.startsWith("http://")) schemeLen = "http://".length;
  else {
    return {
      repoUrl: base,
      branch: null,
      strippedWebPath: false,
      repoName: repoNameFromUrl(base),
    };
  }

  const withoutQ = base.split(/[?#]/)[0] ?? base;
  const afterScheme = withoutQ.slice(schemeLen);
  const slashIdx = afterScheme.indexOf("/");
  if (slashIdx < 0) {
    return {
      repoUrl: withoutQ,
      branch: null,
      strippedWebPath: false,
      repoName: repoNameFromUrl(withoutQ),
    };
  }

  const origin = withoutQ.slice(0, schemeLen + slashIdx);
  const path = afterScheme.slice(slashIdx).replace(/\/+$/, "");

  // ① GitLab style: `/<group>/<...>/<repo>/-/tree/<branch>[/...]` or `/-/blob/...`
  for (const marker of ["/-/tree/", "/-/blob/"]) {
    const pos = path.indexOf(marker);
    if (pos > 0) {
      const repoPath = path.slice(0, pos);
      const repoSegs = repoPath.split("/").filter(Boolean);
      if (repoSegs.length >= 2) {
        const tail = path.slice(pos + marker.length);
        const branchSeg = tail.split("/")[0];
        const repoUrl = `${origin}${repoPath}`;
        return {
          repoUrl,
          branch: branchFromRefSegment(branchSeg),
          strippedWebPath: true,
          repoName: repoNameFromUrl(repoUrl),
        };
      }
    }
  }

  const segments = path.split("/").filter(Boolean);

  // ② Gitea / Forgejo style: `/<owner>/<repo>/src/branch/<branch>[/...]`
  if (segments.length >= 5 && segments[2] === "src" && segments[3] === "branch") {
    const repoUrl = `${origin}/${segments[0]}/${segments[1]}`;
    return {
      repoUrl,
      branch: branchFromRefSegment(segments[4]),
      strippedWebPath: true,
      repoName: repoNameFromUrl(repoUrl),
    };
  }

  // ③ GitHub / Gitee / generic style: `/<owner>/<repo>/(tree|blob)/<branch>[/...]`
  if (segments.length >= 4 && (segments[2] === "tree" || segments[2] === "blob")) {
    const repoUrl = `${origin}/${segments[0]}/${segments[1]}`;
    return {
      repoUrl,
      branch: branchFromRefSegment(segments[3]),
      strippedWebPath: true,
      repoName: repoNameFromUrl(repoUrl),
    };
  }

  const repoUrl = path ? `${origin}${path}` : origin;
  return {
    repoUrl,
    branch: null,
    strippedWebPath: false,
    repoName: repoNameFromUrl(repoUrl),
  };
}

/** Deduplication key matching backend `canonical_git_url_key`. */
export function canonicalGitUrlKey(raw: string): string {
  const { repoUrl } = parseGitWebUrl(raw);
  const cleaned = repoUrl.replace(/\/+$/, "").replace(/\.git$/i, "");
  return cleaned.toLowerCase().startsWith("https://github.com/")
    ? cleaned.toLowerCase()
    : cleaned;
}

/** Turn multi-line raw git stderr into a short human-readable toast summary. */
export function summarizeCloneError(raw: string): string {
  const text = (raw || "").trim();
  if (!text) return "请检查仓库地址或网络连接";
  const lower = text.toLowerCase();
  if (lower.includes("repository") && lower.includes("not found")) {
    return "仓库不存在或无访问权限";
  }
  if (lower.includes("authentication failed") || lower.includes("could not read username")) {
    return "鉴权失败，请检查仓库权限或 SSH/凭据配置";
  }
  if (lower.includes("remote branch") && lower.includes("not found")) {
    return "指定分支不存在，请检查分支名";
  }
  if (lower.includes("timed out")) {
    return "克隆超时，请检查网络或代理设置";
  }
  if (lower.includes("could not resolve host") || lower.includes("unable to access")) {
    return "无法连接远端主机，请检查网络或代理设置";
  }
  const fatalLine = text
    .split("\n")
    .map((l) => l.trim())
    .find((l) => l.toLowerCase().startsWith("fatal:"));
  const concise = fatalLine ?? text.split("\n")[0] ?? text;
  return concise.length > 90 ? `${concise.slice(0, 90)}…` : concise;
}
