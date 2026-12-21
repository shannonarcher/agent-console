// The Knowledge tab (right rail): the learning system of the project the open agent works in.
// Switch it on once for a project (new, or made from a parent project); every agent of the
// project then reads its knowledge and its attached libraries, and writes learnings back. Here
// you approve or reject what they and the dreaming pass propose (one click each), attach the
// libraries you made (shared between projects), and edit the knowledge and library docs.
import { createEffect, createSignal, For, on, Show } from "solid-js";
import { md } from "../markdown";
import { knowledge, knowledgeVersion, send, tree } from "../store";
import { moveTargets, projectKey, proposalBody, proposalLine, proposedBy, targetLabel } from "../knowledge";
import { since } from "../tasks";
import type { Proposal, TreeNode } from "../types";
import { Icon } from "./icons";

const titleOf = (id: string) => tree.nodes[id]?.title;

function ProposalCard(p: { x: Proposal; attached: string[] }) {
  const pending = () => p.x.status === "pending";
  const decide = (approve: boolean, target?: string) => send({ op: "proposal_decide", id: p.x.id, approve, target });
  return (
    <li class={"kn-prop " + p.x.status} data-proposal={p.x.id}>
      <div class="kn-head">
        <span class="tag">{targetLabel(p.x)}</span>
        <span class="kn-line">{proposalLine(p.x)}</span>
        <Show when={!pending()}>
          <span class={"tag " + p.x.status}>{p.x.status}</span>
        </Show>
      </div>
      <div class="kn-body">{proposalBody(p.x)}</div>
      <Show when={p.x.action === "replace" && p.x.old}>
        <div class="kn-old">{`instead of: ${p.x.old}`}</div>
      </Show>
      <Show when={p.x.why}>
        <div class="kn-why">{p.x.why}</div>
      </Show>
      <Show when={p.x.evidence.length}>
        <ul class="kn-ev">
          <For each={p.x.evidence}>{(e) => <li>{e}</li>}</For>
        </ul>
      </Show>
      <div class="kn-meta">{`${proposedBy(p.x, titleOf)} · ${since(p.x.ts)} ago`}</div>
      <Show when={pending()}>
        <div class="acts">
          <button type="button" class="btn small primary" data-act="approve" onClick={() => decide(true)}>
            <Icon name="check" />
            Approve
          </button>
          <For each={moveTargets(p.x, p.attached)}>
            {(m) => (
              <button type="button" class="btn small" data-act="move" title="Approve it into this place instead" onClick={() => decide(true, m.target)}>
                {m.label}
              </button>
            )}
          </For>
          <button type="button" class="btn small" data-act="reject" onClick={() => decide(false)}>
            <Icon name="x" />
            Reject
          </button>
        </div>
      </Show>
    </li>
  );
}

function TextEditor(p: { text: string; save: (t: string) => void; done: () => void; label: string }) {
  let ta!: HTMLTextAreaElement;
  return (
    <div class="skill-edit">
      <textarea ref={ta} rows={14} spellcheck={false} aria-label={p.label} value={p.text} />
      <div class="dlg-actions">
        <button type="button" class="btn" onClick={p.done}>
          Cancel
        </button>
        <button
          type="button"
          class="btn primary"
          onClick={() => {
            p.save(ta.value);
            p.done();
          }}
        >
          Save
        </button>
      </div>
    </div>
  );
}

/** Make a library (shared knowledge any project can attach). */
function NewLibrary() {
  const [open, setOpen] = createSignal(false);
  const [name, setName] = createSignal("");
  const [desc, setDesc] = createSignal("");
  const go = () => {
    send({ op: "library_create", name: name(), description: desc() || undefined });
    setName("");
    setDesc("");
    setOpen(false);
  };
  return (
    <Show
      when={open()}
      fallback={
        <button type="button" class="btn small" id="library-new" onClick={() => setOpen(true)}>
          <Icon name="plus" />
          New library
        </button>
      }
    >
      <div class="kn-form">
        <input id="library-name" placeholder="Library name" aria-label="Library name" value={name()} onInput={(e) => setName(e.currentTarget.value)} autocomplete="off" />
        <input id="library-desc" placeholder="What it covers (optional)" aria-label="Description" value={desc()} onInput={(e) => setDesc(e.currentTarget.value)} autocomplete="off" />
        <div class="dlg-actions">
          <button type="button" class="btn" onClick={() => setOpen(false)}>
            Cancel
          </button>
          <button type="button" class="btn primary" id="library-create" disabled={!projectKey(name())} onClick={go}>
            Create
          </button>
        </div>
      </div>
    </Show>
  );
}

