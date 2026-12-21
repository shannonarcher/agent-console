import { Show } from "solid-js";
import { projects, setProjects } from "../store";
import { folderEditor } from "../projects";

export function ProjectsFolder() {
  const editor = folderEditor(projects, setProjects);
  return (
    <div class="set-row col projects-folder">
      <label class="set-label" for="set-projects-dir">Projects folder</label>
      <Show when={projects()} fallback={<span class="set-desc">Projects folder settings are unavailable on this host.</span>}>
        <span class="set-desc" id="projects-help">
          Shared across workspaces for project lookup, new projects and new Git worktrees. Missing folders are created. Existing files stay in place.
        </span>
        <div class="folder-actions">
          <input id="set-projects-dir" value={editor.value()} autocomplete="off" spellcheck={false}
            aria-describedby="projects-help projects-feedback" aria-invalid={!!editor.error()}
            disabled={editor.busy()} onInput={(e) => editor.edit(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.isComposing) {
                e.preventDefault();
                void editor.save();
              }
            }} />
          <button type="button" class="btn primary small" disabled={editor.busy() || !editor.dirty()}
            onClick={() => void editor.save()}>Save</button>
          <button type="button" class="btn small" disabled={editor.busy() || (!projects()!.overridden && !editor.dirty())}
            onClick={() => projects()!.overridden ? void editor.save(true) : editor.edit(projects()!.projects_dir)}>Reset</button>
        </div>
        <span class="set-desc" aria-live="polite">
          <Show when={editor.dirty()}>Current folder is {projects()!.projects_dir}. </Show>
          Default folder is {projects()!.default}.
        </span>
        <div class="set-desc" id="projects-feedback">
          <span role="alert">{editor.error()}</span>
          <span role="status">{editor.message()}</span>
        </div>
      </Show>
    </div>
  );
}
