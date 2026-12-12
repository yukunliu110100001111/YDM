import { useT } from "../i18n";

interface Props {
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

export default function Toolbar(p: Props) {
  const t = useT();
  return (
    <header className="toolbar" data-tauri-drag-region>
      <button className="primary" onClick={p.onAdd} title="⌘N">
        ＋ {t("add")}
      </button>
      <span className="sep" />
      <button onClick={p.onResume} disabled={!p.canResume} title="Space">
        ▶ {t("resume")}
      </button>
      <button onClick={p.onPause} disabled={!p.canPause} title="Space">
        ❚❚ {t("pause")}
      </button>
      <button onClick={p.onRemove} disabled={!p.canRemove} title="⌫">
        ✕ {t("remove")}
      </button>
      <span className="sep" />
      <button onClick={p.onResumeAll}>{t("resumeAll")}</button>
      <button onClick={p.onPauseAll}>{t("pauseAll")}</button>
      <span className="sep" />
      <button onClick={p.onGrab}>⌕ {t("grab")}</button>
      <span className="spacer" data-tauri-drag-region />
      <button onClick={p.onSettings} title="⌘,">
        ⚙ {t("settings")}
      </button>
    </header>
  );
}
