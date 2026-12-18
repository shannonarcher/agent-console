// A question from the agent (Claude AskUserQuestion; the same shape serves Grok later):
// one fieldset per question, options as radios (or checkboxes for multiSelect) with their
// descriptions, and an "Other…" free-text answer. Answered or cancelled cards collapse
// to "question → answer" lines.
import { createSignal, For, Index, Show } from "solid-js";
import { createStore } from "solid-js/store";
import { send } from "../store";
import { keptDraft } from "../kept";
import type { Ev } from "../types";

interface Option { label: string; description?: string }
interface Question { question: string; header?: string; options?: Option[]; multiSelect?: boolean }

const OTHER = "\u0000other";
const BY: Record<string, string> = { user: "you", bot: "another agent" };

export function QuestionCard(p: { q: Ev; node: string }) {
  const questions = () => (Array.isArray(p.q.questions) ? (p.q.questions as Question[]) : []);
  const answers = () => (p.q.answers && typeof p.q.answers === "object" ? (p.q.answers as Record<string, string>) : {});
  return (
    <Show
      when={p.q.status === "pending"}
      fallback={
        <div class="row card question decided" data-seq={p.q.seq}>
          <For each={questions()}>
            {(q) => (
              <div class="qa">
                <span class="q">{q.question}</span>
                {" → "}
                <b>{answers()[q.question] ?? (p.q.status === "cancelled" || p.q.status === "interrupted" ? "no answer" : "")}</b>
              </div>
            )}
          </For>
          <div class="outcome">{p.q.status === "interrupted" ? "Interrupted by a console restart" : p.q.status === "cancelled" ? "Question cancelled" : `Answered by ${BY[String(p.q.by)] ?? String(p.q.by ?? "you")}`}</div>
        </div>
      }
    >
      <PendingQuestions questions={questions()} id={String(p.q.id)} seq={p.q.seq} node={p.node} />
    </Show>
  );
}

function PendingQuestions(p: { questions: Question[]; id: string; seq: number; node: string }) {
  // per question: chosen labels (OTHER marks the free-text choice) and the typed text
  // kept outside the component: the virtualized log may unmount a card scrolled out of view
  const d = keptDraft(p.node + ":question:" + p.seq, () => {
    const [picked, setPicked] = createStore<string[][]>(p.questions.map(() => []));
    const [other, setOther] = createStore<string[]>(p.questions.map(() => ""));
    const [sent, setSent] = createSignal(false);
    return { picked, setPicked, other, setOther, sent, setSent };
  });
  const { picked, setPicked, other, setOther, sent, setSent } = d;
  const answerOf = (i: number): string | string[] | null => {
    const q = p.questions[i];
    const labels = picked[i].map((l) => (l === OTHER ? other[i].trim() : l)).filter((l) => l);
    if (!labels.length) return null;
    return q.multiSelect ? labels : labels[0];
  };
  const complete = () => p.questions.every((_, i) => answerOf(i) !== null);
  const choose = (i: number, label: string, on: boolean, multi: boolean) =>
    setPicked(i, (cur) => (multi ? (on ? [...cur.filter((l) => l !== label), label] : cur.filter((l) => l !== label)) : on ? [label] : cur));
  const submit = () => {
    if (!complete() || sent()) return;
    const answers: Record<string, string | string[]> = {};
    p.questions.forEach((q, i) => (answers[q.question] = answerOf(i)!));
    setSent(true);
    send({ op: "answer", node: p.node, id: p.id, answers });
    // if the server refuses (toast), allow another try
    setTimeout(() => setSent(false), 1500);
  };
  return (
    <form
      class="row card question"
      data-seq={p.seq}
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <div class="head">
        <span class="kind">Question</span>
        <span class="hint">the agent is waiting for your answer</span>
      </div>
      <Index each={p.questions}>
        {(q, i) => {
          const name = `q${p.seq}-${i}`;
          const type = q().multiSelect ? "checkbox" : "radio";
          return (
            <fieldset class="q">
              <legend>
                <Show when={q().header}>
                  <span class="badge">{q().header}</span>{" "}
                </Show>
                {q().question}
              </legend>
              <For each={q().options ?? []}>
                {(o) => (
                  <label class="opt">
                    <input type={type} name={name} value={o.label} onChange={(e) => choose(i, o.label, e.currentTarget.checked, !!q().multiSelect)} />
                    <span class="label">{o.label}</span>
                    <Show when={o.description}>
                      <span class="desc">{o.description}</span>
                    </Show>
                  </label>
                )}
              </For>
              <label class="opt other">
                <input
                  type={type}
                  name={name}
                  value={OTHER}
                  checked={picked[i].includes(OTHER)}
                  onChange={(e) => choose(i, OTHER, e.currentTarget.checked, !!q().multiSelect)}
                />
                <span class="label">Other…</span>
                <input
                  type="text"
                  class="other-text"
                  aria-label={`Other answer to: ${q().question}`}
                  placeholder="Type an answer"
                  value={other[i]}
                  onInput={(e) => {
                    setOther(i, e.currentTarget.value);
                    if (e.currentTarget.value && !picked[i].includes(OTHER)) choose(i, OTHER, true, !!q().multiSelect);
                  }}
                />
              </label>
            </fieldset>
          );
        }}
      </Index>
      <div class="acts">
        <button type="submit" class="btn primary" disabled={!complete() || sent()}>
          Submit
        </button>
      </div>
    </form>
  );
}
