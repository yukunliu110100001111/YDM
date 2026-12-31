# CLI reference

`ydm` is YDM's command line tool. It uses the same engine as the desktop app, so you get the same multi-connection downloads, resume, proxies, login, checksums, video and batch templates, from a terminal or a script. It also runs on Linux.

## Install

On a Mac, download `ydm-<version>-macos-universal.tar.gz` from a [release](https://github.com/yukunliu110100001111/YDM/releases) (Apple Silicon and Intel):

```sh
tar -xzf ydm-*-macos-universal.tar.gz
xattr -d com.apple.quarantine ydm 2>/dev/null   # if a browser downloaded the archive
sudo mv ydm /usr/local/bin/
ydm --version
```

The binary isn't signed yet; the `xattr` line keeps Gatekeeper from blocking it.

Or build it from a clone of the repository (needs [Rust](https://rustup.rs) 1.94+; this also works on Linux):

```sh
cargo install --path cli        # installs `ydm` into ~/.cargo/bin
ydm --version
```

During development you can run it without installing: `cargo run -p ydm-cli -- <command> …`.

## Commands

| Command | What it does |
|---------|--------------|
| [`ydm download`](#ydm-download) | Download one URL, with resume. |
| [`ydm probe`](#ydm-probe) | Show what the server says about a URL without downloading it. |
| [`ydm video`](#ydm-video) | Download an HLS or DASH stream (or a page via yt-dlp) and merge it with ffmpeg. |
| [`ydm task`](#ydm-task) | Persistent downloads and queues stored in SQLite. |
| [`ydm expand`](#ydm-expand) | Print the URLs a batch template expands to. |
| [`ydm grab`](#ydm-grab) | List links to files of given types on a web page. |
| `ydm interfaces [--json]` | List eligible IPv4 adapters. Names and addresses stay local. |
| `ydm info` | Print the CLI and engine versions. |

Every command has `--help`.

### Options shared by several commands

| Option | Meaning |
|--------|---------|
| `-H, --header 'Name: value'` | Extra request header, for example a `Cookie`, `Referer` or `User-Agent`. Repeatable. |
| `--proxy system\|none\|URL` | `system` (default) follows the macOS proxy settings and `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`. A URL can be `http://`, `https://`, `socks5://` or `socks5h://` (host names resolved by the proxy), optionally with `user:pass@`. |
| `--user NAME` | User name for HTTP Basic or Digest login, or FTP. Credentials in the URL (`https://user:pass@host/…`) also work. |
| `--password PASS` | Password. Prefer the `YDM_PASSWORD` environment variable, which doesn't end up in your shell history. |

URLs can be `http://`, `https://` or `ftp://` (FTP uses passive mode and logs in as `anonymous` unless you give a user).

## `ydm download`

```text
ydm download [OPTIONS] <URL>
```

| Option | Default | Meaning |
|--------|---------|---------|
| `-d, --dir DIR` | `.` | Save into this folder under the name the server suggests. If that name is taken, `name (1).ext` is used. |
| `-o, --output PATH` | | Save to exactly this path (replaces an existing file). |
| `-n, --connections N` | 8 | Parallel connections, 1 to 32. |
| `--retries N` | 8 | Retries per connection for network errors. |
| `--restart` | | Ignore saved progress and start over. |
| `--checksum SUM` | | Verify the finished file: `sha256:<hex>`, `md5:<hex>` or bare hex. |
| `-q, --quiet` | | Don't print progress. |

While downloading, `ydm` shows the progress, speed and a map of the segments. **Press Ctrl-C to pause.** Progress is kept in a small state file next to the download (`file.ext.ydm`, next to `file.ext.part`). Run the command again to resume an HTTP download with range support, a known size and a matching strong ETag or Last-Modified date. Without a validator, YDM uses one response. If that range request is interrupted after writing data, YDM keeps the partial file and refuses to append. Use `--restart` to discard the partial download, or choose a new output name to preserve it. FTP requires both SIZE and REST to resume.

```sh
# 16 connections into ~/Downloads
ydm download 'https://example.com/big.iso' -n 16 -d ~/Downloads

# A file behind a login page: pass the browser's cookie and referrer
ydm download 'https://example.com/report.pdf' \
  -H 'Cookie: session=abc123' -H 'Referer: https://example.com/reports'

# HTTP Digest login through a SOCKS5 proxy, then check the hash
YDM_PASSWORD=secret ydm download 'https://example.com/data.tar.gz' \
  --user alice --proxy socks5h://127.0.0.1:1080 --checksum sha256:9f86d0…
```

### Multiple interfaces

```sh
ydm interfaces
ydm download https://example.org/archive.zip --proxy none --multipath -n 8
ydm download https://example.org/archive.zip --proxy none --interface en0 --interface en5 --link-events -n 8
```

Replace the example URL and adapter names. Both routing options require explicit direct mode. `--multipath` discovers eligible physical IPv4 adapters for this task. It may incur metered charges. Repeating `--interface` selects specific adapters for a direct, unauthenticated URL. Explicit selection refuses redirects and custom request headers. These options are mutually exclusive. `-n` limits total connections across the selected adapters. A strong ETag and range support are required to split across adapters. See the [network experiment](multipath.md) for the full selection rules.

`--link-events` emits JSON arrays to standard output every 250 ms and at exit. Entries contain `name`, cumulative written `bytes` for this invocation, `active`, `failures` and `cooling`. An empty array indicates no active multipath statistics. These flags apply to `ydm download`. The desktop setting is separate.

## `ydm probe`

```text
ydm probe [-H HEADER]… [--proxy …] [--user …] [--password …] <URL>
```

Reports the final URL without credentials, query or fragment, plus size, range support, resume eligibility, ETag, Last-Modified and the file name. A server can support ranges without providing enough information to resume. No file is saved.

```sh
ydm probe 'https://example.com/redirect/latest.zip'
```

## `ydm video`

```text
ydm video [OPTIONS] <URL>
```

Downloads an HLS (`.m3u8`) or DASH (`.mpd`) stream, or, with `--ytdlp`, a web page that [yt-dlp](https://github.com/yt-dlp/yt-dlp) understands. Segments are downloaded in parallel and merged into an `.mp4` with ffmpeg (no re-encoding). Needs ffmpeg (`brew install ffmpeg`), and yt-dlp for `--ytdlp`.

| Option | Default | Meaning |
|--------|---------|---------|
| `-l, --list` | | Only list the available qualities and audio tracks. The last column is the id to pass to `-q` or `-a`. |
| `-q, --quality ID` | best | Quality id from `--list` (for HLS the variant playlist URL, for DASH the representation id, for yt-dlp the format id). |
| `-a, --audio ID` | playlist default | Audio track id from `--list`. |
| `-d, --dir DIR` | `.` | Folder to save into. |
| `-o, --output NAME` | from the URL | Output file name (`.mp4`). |
| `-n, --connections N` | 8 | Parallel segment downloads. |
| `--ytdlp` | | Treat the URL as a web page and resolve it with yt-dlp. |
| `--ffmpeg PATH` | auto | ffmpeg to use. Otherwise `YDM_FFMPEG`, then `PATH`, then the usual Homebrew and MacPorts folders. |
| `-H, --header` | | Extra request header (repeatable). |

```sh
ydm video 'https://example.com/master.m3u8' --list
ydm video 'https://example.com/master.m3u8' -q 'https://example.com/1080p/index.m3u8' -d ~/Movies
ydm video 'https://example.com/manifest.mpd' -o talk.mp4
ydm video --ytdlp 'https://example.com/watch?v=…'
```

Ctrl-C pauses the download. Finished segments live in `<output>.ydm-media/`. On resume YDM checks the request, tracks, manifest identity and local SHA-256 hashes. Older workspaces without an ownership marker are preserved. Move one aside or choose a new name. The default name gets a number on conflict. An explicit `-o` must be free. DRM-protected streams are refused, and live streams aren't supported (see [video.md](video.md), in Chinese).

## `ydm task`

```text
ydm task [--db FILE] <COMMAND>
```

Persistent downloads and queues, stored in SQLite, the same way the app manages them. Unlike `ydm download`, tasks survive across runs and can be organized in queues.

> The default database is shared with the app (`~/Library/Application Support/YDM/ydm.db` on macOS, `~/.local/share/YDM/ydm.db` by default on Linux, `%LOCALAPPDATA%\YDM\ydm.db` on Windows). Use `--db` or `YDM_DB` for a separate list. Only one manager may edit or run a database at once. While the app or a runner owns it, `list` and `queues` still work as read-only snapshots. Use the owning app for changes or stop the running CLI with Ctrl-C.

Persistent tasks store logins and all request headers in the OS credential store. On Linux, install the D-Bus development headers to build and use a running Secret Service provider in the same login session. Headless workers without a provider can still run public tasks. When you see `credential_store_unavailable`, unlock the store and retry. Credentials belong to the original database path, task and origin. A copied database needs fresh credentials. Older macOS task-number entries are read only for the default library. See [migration notes](platforms.md).

Direct `ydm download` accepts login details for the current process. The sidecar omits URL user information. Supply the same login again to resume. URLs can contain access tokens in their queries, so protect sidecars and database backups. On Windows, if a legacy partial lacks a verified file ID, preserve both `.part` and `.ydm` and use a different output name.
>
> Downloads progress while the desktop app or `ydm task run` is active. The run command waits through scheduled retries. It exits with code 1 if a task in that run failed or needs a new link. Earlier failures outside the batch do not affect its exit code.

| Command | Meaning |
|---------|---------|
| `add URL [OPTIONS]` | Add a download (see below). Batch templates such as `img[001-120].jpg` are expanded into one task per URL. |
| `list` | List tasks with their id, status and progress. |
| `run [--proxy system\|none\|URL]` | Run queued tasks. The proxy applies to this run only. Ctrl-C saves progress. |
| `pause ID` / `resume ID` | Pause or resume a task. |
| `remove ID [--delete-file]` | Remove the task and its identified partial data. With `--delete-file`, YDM refuses to delete an existing file if ownership cannot be confirmed. |
| `restart ID` | Download again from the start (for example after "the remote file has changed"). Completed files get a fresh name on restart unless the task explicitly allows replacement. |
| `refresh ID URL` | Keep the partial file. Reuse requires matching origin, path, size and strong ETag, plus byte-range support. A change of origin clears previous site credentials. |
| `limit ID RATE` | Per-task speed limit in bytes per second, such as `512K` or `2M` (`0` = none). |
| `queues` | List queues. |
| `queue-add NAME [MAX]` | Create a queue that runs up to `MAX` downloads at once (default 3). |

Options for `task add`:

| Option | Default | Meaning |
|--------|---------|---------|
| `-d, --dir DIR` | `.` | Folder to save into. |
| `-o, --name NAME` | from the server | File name. If that name is taken, `name (1).ext` is used unless you add `--overwrite`. |
| `--overwrite` | | With `--name`: replace an existing file. |
| `-n, --connections N` | 8 | Connections, 1 to 32. |
| `--queue ID` | 1 (`main`) | Queue to add to. |
| `--paused` | | Add without starting. |
| `--checksum SUM` | | Verify the finished file. |
| `--no-batch` | | Don't expand `[…]` ranges. |
| `-H`, `--user`, `--password` | | As above. Set a custom proxy on `task run`. The add command rejects non-default proxies to avoid silently ignoring them. |

```sh
export YDM_DB=/tmp/ydm-demo.db
ydm task queue-add night 2
ydm task add 'https://example.com/img[001-050].jpg' -d ~/Pictures/set --queue 2
ydm task add 'https://example.com/big.iso' -d ~/Downloads -n 16
ydm task run          # Ctrl-C any time; `ydm task run` again continues
ydm task list
```

## `ydm expand`

```text
ydm expand <TEMPLATE>
```

Prints every URL a batch template expands to, one per line. Ranges can be numbers (`[1-10]`, zero-padded `[001-120]`, with a step `[0-100:5]`, descending `[10-1]`) or letters (`[a-z]`); several ranges combine. Up to 10,000 URLs.

```sh
ydm expand 'https://example.com/ep[01-03]-[a-b].mp3'
```

## `ydm grab`

```text
ydm grab [OPTIONS] --ext EXT[,EXT…] <URL>
```

The site grabber. Reads a web page (without running JavaScript) and prints the links to files with the given extensions on stdout, one per line. A summary goes to stderr, so the output can be piped.

| Option | Default | Meaning |
|--------|---------|---------|
| `-e, --ext LIST` | required | Extensions to collect, comma separated (`zip,pdf`). |
| `--depth N` | 0 | Follow links to other pages this many levels deep (0 = this page only). |
| `--any-host` | | Also follow pages on other hosts. |
| `--same-host-files` | | Only collect files hosted on the same host as the page. |
| `--max-pages N` | 50 | Stop after this many pages. |
| `-H`, `--proxy`, `--user`, `--password` | | As above. |

```sh
ydm grab 'https://example.com/papers/' -e pdf --depth 1 > papers.txt
while read -r u; do ydm task add "$u" -d ~/Papers; done < papers.txt
```

## Environment variables

| Variable | Meaning |
|----------|---------|
| `YDM_DATA_DIR` | Override the app data directory shared with the CLI. A CLI database override takes priority. |
| `YDM_DB` | Database for `ydm task` (overridden by `--db`). |
| `YDM_PASSWORD` | Default for `--password`. |
| `YDM_FFMPEG` | ffmpeg to use for video. |
| `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` | Used with `--proxy system`. |
| `RUST_LOG` | Log level for messages on stderr, for example `RUST_LOG=engine=debug` (default `warn`). |

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Success. |
| 1 | The download or command failed (the reason is printed on stderr). |
| 2 | Invalid arguments, such as a malformed header or template. |
| 130 | Interrupted with Ctrl-C. Run the command again to resume if supported. |

## Trying it out locally

The repository includes the test server the integration tests use. It can simulate throttled servers, dropped connections, expired links and more, so you can see resume and dynamic segmentation without touching a real site:

```sh
cargo run -p testserver -- --port 8080 &
ydm download 'http://127.0.0.1:8080/file?size=64M&rate=1M&name=demo.bin' -n 8 -d /tmp
# Each connection is limited to 1 MiB/s, so 8 connections take about 8 seconds.
# Press Ctrl-C halfway and run the command again to resume.
```
