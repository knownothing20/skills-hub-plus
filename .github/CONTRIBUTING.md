# Contributing

Thanks for taking the time to contribute to Skills Hub!

## Local development

Use Node.js 20+, npm and rustfmt (via Cargo). Run `npm ci` once, then `npm run dev` for the web UI only.
Use the Windows artifact for desktop checks. The local launchers never build a missing executable.

## Before submitting a PR

- Run `npm run check` for version, privacy, lint, type checks, frontend tests and Rust formatting.
- Do not run Rust compilation, Clippy, tests, coverage or Tauri builds locally, including through editor tasks or temporary target directories.
- Check the GitHub Actions CI results for the exact commit. Linux runs the complete Rust suite. Windows checks MSVC targets and compiles library tests. Only request a manual Windows release after CI passes.
- Keep changes small and focused (do not commit local configs/caches/build artifacts)
- For UI changes, include screenshots or a short recording

## Reporting Issues

Please include the following in your issue report:

- OS version (macOS/Windows/Linux)
- Skills Hub version
- Steps to reproduce and expected vs. actual behavior
- Relevant logs (please redact local paths and any sensitive information)
