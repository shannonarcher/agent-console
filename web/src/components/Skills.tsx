// The Skills view (a rail tab): the shared skills library with search, each skill's steps
// rendered, edit in place (the whole SKILL.md), delete, and which agents loaded it lately.
// Also the two cards in chat: a skill was created/changed/deleted, and a draft PR a coding
// child opened (with open PR, ask to revise and close child).
import { createEffect, createSignal, For, on, Show } from "solid-js";
import { md } from "../markdown";
import { keptDraft } from "../kept";
import { savedSkill, send, setSavedSkill, skills, skillText, tree, openNode } from "../store";
import { bodyOf, changeLine, checksSummary, filterSkills, NEW_SKILL, PR_LABEL, reviseBrief, usedLine, type Check } from "../skills";
import { since } from "../tasks";
import type { Ev, Skill } from "../types";
import { confirmDialog } from "./Dialogs";
import { DoneArchive } from "./Cleanup";
import { Icon } from "./icons";

/** The skill open in the view (a card's Open sets it). */
export const [openSkill, setOpenSkill] = createSignal<string | null>(null);

const [now, setNow] = createSignal(Date.now());
let clockTimer = 0;
function useClock() {
  if (!clockTimer) clockTimer = window.setInterval(() => setNow(Date.now()), 30_000);
}
const ago = (ms: number) => `${since(ms, now())} ago`;

function Editor(p: { slug: string | null; text: string; done: () => void }) {
  let ta!: HTMLTextAreaElement;
  let why!: HTMLInputElement;
  return (
    <form
      class="skill-edit"
      id="skill-editor"
      onSubmit={(e) => {
        e.preventDefault();
        send({ op: "skill_save", slug: p.slug, text: ta.value, why: why.value.trim() || undefined });
        p.done();
      }}
    >
      <textarea ref={ta} rows={16} spellcheck={false} aria-label="SKILL.md" value={p.text} />
      <label>
        Why <input ref={why} name="why" placeholder="What this change fixes or adds (shown in Main's chat)" autocomplete="off" />
      </label>
      <div class="dlg-actions">
        <button type="button" class="btn" onClick={p.done}>
          Cancel
        </button>
        <button type="submit" class="btn primary">
          Save skill
        </button>
      </div>
      <p class="hint">The frontmatter's name, description and when_to_use make up the catalog line every agent sees from its next start.</p>
    </form>
  );
}

function SkillItem(p: { k: Skill }) {
  const open = () => openSkill() === p.k.slug;
  const [editing, setEditing] = createSignal(false);
  const text = () => skillText[p.k.slug]?.text;
  createEffect(() => {
    if (open() && text() === undefined) send({ op: "skill_get", slug: p.k.slug });
  });
  // changed since (an edit here, or an agent's save_skill): read it again
  createEffect(
    on(
      () => p.k.updated,
      () => {
        if (open()) send({ op: "skill_get", slug: p.k.slug });
      },
      { defer: true },
    ),
  );
  const used = () => usedLine(p.k, ago);
  return (
    <li class={"skill" + (open() ? " open" : "")} data-skill={p.k.slug}>
      <button type="button" class="sk-head" aria-expanded={open()} onClick={() => (setOpenSkill(open() ? null : p.k.slug), setEditing(false))}>
        <span class="sk-ic">
          <Icon name="book" />
        </span>
        <span class="sk-name">{p.k.slug}</span>
        <span class="grow" />
        <Show when={p.k.files.length}>
          <span class="tag">{`${p.k.files.length} file${p.k.files.length === 1 ? "" : "s"}`}</span>
        </Show>
        <span class="sk-chev">
          <Icon name="chevron" />
        </span>
      </button>
      <div class="sk-desc">{p.k.description}</div>
      <Show when={p.k.when_to_use}>
        <div class="sk-when">
          <b>Use when</b> {p.k.when_to_use}
        </div>
      </Show>
      <div class="sk-meta">
        <span class={"sk-used" + (used() ? "" : " none")}>{used() ? `Used by ${used()}` : "Not used yet"}</span>
        <Show when={changeLine(p.k)}>
          <span class="sk-change" title={changeLine(p.k)}>
            {changeLine(p.k)}
          </span>
        </Show>
      </div>
      <Show when={open()}>
        <div class="sk-open">
          <Show when={!editing()} fallback={<Editor slug={p.k.slug} text={text() ?? ""} done={() => setEditing(false)} />}>
            <Show when={text() !== undefined} fallback={<p class="hint">Loading…</p>}>
              <div class="sk-body md" innerHTML={md(bodyOf(text()!))} />
              <Show when={skillText[p.k.slug]?.files.length}>
                <div class="sk-files">
                  <For each={skillText[p.k.slug]!.files}>{(f) => <code>{f}</code>}</For>
                </div>
              </Show>
            </Show>
            <div class="acts">
              <button type="button" class="btn small" id={`edit-${p.k.slug}`} onClick={() => setEditing(true)} disabled={text() === undefined}>
                <Icon name="pencil" />
                Edit
              </button>
              <span class="grow" />
              <button
                type="button"
                class="icon-btn"
                title="Delete this skill"
                aria-label={`Delete ${p.k.slug}`}
                onClick={() => confirmDialog("Delete skill?", `Delete "${p.k.slug}" from the shared library. Agents stop seeing it from their next start.`, () => send({ op: "skill_delete", slug: p.k.slug }))}
              >
                <Icon name="trash" />
              </button>
            </div>
          </Show>
        </div>
      </Show>
    </li>
  );
}

