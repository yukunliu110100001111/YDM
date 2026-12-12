// Content script: reports Option/Alt-clicks on links (so the download is
// left to the browser) and collects links for "download all links".
// Runs as a classic script, so no imports.
(() => {
  const ext = globalThis.browser ?? globalThis.chrome;

  document.addEventListener(
    "click",
    (e) => {
      if (!e.altKey) return;
      const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
      if (a) ext.runtime.sendMessage({ type: "altClick", url: a.href }).catch?.(() => {});
    },
    true,
  );

  ext.runtime.onMessage.addListener((msg, _sender, respond) => {
    if (msg?.type !== "collectLinks" || window !== window.top) return false;
    const links = [];
    for (const a of document.querySelectorAll("a[href]")) {
      links.push({ url: a.href, text: a.textContent || a.title || "" });
    }
    for (const m of document.querySelectorAll("video[src], audio[src], source[src]")) {
      links.push({ url: m.src, text: m.tagName.toLowerCase() });
    }
    respond(links);
    return false;
  });
})();
