// The Routines view (a rail tab): an agent's routines, each with its trigger in plain words,
// next run, last outcome, an on/off switch, Run now and its run history; a form for new
// ones; the secret of a new webhook routine, shown once. Also the routine report card that
// a run leaves in its owner's chat.
import { createSignal, For, Show } from "solid-js";
import { openNode, openOrFetch, routineRuns, routines, routineSecret, send, setRoutineSecret, tree } from "../store";
import { ago, atFromInput, HOW_LABEL, lastRun, nextLine, OUTCOME_ICON, OUTCOME_LABEL, routinesOf, until } from "../routines";
import type { Ev, Routine, RoutineRun, TreeNode } from "../types";
import { confirmDialog } from "./Dialogs";
import { Icon, type IconName } from "./icons";
import { ReportBody } from "./ReportBody";

// a clock for the "in 5m" / "3m ago" labels
const [now, setNow] = createSignal(Date.now());
let clockTimer = 0;
function useClock() {
  if (!clockTimer) clockTimer = window.setInterval(() => setNow(Date.now()), 15_000);
}

const TRIGGER_ICON: Record<string, IconName> = { cron: "repeat", once: "clock", webhook: "webhook", poll: "search", watch: "eye", message: "message" };

function RunLine(p: { run: RoutineRun }) {
  return (
    <li class={"run " + p.run.outcome} data-run={p.run.id}>
      <span class={"tico " + p.run.outcome} title={OUTCOME_LABEL[p.run.outcome] ?? p.run.outcome}>
        <Icon name={(OUTCOME_ICON[p.run.outcome] ?? "st-queued") as IconName} />
      </span>
      <div class="run-body">
        <div class="run-head">
          <span class="outcome">{OUTCOME_LABEL[p.run.outcome] ?? p.run.outcome}</span>
          <span class="how">{HOW_LABEL[p.run.how] ?? p.run.how}</span>
          <span class="t">{ago(p.run.at, now())}</span>
          <Show when={p.run.child}>
            <a
              class="open"
              href={"?chat=" + p.run.child}
              onClick={(e) => {
                e.preventDefault();
                openOrFetch(p.run.child!);
              }}
            >
              Open
            </a>
          </Show>
        </div>
        <Show when={p.run.summary}>
          <div class="summary">{p.run.summary}</div>
        </Show>
      </div>
    </li>
  );
}

