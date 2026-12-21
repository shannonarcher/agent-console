import { expect, test } from "bun:test";
import { createSignal } from "solid-js";
import { folderEditor } from "../web/src/projects";

const initial = { projects_dir: "C:\\Projects", default: "C:\\Projects", overridden: false };

test("Settings follows broadcasts, preserves edits on error, saves and resets", async () => {
  const [current, apply] = createSignal(initial);
  const editor = folderEditor(current, apply, async (args) => {
    if ("reset" in args) return initial;
    if (args.path === "bad") throw new Error("Folder is inaccessible");
    return { ...initial, projects_dir: args.path, overridden: true };
  });
  apply({ ...initial, projects_dir: "F:\\Projects", overridden: true });
  expect(editor.value()).toBe("F:\\Projects");
  editor.edit(" ");
  await editor.save();
  expect(editor.error()).toContain("absolute");
  editor.edit("bad");
  apply(initial);
  await editor.save();
  expect(editor.error()).toBe("Folder is inaccessible");
  expect(current()).toEqual(initial);
  expect(editor.value()).toBe("bad");
  editor.edit("F:\\New folder");
  const saving = editor.save();
  expect(editor.busy()).toBe(true);
  await saving;
  expect(editor.error()).toBe("");
  expect(editor.message()).toContain("saved");
  expect(current().projects_dir).toBe("F:\\New folder");
  expect(editor.dirty()).toBe(false);
  await editor.save(true);
  expect(editor.value()).toBe(initial.default);
  expect(current().overridden).toBe(false);
});
