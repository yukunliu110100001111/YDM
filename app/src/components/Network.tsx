import { useEffect, useState } from "react";
import { api, type NetworkLink, type ProxyMode } from "../api";
import { formatBytes, formatSpeed, type LinkRow } from "../format";
import { useT } from "../i18n";

interface NetworkSettingsProps {
  mode: ProxyMode;
  enabled: boolean;
  onChange(enabled: boolean): void;
}

export function NetworkSettings({ mode, enabled, onChange }: NetworkSettingsProps) {
  const t = useT();
  const [links, setLinks] = useState<NetworkLink[] | "error" | null>(null);
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    let current = true;
    api.networkLinks()
      .then(list => { if (current) setLinks(list); })
      .catch(() => { if (current) setLinks("error"); });
    return () => { current = false; };
  }, [revision]);

  const direct = mode === "none";
  return (
    <fieldset className="network-settings">
      <legend>{t("multipath")}</legend>
      <label className="check">
        <input type="checkbox" disabled={!direct} checked={direct && enabled}
          aria-describedby="network-cost network-scope" onChange={e => onChange(e.target.checked)} />
        {t("autoSplit")}
      </label>
      <p className="network-cost" id="network-cost">{t("multipathCost")}</p>
      <p className="muted" id="network-scope">{!direct && <strong>{t("multipathDirect")} </strong>}{t("multipathScope")}</p>
      <div className="row">
        <strong className="grow">{t("adapters")}</strong>
        <button disabled={links === null} onClick={() => { setLinks(null); setRevision(n => n + 1); }}>
          {t("refreshAdapters")}
        </button>
      </div>
      <div aria-live="polite" className="network-list">
        {links === null ? "…" : links === "error" ? <span className="warn">{t("adapterError")}</span> : <>
          {links.map(({ name, address }) => (
            <div key={name + "/" + address}><span>{name}</span> <span className="muted">{address}</span></div>
          ))}
          {links.length < 2 && <p className="muted">{t(links.length ? "oneAdapter" : "noAdapters")}</p>}
        </>}
      </div>
    </fieldset>
  );
}

export function LinkDetails({ rows }: { rows: LinkRow[] }) {
  const t = useT();
  return (
    <div className="link-details">
      <table aria-label={t("multipath")}>
        <thead><tr>
          <th>{t("adapters")}</th><th>{t("speed")}</th><th>{t("saved")}</th>
          <th>{t("linkShare")}</th><th>{t("connections")}</th><th>{t("failed")}</th>
        </tr></thead>
        <tbody>
          {rows.map(row => (
            <tr key={row.name}>
              <th scope="row" className="ellipsis" title={row.name}>{row.name}</th>
              <td>{row.speed == null ? "—" : formatSpeed(row.speed) || "0 B/s"}</td>
              <td>{formatBytes(row.bytes)}</td>
              <td>
                <span className="link-share" aria-hidden="true">
                  <span style={{ width: (row.share ?? 0) + "%" }} />
                </span>
                {row.share == null ? "—" : row.share.toFixed(1) + "%"}
              </td>
              <td>{row.cooling ? <span className="warn">{t("linkBackoff")}</span> : row.active}</td>
              <td>{row.failures}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className="muted">{t("diagnosticsHint")}</div>
    </div>
  );
}