function RoutineItem(p: { r: Routine; self: string }) {
  const [hist, setHist] = createSignal(false);
  const [full, setFull] = createSignal(false);
  const last = () => lastRun(p.r);
  // the fetched history, kept current with the newest runs the routine carries
  const runs = () => {
    const all = routineRuns[p.r.id];
    if (!all) return p.r.runs;
    const ids = new Set(p.r.runs.map((r) => r.id));
    return [...all.filter((r) => !ids.has(r.id)), ...p.r.runs];
  };
  const owner = () => (p.r.owner === p.self ? "" : tree.nodes[p.r.owner]?.title ?? p.r.owner);
  return (
    <li class={"routine" + (p.r.enabled ? "" : " off")} data-routine={p.r.id}>
      <div class="rt-head">
        <span class="rt-ic">
          <Icon name={TRIGGER_ICON[p.r.trigger.kind] ?? "repeat"} />
        </span>
        <span class="rt-name">{p.r.name}</span>
        <span class="grow" />
        <label class="switch" title={p.r.enabled ? "On: click to pause" : "Paused: click to resume"}>
          <input type="checkbox" role="switch" aria-label={`${p.r.name} on`} checked={p.r.enabled} onChange={(e) => send({ op: "routine_toggle", id: p.r.id, enabled: e.currentTarget.checked })} />
          <span class="track" />
        </label>
      </div>
      <div class="rt-when">{p.r.when}</div>
      <div class="rt-next">{nextLine(p.r, now())}</div>
      <Show when={p.r.last_error}>
        <div class="rt-error" title={p.r.last_error!}>{`Last watch failed: ${p.r.last_error}`}</div>
      </Show>
      <Show when={p.r.waiting}>
        {(w) => (
          <div class="rt-waiting" title={w().what}>
            <Icon name="shield" />
            <span class="what">{`Needs you since ${w().since_text}: ${w().what}`}</span>
            <Show when={w().stops_at}>
              <span class="stops">{`stops ${until(w().stops_at!, now())}`}</span>
            </Show>
            <a
              class="open"
              href={"?chat=" + w().node}
              onClick={(e) => {
                e.preventDefault();
                openNode(w().node);
              }}
            >
              Open
            </a>
          </div>
        )}
      </Show>
      <Show when={p.r.url}>
        <code class="url">{p.r.url}</code>
      </Show>
      <Show when={p.r.trigger.kind === "poll" && p.r.trigger}>
        {(t) => <code class="url" title="Poll command">{(t() as { command: string }).command}</code>}
      </Show>
      <Show when={p.r.poll?.error}>
        <div class="hint warn rt-error">{p.r.poll!.error}</div>
      </Show>
      <div class={"rt-prompt" + (full() ? " open" : "")} onClick={() => setFull(!full())} title={full() ? "Show less" : "Show the whole prompt"}>
        {p.r.prompt}
      </div>
      <div class="rt-tags">
        <Show when={last()}>
          <span class={"pill " + (last()!.outcome === "failed" ? "failed" : last()!.outcome === "running" ? "working" : last()!.outcome)} title={last()!.summary}>
            {`${OUTCOME_LABEL[last()!.outcome] ?? last()!.outcome} · ${ago(last()!.at, now())}`}
          </span>
        </Show>
        <Show when={p.r.quiet}>
          <span class="tag">quiet</span>
        </Show>
        <Show when={p.r.cursor}>
          <span class="tag" title="Where the last run stopped; the next run is given it and resumes there">{`cursor ${p.r.cursor}`}</span>
        </Show>
        <Show when={p.r.mode === "direct"}>
          <span class="tag">in the conversation</span>
        </Show>
        <Show when={owner()}>
          <span class="tag">{`on ${owner()}`}</span>
        </Show>
      </div>
      <div class="acts">
        <button type="button" class="btn small" onClick={() => send({ op: "routine_run", id: p.r.id })}>
          <Icon name="play" />
          Run now
        </button>
        <button
          type="button"
          class="btn small ghost"
          aria-expanded={hist()}
          onClick={() => {
            // routines carry their last few runs: the whole history is fetched when it opens
            if (!hist()) send({ op: "routine_runs", id: p.r.id });
            setHist(!hist());
          }}
        >
          {`History (${Math.max(runs().length, p.r.runs.length)})`}
        </button>
        <span class="grow" />
        <button
          type="button"
          class="icon-btn"
          title="Delete this routine"
          aria-label={`Delete ${p.r.name}`}
          onClick={() => confirmDialog("Delete routine?", `Delete "${p.r.name}". Its past reports stay in the chat.`, () => send({ op: "routine_delete", id: p.r.id }))}
        >
          <Icon name="trash" />
        </button>
      </div>
      <Show when={hist()}>
        <ul class="runs">
          <For each={[...runs()].reverse()} fallback={<li class="hint">No runs yet.</li>}>
            {(run) => <RunLine run={run} />}
          </For>
        </ul>
      </Show>
    </li>
  );
}

type Kind = "cron" | "once" | "webhook" | "poll" | "watch" | "message";

const POLL_EXAMPLE = `gh pr list -R owner/repo --state merged --base main --json number,title,url,author --jq '.[] | {id: "pr-\\(.number)", number, title, url, author: .author.login}'`;

