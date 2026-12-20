import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { LinkProgress, TaskProgress } from "./api";
import { LinkDetails, NetworkSettings } from "./components/Network";
import { SpeedTracker } from "./format";
import { I18nContext, translator } from "./i18n";

const link = (name: string, bytes: number): LinkProgress =>
  ({ name, bytes, active: 2, failures: 0, cooling: false });
const progress = (id: number, links: LinkProgress[]): TaskProgress => ({
  id, total: null, segments: [], active_connections: 4, parts_done: 0, parts_total: 0,
  downloaded: 102400 + links.reduce((sum, item) => sum + item.bytes, 0), links,
});

describe("multi-network downloads", () => {
  it("measures each task by interface name, excluding previously resumed bytes", () => {
    const tracker = new SpeedTracker();
    tracker.update([progress(1, [link("Wi-Fi", 0), link("LAN", 0)]), progress(2, [link("LAN", 90)])], 0);
    expect(tracker.linkRows(1)[0]).toMatchObject({ speed: null, share: null });
    tracker.update([progress(1, [link("LAN", 750), link("Wi-Fi", 250)]), progress(2, [link("LAN", 100)])], 500);
    expect(tracker.linkRows(1)).toMatchObject([{ speed: 1500, share: 75 }, { speed: 500, share: 25 }]);
    expect(tracker.linkRows(2)).toMatchObject([{ speed: 20, share: 100 }]);
    tracker.update([progress(1, [link("Wi-Fi", 100), link("USB", 900)])], 1000);
    expect(tracker.linkRows(1)).toMatchObject([{ speed: null, share: 10 }, { speed: null, share: 90 }]);
    expect(tracker.linkRows(2)).toEqual([]);
  });

  it("never enables automatic splitting with a proxy", () => {
    for (const mode of ["system", "manual", "none"] as const) {
      const html = renderToStaticMarkup(<NetworkSettings mode={mode} enabled onChange={() => {}} />);
      const input = html.match(/<input[^>]+>/)?.[0] ?? "";
      expect(input.includes("checked")).toBe(mode === "none");
      expect(input.includes("disabled")).toBe(mode !== "none");
      expect(html).toContain("metered");
    }
  });

  it("shows measured rates, written share and retry status without claiming a speedup", () => {
    const rows = [
      { ...link("<Wi-Fi>", 2048), speed: 1024, share: 50 },
      { ...link("USB", 2048), speed: 0, share: 50, failures: 2, cooling: true, active: 0 },
    ];
    const html = renderToStaticMarkup(
      <I18nContext.Provider value={translator("zh")}><LinkDetails rows={rows} /></I18nContext.Provider>,
    );
    for (const text of ["&lt;Wi-Fi&gt;", "1.0 KB/s", "0 B/s", "50.0%", "等待重试", "诊断"]) {
      expect(html).toContain(text);
    }
    expect(html).not.toContain("+50");
  });
});
