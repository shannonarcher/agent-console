// Persistence: state/tree.json for the tree, state/<node>.jsonl per transcript,
// state/theme.json for settings. Everything is local files; no database.
import {
  mkdirSync,
  existsSync,
  readFileSync,
  writeFileSync,
  appendFileSync,
  renameSync,
  unlinkSync,
} from "node:fs";
import { join } from "node:path";
import type { TreeFile, TreeNode, StoredEvent, TranscriptEvent, ThemeSettings } from "./types";

export class Store {
  private tree: TreeFile;
  private seqs = new Map<string, number>();
  private cache = new Map<string, StoredEvent[]>();
  private saveTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(public dir: string) {
    mkdirSync(dir, { recursive: true });
    this.tree = this.loadTree();
  }

  private treePath() {
    return join(this.dir, "tree.json");
  }

  private loadTree(): TreeFile {
    const p = this.treePath();
    if (!existsSync(p)) return { nodes: [], nextAgent: 1, nextSub: 1 };
    try {
      const t = JSON.parse(readFileSync(p, "utf8")) as TreeFile;
      // Nothing is spawned on startup: every agent comes back ended and resumes on the next message.
      for (const n of t.nodes) {
        n.status = "ended";
        n.queue ??= [];
        n.allow_always ??= [];
        n.usage ??= { context: 0, window: 200000, input: 0, output: 0, cost: 0, turns: 0 };
      }
      return t;
    } catch (e) {
      console.error("tree.json unreadable, starting empty:", e);
      return { nodes: [], nextAgent: 1, nextSub: 1 };
    }
  }

  nodes(): TreeNode[] {
    return this.tree.nodes;
  }

  get(id: string): TreeNode | undefined {
    return this.tree.nodes.find((n) => n.id === id);
  }

  newId(sub: boolean): string {
    return sub ? `s${this.tree.nextSub++}` : `a${this.tree.nextAgent++}`;
  }

  add(node: TreeNode) {
    this.tree.nodes.push(node);
    this.saveTree();
  }

  remove(id: string) {
    this.tree.nodes = this.tree.nodes.filter((n) => n.id !== id);
    this.cache.delete(id);
    this.seqs.delete(id);
    const p = this.transcriptPath(id);
    if (existsSync(p)) {
      try {
        unlinkSync(p);
      } catch {}
    }
    this.saveTree();
  }

  descendants(id: string): TreeNode[] {
    const out: TreeNode[] = [];
    const walk = (pid: string) => {
      for (const n of this.tree.nodes) {
        if (n.parent === pid) {
          out.push(n);
          walk(n.id);
        }
      }
    };
    walk(id);
    return out;
  }

  // Debounced write so bursts of status changes do not hammer the disk.
  saveTree() {
    if (this.saveTimer) return;
    this.saveTimer = setTimeout(() => {
      this.saveTimer = null;
      this.flushTree();
    }, 50);
  }

  flushTree() {
    if (this.saveTimer) {
      clearTimeout(this.saveTimer);
      this.saveTimer = null;
    }
    const p = this.treePath();
    const tmp = p + ".tmp";
    writeFileSync(tmp, JSON.stringify(this.tree, null, 2));
    renameSync(tmp, p);
  }

  transcriptPath(id: string) {
    return join(this.dir, `${id}.jsonl`);
  }

  private load(id: string): StoredEvent[] {
    const cached = this.cache.get(id);
    if (cached) return cached;
    const raw: any[] = [];
    const p = this.transcriptPath(id);
    if (existsSync(p)) {
      for (const line of readFileSync(p, "utf8").split("\n")) {
        if (!line.trim()) continue;
        try {
          raw.push(JSON.parse(line));
        } catch {}
      }
    }
    // Patch lines ({patch: seq, ...changes}) are folded into their target events.
    const out: StoredEvent[] = [];
    const bySeq = new Map<number, StoredEvent>();
    for (const r of raw) {
      if (r.patch !== undefined) {
        const t = bySeq.get(r.patch);
        if (t) {
          const { patch, ts, ...changes } = r;
          Object.assign(t, changes);
        }
      } else {
        bySeq.set(r.seq, r);
        out.push(r);
      }
    }
    this.cache.set(id, out);
    this.seqs.set(id, out.length ? out[out.length - 1].seq : 0);
    return out;
  }

  append(id: string, ev: TranscriptEvent): StoredEvent {
    const evs = this.load(id);
    const seq = (this.seqs.get(id) ?? 0) + 1;
    this.seqs.set(id, seq);
    const stored = { ...ev, seq, ts: Date.now() } as StoredEvent;
    evs.push(stored);
    appendFileSync(this.transcriptPath(id), JSON.stringify(stored) + "\n");
    return stored;
  }

  // Update an existing event (e.g. approval decided, tool finished). The on-disk
  // log stays append-only: a patch line is written and folded in on load.
  patch(id: string, seq: number, changes: Record<string, unknown>): StoredEvent | null {
    const evs = this.load(id);
    const ev = evs.find((e) => e.seq === seq);
    if (!ev) return null;
    Object.assign(ev, changes);
    appendFileSync(this.transcriptPath(id), JSON.stringify({ patch: seq, ts: Date.now(), ...changes }) + "\n");
    return ev;
  }

  events(id: string): StoredEvent[] {
    return this.load(id);
  }

  find(id: string, pred: (e: StoredEvent) => boolean): StoredEvent | undefined {
    return this.load(id).find(pred);
  }

  page(id: string, limit: number, before?: number): { events: StoredEvent[]; hasMore: boolean } {
    const all = this.load(id);
    const upto = before ? all.filter((e) => e.seq < before) : all;
    const start = Math.max(0, upto.length - limit);
    return { events: upto.slice(start), hasMore: start > 0 };
  }

  // Theme settings
  private themePath() {
    return join(this.dir, "theme.json");
  }
  loadTheme(): ThemeSettings {
    const d: ThemeSettings = { theme: "system", accent: null, stripe: true };
    try {
      if (existsSync(this.themePath())) return { ...d, ...JSON.parse(readFileSync(this.themePath(), "utf8")) };
    } catch {}
    return d;
  }
  saveTheme(t: ThemeSettings) {
    writeFileSync(this.themePath(), JSON.stringify(t, null, 2));
  }
}