function NewRoutine(p: { owner: string; done: () => void }) {
  const [kind, setKind] = createSignal<Kind>("cron");
  let name!: HTMLInputElement;
  let prompt!: HTMLTextAreaElement;
  let cron!: HTMLInputElement;
  let at!: HTMLInputElement;
  let tz!: HTMLInputElement;
  let flex!: HTMLInputElement;
  let quiet!: HTMLInputElement;
  let direct!: HTMLInputElement;
  let pollCommand!: HTMLTextAreaElement;
  let pollEvery!: HTMLInputElement;
  let backfill!: HTMLInputElement;
  let cardTimeout!: HTMLInputElement;
  // watch: an http source (a URL and a JSON pointer, optional secret headers) or a command
  const [source, setSource] = createSignal<"http" | "command">("command");
  let url!: HTMLInputElement;
  let pointer!: HTMLInputElement;
  let headers!: HTMLTextAreaElement;
  let command!: HTMLInputElement;
  let cwd!: HTMLInputElement;
  let every!: HTMLInputElement;
  let on!: HTMLSelectElement;
  // message: whose chat, the pattern, from whom
  let watch!: HTMLSelectElement;
  let pattern!: HTMLInputElement;
  let from!: HTMLSelectElement;
  const agents = () => tree.order.map((id) => tree.nodes[id]).filter((n) => n && !n.archived && !n.readonly);
  return (
    <form
      class="add"
      id="routine-form"
      onSubmit={(e) => {
        e.preventDefault();
        const r: Record<string, unknown> = { owner: p.owner, name: name.value, prompt: prompt.value, quiet: quiet.checked, mode: direct.checked ? "direct" : "child" };
        if (cardTimeout.value.trim() !== "") r.card_timeout_minutes = Math.max(0, Number(cardTimeout.value) || 0);
        if (kind() === "cron") Object.assign(r, { schedule: cron.value, timezone: tz.value, flexible_minutes: Number(flex.value) || 0 });
        else if (kind() === "once") Object.assign(r, { at: atFromInput(at.value), timezone: tz.value });
        else if (kind() === "poll") r.poll = { command: pollCommand.value.trim(), every_minutes: Number(pollEvery.value) || 5, backfill: backfill.checked };
        else if (kind() === "watch") {
          const every_ = Math.max(1, Number(every.value) || 5);
          r.trigger =
            source() === "http"
              ? { kind: "watch", source: "http", url: url.value.trim(), pointer: pointer.value.trim(), every: every_, on: on.value }
              : { kind: "watch", source: "command", command: command.value.trim(), cwd: cwd.value.trim(), every: every_, on: on.value };
          if (source() === "http" && headers.value.trim()) r.headers = headers.value;
        } else if (kind() === "message") r.trigger = { kind: "message", node: watch.value, pattern: pattern.value, from: from.value };
        else r.webhook = true;
        send({ op: "routine_save", routine: r });
        p.done();
      }}
    >
      <label>
        Name <input name="name" ref={name} placeholder="e.g. pin-drop CI check" autocomplete="off" />
      </label>
      <label>
        What each run should do <textarea name="prompt" ref={prompt} rows={3} required placeholder="Check pin-drop's CI and tell me if anything is red." />
      </label>
      <div class="seg-group" role="radiogroup" aria-label="Trigger">
        <For each={[["cron", "Schedule"], ["once", "Once"], ["webhook", "Webhook"], ["poll", "New events"], ["watch", "Watch"], ["message", "Message"]] as [Kind, string][]}>
          {([k, label]) => (
            <button type="button" role="radio" aria-checked={kind() === k} class={"seg-opt" + (kind() === k ? " sel" : "")} onClick={() => setKind(k)}>
              {label}
            </button>
          )}
        </For>
      </div>
      <Show when={kind() === "cron"}>
        <div class="row2">
          <label>
            Cron <input name="cron" ref={cron} value="0 8 * * 1-5" spellcheck={false} autocomplete="off" />
          </label>
          <label class="narrow">
            Flexible (min) <input name="flexible" ref={flex} type="number" min="0" max="1440" value="0" />
          </label>
        </div>
        <p class="hint">
          minute hour day month weekday: <code>0 8 * * 1-5</code> weekdays at 8, <code>*/10 * * * *</code> every 10 minutes.
        </p>
      </Show>
      <Show when={kind() === "once"}>
        <label>
          At <input name="at" ref={at} type="datetime-local" required />
        </label>
      </Show>
      <Show when={kind() === "poll"}>
        <label>
          Command that prints events <textarea name="command" ref={pollCommand} rows={3} required spellcheck={false} placeholder={POLL_EXAMPLE} />
        </label>
        <div class="row2">
          <label class="narrow">
            Check every (min) <input name="every" ref={pollEvery} type="number" min="0.5" step="0.5" value="5" />
          </label>
          <label class="check">
            <input type="checkbox" name="backfill" ref={backfill} /> Also run for events there now
          </label>
        </div>
        <p class="hint">
          The command runs in this routine's folder and prints JSON lines (or a JSON array) of events with an <code>id</code>, or one id per line. Each id not seen before starts one run, with the event as its input. Runs on this machine; no webhook or open port needed.
        </p>
      </Show>
      <Show when={kind() === "watch"}>
        <div class="seg-group" role="radiogroup" aria-label="Watch source">
          <For each={[["command", "Command"], ["http", "HTTP (JSON)"]] as ["http" | "command", string][]}>
            {([k, label]) => (
              <button type="button" role="radio" aria-checked={source() === k} class={"seg-opt" + (source() === k ? " sel" : "")} onClick={() => setSource(k)}>
                {label}
              </button>
            )}
          </For>
        </div>
        <Show when={source() === "command"}>
          <label>
            Command <input name="command" ref={command} required spellcheck={false} autocomplete="off" placeholder="git -C C:\path\to\repo rev-parse main" />
          </label>
          <label>
            Folder (optional) <input name="cwd" ref={cwd} spellcheck={false} autocomplete="off" />
          </label>
          <p class="hint">Its trimmed output is the value. Runs with a 20 s timeout.</p>
        </Show>
        <Show when={source() === "http"}>
          <label>
            URL <input name="url" ref={url} type="url" required spellcheck={false} autocomplete="off" placeholder="https://api.github.com/search/issues?q=…" />
          </label>
          <label>
            JSON pointer <input name="pointer" ref={pointer} spellcheck={false} autocomplete="off" placeholder="/total_count" />
          </label>
          <label>
            Headers (optional, stored as a secret) <textarea name="headers" ref={headers} rows={2} spellcheck={false} placeholder="Authorization: Bearer …" />
          </label>
          <p class="hint">No secrets in the URL: put tokens in the headers, which are never shown again.</p>
        </Show>
        <div class="row2">
          <label class="narrow">
            Every (min) <input name="every" ref={every} type="number" min="1" value="5" />
          </label>
          <label>
            Fire when it
            <select name="on" ref={on}>
              <option value="change">changes</option>
              <option value="increase">goes up</option>
            </select>
          </label>
        </div>
        <p class="hint">The first watch only records a baseline. Each run gets the old and the new value.</p>
      </Show>
      <Show when={kind() === "message"}>
        <label>
          In the chat of
          <select name="watch" ref={watch}>
            <For each={agents()}>{(n) => <option value={n.id} selected={n.id === p.owner}>{n.title}</option>}</For>
          </select>
        </label>
        <div class="row2">
          <label>
            Matching (regex, any case) <input name="pattern" ref={pattern} required spellcheck={false} autocomplete="off" placeholder="deploy|release" />
          </label>
          <label class="narrow">
            From
            <select name="from" ref={from}>
              <option value="user">you</option>
              <option value="agent">the agent</option>
              <option value="any">either</option>
            </select>
          </label>
        </div>
        <p class="hint">Each run gets the message. A routine's own reports never set it off.</p>
      </Show>
      <Show when={kind() === "cron" || kind() === "once"}>
        <label>
          Timezone <input name="tz" ref={tz} value="America/Chicago" spellcheck={false} autocomplete="off" />
        </label>
      </Show>
      <Show when={kind() === "webhook"}>
        <p class="hint">Runs on each POST to its URL; the request body goes into the run. The secret is shown once, after you create it.</p>
      </Show>
      <label class="check">
        <input type="checkbox" name="quiet" ref={quiet} /> Quiet when there is nothing to say
      </label>
      <label class="check">
        <input type="checkbox" name="direct" ref={direct} /> Run in this conversation (not a fresh child)
      </label>
      <label class="narrow">
        Stop a run that waits on an approval for (min) <input name="card_timeout" ref={cardTimeout} type="number" min="0" step="any" placeholder="10" />
      </label>
      <p class="hint">Nobody watches a run: its questions are answered "decide yourself", and a run left waiting on an approval this long fails. 0 waits for you.</p>
      <div class="dlg-actions">
        <button type="button" class="btn" onClick={p.done}>
          Cancel
        </button>
        <button type="submit" class="btn primary">
          Create routine
        </button>
      </div>
    </form>
  );
}

