// Line icons drawn in the style of SF Symbols (20×20 grid, 1.5 px rounded
// strokes). Hand-made SVG so the app needs no icon dependency; Apple's own
// symbol artwork may not be embedded in a web view.
import type { ReactNode } from "react";

/** Eight-tooth gear outline, computed once. */
function gearPath(): string {
  const cx = 10;
  const cy = 10;
  const teeth = 8;
  const rOut = 7.6;
  const rIn = 5.7;
  const step = (Math.PI * 2) / teeth;
  const pt = (r: number, a: number) => `${(cx + r * Math.cos(a)).toFixed(2)} ${(cy + r * Math.sin(a)).toFixed(2)}`;
  let d = "";
  for (let i = 0; i < teeth; i++) {
    const a = i * step - Math.PI / 2;
    d += `${i === 0 ? "M" : "L"}${pt(rIn, a - step * 0.3)} L${pt(rOut, a - step * 0.16)} L${pt(rOut, a + step * 0.16)} L${pt(rIn, a + step * 0.3)} `;
    d += `A${rIn} ${rIn} 0 0 1 ${pt(rIn, a + step * 0.7)} `;
  }
  return d + "Z";
}
const GEAR = gearPath();

const filled = { fill: "currentColor", stroke: "none" } as const;

const ICONS = {
  plus: <path d="M10 4.5v11M4.5 10h11" />,
  play: <path d="M6.75 4.6v10.8a.6.6 0 0 0 .9.52l8.6-5.4a.6.6 0 0 0 0-1.04l-8.6-5.4a.6.6 0 0 0-.9.52z" {...filled} />,
  pause: (
    <g {...filled}>
      <rect x="5.5" y="4.5" width="3" height="11" rx="1" />
      <rect x="11.5" y="4.5" width="3" height="11" rx="1" />
    </g>
  ),
  trash: (
    <>
      <path d="M3.75 5.5h12.5M8 5.5V4.25a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1V5.5" />
      <path d="M5.25 5.5l.7 10.2a1.5 1.5 0 0 0 1.5 1.4h5.1a1.5 1.5 0 0 0 1.5-1.4l.7-10.2M8.5 8.5v5.5M11.5 8.5v5.5" />
    </>
  ),
  playCircle: (
    <>
      <circle cx="10" cy="10" r="7.25" />
      <path d="M8.5 7v6l4.6-3z" {...filled} />
    </>
  ),
  pauseCircle: (
    <>
      <circle cx="10" cy="10" r="7.25" />
      <path d="M8.4 7.5v5M11.6 7.5v5" />
    </>
  ),
  globe: (
    <>
      <circle cx="10" cy="10" r="7.25" />
      <ellipse cx="10" cy="10" rx="3.1" ry="7.25" />
      <path d="M2.75 10h14.5M4 6.25h12M4 13.75h12" />
    </>
  ),
  gear: (
    <>
      <path d={GEAR} />
      <circle cx="10" cy="10" r="2.4" />
    </>
  ),
  search: <path d="M8.75 3.75a5 5 0 1 1 0 10 5 5 0 0 1 0-10zM12.4 12.4l3.85 3.85" />,
  xmark: <path d="M5.75 5.75l8.5 8.5M14.25 5.75l-8.5 8.5" />,
  xmarkCircle: (
    <>
      <circle cx="10" cy="10" r="7" {...filled} />
      <path d="M7.6 7.6l4.8 4.8M12.4 7.6l-4.8 4.8" stroke="var(--icon-knockout, #fff)" />
    </>
  ),
  tray: (
    <path d="M3.25 11.25l1.9-6a1 1 0 0 1 .95-.7h7.8a1 1 0 0 1 .95.7l1.9 6v3.5a1.5 1.5 0 0 1-1.5 1.5H4.75a1.5 1.5 0 0 1-1.5-1.5zM3.25 11.25H7l1 1.75h4l1-1.75h3.75" />
  ),
  arrowDownCircle: (
    <>
      <circle cx="10" cy="10" r="7.25" />
      <path d="M10 6.25v7.25M7 10.75l3 3 3-3" />
    </>
  ),
  checkCircle: (
    <>
      <circle cx="10" cy="10" r="7.25" />
      <path d="M6.9 10.3l2.1 2.1 4.2-4.6" />
    </>
  ),
  archive: (
    <>
      <rect x="3" y="4" width="14" height="3.25" rx="1" />
      <path d="M4.25 7.25v7.5a1.5 1.5 0 0 0 1.5 1.5h8.5a1.5 1.5 0 0 0 1.5-1.5v-7.5M8.25 10.25h3.5" />
    </>
  ),
  doc: (
    <>
      <path d="M5.75 2.75h5.5l3.5 3.5v9.5a1.5 1.5 0 0 1-1.5 1.5h-7.5a1.5 1.5 0 0 1-1.5-1.5v-11.5a1.5 1.5 0 0 1 1.5-1.5z" />
      <path d="M11 2.75v3.75h3.75M7.25 10h5.5M7.25 13h5.5" />
    </>
  ),
  music: (
    <>
      <path d="M8 14.25V4.5l8-1.5v9.75" />
      <circle cx="6" cy="14.25" r="2" />
      <circle cx="14" cy="12.75" r="2" />
    </>
  ),
  apps: (
    <>
      <rect x="3.25" y="3.25" width="5.5" height="5.5" rx="1.5" />
      <rect x="11.25" y="3.25" width="5.5" height="5.5" rx="1.5" />
      <rect x="3.25" y="11.25" width="5.5" height="5.5" rx="1.5" />
      <rect x="11.25" y="11.25" width="5.5" height="5.5" rx="1.5" />
    </>
  ),
  film: (
    <>
      <rect x="2.75" y="4.25" width="14.5" height="11.5" rx="1.75" />
      <path d="M6.25 4.25v11.5M13.75 4.25v11.5M2.75 8h3.5M2.75 12h3.5M13.75 8h3.5M13.75 12h3.5" />
    </>
  ),
  folder: (
    <path d="M2.75 6a1.5 1.5 0 0 1 1.5-1.5h3.2l1.6 1.75h6.7a1.5 1.5 0 0 1 1.5 1.5v6.75a1.5 1.5 0 0 1-1.5 1.5h-11.5a1.5 1.5 0 0 1-1.5-1.5z" />
  ),
  list: (
    <>
      <path d="M7.75 5.75h8.5M7.75 10h8.5M7.75 14.25h8.5" />
      <g {...filled}>
        <circle cx="4.25" cy="5.75" r="1.1" />
        <circle cx="4.25" cy="10" r="1.1" />
        <circle cx="4.25" cy="14.25" r="1.1" />
      </g>
    </>
  ),
  plusCircle: (
    <>
      <circle cx="10" cy="10" r="7.25" />
      <path d="M10 6.75v6.5M6.75 10h6.5" />
    </>
  ),
  clock: (
    <>
      <circle cx="10" cy="10" r="7.25" />
      <path d="M10 5.75V10l2.75 1.75" />
    </>
  ),
  warning: (
    <>
      <path d="M8.7 3.6a1.5 1.5 0 0 1 2.6 0l5.8 10.15a1.5 1.5 0 0 1-1.3 2.25H4.2a1.5 1.5 0 0 1-1.3-2.25z" />
      <path d="M10 7.75v3.5" />
      <circle cx="10" cy="13.6" r=".9" {...filled} />
    </>
  ),
  refresh: <path d="M15.6 10a5.6 5.6 0 1 1-1.65-3.95M14.6 3.4v3.1h-3.1" />,
  link: (
    <path d="M8.6 11.4a3 3 0 0 0 4.25 0l2.4-2.4a3 3 0 0 0-4.25-4.25l-.95.95M11.4 8.6a3 3 0 0 0-4.25 0l-2.4 2.4a3 3 0 0 0 4.25 4.25l.95-.95" />
  ),
  arrowDown: <path d="M10 3.5v11.25M5.25 10l4.75 4.75L14.75 10" />,
  chevronUp: <path d="M6 12l4-4 4 4" />,
  chevronDown: <path d="M6 8l4 4 4-4" />,
} satisfies Record<string, ReactNode>;

export type IconName = keyof typeof ICONS;

export default function Icon({
  name,
  size = 16,
  className,
  title,
}: {
  name: IconName;
  size?: number;
  className?: string;
  title?: string;
}) {
  return (
    <svg
      className={`icon ${className ?? ""}`}
      width={size}
      height={size}
      viewBox="0 0 20 20"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.5}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden={title ? undefined : true}
      role={title ? "img" : undefined}
    >
      {title && <title>{title}</title>}
      {ICONS[name]}
    </svg>
  );
}

/** Icon for a download category (built-in ids; custom categories get a folder). */
export function categoryIcon(id: string): IconName {
  switch (id) {
    case "compressed":
      return "archive";
    case "documents":
      return "doc";
    case "music":
      return "music";
    case "programs":
      return "apps";
    case "video":
      return "film";
    default:
      return "folder";
  }
}

/** Icon for a task status. */
export function statusIcon(status: string): IconName {
  switch (status) {
    case "downloading":
      return "arrowDownCircle";
    case "completed":
      return "checkCircle";
    case "paused":
      return "pauseCircle";
    case "failed":
      return "warning";
    case "needs_refresh":
      return "link";
    default:
      return "clock";
  }
}