/** A folder with no learning system yet: switch it on, new or made from a parent project. */
function Start(p: { folder: string }) {
  const name = () => p.folder;
  const [from, setFrom] = createSignal("");
  const [libs, setLibs] = createSignal<string[]>([]);
  const [dream, setDream] = createSignal(false);
  const k = () => knowledge();
  const toggle = (l: string, on: boolean) => setLibs(on ? [...libs(), l] : libs().filter((x) => x !== l));
  const go = () => send({ op: "learning_set", project: name(), enabled: true, from: from() || undefined, libraries: libs(), dreaming: dream() });
  return (
    <section class="kn-start">
      <p class="hint">{`"${p.folder}" has no learning system yet. Switch it on once: every agent in the project, on any harness and including children, then reads what is recorded and writes what it learns back for you to approve.`}</p>
      <label class="lbl">
        Project key
        <input id="learning-name" readOnly value={name()} autocomplete="off" />
      </label>
      <label class="lbl">
        Start from
        <select id="learning-from" value={from()} onChange={(e) => setFrom(e.currentTarget.value)}>
          <option value="">Nothing: a new, empty project</option>
          <For each={k()?.projects ?? []}>{(x) => <option value={x.name}>{`A new project from ${x.name} (copy its knowledge and libraries)`}</option>}</For>
        </select>
      </label>
      <Show when={(k()?.libraries ?? []).length}>
        <div class="lbl">
          Libraries to attach
          <For each={k()!.libraries}>
            {(l) => (
              <label class="check">
                <input type="checkbox" checked={libs().includes(l.name)} onChange={(e) => toggle(l.name, e.currentTarget.checked)} /> {l.name}
                <Show when={l.description}>
                  <span class="hint">{` · ${l.description}`}</span>
                </Show>
              </label>
            )}
          </For>
        </div>
      </Show>
      <label class="check">
        <input type="checkbox" checked={dream()} onChange={(e) => setDream(e.currentTarget.checked)} /> Dream hourly: propose entries from what you say
      </label>
      <button type="button" class="btn primary" id="learning-start" onClick={go} disabled={!projectKey(name())}>
        Switch on the learning system
      </button>
      <NewLibrary />
    </section>
  );
}

