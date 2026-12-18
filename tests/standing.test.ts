import { describe, expect, test } from "bun:test";
import { appendTail, docEmpty, hostOf, stripAnsi } from "../web/src/standing";

describe("standing doc helpers", () => {
  test("hostOf shows host and path", () => {
    expect(hostOf("http://localhost:5173/")).toBe("localhost:5173");
    expect(hostOf("https://my-app-git-x.vercel.app/docs")).toBe("my-app-git-x.vercel.app/docs");
    expect(hostOf("not a url")).toBe("not a url");
  });
  test("docEmpty", () => {
    expect(docEmpty(undefined)).toBe(true);
    expect(docEmpty({ notes: "  ", links: [], actions: [], updated: 0 })).toBe(true);
    expect(docEmpty({ notes: "", links: [{ id: "l1", label: "Local", url: "http://localhost:3000" }], actions: [], updated: 0 })).toBe(false);
  });
  test("output tail", () => {
    expect(stripAnsi("\x1b[32mready\x1b[0m in 300ms")).toBe("ready in 300ms");
    expect(appendTail("abc", "def", 4)).toBe("cdef");
  });
});
