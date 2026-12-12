import { localize, t } from "./i18n.js";
import { baseName } from "./rules.js";

const ext = globalThis.browser ?? globalThis.chrome;
const $ = (id) => document.getElementById(id);

function render(enabled, status) {
  $("enabled").checked = enabled;
  const el = $("status");
  const hint = $("hint");
  hint.hidden = true;
  el.className = "muted";
  switch (status?.state) {
    case "ok":
      el.textContent = t("statusOk", [status.app || "?"]);
      break;
    case "mismatch":
      el.className = "warn";
      el.textContent = t("statusMismatch");
      hint.hidden = false;
      hint.textContent = status.error || "";
      break;
    case "app_unavailable":
      el.className = "error";
      el.textContent = t("statusAppDown");
      break;
    case "host_unavailable":
      el.className = "error";
      el.textContent = t("statusHostMissing");
      hint.hidden = false;
      hint.textContent = t("hintRepair");
      break;
    case undefined:
      el.textContent = t("statusChecking");
      break;
    default:
      el.className = "error";
      el.textContent = status.error || "error";
  }
}

async function refresh() {
  render($("enabled").checked, undefined);
  const status = await ext.runtime.sendMessage({ type: "hello" });
  const s = await ext.runtime.sendMessage({ type: "status" });
  render(s.enabled, status);
}

localize();
$("version").textContent = "v" + ext.runtime.getManifest().version;
ext.runtime.sendMessage({ type: "status" }).then((s) => {
  render(s.enabled, s.status);
  refresh();
});
$("enabled").addEventListener("change", (e) =>
  ext.runtime.sendMessage({ type: "setEnabled", enabled: e.target.checked }),
);
$("retry").addEventListener("click", refresh);

// Media sniffed on the current tab.
async function showMedia() {
  const [tab] = await ext.tabs.query({ active: true, currentWindow: true });
  if (!tab) return;
  const list = await ext.runtime.sendMessage({ type: "sniffed", tabId: tab.id });
  const ul = $("mediaList");
  ul.replaceChildren();
  $("media").hidden = !list?.length;
  for (const m of [...(list ?? [])].reverse()) {
    const li = document.createElement("li");
    const tag = document.createElement("span");
    tag.className = "tag";
    tag.textContent = m.kind === "file" ? m.type : m.kind;
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = baseName(m.url) || m.url;
    name.title = m.url;
    const btn = document.createElement("button");
    btn.textContent = t("popupDownload");
    btn.addEventListener("click", async () => {
      btn.disabled = true;
      const r = await ext.runtime.sendMessage({ type: "downloadSniffed", tabId: tab.id, url: m.url });
      btn.textContent = r?.ok ? "✓" : "!";
      if (!r?.ok) btn.title = r?.error ?? "";
    });
    li.append(tag, name, btn);
    ul.append(li);
  }
}
showMedia();
