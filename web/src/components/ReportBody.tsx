// A report's text in its card: clamped with a fade and "Show all" only when it is taller
// than the clamp (about 6 lines); a short report shows in full.
import { createSignal, onCleanup, onMount, Show } from "solid-js";
import { md } from "../markdown";
import { keptFlag, setKeptFlag } from "../kept";

const CLAMP = 126;

export function ReportBody(p: { text: string; keep?: string }) {
  let body!: HTMLDivElement;
  const [localOpen, setLocalOpen] = createSignal(false);
  const open = () => (p.keep ? keptFlag(p.keep) : localOpen());
  const setOpen = (v: boolean) => (p.keep ? setKeptFlag(p.keep, v) : setLocalOpen(v));
  // clamped until measured, so a long report never flashes open
  const [tall, setTall] = createSignal(true);
  onMount(() => {
    const measure = () => body.offsetHeight > 0 && setTall(body.offsetHeight > CLAMP + 2);
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(body);
    onCleanup(() => ro.disconnect());
  });
  return (
    <>
      <div class={"body-wrap" + (tall() && !open() ? " clamped" : "")}>
        <div class="body" ref={body} innerHTML={md(p.text)} />
      </div>
      <Show when={tall()}>
        <button type="button" class="more" onClick={() => setOpen(!open())}>
          {open() ? "Show less" : "Show all"}
        </button>
      </Show>
    </>
  );
}
