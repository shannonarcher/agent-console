import { createSignal, For, onCleanup, onMount, Show } from "solid-js";

type Client = { id: string; name: string; created: number };
type Action = { op: "list" } | { op: "create"; name: string } | { op: "revoke"; id: string };

// Scoped to an open Settings dialog. Never use the shared store, socket or toasts.
export function McpTokens() {
  const local = window.top === window && location.protocol === "http:" &&
    ["127.0.0.1", "localhost", "[::1]"].includes(location.hostname);
  const [clients, setClients] = createSignal<Client[]>([]);
  const [name, setName] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [ready, setReady] = createSignal(false);
  const [error, setError] = createSignal("");
  const [secret, setSecret] = createSignal("");
  const [copyStatus, setCopyStatus] = createSignal("");
  const [confirm, setConfirm] = createSignal("");
  let field!: HTMLInputElement;
  let disposed = false;

  function dismiss() {
    if (field) field.value = "";
    setSecret("");
    setCopyStatus("");
  }
  async function request(action: Action) {
    if (!local || busy()) return;
    setBusy(true);
    setError("");
    setConfirm("");
    try {
      const response = await fetch("/admin/mcp-tokens", {
        method: "POST", mode: "same-origin", redirect: "error", cache: "no-store",
        referrerPolicy: "same-origin", credentials: "omit",
        headers: { "Content-Type": "application/json", "X-Console-Tokens": "1" },
        body: JSON.stringify(action),
      });
      if (!response.ok) throw new Error();
      const data: { tokens: Client[]; token?: string } = await response.json();
      if (disposed) return;
      setClients(data.tokens);
      setReady(true);
      if (action.op === "create" && data.token) {
        setName("");
        setSecret(data.token);
        field.focus();
        field.select();
      }
    } catch {
      setError("Could not update MCP tokens. Use the local console and refresh the list before retrying.");
    } finally {
      setBusy(false);
    }
  }
  async function copy() {
    try {
      await navigator.clipboard.writeText(secret());
      setCopyStatus("Copied");
    } catch {
      field.select();
      setCopyStatus("Copy the selected token manually.");
    }
  }
  onMount(() => {
    void request({ op: "list" });
    window.addEventListener("pagehide", dismiss);
  });
  onCleanup(() => {
    disposed = true;
    dismiss();
    window.removeEventListener("pagehide", dismiss);
  });
  return (
    <div class="set-row col">
      <Show when={local} fallback={<span class="set-desc">Open Settings directly on localhost to manage client tokens.</span>}>
        <span class="set-label">Only authorize trusted clients.</span>
        <span class="set-desc">A token can read private conversations, run agents and approve actions across the console. Some tools require an agent identity and are unavailable to clients.</span>
        <code>{location.origin}/mcp</code>
        <span class="set-desc">Use Streamable HTTP with this header and replace the placeholder. Omit x-console-node.</span>
        <code>Authorization: Bearer &lt;YOUR_TOKEN&gt;</code>
        <Show when={secret()} fallback={
          <div class="mcp-actions">
            <input aria-label="Client name" placeholder="Client name" maxlength={64} autocomplete="off" spellcheck={false}
              value={name()} disabled={busy()} onInput={(e) => setName(e.currentTarget.value)}
              onKeyDown={(e) => { if (e.key === "Enter") e.preventDefault(); }} />
            <button type="button" class="btn primary" disabled={!ready() || busy() || !name().trim() || clients().length >= 100}
              onClick={() => request({ op: "create", name: name().trim() })}>Generate token</button>
          </div>
        }>
          <strong>Shown once. Save this token in your client's secret store.</strong>
          <input ref={field} aria-label="New MCP token" readonly autocomplete="off" spellcheck={false} value={secret()} onFocus={(e) => e.currentTarget.select()} />
          <div class="mcp-actions">
            <button type="button" class="btn primary" onClick={copy}>Copy</button>
            <button type="button" class="btn" onClick={dismiss}>Dismiss</button>
            <span role="status">{copyStatus()}</span>
          </div>
        </Show>
        <Show when={error()}><span role="alert">{error()}</span></Show>
        <div class="mcp-actions">
          <span class="set-label">Client tokens {ready() ? "(" + clients().length + "/100)" : ""}</span>
          <button type="button" class="btn small" disabled={busy() || !!secret()} onClick={() => request({ op: "list" })}>Refresh list</button>
        </div>
        <For each={clients()}>{(client) => (
          <div class="mcp-actions">
            <span class="set-text">
              <span class="set-label">{client.name}</span>
              <span class="set-desc">Created {new Date(client.created).toLocaleString()} · ID {client.id.slice(0, 8)}</span>
            </span>
            <Show when={confirm() === client.id} fallback={
              <button type="button" class="btn small danger" disabled={busy() || !!secret()} onClick={() => setConfirm(client.id)}>Revoke</button>
            }>
              <span>Block future requests?</span>
              <button type="button" class="btn small" onClick={() => setConfirm("")}>Cancel</button>
              <button type="button" class="btn small danger-solid" onClick={() => request({ op: "revoke", id: client.id })}>Confirm revoke</button>
            </Show>
          </div>
        )}</For>
      </Show>
    </div>
  );
}
