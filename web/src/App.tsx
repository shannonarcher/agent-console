import { For, onCleanup, onMount } from "solid-js";
import { createMainBot, current, toasts } from "./store";
import { Sidebar } from "./components/Sidebar";
import { Chat } from "./components/Chat";
import { Dialogs, openNewDialog } from "./components/Dialogs";
import { Rail } from "./components/Profile";
import { TaskPanel } from "./components/Tasks";
import { Icon } from "./components/icons";

export function App() {
  const onKey = (e: KeyboardEvent) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "n") {
      e.preventDefault();
      openNewDialog(null);
    }
  };
  onMount(() => document.addEventListener("keydown", onKey));
  onCleanup(() => document.removeEventListener("keydown", onKey));
  return (
    <>
      <div id="app">
        <Sidebar />
        <main id="main">
          <section id="empty" class="empty" hidden={!!current()}>
            <div>
              <div class="mark">
                <Icon name="bot" />
              </div>
              <h1>No agent open</h1>
              <p>
                Start a Claude, Grok or mock agent with <b>+ New</b> (<kbd>Ctrl</kbd>+<kbd>N</kbd>). Every agent gets an avatar, a profile, its own notes and a full,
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
          {/* toasts sit above the composer, inside the main column, so they never cover the send button */}
          <div id="toasts">
            <For each={toasts()}>{(t) => <div class={"toast " + t.level}>{t.text}</div>}</For>
          </div>
        </main>
        <TaskPanel />
        <Rail />
      </div>
      <Dialogs />
    </>
  );
}
