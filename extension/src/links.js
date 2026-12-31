import { localize, t } from "./i18n.js";

const ext = globalThis.browser ?? globalThis.chrome;
const session = ext.storage.session ?? ext.storage.local;
const $ = (id) => document.getElementById(id);

localize();
$("filter").placeholder = t("linksFilter");

const token = new URLSearchParams(location.search).get("t");
const key = `links-${token}`;
const data = (await session.get(key))[key] ?? { pageUrl: "", links: [] };
session.remove(key);
$("page").textContent = data.pageUrl;

// Links that look like files first; pre-select them.
const links = [...data.links].sort((a, b) => (b.ext ? 1 : 0) - (a.ext ? 1 : 0));
const rows = links.map((l) => {
  const tr = document.createElement("tr");
  const box = document.createElement("input");
  box.type = "checkbox";
  box.checked = !!l.ext && !/^(html?|php|aspx?|jsp)$/.test(l.ext);
  box.addEventListener("change", update);
  const cells = [box, l.ext, l.url, l.text];
  ["check", "ext", "url", "text"].forEach((cls, i) => {
    const td = document.createElement("td");
    td.className = cls;
    if (i === 0) td.append(cells[0]);
    else td.textContent = cells[i];
    tr.append(td);
  });
  tr.addEventListener("click", (e) => {
    if (e.target !== box && !box.disabled) {
      box.checked = !box.checked;
      update();
    }
  });
  $("rows").append(tr);
  return { l, tr, box };
});

const exts = [...new Set(links.map((l) => l.ext).filter(Boolean))].sort();
$("ext").append(new Option(t("linksAllTypes"), ""));
for (const e of exts) $("ext").append(new Option(e.toUpperCase(), e));

function visible(r) {
  const q = $("filter").value.trim().toLowerCase();
  const e = $("ext").value;
  return (!e || r.l.ext === e) && (!q || r.l.url.toLowerCase().includes(q) || r.l.text.toLowerCase().includes(q));
}

let busy = false;
function update() {
  for (const r of rows) r.tr.classList.toggle("hidden", !visible(r));
  const n = rows.filter((r) => r.box.checked && visible(r)).length;
  $("count").textContent = t("linksSelected", [String(n), String(rows.length)]);
  $("go").disabled = busy || n === 0;
}

$("filter").addEventListener("input", update);
$("ext").addEventListener("change", update);
$("all").addEventListener("click", () => {
  rows.filter(visible).forEach((r) => (r.box.checked = true));
  update();
});
$("none").addEventListener("click", () => {
  rows.filter(visible).forEach((r) => (r.box.checked = false));
  update();
});
$("go").addEventListener("click", async () => {
  if (busy) return;
  const picked = rows.filter((r) => r.box.checked && visible(r));
  const urls = picked.map(r => r.l.url);
  busy = true;
  update();
  for (const r of rows) r.box.disabled = true;
  for (const id of ["all", "none", "filter", "ext"]) $(id).disabled = true;
  let reply;
  try {
    reply = await ext.runtime.sendMessage({ type: "downloadMany", urls, pageUrl: data.pageUrl });
  } catch {
    // A disconnected background process could have submitted some items.
  }
  const msg = $("msg");
  if (reply?.ok && !reply.code && reply.task_ids?.length === picked.length) {
    msg.className = "muted";
    msg.textContent = t("linksAdded", [String(reply.task_ids?.length ?? urls.length)]);
    setTimeout(() => window.close(), 1200);
  } else {
    const failed = new Set(reply?.failed_indices ?? []);
    const uncertain = new Set(reply?.uncertain_indices ?? picked.map((_, i) => i));
    picked.forEach((r, i) => {
      r.box.checked = failed.has(i);
      r.tr.classList.toggle("uncertain", uncertain.has(i));
    });
    msg.className = "error";
    msg.textContent = t("linksAdded", [String(reply?.task_ids?.length ?? 0)]) + " " +
      (failed.size ? t("linksRetry") + " " : "") + (uncertain.size ? t("linksUncertain") : "");
    busy = false;
    for (const r of rows) r.box.disabled = false;
    for (const id of ["all", "none", "filter", "ext"]) $(id).disabled = false;
    update();
  }
});
update();