export function KnowledgeTab(p: { n: TreeNode }) {
  const [editing, setEditing] = createSignal("");
  const [openDoc, setOpenDoc] = createSignal<{ library: string; name: string } | null>(null);
  createEffect(on([() => p.n.id, knowledgeVersion, openDoc], () => send({ op: "knowledge_get", node: p.n.id, library: openDoc()?.library, doc: openDoc()?.name })));
  const k = () => knowledge();
  createEffect(on(() => k()?.project, () => {
    setEditing("");
    setOpenDoc(null);
  }));
  const pending = () => (k()?.proposals ?? []).filter((x) => x.status === "pending");
  const decided = () => (k()?.proposals ?? []).filter((x) => x.status !== "pending");
  const dreamed = () => (k()?.dreamed_until ? `last dream ${since(k()!.dreamed_until!)} ago` : "no dream yet");
  const attached = () => k()?.attached ?? [];
  const setAttached = (l: string, on: boolean) => send({ op: "learning_set", project: k()!.project, enabled: !!k()!.learning, libraries: on ? [...attached(), l] : attached().filter((x) => x !== l) });
  return (
    <div class="rail-form knowledge" id="knowledge-view">
      <Show when={k()} fallback={<p class="hint">Loading…</p>}>
        <Show when={k()!.knowledge != null} fallback={<Show when={k()!.folder} fallback={<p class="hint">Move this agent into a project to share knowledge and libraries.</p>}>{folder => <Start folder={folder()} />}</Show>}>
          <div class="kn-top">
            <b>{k()!.project}</b>
            <Show when={k()!.parent}>
              <span class="tag">{`from ${k()!.parent}`}</span>
            </Show>
            <span class="grow" />
            <span class="hint">{`${pending().length} waiting`}</span>
          </div>
          <section class="kn-sec">
            <label class="check">
              <input type="checkbox" id="learning-on" checked={!!k()!.learning} onChange={(e) => send({ op: "learning_set", project: k()!.project, enabled: e.currentTarget.checked })} /> Learning system on for this project
            </label>
            <Show when={k()!.learning}>
              <label class="check">
                <input type="checkbox" id="learning-writeup" checked={!!k()!.writeup} onChange={(e) => send({ op: "learning_set", project: k()!.project, enabled: true, writeup: e.currentTarget.checked })} /> A finishing child writes up what it learned before it reports
              </label>
            </Show>
          </section>
          <section class="kn-sec" id="knowledge-proposals">
            <h4>Waiting for you</h4>
            <ul class="kn-list">
              <For each={pending()} fallback={<li class="hint">Nothing waiting. Agents write learnings back and the dreaming pass proposes more; nothing is recorded until you approve it.</li>}>
                {(x) => <ProposalCard x={x} attached={attached()} />}
              </For>
            </ul>
            <Show when={decided().length}>
              <details>
                <summary class="hint">{`Recently decided (${decided().length})`}</summary>
                <ul class="kn-list">
                  <For each={decided()}>{(x) => <ProposalCard x={x} attached={attached()} />}</For>
                </ul>
              </details>
            </Show>
          </section>
          <section class="kn-sec">
            <h4>Dreaming</h4>
            <div class="acts">
              <label class="check">
                <input type="checkbox" id="knowledge-dreaming" checked={!!k()!.dreaming} onChange={(e) => send({ op: "dreaming_set", project: k()!.project, enabled: e.currentTarget.checked })} /> Hourly, when there is something new
              </label>
              <span class="grow" />
              <Show when={k()!.routine}>
                <button type="button" class="btn small" id="knowledge-dream-now" onClick={() => send({ op: "dream_now", project: k()!.project })}>
                  Dream now
                </button>
              </Show>
            </div>
            <p class="hint">{`Reads what you said in this project's sessions and proposes entries. ${dreamed()}.`}</p>
          </section>
          <section class="kn-sec">
            <h4>Project knowledge</h4>
            <Show when={editing() !== "knowledge"} fallback={<TextEditor label="Knowledge" text={k()!.knowledge ?? ""} save={(t) => send({ op: "knowledge_save", project: k()!.project, text: t })} done={() => setEditing("")} />}>
              <div class="md" innerHTML={md(k()!.knowledge ?? "")} />
              <div class="acts">
                <button type="button" class="btn small" id="knowledge-edit" onClick={() => setEditing("knowledge")}>
                  <Icon name="pencil" />
                  Edit
                </button>
              </div>
            </Show>
          </section>
          <section class="kn-sec">
            <h4>Libraries</h4>
            <p class="hint">Shared knowledge you made. Attach a library to any number of projects: its rules go to every agent in them, and its docs are indexed for reading on demand.</p>
            <ul class="skill-list">
              <For each={k()!.libraries} fallback={<li class="hint">No libraries yet.</li>}>
                {(l) => (
                  <li class="skill" data-library={l.name}>
                    <label class="check">
                      <input type="checkbox" checked={attached().includes(l.name)} onChange={(e) => setAttached(l.name, e.currentTarget.checked)} /> <b>{l.name}</b>
                      <span class="hint">{l.attached.length ? ` · ${l.attached.length} project${l.attached.length === 1 ? "" : "s"}` : ""}</span>
                    </label>
                    <Show when={l.description}>
                      <div class="sk-desc">{l.description}</div>
                    </Show>
                    <For each={[{ library: l.name, name: "rules", title: "rules", summary: "Always given to the projects it is attached to", bytes: 0 }, ...l.docs]}>
                      {(d) => (
                        <div class="kn-doc">
                          <button type="button" class="sk-head" aria-expanded={openDoc()?.library === l.name && openDoc()?.name === d.name} onClick={() => (setOpenDoc(openDoc()?.library === l.name && openDoc()?.name === d.name ? null : { library: l.name, name: d.name }), setEditing(""))}>
                            <span class="sk-ic">
                              <Icon name="doc" />
                            </span>
                            <span class="sk-name">{d.name}</span>
                            <span class="grow" />
                            <span class="sk-chev">
                              <Icon name="chevron" />
                            </span>
                          </button>
                          <div class="sk-desc">{d.summary || d.title}</div>
                          <Show when={openDoc()?.library === l.name && openDoc()?.name === d.name && k()!.doc?.name === d.name && k()!.doc?.library === l.name}>
                            <div class="sk-open">
                              <Show when={editing() !== `doc:${l.name}/${d.name}`} fallback={<TextEditor label={d.name} text={k()!.doc?.text ?? ""} save={(t) => send({ op: "library_doc_save", library: l.name, name: d.name, text: t })} done={() => setEditing("")} />}>
                                <div class="sk-body md" innerHTML={md(k()!.doc?.text ?? "")} />
                                <div class="acts">
                                  <button type="button" class="btn small" onClick={() => setEditing(`doc:${l.name}/${d.name}`)}>
                                    <Icon name="pencil" />
                                    Edit
                                  </button>
                                </div>
                              </Show>
                            </div>
                          </Show>
                        </div>
                      )}
                    </For>
                  </li>
                )}
              </For>
            </ul>
            <NewLibrary />
          </section>
        </Show>
      </Show>
    </div>
  );
}
