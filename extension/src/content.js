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

  // ---- Safari (no downloads API): capture plain clicks on file links ----
  let clickCfg = { active: false, extensions: [] };
  const refreshCfg = () =>
    Promise.resolve(ext.runtime.sendMessage({ type: "clickCaptureConfig" }))
      .then((c) => c && (clickCfg = c))
      .catch(() => {});
  if (!ext.downloads) {
    refreshCfg();
    document.addEventListener("visibilitychange", () => document.visibilityState === "visible" && refreshCfg());
  }
  const linkExt = (href) => {
    try {
      const u = new URL(href);
      if (u.protocol !== "http:" && u.protocol !== "https:") return "";
      const name = decodeURIComponent(u.pathname.split("/").pop() || "");
      const i = name.lastIndexOf(".");
      return i > 0 ? name.slice(i + 1).toLowerCase() : "";
    } catch {
      return "";
    }
  };
  document.addEventListener(
    "click",
    (e) => {
      if (!clickCfg.active || e.defaultPrevented || e.button !== 0) return;
      if (e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return; // Option = let the browser download
      const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
      if (!a || !clickCfg.extensions.includes(linkExt(a.href))) return;
      e.preventDefault();
      const href = a.href;
      const target = a.target;
      Promise.resolve(ext.runtime.sendMessage({ type: "linkClick", url: href, pageUrl: location.href }))
        .then((r) => {
          if (r?.taken) return;
          // Not for YDM (or YDM unavailable): do what the click would have done.
          if (target && target !== "_self") window.open(href, target);
          else location.assign(href);
        })
        .catch(() => location.assign(href));
    },
    true,
  );

  // ---- "Download this video" button over page videos ----
  let host = null;
  let button = null;
  let current = null;
  let hideTimer = 0;

  function ensureButton() {
    if (button) return button;
    host = document.createElement("ydm-video-button");
    const root = host.attachShadow({ mode: "open" });
    root.innerHTML = `<style>
      button { all: initial; position: fixed; z-index: 2147483647; display: none;
        font: 600 12px -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif;
        color: #fff; background: rgba(10, 102, 216, .92); padding: 6px 10px; border-radius: 6px;
        cursor: pointer; box-shadow: 0 2px 8px rgba(0,0,0,.3); }
      button:hover { background: #0a66d8; }
      button.busy { opacity: .6; cursor: default; }
    </style><button type="button"></button>`;
    button = root.querySelector("button");
    button.textContent = ext.i18n.getMessage("videoButton") || "Download this video";
    button.addEventListener("mouseenter", () => clearTimeout(hideTimer));
    button.addEventListener("mouseleave", scheduleHide);
    button.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (!current || button.classList.contains("busy")) return;
      button.classList.add("busy");
      ext.runtime
        .sendMessage({ type: "downloadVideo", src: current.currentSrc || current.src || "" })
        .then((r) => {
          button.textContent = r?.ok
            ? ext.i18n.getMessage("videoSent") || "Sent to YDM"
            : ext.i18n.getMessage("videoFailed") || "YDM could not take this video";
        })
        .catch(() => {})
        .finally(() => {
          setTimeout(() => {
            button.classList.remove("busy");
            button.textContent = ext.i18n.getMessage("videoButton") || "Download this video";
          }, 2000);
        });
    });
    document.documentElement.append(host);
    return button;
  }

  function scheduleHide() {
    clearTimeout(hideTimer);
    hideTimer = setTimeout(() => {
      if (button) button.style.display = "none";
      current = null;
    }, 600);
  }

  function showFor(video) {
    const r = video.getBoundingClientRect();
    if (r.width < 200 || r.height < 120) return;
    const b = ensureButton();
    current = video;
    clearTimeout(hideTimer);
    b.style.display = "block";
    b.style.top = `${Math.max(4, r.top + 8)}px`;
    b.style.left = `${Math.max(4, r.right - 8 - b.offsetWidth)}px`;
  }

  document.addEventListener(
    "mouseover",
    (e) => {
      const v = e.target instanceof Element ? e.target.closest("video") : null;
      // Players often cover the <video> with controls: look underneath.
      const under = v || document.elementsFromPoint?.(e.clientX, e.clientY).find((el) => el.tagName === "VIDEO");
      if (under) showFor(under);
      else if (current && e.target !== host) scheduleHide();
    },
    { passive: true, capture: true },
  );
  window.addEventListener("scroll", () => current && showFor(current), { passive: true });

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
