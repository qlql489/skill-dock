// 共享目录节点（~/.agents/skills）的关联助手 —— 「谁接收安装」的单一口径。
//
// 后端 symlinks::install/uninstall 会把关联 Agent 的安装重定向到节点并把
// 台账记在节点名下；前端所有「选安装位」的地方（库页徽章、技能详情网格、
// 组合应用、添加来源向导）都从这里取目标列表，保证 UI 与台账口径一致。

import type { AgentTarget, StateSnapshot } from "./types";

/** 共享目录节点的固定 id（与后端 default_targets 同款）。 */
export const SHARED_NODE_ID = "agents-shared";

/** 共享目录节点本身（全库只有一个）。 */
export function sharedNode(targets: AgentTarget[]): AgentTarget | undefined {
  return targets.find((t) => t.is_shared_dir);
}

/** 节点的关联子项（不论启用与否）。 */
export function linkedChildren(nodeId: string, targets: AgentTarget[]): AgentTarget[] {
  return targets.filter((t) => !t.is_shared_dir && t.linked_to === nodeId);
}

/**
 * 安装位目标：已启用的目标，共享节点固定第一位；当节点启用时，其关联
 * 子项不再单列（安装统一落节点）。节点停用时子项回落自己的目录，重新
 * 成为安装位。
 */
export function installationTargets(snap: Pick<StateSnapshot, "targets">): AgentTarget[] {
  const enabled = snap.targets.filter((t) => t.enabled);
  const node = enabled.find((t) => t.is_shared_dir);
  if (!node) return enabled;
  return [node, ...enabled.filter((t) => !t.is_shared_dir && t.linked_to !== node.id)];
}
