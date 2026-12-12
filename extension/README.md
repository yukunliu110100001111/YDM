# extension/

YDM browser extension (WebExtension Manifest V3), plain JavaScript modules, no
build step besides copying files.

| File | Purpose |
|------|---------|
| `manifest.json` | Chrome / Edge / Brave / Chromium manifest (with a fixed `key`, so the extension ID is always `lpodeephbkfgjiopgblfpplemlimfoia`) |
| `manifest.firefox.json` | Firefox manifest (`ydm@ydm.app`, Firefox 128+) |
| `src/background.js` | Download capture, context menus, talks to the native host |
| `src/rules.js` | Pure capture logic (unit-tested) |
| `src/content.js` | Option-click bypass, collects links for "download all links" |
| `src/popup.*` | Toolbar popup: connection status, capture on/off |
| `src/links.*` | Link picker for "download all links on the page" |
| `_locales/` | English and Simplified Chinese |
| `test/` | `node --test` unit and static checks |
| `e2e/chromium.cjs` | End-to-end test in real Chromium (Linux, Playwright) |

```sh
./build.sh            # → dist/chrome, dist/firefox (+ .zip)
npm test              # unit tests (no dependencies needed)
../scripts/extension.sh --e2e   # also the Chromium end-to-end test
```

Install for development: see [docs/browser-integration.md](../docs/browser-integration.md).
