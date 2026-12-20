import { useEffect, useRef, useState } from "react";
import { isMac, useT } from "../i18n";
import Icon, { type IconName } from "./Icon";

interface Props {
  /** Name of the current sidebar view. */
  title: string;
  compact: boolean;
  onDensity(): void;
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
  const [menu, setMenu] = useState(false);
  const group = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menu) return;
    const outside = (e: PointerEvent) => {
      if (!group.current?.contains(e.target as Node)) setMenu(false);
    };
    const close = (e: KeyboardEvent) => { if (e.key === "Escape") setMenu(false); };
    window.addEventListener("pointerdown", outside);
    window.addEventListener("keydown", close);
    return () => {
      window.removeEventListener("pointerdown", outside);
      window.removeEventListener("keydown", close);
    };
  }, [menu]);
  const mod = isMac ? "⌘" : "Ctrl+";
  return (
    <header className="toolbar" data-tauri-drag-region="deep">
      <div className="toolbar-title">
        <h1>{p.title}</h1>
        <span>{p.subtitle}</span>
      </div>
      <div className="tool-group">
        <ToolButton icon="play" label={t("resume")} hint="Space" disabled={!p.canResume} onClick={p.onResume} />
        <ToolButton icon="pause" label={t("pause")} hint="Space" disabled={!p.canPause} onClick={p.onPause} />
        <ToolButton icon="trash" label={t("remove")} hint={isMac ? "⌘⌫" : "Delete"} disabled={!p.canRemove} onClick={p.onRemove} />
      </div>
      <div className="tool-group" ref={group} onBlur={e => {
        if (e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) setMenu(false);
      }}>
        <button className="tool" aria-label={t("bulkActions")} title={t("bulkActions")}
          aria-expanded={menu} onClick={() => setMenu(!menu)}>
          <Icon name="chevronDown" size={16} />
        </button>
        {menu && <div className="all-actions" onClick={() => setMenu(false)}>
          <button onClick={p.onResumeAll}><Icon name="playCircle" size={16} />{t("resumeAll")}</button>
          <button onClick={p.onPauseAll}><Icon name="pauseCircle" size={16} />{t("pauseAll")}</button>
        </div>}
        <ToolButton icon="list" label={t(p.compact ? "roomy" : "compact")} onClick={p.onDensity} />
      </div>
      <div className="tool-group">
        <ToolButton icon="globe" label={t("grab")} onClick={p.onGrab} />
        <ToolButton icon="gear" label={t("settings")} hint={mod + ","} onClick={p.onSettings} />
      </div>
      <label className="search">
        <Icon name="search" size={14} />
        <input
          id={SEARCH_ID}
          aria-label={t("search")}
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
      <button className="primary create" onClick={p.onAdd} title={mod + "N"}>
        <Icon name="plus" size={16} />{t("add")}
      </button>
    </header>
  );
}
