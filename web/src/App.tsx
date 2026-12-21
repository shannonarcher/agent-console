import { For, onCleanup, onMount, Show } from "solid-js";
import { createMainBot, current, toasts } from "./store";
import { Sidebar, setSideOpen, sideOpen } from "./components/Sidebar";
import { Chat } from "./components/Chat";
import { Dialogs, openNewDialog } from "./components/Dialogs";
import { Rail } from "./components/Profile";
import { TaskPanel } from "./components/Tasks";
import { Palette, openPalette } from "./components/Palette";
import { AccountUsage } from "./components/AccountUsage";
import { Icon } from "./components/icons";

export function App() {
  const onKey = (e: KeyboardEvent) => {
    if (!(e.ctrlKey || e.metaKey)) return;
    const k = e.key.toLowerCase();
    if (k === "n") {
      e.preventDefault();
      openNewDialog(null);
    } else if (k === "k") {
      e.preventDefault();
      openPalette();
    }
  };
  onMount(() => document.addEventListener("keydown", onKey));
  onCleanup(() => document.removeEventListener("keydown", onKey));
  return (
    <>
      <div id="app">
        <Sidebar />
        <button class="sidebar-shade" aria-label="Dismiss sidebar" tabindex="-1" onClick={() => setSideOpen(false)} />
        <main id="main">
          <section id="empty" class="empty" hidden={!!current()}>
            <header class="titlebar">
              <Show when={!sideOpen()}>
                <button class="icon-btn" title="Show the agent list" aria-label="Show the agent list" onClick={() => setSideOpen(true)}>
                  <Icon name="sidebar" />
                </button>
              </Show>
              <Show when={!current()}><AccountUsage /></Show>
            </header>
            <div class="empty-body">
              <h1>No agent open</h1>
              <p>
                Start a Claude, Grok or mock agent with <kbd>Ctrl</kbd>+<kbd>N</kbd>, or find one with <kbd>Ctrl</kbd>+<kbd>K</kbd>. Every agent gets an avatar, a profile, its own notes and a full,
                searchable history.
              </p>
              <div class="empty-actions">
                <button type="button" id="btn-empty-main-bot" class="btn primary" onClick={createMainBot}>
                  Start the main bot
                </button>
                <button type="button" id="btn-empty-new-agent" class="btn" onClick={() => openNewDialog(null)}>
                  New agent
                </button>
              </div>
              <p class="hint">
                Mock prompts to try: <code>tools</code>, <code>ask</code>, <code>approve</code>, <code>danger</code>, <code>child</code>, <code>long</code>, <code>slow</code>,{" "}
                <code>error</code>, <code>fill</code> (context at 80%: compacts after the turn), <code>echo</code>.
              </p>
            </div>
          </section>
          <Chat />
          {/* compact toasts, bottom right of the thread, above the status bar */}
          <div id="toasts">
            <For each={toasts()}>{(t) => <div class={"toast " + t.level}>{t.text}</div>}</For>
          </div>
        </main>
        <TaskPanel />
        <Rail />
      </div>
      <Dialogs />
      <Palette />
    </>
  );
}
