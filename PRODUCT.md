# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

Desktop app built with Tauri: the interface is a web view, and the shell is native Rust on Windows, macOS and Linux. Windows comes first, because NVIDIA Instant Replay only runs there.

## Users

Everyday PC players with an NVIDIA graphics card whose Instant Replay clips came out broken: gray, green or smeared video for the first seconds, with normal audio. Many of them first notice it when they open a highlight they wanted to share. They know nothing about MP4, NAL units or ffmpeg, and they should never need to.

## Product Purpose

clipfix finds the corrupted block at the start of a clip and cuts it off without re-encoding. The video that survives stays bit-exact, and the original file is never touched. Success means the player gets a clip they can post in seconds, never wonders whether the tool damaged their files, and stops thinking about the bug once auto-fix is on.

## Positioning

- clipfix measures the corrupted region frame by frame against the H.264, HEVC and AV1 bitstreams. It does not guess.
- The cut is lossless: the remaining video and audio are copied as they are.
- It runs entirely on the player's machine, for free, as open source.
- Research direction, not a shipped feature: we are studying how to restore the corrupted frames instead of only cutting them off. A restore step would make clipfix the only tool that gives back the lost seconds. The interface must leave room for it without promising it.

## Operating Context

- Clips live in the Instant Replay folder, for example `D:\Clips\Valorant`. A folder usually holds tens of clips of 70 to 100 s each, at 1080p60 and about 900 MB.
- Players reach clipfix right after a broken clip, or when they want to clean up a whole folder.
- Auto-fix (`clipfix watch`) can run in the background from Windows startup and fix every new clip as it appears.
- Outputs go to a separate folder (`cortado` in the reference setup), and originals stay where they are.

## Capabilities and Constraints

- Commands that exist today: `scan`, `fix` in `trim`, `segments` or `pad` mode, and `watch`. Settings include the output folder, `--force`, `--min-seconds`, the encoder and the CRF for pad mode.
- Codecs: H.264, HEVC and AV1 in MP4.
- ffmpeg must be installed. The interface has to detect it and guide the player when it is missing.
- Scanning one clip takes 0.2 s, and a lossless cut takes a few seconds.
- Entry points: the player must be able to pick a single clip, drop files, point at a whole folder, and turn on auto-fix. Each path should feel familiar, with zero friction (user requirement).
- Restore is undecided research. Nothing in the interface may imply that it works today.

## Brand Commitments

- Name: `clipfix`, lowercase.
- Open source under the MIT license, with the repository at https://github.com/di0rio/clipfix.
- Documentation is in English and Brazilian Portuguese. The interface should be ready for both.

## Evidence on Hand

- Measured cases (8 clips): 7.0 to 26.2 s of corruption at the start of each, and every trimmed clip decodes with zero errors. Details are in `docs/HISTORICO.md` and in the README tables.
- The before and after image is at `.github/assets/before-after.webp`, with the kill feed blurred.
- The how-it-works diagrams are at `.github/assets/how-it-works-{dark,light}.svg`.
- There are no testimonials, user counts or download numbers yet. Do not invent them.

## Product Principles

1. Never touch the original. Every action writes a new file, and the interface says so.
2. Show the damage before fixing it: how many seconds are lost and where the clean part begins.
3. Zero friction for non-technical players. Every task should have a familiar path, and none should need the terminal.
4. Be honest about limits. Trimming loses the corrupted seconds, and restore is research.
5. Once set up, stay out of the way: auto-fix should work silently and report results.

## Accessibility & Inclusion

The app should be fully usable by keyboard, with readable contrast. All strings should be translatable, starting with en and pt-BR.
