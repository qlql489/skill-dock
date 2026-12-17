---
name: skilldock
description: Manage AI agent skills end-to-end through the SkillDock CLI — inspect status, manage local/Git/zip sources, discover & adopt unmanaged skills, migrate skills between local repos, search & install from the skill market, organize skill groups, install/uninstall agent links, and repair broken symlinks. Use whenever the user asks to find, add, install, uninstall, migrate, update, adopt, organize, or troubleshoot skills across agents (Claude Code, Codex, Cursor, Gemini CLI, etc.).
---

# SkillDock CLI

SkillDock manages a central skill library (local folders, Git repos, archives, and market downloads) and links skills into agent directories via symlinks. Project-level workspace skills remain in the desktop app; almost everything else can be automated directly through this CLI.

## How to call it

Use this command on this machine:

    {{CLI}}

If `skilldock` is on PATH you can call that directly — both are the same tool. **Always pass `--json`** when parsing results.

## Inspect before acting

    {{CLI}} status --json
    {{CLI}} agents list --json
    {{CLI}} sources list --json
    {{CLI}} skills list [--source <src>] [--agent <id>] [--query <text>] --json
    {{CLI}} skills show <skill> --json
    {{CLI}} discover [--agent <id>] [--unmanaged-only] --json
    {{CLI}} doctor --json

- `<skill>` accepts a full id, name, or directory path. Ambiguous names fail with `CONFLICT` and return `candidates` — retry with the full id.
- `<source>` accepts an id, name, path, or `vault` (central vault).

## Manage sources (local / Git / zip)

    {{CLI}} sources add local <dir> [--name <name>] --json
    {{CLI}} sources add git <url> [--name <name>] [--branch <branch>] --json
    {{CLI}} sources add zip <file> [--name <name>] --json
    {{CLI}} sources rescan [<source>] --json
    {{CLI}} sources check-updates [<source>] --json
    {{CLI}} sources update [<source>] [--dry-run] --json
    {{CLI}} sources remove <source> --yes --json

- `sources add git` automatically strips GitHub/GitLab/Gitee `/tree/<branch>/...` or `/blob/...` web subpaths to the root repo URL and infers the branch.

## Discover, adopt, migrate, and delete skills

    {{CLI}} discover --unmanaged-only --json
    {{CLI}} adopt <real_path> [--to-source <source>] [--dry-run] --json
    {{CLI}} skills migrate <skill> --to-source <source|vault> [--dry-run] --json
    {{CLI}} skills delete <skill> --yes [--dry-run] --json

- `adopt` copies an unmanaged skill into the vault (or target local source) and repoints all existing symlinks without breaking links.
  - **Destination selection rule**: If the user did not explicitly name a destination repo for `adopt`, ALWAYS run `{{CLI}} sources list --json` first and inspect all `kind: "local"` sources (plus `vault` if not yet registered). When **more than one** local repository exists, list them and **ask the user which destination to adopt into** before executing `adopt` — never silently default to the vault.
- `skills migrate` moves a skill from one local repository to another, repoints all associated symlinks (agent dirs + registered projects), updates groups/ledger, and moves the old dir to Trash. Fails cleanly if the destination already has a folder with the same name.

## Install, uninstall, groups, and agents

Always preview mutations with `--dry-run` when impact is non-trivial:

    {{CLI}} install <skill> --to <agent>[,<agent>...] [--replace] [--dry-run] --json
    {{CLI}} uninstall <skill> [--from <agent>[,<agent>...]] [--dry-run] --json
    {{CLI}} agents enable <agent> --json
    {{CLI}} agents disable <agent> --json
    {{CLI}} groups list --json
    {{CLI}} groups create <name> [--skills <s1,s2...>] --json
    {{CLI}} groups update <group> [--name <n>] [--add <...>] [--remove <...>] --json
    {{CLI}} groups apply <group> --to <agents> [--action install|uninstall] [--dry-run] --json
    {{CLI}} groups delete <group> --yes --json

- A real directory or file at a link path is **never** overwritten. Conflicts fail with exit 4 (`CONFLICT`); use `--replace` (for symlinks only) after confirming with the user.
- Installing is idempotent (`already-installed`). Uninstalling removes links only.

## Skill market & self-healing

    {{CLI}} market search <query> [--provider skills.sh|clawhub|skillhub] [--limit 10] --json
    {{CLI}} market install <skill_id> --source <owner/repo> [--provider skills.sh] [--to <agents>] --json
    {{CLI}} doctor --fix [--dry-run] --json

- `market install` also accepts `<owner/repo>:<skill_id>` shorthand and optionally links the downloaded skill into `--to <agents>` in one step.
- `doctor --fix` repairs broken/stale symlinks and prunes dead ledger records without touching real directories or files.

## Output contract & exit codes

With `--json`, every command outputs one JSON envelope:

    {"schema_version":1,"ok":true,"data":{...},"warnings":[]}
    {"schema_version":1,"ok":false,"error":{"code":"...","message":"...","data":{...}}}

Exit codes: `0` ok · `1` internal · `2` usage · `3` not found · `4` conflict · `5` state busy · `6` confirmation required (`--yes`). Run `{{CLI}} schema --json` for the complete live contract.

Writes automatically forward over SkillDock's control socket when the desktop app is running, so the GUI updates in real time. On exit `5` (`BUSY`), retry once; if it persists, ask the user to close SkillDock and retry.

## Safety rules (Never)

- Never edit `state.json` or data-directory files by hand.
- Never silently adopt into the default vault when multiple local repositories exist and the user has not chosen one.
- Never run destructive commands (`skills delete`, `sources remove`, `groups delete`) with `--yes` without explicit user confirmation first.
- Never install into agents the user did not ask for.
