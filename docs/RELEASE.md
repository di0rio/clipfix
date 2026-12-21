# Releases

clipfix is published as plain executables on the GitHub Releases page of `di0rio/clipfix`. There is no installer and no auto update: users download one file, put it on their `PATH` and run it.

| File | Platform | Built on |
|---|---|---|
| `clipfix-windows-x86_64.exe` | Windows x86_64 (`x86_64-pc-windows-msvc`) | `windows-latest` |
| `clipfix-linux-x86_64` | Linux x86_64 (`x86_64-unknown-linux-gnu`) | `ubuntu-22.04`, so it runs on older glibc too |
| `clipfix-macos-arm64` | macOS, Apple Silicon (`aarch64-apple-darwin`) | `macos-latest` |
| `clipfix-macos-x86_64` | macOS, Intel (`x86_64-apple-darwin`) | `macos-latest`, cross-compiled |
| `SHA256SUMS.txt` | checksums of the four files above | written by the last job |

Every platform is required: a failed build keeps the release a draft.

The desktop app in `gui/` is not part of this workflow yet. Until it is, it is built by hand with `cargo build --release` in `gui/`.

## Publish a version

1. Bump `version` in `Cargo.toml` (e.g. `0.3.0`) in the PR that ships the change. Patch for a fix, minor for a feature.
2. Merge it. On every push to `main`, `release.yml` reads the version; if it has no tag and no release yet (drafts included), it releases it, tagged `v0.3.0` on that commit. A merge without a version bump releases nothing. No tag to push by hand: a tag pushed by a workflow with `GITHUB_TOKEN` would not start another workflow, so the release creates the tag itself when it is published.
   Pushing a tag by hand still works (`git tag v0.3.0 && git push origin v0.3.0`); the tag must match the version in `Cargo.toml`.
3. `release.yml` creates a draft release with generated notes, builds the four binaries in parallel and uploads them. When all of them are up, the last job writes `SHA256SUMS.txt`, uploads it and publishes the release (`draft=false`), which creates the tag.

If a build fails, the draft stays and blocks that version: use "Re-run failed jobs" (it keeps the draft), or delete the draft and re-run the whole workflow.

## What CI checks

`ci.yml` runs on every pull request and every push to `main`, on Linux, Windows and macOS (ffmpeg installed on each):

- `cargo fmt --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test`: unit tests plus integration tests that build synthetic clips with ffmpeg (H.264, HEVC, AV1), corrupt them and check scan, trim, segments, pad and the native sample table against ffprobe. An encoder missing on the runner makes its test skip, not fail.

Before committing (CI runs the same):

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
```

## macOS: unsigned binaries

The macOS binaries are not signed or notarized (there is no Apple Developer ID), so Gatekeeper blocks the first run of a downloaded file. Either remove the quarantine flag:

```bash
chmod +x clipfix-macos-arm64
xattr -d com.apple.quarantine clipfix-macos-arm64
```

or right-click the file in Finder, choose Open, and confirm once. To check a download: `shasum -a 256 -c SHA256SUMS.txt` (`sha256sum -c` on Linux).
