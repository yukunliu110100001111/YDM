import type { SegmentState } from "../api";

interface Props {
  segments: SegmentState[];
  total: number;
  downloaded: number;
  done?: boolean;
}

/** Use the actual connection ranges while running. Offline only the byte count is known. */
export default function SegmentBar({ segments, total, downloaded, done }: Props) {
  const x = (n: number) => (total > 0 ? Math.max(0, Math.min(100, 100 * n / total)) : 0);
  return (
    <div className="segment-bar" aria-hidden="true">
      {done || !segments.length
        ? <span style={{ width: done ? "100%" : x(downloaded) + "%", background: done ? "var(--green)" : undefined }} />
        : segments.map(s => (
          <span key={s.start} style={{
            left: x(s.start) + "%",
            width: Math.max(0, x(s.pos) - x(s.start)) + "%",
          }} />
        ))}
    </div>
  );
}