export function RoutinesTab(p: { n: TreeNode }) {
  useClock();
  const [adding, setAdding] = createSignal(false);
  const mine = () => routinesOf(routines(), tree.nodes, tree.order, p.n.id);
  const secret = () => {
    const s = routineSecret();
    return s && mine().some((r) => r.id === s.id) ? s : null;
  };
  return (
    <div class="rail-form routines" id="routines-view">
      <div class="rt-top">
        <span class="hint">{mine().length ? `${mine().length} routine${mine().length === 1 ? "" : "s"}` : "Routines run a saved prompt on a schedule, once, on a webhook, for each new event, when a watched value changes or on a matching message, and report here."}</span>
        <span class="grow" />
        <Show when={!adding()}>
          <button type="button" class="btn small" id="btn-new-routine" onClick={() => setAdding(true)}>
            <Icon name="plus" />
            New routine
          </button>
        </Show>
      </div>
      <Show when={adding()}>
        <NewRoutine owner={p.n.id} done={() => setAdding(false)} />
      </Show>
      <Show when={secret()}>
        <div class="secret" id="routine-secret">
          <b>Webhook secret (shown once)</b>
          <code>{secret()!.secret}</code>
          <span class="hint">POST to the URL with the header X-Routine-Secret, or sign the body with HMAC-SHA256 (X-Hub-Signature-256).</span>
          <code class="curl">{`curl -X POST ${secret()!.url} -H "X-Routine-Secret: ${secret()!.secret}" -d '{"text":"hello"}'`}</code>
          <button type="button" class="btn small" onClick={() => setRoutineSecret(null)}>
            Done
          </button>
        </div>
      </Show>
      <ul class="routine-list" id="routine-list">
        <For each={mine()}>{(r) => <RoutineItem r={r} self={p.n.id} />}</For>
      </ul>
    </div>
  );
}

