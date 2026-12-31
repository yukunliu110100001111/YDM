# Browser extension

The YDM extension hands downloads from your browser to YDM, together with the cookies, referrer and user agent the site expects, so that YDM can download them with multiple connections. It also finds video on web pages.

Supported browsers: **Chrome, Edge, Brave, Chromium and Vivaldi** (Manifest V3), **Firefox 128+** and **Safari 16.4+**.

> The extension isn't in the Chrome Web Store, Edge Add-ons, Firefox Add-ons or the App Store yet, so for now it's installed by hand from a [release](https://github.com/yukunliu110100001111/YDM/releases) or from this repository. Store listings are planned.

- [What it does](#what-it-does)
- [Install](#install)
- [How the extension reaches YDM](#how-the-extension-reaches-ydm)
- [Privacy and permissions](#privacy-and-permissions)
- [Troubleshooting](#troubleshooting)
- [Uninstall](#uninstall)

## What it does

- Set file types, minimum size and site rules under **YDM → Settings → Browser**. When a download matches, YDM opens the New Download dialog or adds the task directly if you turned the dialog off.
- **Option-click to skip.** Hold **Option** while clicking a link to let the browser download it itself.
- On Chrome and Firefox the extension pauses a matching GET. It cancels the original only after YDM confirms that it saved the new task or refreshed an existing one. Cancelling the dialog, leaving it unanswered for two minutes or losing contact with YDM makes the extension try to resume the same browser download. POSTs, unknown methods and explicitly single-use URLs stay with the browser. If the app quits after saving a task but before confirming it, check both lists for duplicates.
- **Context menu.** Right-click a link for **Download link with YDM**, a video or audio element for **Download this media with YDM**, or a page for **Download all links on the page with YDM…**, which opens a list where you can filter by type and tick the links you want.
  The link picker keeps failed items selected for retry. If YDM could not confirm some items, check those highlighted links in your task list before selecting them again.
- **Video.** The extension notices video and audio responses, `.m3u8` (HLS) and `.mpd` (DASH) on the page. A **Download this video with YDM** button appears when you hover over a video player, and the toolbar icon shows how many media items it found.
- **Toolbar popup.** Shows whether YDM is connected (and its version), a switch to turn capturing on or off, the media found on the current page, and a **Reconnect** button. A red **!** on the icon means YDM and the extension are different versions; update both.

In Chrome, a download's real file name (from the `Content-Disposition` header) isn't known at the moment the download is created. The extension decides first by the address and type, then checks again once the name is known. A download whose address has no extension may therefore start in the browser for a moment before YDM takes it over.

## Install

First install and open YDM once (see the [README](../README.md#install)). Then get the extension, either way works:

- **From a release:** each [release](https://github.com/yukunliu110100001111/YDM/releases) has `ydm-chrome-<version>.zip` (Chrome, Edge, Brave, Chromium, Vivaldi), `ydm-firefox-<version>.zip` and `YDM-for-Safari-<version>.zip`. Use the files from the same release as your YDM.
- **From the repository:** the extension is plain JavaScript, so building only copies files and needs nothing but `bash`:

  ```sh
  git clone https://github.com/yukunliu110100001111/YDM.git
  cd YDM
  ./extension/build.sh          # → extension/dist/chrome, extension/dist/firefox, extension/dist/safari
  ```

### Chrome, Edge, Brave, Chromium, Vivaldi

1. Unzip `ydm-chrome-<version>.zip` into a folder you keep (or use `extension/dist/chrome` from your build).
2. Open the extensions page: `chrome://extensions` (in Edge, `edge://extensions`).
3. Turn on **Developer mode**.
4. Click **Load unpacked** and choose that folder.
5. Pin YDM to the toolbar and click it. The popup should say **Connected to YDM**.

The extension always gets the same ID (`lpodeephbkfgjiopgblfpplemlimfoia`), which YDM registers as the only extension allowed to talk to it. Keep the folder where it is: the browser loads the extension from there. To update, replace the folder's contents with the new release (or pull the repository and run `./extension/build.sh` again), then click the reload button on the extensions page.

### Firefox

1. Open `about:debugging#/runtime/this-firefox`.
2. Click **Load Temporary Add-on…** and choose `ydm-firefox-<version>.zip` (or `extension/dist/firefox/manifest.json` from your build).
3. Open `about:addons`, click YDM, open the **Permissions** tab and allow **Access your data for all websites**. Firefox doesn't grant this to Manifest V3 extensions by default, and without it YDM can't receive the site's cookies.

Firefox removes temporary add-ons when it quits. A permanent install needs the extension to be signed by Mozilla, which will come with the add-ons listing. Firefox support has had less testing than Chrome so far.

### Safari

Safari doesn't support the `downloads` API or the native messaging hosts that other browsers use, so the Safari version works a little differently:

- Instead of taking over the browser's downloads, it takes over clicks on links to files that match your extension rules (the minimum-size rule can't be applied). Option-click still lets Safari download.
- It ships as a separate app, **YDM for Safari**, whose extension talks to YDM's socket directly.
- The context menu and the video button work as in other browsers. Media detection depends on Safari's `webRequest` support.

Each release has an unsigned *YDM for Safari* app in `YDM-for-Safari-<version>.zip`: unzip it, move it to Applications and open it once (the first time, the same way as [the unsigned YDM app](../README.md#2-open-the-unsigned-app-the-first-time)). To build it yourself you need macOS with the full Xcode:

```sh
./scripts/safari.sh           # builds "YDM for Safari.app" (unsigned unless TEAM_ID is set)
```

Then:

1. In Safari, open **Settings → Advanced** and turn on **Show features for web developers**.
2. Open **Settings → Developer** and tick **Allow unsigned extensions** (Safari 16: **Develop → Allow Unsigned Extensions**). Safari resets this setting every time it quits, so you have to tick it again after each restart until the extension is signed.
3. Open *YDM for Safari* once (your build is at `target/safari/build/Build/Products/Release/YDM for Safari.app`).
4. In **Safari → Settings → Extensions**, turn on YDM and allow it on all websites.

CI also builds an unsigned *YDM for Safari* app on every push to `main` (artifact **YDM-for-Safari**). More details are in [safari/README.md](../safari/README.md) (in Chinese).

## How the extension reaches YDM

The diagram shows macOS. Linux uses a Unix socket under the app data directory. Windows uses a local named pipe with per-launch credentials and user-level browser registration. See [platform details](workspace.md).

```text
Chrome / Edge / Firefox extension
    │  native messaging (length-prefixed JSON over stdin/stdout)
    ▼
ydm-native-host  (inside YDM.app/Contents/MacOS/)
    │  Unix socket ~/Library/Application Support/YDM/ydm.sock (one JSON message per line)
    ▼
YDM
```

Every time YDM starts, it writes a small *native messaging host manifest* into each installed browser's `NativeMessagingHosts` folder, for example:

- Chrome: `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/app.ydm.host.json`
- Firefox: `~/Library/Application Support/Mozilla/NativeMessagingHosts/app.ydm.host.json`
- Edge, Brave, Chromium and Vivaldi: the same file under their own folders in `~/Library/Application Support/`

The manifest tells the browser where `ydm-native-host` is and which extension may use it. When the extension sends a download, the browser starts `ydm-native-host`, which forwards the message over YDM's local socket. If YDM isn't running, the host starts it in the background and waits for it (up to 15 seconds).

Messages carry a protocol version. If YDM and the extension don't speak the same version, the popup tells you to update both. The protocol is documented in [browser-integration.md](browser-integration.md) (in Chinese).

## Privacy and permissions

The extension removes credentials, query parameters and fragments from the referring page URL. When the file comes from another origin it sends only the referring origin. It omits the referrer entirely when an HTTPS page links to an HTTP download. These rules also apply to links selected through the context menu.

Everything stays on your Mac. The extension talks only to YDM through the browser's native messaging (or, in Safari, through YDM's local socket, which only your user account can open). It has no analytics and sends nothing to any server.

For each captured download, the extension sends YDM the address, file name, size and type if known, the page address and referrer, the browser's user agent, and **the cookies the browser has for that download address**. YDM needs the cookies for authenticated downloads. In current source builds, saved request headers and cookies go to the operating system credential store. If it is unavailable, adding the task fails. Unlock the store or start a Linux Secret Service provider, then capture the link again. The database still contains the original path and query string. Keep signed URLs and backups private.

Why the extension asks for each permission:

| Permission | Used for |
|------------|----------|
| `downloads` | Notice new downloads, cancel the ones YDM takes over, and give them back if YDM isn't available. |
| `cookies` | Read the cookies for a download's address so YDM can download it as you. |
| `nativeMessaging` | Talk to `ydm-native-host`. |
| `contextMenus` | The right-click menu items. |
| `webRequest` | Watch response headers (read only) to find video and audio streams. |
| `tabs`, `storage` | Know which page media belongs to, and remember the on/off switch. |
| All sites | Cookies, media detection and the video button work on any site. |

## Troubleshooting

Start with the toolbar popup. It tells you whether the extension can reach YDM.

| The popup says | What to do |
|----------------|-----------|
| **YDM is not installed, or browser integration needs repair.** | Open YDM → **Settings → Browser** and click **Repair browser integration**. This rewrites the manifests, for example after you moved YDM.app to another folder. Then click **Reconnect**. |
| **YDM is not running and could not be started.** | Open YDM yourself. If it still fails, check the newest log in `~/Library/Logs/YDM/`. |
| **YDM and this extension are different versions.** | Update both: install the latest YDM and the extension from the same release (or rebuild it), then reload it. |

The browser list in **Settings → Browser** shows the state for each browser (Ready, Not installed, Needs repair). You can check the same from a terminal:

```sh
/Applications/YDM.app/Contents/MacOS/ydm-native-host --check
```

Other common problems:

- **Downloads still go to the browser.** Check that capturing is on in the popup and in **Settings → Browser**, that the file's extension is in the capture list and above the minimum size, and that the site isn't in the "never capture" list. Downloads started with Option-click are never captured.
- **Logged-in downloads fail in Firefox.** Allow YDM to access all websites in `about:addons` (see [Firefox](#firefox)).
- **The extension's ID changed.** This happens if you load a copy whose `manifest.json` lost its `key`. The browser then won't let the extension talk to YDM, because the host manifest only allows the official ID. Load the folder built by `./extension/build.sh`.

## Uninstall

1. Remove the extension from the browser's extensions page.
2. Remove YDM's host manifests from every browser:

   ```sh
   /Applications/YDM.app/Contents/MacOS/ydm-native-host --uninstall
   ```

   Quit YDM first and run this before you move YDM.app to the Trash: YDM writes the manifests again every time it starts.
