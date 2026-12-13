# Security policy

## Supported versions

YDM is in early development. Security fixes go into the `main` branch and the next release. Older builds are not patched.

| Version | Supported |
|---------|-----------|
| `main` and the latest release | ✅ |
| anything older | ❌ |

## Reporting a vulnerability

**Please don't report security problems in public issues, discussions or pull requests.**

Report them privately through GitHub: open the repository's **Security** tab and click **Report a vulnerability** ([direct link](https://github.com/yukunliu110100001111/YDM/security/advisories/new)). If that option isn't available, open an issue that only says you'd like a private contact for a security report, without any details, and the maintainer will reach out.

Please include:

- what an attacker could do and under which conditions (for example "any web page can…" or "another local user can…"),
- steps or a proof of concept to reproduce it,
- the YDM version or commit, your macOS version, and the browser if the extension is involved.

What to expect: an acknowledgement within a week, then an assessment and a fix plan. YDM is maintained in spare time, so a fix can take a while, but you'll be kept informed. Once a fix is released, the advisory will be published, crediting you if you wish.

## Scope

YDM handles untrusted input from the network and from web pages, so these areas are especially interesting:

- **Browser extension and native messaging:** messages from web pages or other extensions reaching YDM, the native host, or the local socket (`~/Library/Application Support/YDM/ydm.sock`).
- **File handling:** file names from servers (`Content-Disposition`, URLs) escaping the download folder, overwriting files, or skipping the quarantine flag.
- **Parsing:** HLS and DASH playlists, HTML in the site grabber, FTP replies, HTTP headers.
- **Secrets:** handling of cookies, passwords (stored in the macOS Keychain) and proxy credentials, including what appears in logs.
- **Updates:** the update check and signature verification.

Out of scope:

- The fact that development builds are not signed or notarized. This is a known limitation, documented in the README.
- Problems that need an attacker who already controls your user account.
- Content you choose to download: YDM is a download tool and doesn't scan files. Gatekeeper still checks downloaded apps, because YDM sets the quarantine flag.

## How YDM protects you

- The local socket the browser talks to is only accessible to your user account (mode `0600`), and the native messaging host is only registered for YDM's own extension ID.
- Passwords for sites that need a login are stored in the macOS Keychain, not in YDM's database.
- Finished downloads get the `com.apple.quarantine` attribute with their source, so Gatekeeper checks downloaded apps and installers.
- The Rust code base forbids `unsafe` code.
- Release updates are verified against a public key built into the app.
- YDM sends no telemetry.