export function SkillsTab() {
  useClock();
  const [q, setQ] = createSignal("");
  const [adding, setAdding] = createSignal(false);
  const list = () => filterSkills(skills(), q());
  // a skill this browser just created opens
  createEffect(() => {
    const s = savedSkill();
    if (s && skills().some((k) => k.slug === s)) {
      setOpenSkill(s);
      setSavedSkill(null);
    }
  });
  return (
    <div class="rail-form skills" id="skills-view">
      <div class="rt-top">
        <input id="skill-search" type="search" placeholder="Search skills" aria-label="Search skills" value={q()} onInput={(e) => setQ(e.currentTarget.value)} autocomplete="off" />
        <Show when={!adding()}>
          <button type="button" class="btn small" id="btn-new-skill" onClick={() => setAdding(true)}>
            <Icon name="plus" />
            New skill
          </button>
        </Show>
      </div>
      <Show when={adding()}>
        <Editor slug={null} text={NEW_SKILL} done={() => setAdding(false)} />
      </Show>
      <p class="hint">{`${skills().length} skill${skills().length === 1 ? "" : "s"}, shared by every agent: each sees a one-line catalog and loads the steps when a task fits.`}</p>
      <ul class="skill-list" id="skill-list">
        <For each={list()} fallback={<li class="hint">{q() ? "No skill matches." : "No skills yet."}</li>}>
          {(k) => <SkillItem k={k} />}
        </For>
      </ul>
    </div>
  );
}

const ACTION_VERB: Record<string, string> = { created: "New skill", updated: "Skill updated", deleted: "Skill deleted" };

/** A skill was created, changed or deleted: who, why, what changed. */
export function SkillChangeCard(p: { ev: Ev; showSkill: (slug: string) => void }) {
  const slug = () => String(p.ev.slug ?? "");
  const who = () => (p.ev.by ? String(p.ev.by_title ?? p.ev.by) : "you");
  const deleted = () => p.ev.action === "deleted";
  return (
    <div class={"row xcard skill-card " + String(p.ev.action ?? "")} data-seq={p.ev.seq} data-skill={slug()}>
      <div class="head">
        <span class="kind-ic skill-ic">
          <Icon name="book" />
        </span>
        <span class="label">{ACTION_VERB[String(p.ev.action)] ?? "Skill"}</span>
        <span class="title sk-title">{slug()}</span>
        <span class="facts">{`by ${who()} · ${String(p.ev.diff ?? "")}`}</span>
        <span class="grow" />
        <Show when={!deleted() && skills().some((k) => k.slug === slug())}>
          <button type="button" class="btn small open" onClick={() => p.showSkill(slug())}>
            Open <Icon name="open" />
          </button>
        </Show>
      </div>
      <Show when={p.ev.description}>
        <div class="sk-desc">{String(p.ev.description)}</div>
      </Show>
      <Show when={p.ev.why}>
        <div class="why">
          <span class="lbl">Why</span>
          {String(p.ev.why)}
        </div>
      </Show>
    </div>
  );
}

