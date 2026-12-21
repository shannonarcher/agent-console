// "Clean up finished" in the agent list: a preview of the children whose job is done (report
// delivered, or draft PR pushed) with what happens to each worktree, the ones that stay and
// why, then Archive. Also the "Done, archive" button on report and PR cards.
import { createSignal, For, Show } from "solid-js";
import { inWorkspace, cleanupPreview, openNode, send, setCleanupPreview, tree } from "../store";
import { Icon } from "./icons";

let dlg!: HTMLDialogElement;

export function openCleanup() {
  setCleanupPreview(null);
  send({ op: "cleanup_preview" });
  dlg.showModal();
}

export function CleanupDialog() {
  const [skip, setSkip] = createSignal<Record<string, boolean>>({});
  const items = () => (cleanupPreview() ?? []).filter(i => inWorkspace(i.id));
  const ok = () => items().filter((i) => i.ok);
  const kept = () => items().filter((i) => !i.ok);
  const picked = () => ok().filter((i) => !skip()[i.id]);
  const parentTitle = (id: string | null | undefined) => (id ? tree.nodes[id]?.title ?? id : "");
  return (
    <dialog id="dlg-cleanup" ref={dlg} onClose={() => setSkip({})}>
      <form
        method="dialog"
        onSubmit={(e) => {
          e.preventDefault();
          if (picked().length) send({ op: "cleanup_apply", ids: picked().map((i) => i.id) });
          dlg.close();
        }}
      >
        <h2>Clean up finished</h2>
        <p class="hint">Archiving stops the agent. Its branch, transcript and memory stay, and you can restore it from Archived.</p>
        <Show when={cleanupPreview()} fallback={<p class="hint">Checking each child…</p>}>
          <Show when={ok().length} fallback={<p class="cu-none">Nothing to clean up: no child has finished its job.</p>}>
            <ul class="cu-list" id="cleanup-ok">
              <For each={ok()}>
                {(i) => (
                  <li class="cu-item" data-id={i.id}>
                    <label class="check">
                      <input type="checkbox" checked={!skip()[i.id]} onChange={(e) => setSkip({ ...skip(), [i.id]: !e.currentTarget.checked })} aria-label={`Archive ${i.title}`} />
                      <span class="cu-title">{i.title}</span>
                    </label>
                    <span class="cu-meta">
                      {[parentTitle(i.parent) && `under ${parentTitle(i.parent)}`, i.pr ? "draft PR pushed" : "report delivered", i.worktree === "removed" ? `worktree removed, ${i.branch} kept` : i.branch ? `worktree kept (${i.branch})` : ""].filter(Boolean).join(" · ")}
                    </span>
                    <Show when={i.pr}>
                      <a class="cu-pr" href={i.pr!} target="_blank" rel="noopener">
                        PR <Icon name="open" />
                      </a>
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </Show>
          <Show when={kept().length}>
            <details class="cu-kept" id="cleanup-kept" open={!ok().length}>
              <summary>{`Staying (${kept().length})`}</summary>
              <ul class="cu-list">
                <For each={kept()}>
                  {(i) => (
                    <li class="cu-item kept" data-id={i.id}>
                      <a
                        class="cu-title"
                        href={"?chat=" + i.id}
                        onClick={(e) => {
                          e.preventDefault();
                          dlg.close();
                          openNode(i.id);
                        }}
                      >
                        {i.title}
                      </a>
                      <span class="cu-reason">{i.reason}</span>
                    </li>
                  )}
                </For>
              </ul>
            </details>
          </Show>
        </Show>
        <div class="dlg-actions">
          <button type="button" class="btn" onClick={() => dlg.close()}>
            Cancel
          </button>
          <button type="submit" class="btn primary" id="cleanup-go" disabled={!picked().length}>
            {picked().length ? `Archive ${picked().length}` : "Archive"}
          </button>
        </div>
      </form>
    </dialog>
  );
}

/** "Done, archive" for a child's report or PR card (refused, with the reason, if it is not finished). */
export function DoneArchive(p: { child: string }) {
  const n = () => tree.nodes[p.child];
  return (
    <Show when={n() && !n()!.archived && n()!.parent}>
      <button type="button" class="btn small ghost done-archive" title="Archive it: its job is done. Not while it is working or waiting on you; its worktree stays if it holds unpushed or uncommitted work." onClick={() => send({ op: "archive_done", node: p.child })}>
        <Icon name="archive" />
        Done, archive
      </button>
    </Show>
  );
}
