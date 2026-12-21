import { createSignal, type Accessor } from "solid-js";

export type Projects = { projects_dir: string; default: string; overridden: boolean };
type Change = { path: string } | { reset: true };

async function changeProjects(change: Change): Promise<Projects> {
  const response = await fetch("/admin/projects-dir", {
    method: "POST", mode: "same-origin", redirect: "error", cache: "no-store",
    headers: { "Content-Type": "application/json", "X-Console-Admin": "1" },
    body: JSON.stringify(change),
  });
  const data = await response.json().catch(() => null);
  if (!response.ok || typeof data?.projects_dir !== "string") {
    throw new Error(data?.error || "Could not save the projects folder. Check the console connection and try again.");
  }
  return data;
}

// A live hello updates the current path without overwriting an unsaved edit.
export function folderEditor(current: Accessor<Projects | undefined>, apply: (value: Projects) => void, change = changeProjects) {
  const [draft, setDraft] = createSignal<string>();
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [saved, setSaved] = createSignal("");
  const value = () => draft() ?? current()?.projects_dir ?? "";
  const dirty = () => value() !== current()?.projects_dir;
  function edit(path: string) {
    setDraft(path === current()?.projects_dir ? undefined : path);
    setError("");
    setSaved("");
  }
  async function save(reset = false) {
    const before = current();
    if (!before || busy() || (!reset && !dirty())) return;
    setError("");
    setSaved("");
    if (!reset && !value().trim()) {
      setError("Enter an absolute folder path or use Reset.");
      return;
    }
    setBusy(true);
    try {
      const result = await change(reset ? { reset: true } : { path: value() });
      // A newer broadcast may already have arrived while the POST was in flight.
      if (current() === before) apply(result);
      setDraft(undefined);
      setSaved(result.projects_dir);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Could not save the projects folder.");
    } finally {
      setBusy(false);
    }
  }
  const message = () => busy() ? "Saving..." : saved() === current()?.projects_dir ? "Projects folder saved." : "";
  return { value, dirty, edit, save, busy, error, message };
}