/** A coding child's draft PR (or why there is none): stats, checks, link and actions. */
export function PrCard(p: { ev: Ev }) {
  // kept outside the component so a card scrolled out of the virtualized log keeps its state
  const d = keptDraft("pr:" + p.ev.seq, () => {
    const [revising, setRevising] = createSignal(false);
    const [sent, setSent] = createSignal("");
    return { revising, setRevising, sent, setSent, text: "" };
  });
  const { revising, setRevising, sent, setSent } = d;
  const state = () => String(p.ev.state ?? "");
  const ok = () => state() === "draft";
  const child = () => String(p.ev.child ?? "");
  const n = () => tree.nodes[child()];
  const checks = () => (p.ev.checks as Check[] | undefined) ?? [];
  const url = () => (typeof p.ev.url === "string" ? p.ev.url : undefined);
  const files = () => (p.ev.file_list as { path: string; added: number; removed: number }[] | undefined) ?? [];
  let ta!: HTMLTextAreaElement;
  return (
    <div class={"row xcard pr-card " + state()} data-seq={p.ev.seq} data-child={child()} data-state={state()}>
      <div class="head">
        <span class={"kind-ic pr-ic" + (ok() ? " ok" : " warn")}>
          <Icon name="pr" />
        </span>
        <span class="label">{(PR_LABEL[state()] ?? "PR") + (p.ev.updated ? " updated" : "")}</span>
        <Show when={url()} fallback={<span class="title pr-title">{String(p.ev.title ?? "")}</span>}>
          <a class="title pr-title" href={url()} target="_blank" rel="noopener">
            {`${String(p.ev.title ?? "")}`}
            <span class="num">{` #${String(p.ev.number ?? "")}`}</span>
          </a>
        </Show>
      </div>
      <div class="pr-where">
        <span class="repo">{String(p.ev.repo ?? "")}</span>
        <code>{String(p.ev.branch ?? "")}</code>
        <span class="arrow">→</span>
        <code>{String(p.ev.base ?? "")}</code>
        <span class="by">
          {"by "}
          <a href={"?chat=" + child()} onClick={(e) => (e.preventDefault(), openNode(child()))}>
            {String(p.ev.child_title ?? child())}
          </a>
        </span>
      </div>
      <Show when={p.ev.summary}>
        <div class="pr-summary">{String(p.ev.summary)}</div>
      </Show>
      <div class="pr-stats">
        <span>{`${Number(p.ev.files ?? 0)} file${Number(p.ev.files) === 1 ? "" : "s"}`}</span>
        <span class="add">{`+${Number(p.ev.additions ?? 0)}`}</span>
        <span class="del">{`−${Number(p.ev.deletions ?? 0)}`}</span>
        <Show when={p.ev.commit}>
          <code class="sha">{String(p.ev.commit)}</code>
        </Show>
        <span class={"checks " + (checks().some((c) => !c.ok) ? "bad" : "good")}>{checksSummary(checks())}</span>
      </div>
      <Show when={checks().length}>
        <ul class="pr-checks">
          <For each={checks()}>
            {(c) => (
              <li class={c.ok ? "ok" : "bad"} title={c.tail || undefined}>
                <Icon name={c.ok ? "check" : "x"} />
                <code>{c.cmd}</code>
                <span class="secs">{`${c.secs}s`}</span>
              </li>
            )}
          </For>
        </ul>
      </Show>
      <Show when={files().length}>
        <details class="pr-files">
          <summary>Files</summary>
          <ul>
            <For each={files()}>
              {(f) => (
                <li>
                  <code>{f.path}</code>
                  <span class="add">{`+${f.added}`}</span>
                  <span class="del">{`−${f.removed}`}</span>
                </li>
              )}
            </For>
          </ul>
        </details>
      </Show>
      <Show when={!ok() && p.ev.message}>
        <div class="pr-problem">{String(p.ev.message)}</div>
      </Show>
      <Show when={sent()}>
        <div class="hint pr-sent">{sent()}</div>
      </Show>
      <Show when={revising()}>
        <form
          class="pr-revise"
          onSubmit={(e) => {
            e.preventDefault();
            if (!ta.value.trim()) return;
            send({ op: "redirect", node: child(), brief: reviseBrief(url(), ta.value) });
            setRevising(false);
            setSent("Sent: the child is revising; the PR updates when it closes out again.");
          }}
        >
          <textarea ref={(el) => ((ta = el), (el.value = d.text))} onInput={(e) => (d.text = e.currentTarget.value)} rows={3} placeholder="What should change? e.g. keep the old label as a tooltip" aria-label="What to revise" />
          <div class="dlg-actions">
            <button type="button" class="btn small" onClick={() => setRevising(false)}>
              Cancel
            </button>
            <button type="submit" class="btn small primary">
              Send to child
            </button>
          </div>
        </form>
      </Show>
      <div class="acts">
        <Show when={url()}>
          <a class="btn small primary" href={url()} target="_blank" rel="noopener">
            Open PR <Icon name="open" />
          </a>
        </Show>
        <Show when={n() && !revising()}>
          <button type="button" class="btn small" onClick={() => setRevising(true)}>
            <Icon name="pencil" />
            Ask to revise
          </button>
        </Show>
        <Show when={n()}>
          <button type="button" class="btn small ghost" disabled={n()!.status === "ended"} onClick={() => send({ op: "end", node: child() })}>
            {n()!.status === "ended" ? "Child closed" : "Close child"}
          </button>
        </Show>
        <DoneArchive child={child()} />
      </div>
    </div>
  );
}
