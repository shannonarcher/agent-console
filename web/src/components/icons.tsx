// Lucide-style stroke icons (the vanilla markup's paths plus the ones the UI pass added).
const PATHS = {
  zap: () => <path d="M13 2 3 14h9l-1 8 10-12h-9z" />,
  shield: () => <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" />,
  plus: () => <path d="M12 5v14M5 12h14" />,
  x: () => <path d="M18 6 6 18M6 6l12 12" />,
  archive: () => (
    <>
      <rect x="3" y="4" width="18" height="4" rx="1" />
      <path d="M5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8M10 12h4" />
    </>
  ),
  trash: () => <path d="M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14M10 10v6M14 10v6" />,
  panel: () => (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M15 4v16" />
    </>
  ),
  broom: () => <path d="M3 11h18M5 11l1.5 9h11L19 11M9 11V7a3 3 0 0 1 6 0v4" />,
  gear: () => (
    <>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
    </>
  ),
  send: () => <path d="M12 19V5M5 12l7-7 7 7" />,
  file: () => (
    <>
      <path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z" />
      <path d="M14 3v6h6" />
    </>
  ),
  search: () => (
    <>
      <circle cx="11" cy="11" r="7" />
      <path d="m20 20-3.5-3.5" />
    </>
  ),
  pin: () => <path d="M12 17v5M9 3h6M10 3v5l-3 4v2h10v-2l-3-4V3" />,
  pencil: () => <path d="M17 3a2.8 2.8 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5z" />,
  terminal: () => (
    <>
      <path d="m4 17 6-6-6-6" />
      <path d="M12 19h8" />
    </>
  ),
  branch: () => (
    <>
      <circle cx="6" cy="4" r="2" />
      <circle cx="18" cy="8" r="2" />
      <circle cx="6" cy="20" r="2" />
      <path d="M6 6v12M18 10a6 6 0 0 1-6 6H6" />
    </>
  ),
  globe: () => (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18" />
    </>
  ),
  tool: () => <path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z" />,
  play: () => <path d="M6 4l14 8-14 8z" />,
  star: () => <path d="m12 2 3.1 6.3 6.9 1-5 4.9 1.2 6.8L12 17.8 5.8 21l1.2-6.8-5-4.9 6.9-1z" />,
  open: () => <path d="M7 17 17 7M8 7h9v9" />,
  up: () => <path d="M12 19V5M5 12l7-7 7 7" />,
  stop: () => <rect x="5" y="5" width="14" height="14" rx="2" />,
  power: () => (
    <>
      <path d="M12 2v10" />
      <path d="M18.4 6.6a9 9 0 1 1-12.8 0" />
    </>
  ),
  repeat: () => <path d="M17 2l4 4-4 4M3 11V9a3 3 0 0 1 3-3h15M7 22l-4-4 4-4M21 13v2a3 3 0 0 1-3 3H3" />,
  clock: () => (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 7v5l3 2" />
    </>
  ),
  webhook: () => <path d="M18 16.1a4 4 0 1 1-4 3.9H7M6 15.9a4 4 0 1 1 1.6-6.7l3.4 6M12 6a4 4 0 1 1 3.9 4.9L13 4.7" />,
  more: () => <path d="M5 12h.01M12 12h.01M19 12h.01" stroke-width="3.2" />,
  sidebar: () => (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M9 4v16" />
    </>
  ),
  chevron: () => <path d="m9 6 6 6-6 6" />,
  sliders: () => <path d="M4 6h10M18 6h2M4 12h4M12 12h8M4 18h12M20 18h0M14 4v4M8 10v4M16 16v4" />,
  check: () => <path d="m5 12 5 5 9-10" />,
  // task statuses: filled/stroked circles read at 12px
  "st-queued": () => <circle cx="12" cy="12" r="8" stroke-dasharray="3 3.3" />,
  "st-working": () => (
    <>
      <circle cx="12" cy="12" r="8" opacity="0.3" />
      <path d="M12 4a8 8 0 0 1 8 8" />
    </>
  ),
  "st-needs_you": () => (
    <>
      <circle cx="12" cy="12" r="8" />
      <path d="M12 8v4.5M12 15.8h.01" />
    </>
  ),
  "st-done": () => (
    <>
      <circle cx="12" cy="12" r="8" />
      <path d="m8.5 12.2 2.4 2.4 4.6-5" />
    </>
  ),
  "st-failed": () => (
    <>
      <circle cx="12" cy="12" r="8" />
      <path d="m9.5 9.5 5 5M14.5 9.5l-5 5" />
    </>
  ),
  "st-stopped": () => (
    <>
      <circle cx="12" cy="12" r="8" />
      <rect x="9.5" y="9.5" width="5" height="5" rx="0.6" />
    </>
  ),
  "st-review": () => (
    <>
      <circle cx="12" cy="12" r="8" />
      <circle cx="12" cy="12" r="2.2" />
    </>
  ),
  pr: () => (
    <>
      <circle cx="6" cy="6" r="2.2" />
      <circle cx="6" cy="18" r="2.2" />
      <circle cx="18" cy="18" r="2.2" />
      <path d="M6 8.2v7.6M18 15.8V9a3 3 0 0 0-3-3h-4M13 3.5 10.5 6 13 8.5" />
    </>
  ),
  sweep: () => <path d="M14 3 9.5 11.5M6 12h8l1.5 9h-11zM8.5 16.5v2.5M12 16.5v2.5" />,
  book: () => <path d="M4 5a2 2 0 0 1 2-2h13v16H6a2 2 0 0 0-2 2zM4 21V5M8 7h7M8 11h5" />,
  folder: () => <path d="M3 6.5A1.5 1.5 0 0 1 4.5 5h4l2 2h9A1.5 1.5 0 0 1 21 8.5v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z" />,
  "folder-open": () => <path d="M3 18V6.5A1.5 1.5 0 0 1 4.5 5h4l2 2h7A1.5 1.5 0 0 1 19 8.5V10M3 18l2.4-6.6A1.5 1.5 0 0 1 6.8 10.4H21l-2.6 7.6a1.5 1.5 0 0 1-1.4 1H4.5A1.5 1.5 0 0 1 3 18z" />,
  "chevron-down": () => <path d="m6 9 6 6 6-6" />,
  "folder-plus": () => <path d="M3 6.5A1.5 1.5 0 0 1 4.5 5h4l2 2h9A1.5 1.5 0 0 1 21 8.5v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5zM12 10.5v5M9.5 13h5" />,
  down: () => <path d="M12 5v14M5 12l7 7 7-7" />,
  checklist: () => <path d="m3 6 1.5 1.5L7 5M3 12l1.5 1.5L7 11M3 18l1.5 1.5L7 17M11 6h10M11 12h10M11 18h10" />,
  bulb: () => <path d="M9 18h6M10 21h4M12 3a6 6 0 0 0-4 10.5c.7.7 1 1.5 1 2.5h6c0-1 .3-1.8 1-2.5A6 6 0 0 0 12 3z" />,
  spark: () => <path d="M12 3v4M12 17v4M3 12h4M17 12h4M6.3 6.3l2.5 2.5M15.2 15.2l2.5 2.5M6.3 17.7l2.5-2.5M15.2 8.8l2.5-2.5" />,
  plane: () => <path d="M4.5 4.5 20 12 4.5 19.5 7 12zM7 12h13" />,
  eye: () => (
    <>
      <path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z" />
      <circle cx="12" cy="12" r="3" />
    </>
  ),
  message: () => <path d="M21 12a8 8 0 0 1-11.6 7.1L4 20l1-4.4A8 8 0 1 1 21 12z" />,
  restart: () => <path d="M3 4v6h6M3.3 10a9 9 0 1 1 1.1 7" />,
  download: () => <path d="M12 4v11M7 10l5 5 5-5M5 20h14" />,
  user: () => (
    <>
      <circle cx="12" cy="8" r="4" />
      <path d="M4 21a8 8 0 0 1 16 0" />
    </>
  ),
  doc: () => <path d="M6 3h9l4 4v14H6zM14 3v5h5M9 12h7M9 16h7" />,
  bot: () => (
    <>
      <rect x="4" y="8" width="16" height="12" rx="3" />
      <path d="M12 4v4M9 14h.01M15 14h.01M2 14h2M20 14h2" />
    </>
  ),
};
export type IconName = keyof typeof PATHS;

export function Icon(p: { name: IconName }) {
  return <svg viewBox="0 0 24 24" aria-hidden="true">{PATHS[p.name]()}</svg>;
}

export function hue(id: string) {
  let h = 0;
  for (const c of id) h = (h * 31 + c.charCodeAt(0)) % 360;
  return (h * 47) % 360;
}
export const stripeColor = (id: string) => `hsl(${hue(id)} 60% 50%)`;
