# YDM user guide

This guide covers everything you can do in the YDM app. To install YDM, see the [README](../README.md#install). For the browser extension, see [browser-extension.md](browser-extension.md).

- [The main window](#the-main-window)
- [Adding downloads](#adding-downloads)
- [Managing downloads](#managing-downloads)
- [Categories and queues](#categories-and-queues)
- [Scheduled downloads](#scheduled-downloads)
- [Video](#video)
- [Batch downloads and the site grabber](#batch-downloads-and-the-site-grabber)
- [Settings](#settings)
- [Menu bar, notifications and background running](#menu-bar-notifications-and-background-running)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Where YDM keeps its files](#where-ydm-keeps-its-files)
- [Troubleshooting](#troubleshooting)

## The main window

These instructions cover the current source tree. The 0.1.0 release has an earlier layout. See [platform coverage](workspace.md) for Windows and Linux.

![Main window](images/workspace-en.png)

- **Sidebar.** Select All downloads, Downloading, Needs action, Finished or Unfinished. Queues follow the status views. Collapse Categories to give queues more space.
- **Toolbar.** New Download, Resume, Pause, Remove, Resume All, Pause All, Site Grabber (globe) and Settings (gear). The title shows the current view, with the number of downloads, how many are running and the total speed. The search box on the right filters by file name and address.
- **Download list.** File name, size, progress, speed, time left, status and date added. Click a column header to sort by it, and click again to reverse the order. The list stays smooth with thousands of downloads.
- **Details panel.** Select one row to see the source host, destination, downloaded and remaining bytes, current connections and available actions. Live bars show individual ranges. With no live segment map the bar shows the total saved progress. Select more rows to see the known total size and which actions are available.

Statuses:

| Status | Meaning |
|--------|---------|
| Queued | Waiting for a free slot in its queue. |
| Downloading | Running. |
| Paused | Stopped by you. Progress is kept. |
| Completed | Finished and verified (size, plus the checksum if you gave one). |
| Retry pending | The details panel gives the next retry time. Pause to cancel the retry or choose Retry now. |
| Failed | Stopped by an error that retrying won't fix, such as a 404 or a full disk. The error is shown in the details panel. |
| Link expired | The server refused the address (for example `403` or `410`). Get a fresh link and use **Refresh Address**. |

## Adding downloads

![New Download dialog](images/new-download.png)

Open the New Download dialog with **⌘N** or the **+** button, then paste one or more addresses (one per line). You can also:

- drag links from a browser or another app onto the window,
- copy links and press **⌘V** while the list has focus,
- let the [browser extension](browser-extension.md) send downloads automatically,
- turn on the [clipboard watcher](#browser).

YDM checks the address right away and shows the size, whether the server supports resuming, and the file name. Then you can change:

- **File name** and **Save to** folder. The folder defaults to the category's folder, or to your default download folder.
- **Category**, which is picked automatically from the file extension.
- **Connections**: 1 to 32 (8 by default). More connections help when the server limits the speed of each connection. Some servers allow only a few connections, and YDM backs off automatically when they push back.
- **Queue** and **Start immediately**. Untick it to add the download paused, for example to start it later with a [schedule](#scheduled-downloads).
- **Login**: a user name and password for HTTP Basic or Digest, or FTP. This section opens by itself when the server answers `401`. The desktop app and persistent CLI share Keychain, Windows Credential Manager or Linux Secret Service. If your store is locked, unlock it and retry. A missing credential stops the affected task before it contacts the server. To replace a lost login, capture the link again in the browser or explicitly choose to verify a new link without the old headers. Keep backups private because download URLs can contain tokens.
- **Checksum**: paste `sha256:<hex>`, `md5:<hex>` or just the hex value. YDM verifies the temporary file first. A mismatch fails the download and keeps a copy at a free name for inspection.

If the server does not support resuming, the dialog says so. Such downloads use a single connection and start over if they are interrupted.

**Duplicates and existing files.** If the address is already in your list, the dialog warns you. If a file with the same name already exists in the folder, YDM by default saves the new one as `name (1).ext`. You can change this in **Settings → General → When the file already exists** (rename automatically, replace, or ask me). A download never overwrites a file that another download is still writing.

## Managing downloads

- **Pause / resume:** select downloads and press **Space**, or use the toolbar. Open the down arrow beside the selection tools for **Pause All** and **Resume All** across queues. The list icon toggles compact rows.
- **Remove** uses **⌘⌫** or **Delete**. The confirmation lists the selected visible tasks. Removing an unfinished download clears its identified progress. If YDM cannot verify ownership of a finished file, remove the history entry with file deletion unchecked.
- **Open / Show in Finder:** **Return** opens a finished file; **⌘R** shows it in Finder. Both are also buttons in the details panel.
- **Per-download speed limit:** type a value such as `512K` or `2M` in the details panel and press Enter. Clear the field and press Enter for unlimited speed.
- **Refresh Address.** In **Needs action**, select the task, get a new link from the source site, paste it and choose **Verify address**. YDM shows the bytes it can reuse. Choose **Use address and resume** to check again and resume. A changed file URL needs the same origin, path, length and strong ETag, plus range support. The media check covers the playlist and selected tracks. Segments are checked during the download.
- **Save as a separate download** opens a new task after a mismatch. YDM preserves the original progress and numbers conflicting files even when your default policy allows replacement.
- **Download Again:** if the file on the server changed, or the checksum or size didn't match, resuming can't succeed. **Download Again** starts over from the beginning. YDM keeps a finished copy unless you chose to overwrite it. Verification happens before replacement.

**Resume after anything.** YDM saves the progress of every connection at least once a second. After a crash, a forced quit, a restart or sleep, open YDM and your downloads continue where they were (downloads that were running start again automatically). Before resuming, YDM asks the server whether the file is still the same (`If-Range`). If it changed, the download stops with a clear message instead of producing a corrupt file.

**Retries.** Timeouts, dropped connections and `5xx` errors are retried with exponential back-off (the number of retries per connection is in **Settings → General**). If a server answers `429 Too Many Requests` or `503`, YDM lowers the number of connections it uses for that server and waits before trying again.

**Security.** Finished files get the macOS quarantine flag with the address they came from, the same as files Safari downloads. When you open a downloaded app or installer, Gatekeeper checks it as usual.

## Categories and queues

**Categories** sort downloads by file extension. Each category can have its own folder, for example to send videos to `~/Movies`. Edit the extensions and folders in **Settings → Categories**; **Reset to defaults** restores the built-in list.

**Queues** decide when downloads run. Every download belongs to one queue (`main` by default).

- The `main` queue runs as many downloads at once as **Settings → General → Simultaneous downloads** allows (3 by default).
- Select **New queue…** to create a queue. New tasks created inside a queue default to that queue. Use the queue selector in the details panel to move a task to the end of another queue.
- Use **Concurrency** to set a limit from 1 to 32. Lowering it affects future starts. **Start queue** resumes paused items. **Pause queue** pauses running, queued and retrying downloads in that queue.
- Select **Manage queue** to rename a custom queue. Only empty custom queues with no schedule references can be deleted. Disabled schedules also count.
- Select a queue and use drag or the arrows to change the order of future starts. Clear search and choose **Restore queue order** after sorting by another column to re-enable moving rows.

![Manual queue order with sample tasks](images/queue-en.png)

## Scheduled downloads

**Settings → Schedule** starts and stops queues at set times, for example to download overnight.

1. Create a queue (for example `night`) and add downloads to it with **Start immediately** unticked.
2. In **Settings → Schedule**, click **Add schedule**, pick the queue, and set a **Start at** time, a **Stop at** time, or both (24-hour `HH:MM`). Choose days of the week, or none for every day.
3. Pick **Quit YDM** on completion or leave the action disabled. On macOS you can also choose sleep or shutdown.

Starting resumes every paused download in the queue. Stopping pauses running and queued downloads, including pending automatic retries. If the Mac was asleep at the scheduled time, YDM catches up within an hour after waking.

A completion action requires a schedule that resumed real work and a queue that completed successfully. Changing the schedule, interrupting a task or changing the queue cancels the pending action. YDM checks for other downloads and pending retries during the 60-second countdown and at its end. You can cancel during the countdown.

- **Sleep** needs no special permission.
- **Shut down** asks macOS to shut down through *System Events*. The first time, macOS asks whether YDM may control *System Events*; you can change this later in **System Settings → Privacy & Security → Automation**. Apps with unsaved documents can still block the shutdown. If shutdown is declined, the manager remains available.
- **Quit YDM** just quits; downloads continue the next time you open it.

Automatic numbering and non-overwriting publication require a destination that supports hard links. If publication fails on an external volume, choose a compatible download folder.

## Video

YDM downloads HLS (`.m3u8`) and DASH (`.mpd`) streams and saves them as `.mp4`. It needs [ffmpeg](https://ffmpeg.org) to merge the result: install it with `brew install ffmpeg`. **Settings → Video** shows which ffmpeg YDM found, and you can point it to another copy.

- Paste a `.m3u8` or `.mpd` address into the New Download dialog. YDM lists the available **Quality** and **Audio** tracks; the best quality is selected by default.
- With the browser extension, a **Download this video** button appears over web video players, and the toolbar popup lists media found on the page.
- For sites that need more work to find the real video address, install [yt-dlp](https://github.com/yt-dlp/yt-dlp) (`brew install yt-dlp`) and turn on **Use yt-dlp for video sites** in **Settings → Video**. You can then paste the page address. YDM uses yt-dlp only to find the addresses and downloads the streams itself with multiple connections.

Segments are downloaded in parallel with the same connection limits and speed limits as normal downloads. YDM checks the manifest, selected tracks and local hashes before reusing saved segments. If you have an older unmarked work folder, move it aside or choose a fresh name. Standard AES-128 encryption (with the key published in the playlist) is supported.

**DRM.** YDM does not download DRM-protected video (Widevine, FairPlay, PlayReady, SAMPLE-AES) and never will. It detects DRM and tells you the video can't be downloaded. Live streams are not supported either. Details are in [video.md](video.md) (in Chinese).

## Batch downloads and the site grabber

**Batch templates.** Put a numbered range in square brackets to add many downloads at once. The New Download dialog shows how many downloads the template expands to.

| Template | Expands to |
|----------|-----------|
| `img[1-10].jpg` | img1.jpg … img10.jpg |
| `img[001-120].jpg` | img001.jpg … img120.jpg (zero-padded like the first number) |
| `[0-100:5]` | 0, 5, 10, … 100 |
| `[10-1]` | counts down |
| `[a-z]`, `[A-F]` | letters |
| `[1-2]-[a-b]` | every combination: 1-a, 1-b, 2-a, 2-b |

Brackets that aren't ranges, such as IPv6 addresses (`http://[::1]/`), are left alone. A template can expand to at most 10,000 addresses.

**Site grabber.** The globe button in the toolbar opens the Site Grabber. Enter a web page and the file types you want (for example `zip, pdf, mp4`). You can follow links to other pages on the same site up to a number of levels, and limit the results to files hosted on that site. Tick the files you want and click **Download selected**. The grabber reads the page's HTML; it doesn't run JavaScript, so links created by scripts aren't found.

## Settings

Open with **⌘,** or the gear button.

### General
- **Default download folder.**
- **Connections:** the default number of connections for new downloads.
- **Simultaneous downloads:** how many downloads the `main` queue runs at once.
- **Max connections per server:** shared by all downloads from the same server. YDM lowers it automatically when a server pushes back. A change takes effect after restarting YDM.
- **Retries per connection** for network errors.
- **When the file already exists:** rename automatically (default), replace it, or ask me.
- **Updates:** check for updates at startup, or **Check now**. Updates come from this project's GitHub Releases and are verified with a signature built into the app. Builds without an update key (such as CI builds) just point you to the Releases page.
- **Notifications** when a download completes or fails.

![Settings](images/settings.png)

### Speed
- **Global speed limit** for all downloads together, such as `2M` (0 means unlimited). Changes apply immediately.

### Network

**Multiple network adapters** is off by default. Choose **No proxy**, enable automatic splitting, then save. New and resumed tasks rediscover active IPv4 interfaces. This may use every eligible metered network. Keep it off if you rely on a VPN or require a particular exit address. Switching to a proxy clears the opt-in.

Eligible public HTTP(S) downloads need multiple connections, byte ranges and a strong ETag. Authenticated requests, custom headers, URL queries and non-file streams keep their existing route. Per-adapter speed and share reflect bytes written during this run. Use the [comparison tool](multipath.md) for a measured speedup against the fastest individual adapter. Windows uses a bound source IPv4 address and needs a strong-host configuration. Dual-tether performance on Windows still needs hardware verification.

- **Proxy:** use the system proxy settings (default, including `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`), no proxy, or a manual proxy: `http://`, `https://`, `socks5://` or `socks5h://` (`socks5h` resolves host names through the proxy), with an optional user name and password. Leave the password blank to keep it for the same address and username. Use **Remove saved password** to clear it. Changing either the address or the username drops the old password. The saved value is never returned to the settings form. If the app cannot read a configured proxy login, it stops before starting downloads. Unlock the store and reopen YDM. New tasks use the new proxy immediately.

### Categories
- The extensions and folder of each category. See [Categories and queues](#categories-and-queues).

### Browser
- **Take over browser downloads** on or off, and whether to show the New Download dialog for captured downloads or start them right away.
- Capture rules: file extensions (empty means all category extensions), minimum file size, sites never to capture from, and sites to capture only from.
- **Watch the clipboard for download links** (off by default). When it's on and you copy a link whose extension is in the capture list (or an `.m3u8`/`.mpd` link), YDM opens the New Download dialog. YDM reads the clipboard once a second while this is on.
- **Browser integration** status for each installed browser, and **Repair browser integration**. See [browser-extension.md](browser-extension.md).

### Video
- The **ffmpeg** and **yt-dlp** paths (automatic by default), and whether to use yt-dlp for video sites.

### Schedule
- Scheduled queues. See [Scheduled downloads](#scheduled-downloads).

### Appearance
- **Theme:** follow the system, light or dark.
- **Language:** follow the system, English or Simplified Chinese. The menu bar menu and notifications follow this setting too.

## Menu bar, notifications and background running

- On macOS and Windows, closing the window keeps YDM running if the tray was created. Closing the main window on Linux exits after saving progress. Click the menu bar icon to show the window, **Pause All**, **Resume All** or **Quit**. On macOS the menu bar shows the total download speed.
- YDM sends a notification when a download finishes, fails, or needs a fresh link (configurable in **Settings → General**).
- Only one copy of YDM runs at a time. Opening it again brings the existing window to the front.
- After the Mac wakes from sleep, YDM retries downloads that failed while the network was down.
- When nothing is downloading, the window refreshes progress less often (every 3 seconds instead of twice a second) to save energy.

## Keyboard shortcuts

On Windows and Linux, use Ctrl for ⌘ and Delete to remove selected tasks. In the list, use ↑ or ↓ to move and Shift with either arrow to extend the selection. Home and End go to the ends of the list.

| Shortcut | Action |
|----------|--------|
| ⌘N | New download |
| ⌘V | Add the links on the clipboard |
| ⌘F | Search; Esc clears it |
| ⌘, | Settings |
| ⌘A | Select all downloads in the list |
| Space | Pause or resume the selected downloads |
| Return | Open the selected finished file |
| ⌘R | Show the selected file in Finder |
| ⌘⌫ or Delete | Remove the selected downloads |
| Esc | Close a dialog |
| ⌘Q | Quit YDM |

Click to select, ⌘-click to add or remove a download, and Shift-click to select a range.

## Where YDM keeps its files

The table below covers macOS. See [Windows and Linux paths and storage](workspace.md) for source builds.

| What | Where |
|------|-------|
| Download list and progress (SQLite) | `~/Library/Application Support/YDM/ydm.db` |
| Settings | `~/Library/Application Support/YDM/settings.json` |
| Socket the browser extension talks to | `~/Library/Application Support/YDM/ydm.sock` |
| Logs (one file per day) | `~/Library/Logs/YDM/` |
| Unfinished downloads | next to the final file, as `name.ext.part` (video: a `name.mp4.ydm-media/` folder) |
| Passwords and request headers | System credential store, service `YDM`. See [migration notes](platforms.md). |

`YDM_DATA_DIR` moves the data folder (useful for testing).

## Troubleshooting

- **macOS won't open YDM.** It isn't signed yet. See [Install → Open the unsigned app](../README.md#2-open-the-unsigned-app-the-first-time).
- **The browser doesn't hand downloads to YDM.** Check the extension's toolbar popup: it shows whether it can reach YDM. Then use **Settings → Browser → Repair browser integration**, especially after moving YDM to another folder. See [browser-extension.md](browser-extension.md#troubleshooting).
- **"Link expired".** Get a fresh link from the website and use **Refresh Address**.
- **"The remote file has changed".** The server now has a different file. Use **Download Again**.
- **Video says ffmpeg is missing.** Run `brew install ffmpeg`, or set the path in **Settings → Video**.
- **Slow downloads.** Try more connections in the New Download dialog. Some servers limit connections per client; in that case more connections won't help and YDM backs off automatically.
- **Anything else.** Look at the newest file in `~/Library/Logs/YDM/` and [open an issue](https://github.com/yukunliu110100001111/YDM/issues/new/choose) with the relevant lines (remove private addresses and cookies first).
