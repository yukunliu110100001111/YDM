import { useEffect, useRef } from "react";
import type { SegmentState } from "../api";

// One colour per connection, like IDM's segment view (SPEC §7). Apple's
// system palette, so the bar matches the rest of the macOS look.
const COLORS = [
  "#0a84ff", "#30d158", "#ff9f0a", "#ff453a", "#bf5af2", "#64d2ff", "#ff375f", "#ffd60a",
  "#5e5ce6", "#66d4cf", "#ac8e68", "#32ade6",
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
    g.fillStyle = styles.getPropertyValue("--track").trim() || "#ddd";
    g.fillRect(0, 0, w, h);
    if (done) {
      g.fillStyle = styles.getPropertyValue("--green").trim() || "#30a46c";
      g.fillRect(0, 0, w, h);
      return;
    }
    if (!total) return;
    const x = (b: number) => (b / total) * w;
    segments.forEach((s, i) => {
      g.fillStyle = COLORS[i % COLORS.length];
      g.fillRect(x(s.start), 0, Math.max(1, x(s.pos) - x(s.start)), h);
      // Segment boundary marker.
      if (i > 0) {
        g.fillStyle = "rgba(0,0,0,0.3)";
        g.fillRect(x(s.start), 0, 1, h);
      }
    });
  }, [segments, total, done]);
  return <canvas ref={ref} className="segment-bar" />;
}