/** A routine run's report in its owner's chat. */
export function RoutineReportCard(p: { ev: Ev; node: string }) {
  const id = () => String(p.ev.child ?? "");
  const ok = () => p.ev.ok !== false;
  const facts = () => [HOW_LABEL[String(p.ev.how)] ?? String(p.ev.how ?? ""), typeof p.ev.ts === "number" ? new Date(p.ev.ts).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }) : ""].filter(Boolean).join(" · ");
  return (
    <div class={"row xcard report-card routine-card" + (ok() ? "" : " failed")} data-seq={p.ev.seq} data-routine={String(p.ev.routine ?? "")}>
      <div class="head">
        <span class={"kind-ic routine-ic" + (ok() ? "" : " bad")}>
          <Icon name="repeat" />
        </span>
        <span class="label">Routine</span>
        <span class="title rt-title">{String(p.ev.name ?? p.ev.routine)}</span>
        <span class="facts">{facts()}</span>
        <span class="grow" />
        <Show when={tree.nodes[id()]}>
          <a
            class="btn small open"
            href={"?chat=" + id()}
            onClick={(e) => {
              e.preventDefault();
              openNode(id());
            }}
          >
            Open <Icon name="open" />
          </a>
        </Show>
      </div>
      <ReportBody text={String(p.ev.text ?? "")} />
    </div>
  );
}
