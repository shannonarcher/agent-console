export const workspaceNames = { development: "Development", life_admin: "Life Admin" };
export type Workspace = keyof typeof workspaceNames;
export const workspaceOf = (item?: { workspace?: Workspace }) => item?.workspace ?? "development";
export const isWorkspace = (s: unknown): s is Workspace => s === "development" || s === "life_admin";

// A phone starts in Life Admin. Resizing a desktop window never changes its workspace.
export function deviceWorkspace(ua: string, mobile?: boolean): Workspace {
  return (mobile ?? /iPhone|iPod|Android.*Mobile|Windows Phone/i.test(ua)) ? "life_admin" : "development";
}
