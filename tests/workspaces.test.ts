import { expect, test } from "bun:test";
import { deviceWorkspace, isWorkspace, workspaceOf } from "../web/src/workspaces";

test("legacy data defaults to Development and only known workspace values are accepted", () => {
  expect(workspaceOf({})).toBe("development");
  expect(isWorkspace("development")).toBe(true);
  expect(isWorkspace("life_admin")).toBe(true);
  for (const value of ["", "personal", "__proto__", null, undefined]) expect(isWorkspace(value)).toBe(false);
});

test("phone defaults do not depend on desktop window width", () => {
  expect(deviceWorkspace("Windows NT 10.0")).toBe("development");
  expect(deviceWorkspace("Android 15 Mobile")).toBe("life_admin");
  expect(deviceWorkspace("iPhone")).toBe("life_admin");
  expect(deviceWorkspace("Android 15 Tablet")).toBe("development");
  expect(deviceWorkspace("unknown", true)).toBe("life_admin");
});
