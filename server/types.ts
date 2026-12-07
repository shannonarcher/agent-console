// Shared types for the console server and its websocket protocol.

export type EngineName = "claude" | "grok" | "mock";
export type Effort = "low" | "medium" | "high";
export type PermMode = "auto" | "ask";
export type NodeStatus = "idle" | "working" | "waiting" | "starting" | "ended";

export interface TreeNode {
  id: string;
  parent: string | null;
  title: string;
  engine: EngineName;
  model: string;
  effort: Effort;
  perm_mode: PermMode;
  allow_always: string[];
  session_id: string | null;
  status: NodeStatus;
  archived: boolean;
  readonly: boolean; // subagent nodes are read-only
  cwd: string;
  created: number;
  updated: number;
  usage: Usage;
  queue: string[];
}

export interface Usage {
  context: number; // tokens currently in context
  window: number; // context window size
  input: number;
  output: number;
  cost: number; // USD
  turns: number;
}

export interface TreeFile {
  nodes: TreeNode[];
  nextAgent: number;
  nextSub: number;
}

// One line of state/<node>.jsonl. `seq` is assigned by the store.
export type TranscriptEvent =
  | { kind: "user"; text: string }
  | { kind: "text"; text: string }
  | { kind: "thinking"; text: string }
  | {
      kind: "tool_call";
      id: string;
      name: string;
      toolKind: string;
      input: unknown;
      title: string;
      status: "running" | "done" | "failed";
      output?: string;
    }
  | {
      kind: "approval";
      id: string;
      name: string;
      toolKind: string;
      input: unknown;
      title: string;
      reason: string | null;
      status: "pending" | "allowed" | "denied";
      by?: "auto" | "rule" | "user" | "always";
    }
  | { kind: "subagent"; id: string; title: string; status: "running" | "done" }
  | { kind: "stop"; reason: string; cost?: number; duration_ms?: number }
  | { kind: "status"; text: string }
  | { kind: "error"; text: string };

export type StoredEvent = TranscriptEvent & { seq: number; ts: number };

export interface ThemeSettings {
  theme: string;
  accent: string | null;
  stripe: boolean;
}

// Client -> server ops
export type ClientOp =
  | {
      op: "spawn";
      parent?: string | null;
      engine: EngineName;
      model?: string;
      effort?: Effort;
      title?: string;
      cwd?: string;
      mode?: PermMode;
      prompt?: string;
    }
  | { op: "send"; node: string; text: string }
  | { op: "send_now"; node: string }
  | { op: "unqueue"; node: string; index: number }
  | { op: "open"; node: string; before?: number }
  | { op: "approve"; node: string; id: string; decision: "allow" | "deny" | "always"; message?: string }
  | { op: "interrupt"; node: string }
  | { op: "end"; node: string }
  | { op: "resume"; node: string }
  | { op: "archive"; node: string }
  | { op: "restore"; node: string }
  | { op: "delete"; node: string }
  | { op: "rename"; node: string; title: string }
  | { op: "mode"; node: string; mode: PermMode }
  | { op: "model"; node: string; model?: string; effort?: Effort }
  | { op: "theme"; settings: Partial<ThemeSettings> }
  | { op: "end_idle" };

// Server -> client messages
export type ServerMsg =
  | { type: "hello"; tree: TreeNode[]; theme: ThemeSettings; engines: EngineInfo[]; cwd: string }
  | { type: "tree"; tree: TreeNode[] }
  | { type: "node"; node: TreeNode }
  | { type: "history"; node: string; events: StoredEvent[]; hasMore: boolean; before?: number }
  | { type: "event"; node: string; event: StoredEvent }
  | { type: "update"; node: string; event: StoredEvent } // an existing event changed
  | { type: "delta"; node: string; block: "text" | "thinking"; text: string; index: number; t?: number }
  | { type: "turn"; node: string; state: "start" | "end" }
  | { type: "toast"; level: "info" | "error"; text: string }
  | { type: "removed"; node: string };

export interface EngineInfo {
  name: EngineName;
  label: string;
  models: string[];
  defaultModel: string;
  available: boolean;
  note?: string;
}
