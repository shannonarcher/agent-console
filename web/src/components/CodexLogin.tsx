import { createEffect, createSignal, Show } from "solid-js";
import { codexLogin, current, health, send, tree } from "../store";

/** The Codex sign-in: buttons, the link as a fallback, the device code, and live progress. Shared by the
 * chat banner and Settings > Engines > Codex. The link and code come from this console only. */
export function CodexLoginPanel(props: { signedIn: boolean }) {
  const l = () => codexLogin();
  const running = () => l().state === "starting" || l().state === "waiting";
  return (
    <div class="codex-login" id="codex-login">
      <div class="set-acts">
        <Show when={!running()}>
          <button type="button" class="btn small primary" id="btn-codex-login" onClick={() => send({ op: "codex_login" })}>
            {props.signedIn ? "Sign in again" : "Sign in to Codex"}
          </button>
          <button type="button" class="btn small" id="btn-codex-device" title="For when the browser cannot reach this PC's localhost" onClick={() => send({ op: "codex_login", device: true })}>
            Use a device code
          </button>
        </Show>
        <Show when={running()}>
          <button type="button" class="btn small" id="btn-codex-cancel" onClick={() => send({ op: "codex_login_cancel" })}>
            Cancel sign-in
          </button>
        </Show>
        <Show when={props.signedIn && !running()}>
          <button type="button" class="btn small" id="btn-codex-logout" onClick={() => send({ op: "codex_logout" })}>
            Sign out
          </button>
        </Show>
      </div>
      <Show when={l().state === "starting"}>
        <div class="hint">Starting the sign-in...</div>
      </Show>
      <Show when={l().state === "waiting" && !l().device}>
        <div class="hint">
          A ChatGPT sign-in tab opened in your browser on this PC. Finish signing in there. If you cannot find it, open{" "}
          <Show when={l().url} fallback="the link (still loading)">
            <a href={l().url} target="_blank" rel="noopener noreferrer" class="codex-url">
              the sign-in link
            </a>
          </Show>
          . This updates when you are done.
        </div>
      </Show>
      <Show when={l().state === "waiting" && l().device}>
        <div class="hint">
          Open{" "}
          <Show when={l().url} fallback="the device page (still loading)">
            <a href={l().url} target="_blank" rel="noopener noreferrer" class="codex-url">
              {l().url}
            </a>
          </Show>{" "}
          and enter the code{" "}
          <Show when={l().code} fallback="(still loading)">
            <code class="codex-code">{l().code}</code>
          </Show>
          . It expires in 15 minutes. Device codes may need to be enabled in ChatGPT Settings &gt; Security.
        </div>
      </Show>
      <Show when={l().state === "failed"}>
        <div class="hint warn">Sign-in failed: {l().message}</div>
      </Show>
      <Show when={l().state === "cancelled"}>
        <div class="hint">Sign-in cancelled.</div>
      </Show>
    </div>
  );
}

/** At the top of a Codex agent's chat while Codex is not signed in (and for a moment after it is). */
export function CodexLoginBanner() {
  const eng = () => (current() ? tree.nodes[current()!]?.engine : undefined);
  const h = () => health().find((x) => x.engine === "codex");
  const [recent, setRecent] = createSignal(false);
  createEffect(() => {
    const l = codexLogin();
    if (l.state === "done" && Date.now() - (l.finished ?? 0) < 15000) {
      setRecent(true);
      const t = setTimeout(() => setRecent(false), 9000);
      return () => clearTimeout(t);
    }
    setRecent(false);
  });
  const active = () => codexLogin().state === "starting" || codexLogin().state === "waiting";
  const out = () => h()?.logged_in === false;
  const signedIn = () => h()?.logged_in === true;
  return (
    <Show when={eng() === "codex" && (out() || active() || (recent() && signedIn()))}>
      <div id="codex-banner" class={"codex-banner" + (!out() && !active() ? " ok" : "")} role="status">
        <Show when={!out() && !active()} fallback={
          <>
            <div class="cb-title">{active() ? "Signing in to Codex" : "Codex is not signed in"}</div>
            <Show when={!active()}>
              <div class="hint">Sign in with your ChatGPT account (Plus, Pro, Business or Enterprise) to use Codex here.</div>
            </Show>
            <CodexLoginPanel signedIn={false} />
          </>
        }>
          <div class="cb-title">
            Signed in to Codex{h()?.account ? " as " + h()!.account : ""}
            {h()?.plan ? " (" + h()!.plan + ")" : ""}
          </div>
          <div class="hint">Send your message again if the last one failed.</div>
        </Show>
      </div>
    </Show>
  );
}
