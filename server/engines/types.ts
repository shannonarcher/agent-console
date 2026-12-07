// The engine interface every backend (Claude, Grok, mock) implements.
import type { Effort } from "../types";

export type EngineEvent =
  | { kind: "init"; sessionId: string; model?: string }
  | { kind: "delta"; block: "text" | "thinking"; text: string; parent?: string | null }
  | { kind: "text"; text: string; parent?: string | null }
  | { kind: "thinking"; text: string; parent?: string | null }
  | { kind: "tool_call"; id: string; name: string; input: unknown; title?: string; toolKind?: string; parent?: string | null }
  | { kind: "tool_update"; id: string; status?: "running" | "done" | "failed"; output?: string; title?: string; parent?: string | null }
  | { kind: "tool_result"; id: string; output: string; isError: boolean; parent?: string | null }
  | {
      kind: "permission";
      id: string;
      name: string;
      input: unknown;
      title?: string;
      toolKind?: string;
      // ACP-style options, when the engine offers them
      options?: { optionId: string; name: string; kind: string }[];
      parent?: string | null;
    }
  | { kind: "permission_cancel"; id: string }
  | { kind: "usage"; context?: number; window?: number; input?: number; output?: number; cost?: number }
  | { kind: "stop"; reason: string; cost?: number; duration_ms?: number }
  | { kind: "status"; text: string }
  | { kind: "error"; message: string }
  | { kind: "exit"; code: number | null };

export interface EngineStartOpts {
  model: string;
  effort: Effort;
  cwd: string;
  resumeSessionId?: string | null;
  systemPromptAppend?: string;
  onEvent: (e: EngineEvent) => void;
}

export interface EngineSession {
  send(text: string): void;
  interrupt(): void;
  respondPermission(id: string, decision: "allow" | "deny", opts?: { message?: string; always?: boolean }): void;
  end(): void;
  readonly pid: number | undefined;
  readonly alive: boolean;
}

export interface Engine {
  name: "claude" | "grok" | "mock";
  label: string;
  models: string[];
  defaultModel: string;
  available(): { ok: boolean; note?: string };
  start(opts: EngineStartOpts): EngineSession;
}

// Split a byte stream into lines and hand each non-empty one to the callback.
export async function readLines(stream: ReadableStream<Uint8Array>, onLine: (line: string) => void, onEnd?: () => void) {
  const reader = stream.getReader();
  const dec = new TextDecoder();
  let buf = "";
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buf += dec.decode(value, { stream: true });
      let i: number;
      while ((i = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, i).replace(/\r$/, "");
        buf = buf.slice(i + 1);
        if (line.trim()) onLine(line);
      }
    }
    if (buf.trim()) onLine(buf);
  } catch (e) {
    // stream closed
  } finally {
    onEnd?.();
  }
}
