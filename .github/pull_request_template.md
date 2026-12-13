## What does this change?

<!-- A short description of the change and why it's needed. Link the issue it fixes, e.g. "Fixes #12". -->

## How was it tested?

<!-- Commands you ran, new or changed tests, and manual testing (on which macOS version and browser). Screenshots help for interface changes. -->

## Checklist

- [ ] `./scripts/check.sh` passes (fmt, clippy with no warnings, tests)
- [ ] `./scripts/frontend.sh` / `./scripts/extension.sh` pass, if I changed the app interface or the extension
- [ ] New engine behavior has an integration test against `testserver`
- [ ] No tests were deleted or loosened to make them pass
- [ ] No new dependencies, or they were agreed on in an issue first
- [ ] User-facing docs and both English and Chinese texts are updated, if behavior changed
- [ ] `CHANGELOG.md` has an entry under **Unreleased**, if users will notice the change
