import { useT } from "../i18n";
import Icon, { type IconName } from "./Icon";

interface Props {
  /** Name of the current sidebar view. */
  title: string;
  /** Counts and total speed, e.g. "7 downloads · 2 downloading · 36 MB/s". */
  subtitle: string;
  search: string;
  onSearch(q: string): void;
  canPause: boolean;
  canResume: boolean;
  canRemove: boolean;
  onAdd(): void;
  onPause(): void;
  onResume(): void;
  onRemove(): void;
  onPauseAll(): void;
  onResumeAll(): void;
  onSettings(): void;
  onGrab(): void;
}

export const SEARCH_ID = "toolbar-search";

function ToolButton(p: { icon: IconName; label: string; hint?: string; disabled?: boolean; onClick(): void }) {
  return (
    <button
      className="tool"
      onClick={p.onClick}
      disabled={p.disabled}
      title={p.hint ? `${p.label}  ${p.hint}` : p.label}
      aria-label={p.label}
    >
      <Icon name={p.icon} size={18} />
    </button>
  );
}

/**
 * Unified title bar + toolbar (macOS 11+ style). On macOS the window's title
 * bar is transparent and this bar sits in it, so the empty parts drag the
 * window ("deep" also covers the title text; buttons and inputs opt out).
 */
export default function Toolbar(p: Props) {
  const t = useT();
  return (
    <header className="toolbar" data-tauri-drag-region="deep">
      <div className="toolbar-title">
        <h1>{p.title}</h1>
        <span>{p.subtitle}</span>
      </div>
      <span className="spacer" />
      <div className="tool-group">
        <ToolButton icon="plus" label={t("add")} hint="⌘N" onClick={p.onAdd} />
      </div>
      <div className="tool-group">
        <ToolButton icon="play" label={t("resume")} hint="Space" disabled={!p.canResume} onClick={p.onResume} />
        <ToolButton icon="pause" label={t("pause")} hint="Space" disabled={!p.canPause} onClick={p.onPause} />
        <ToolButton icon="trash" label={t("remove")} hint="⌘⌫" disabled={!p.canRemove} onClick={p.onRemove} />
      </div>
      <div className="tool-group">
        <ToolButton icon="playCircle" label={t("resumeAll")} onClick={p.onResumeAll} />
        <ToolButton icon="pauseCircle" label={t("pauseAll")} onClick={p.onPauseAll} />
      </div>
      <div className="tool-group">
        <ToolButton icon="globe" label={t("grab")} onClick={p.onGrab} />
        <ToolButton icon="gear" label={t("settings")} hint="⌘," onClick={p.onSettings} />
      </div>
      <label className="search">
        <Icon name="search" size={14} />
        <input
          id={SEARCH_ID}
          type="text"
          spellCheck={false}
          autoComplete="off"
          placeholder={t("search")}
          value={p.search}
          onChange={(e) => p.onSearch(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              p.onSearch("");
              e.currentTarget.blur();
            }
          }}
        />
        {p.search && (
          <button className="clear" aria-label={t("close")} onClick={() => p.onSearch("")}>
            <Icon name="xmarkCircle" size={14} />
          </button>
        )}
      </label>
    </header>
  );
}
