import { useEffect, useRef } from "react";
import type { SegmentState } from "../api";

// One colour per connection, like IDM's segment view (SPEC §7).
const COLORS = [
  "#3b82f6", "#10b981", "#f59e0b", "#ef4444", "#8b5cf6", "#06b6d4", "#ec4899", "#84cc16",
  "#f97316", "#14b8a6", "#6366f1", "#eab308",
];

interface Props {
  segments: SegmentState[];
  total: number;
  /** Fully downloaded (no segment info). */
  done?: boolean;
}

export default function SegmentBar({ segments, total, done }: Props) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const c = ref.current;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    const w = c.clientWidth;
    const h = c.clientHeight;
    c.width = w * dpr;
    c.height = h * dpr;
    const g = c.getContext("2d");
    if (!g) return;
    g.scale(dpr, dpr);
    const styles = getComputedStyle(c);
    g.fillStyle = styles.getPropertyValue("--bar-bg") || "#ddd";
    g.fillRect(0, 0, w, h);
    if (done) {
      g.fillStyle = COLORS[0];
      g.fillRect(0, 0, w, h);
      return;
    }
    if (!total) return;
    const x = (b: number) => (b / total) * w;
    segments.forEach((s, i) => {
      g.fillStyle = COLORS[i % COLORS.length];
      g.fillRect(x(s.start), 0, Math.max(1, x(s.pos) - x(s.start)), h);
      // Segment boundary marker.
      g.fillStyle = "rgba(0,0,0,0.35)";
      g.fillRect(x(s.start), 0, 1, h);
    });
  }, [segments, total, done]);
  return <canvas ref={ref} className="segment-bar" />;
}
