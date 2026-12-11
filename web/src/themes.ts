// Theme presets and the accent contrast helpers. Applying a theme only sets attributes
// and variables on <html>; themes.css and style.css do the rest.

export const THEMES: { grp: string; items: [string, string][] }[] = [
  { grp: "Delta", items: [["system", "System (follows OS)"], ["delta-dark", "Delta Dark"], ["delta-light", "Delta Light"]] },
  { grp: "Console", items: [["console-dark", "Console Dark"], ["console-light", "Console Light"]] },
  { grp: "Light", items: [["github-light", "GitHub Light"], ["catppuccin-latte", "Catppuccin Latte"], ["solarized-light", "Solarized Light"]] },
  {
    grp: "Dark",
    items: [
      ["github-dark", "GitHub Dark"], ["one-dark-pro", "One Dark Pro"], ["dracula", "Dracula"], ["monokai-pro", "Monokai Pro"],
      ["tokyo-night", "Tokyo Night"], ["catppuccin-mocha", "Catppuccin Mocha"], ["nord", "Nord"], ["gruvbox-dark", "Gruvbox Dark"],
      ["solarized-dark", "Solarized Dark"], ["night-owl", "Night Owl"], ["cobalt", "Cobalt"], ["mariana", "Mariana"],
    ],
  },
  { grp: "High contrast (AAA)", items: [["hc-dark", "HC Dark"], ["hc-light", "HC Light"]] },
];

export const THEME_ALIASES: Record<string, string> = {
  light: "delta-light", dark: "delta-dark", chrome: "github-light", monokai: "monokai-pro",
  "one-dark": "one-dark-pro", catppuccin: "catppuccin-mocha", gruvbox: "gruvbox-dark",
};

export const themeId = (t: string | undefined) => THEME_ALIASES[t ?? ""] || t || "system";

export function parseColor(c: string): [number, number, number] | null {
  const m = c.match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/i);
  if (!m) return null;
  let h = m[1];
  if (h.length === 3) h = h.split("").map((x) => x + x).join("");
  return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16)];
}

export function luminance([r, g, b]: [number, number, number]): number {
  const f = (v: number) => {
    v /= 255;
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
}

export function contrast(a: [number, number, number], b: [number, number, number]): number {
  const la = luminance(a), lb = luminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/** The --bg of a preset, read by briefly switching <html> to it (no paint happens in between). */
export function swatchColor(id: string): string {
  const html = document.documentElement;
  const prev = html.getAttribute("data-theme");
  html.setAttribute("data-theme", id);
  const c = getComputedStyle(html).getPropertyValue("--bg").trim() || "#888";
  html.setAttribute("data-theme", prev ?? "system");
  return c;
}
