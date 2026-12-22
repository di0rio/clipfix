<div align="center">

<h1><picture>
  <source media="(prefers-color-scheme: dark)" srcset="brand/logo/final/clipfix-horizontal-white.svg">
  <img src="brand/logo/final/clipfix-horizontal-black.svg" alt="clipfix" width="260">
</picture></h1>

**Find the corrupted part of a video clip and cut it out without re-encoding.**

Rust · one executable · reads the MP4 itself, no ffprobe · H.264, HEVC and AV1 · about 0.2 s to scan 1 GB

[Download](https://github.com/di0rio/clipfix/releases/latest) · [How it works](#how-it-works) · [The problem](#the-problem) · [Usage](#usage) · [Desktop app](#desktop-app-preview) · [The full story](docs/HISTORICO.md) (Portuguese)

**English** · [Português (Brasil)](README.pt-BR.md)

<br>

<img src=".github/assets/before-after.webp" alt="Left: a frame from the first 26 seconds of an NVIDIA Instant Replay clip, smeared and broken. Right: the first frame of the file clipfix wrote, clean, cut at the first good keyframe" width="100%">

</div>

<br>

A command-line tool for MP4/MOV clips whose first seconds show gray, green or smeared video while the rest plays fine. It was written for NVIDIA App Instant Replay clips. It checks the bitstream itself, not the recorder, so it works on any H.264, HEVC or AV1 clip in MP4/MOV.

`clipfix` finds the damaged video samples and writes a new file. By default it cuts losslessly at the first clean keyframe, keeping the original quality. It never touches the input.

Personal, open-source project (MIT, see [LICENSE](LICENSE)). clipfix is not affiliated with NVIDIA or Riot Games. The screenshots come from the author's own Valorant clips.

## How it works

<picture>
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/how-it-works-light.svg">
  <img src=".github/assets/how-it-works-dark.svg" alt="1: scan reads the MP4 sample tables and checks every video sample. In a 100 s clip, the first 1545 samples (0 to 26 s) have a correct length prefix and a random payload; the rest is intact. The cut goes at the first clean keyframe after the last corrupted sample. 2: fix writes a new file: trim (lossless cut), segments (every clean stretch as its own file) or pad (full length and audio, black where the video was lost)." width="100%">
</picture>

`scan` parses the sample tables of the first video track itself (`stts`, `ctts`, `stss`, `stsc`, `stsz`, `stco`/`co64`, edit list). That gives the position, size, timestamps and keyframe flag of every sample. It then reads each sample and checks that its structure is valid. It never decodes. `fix` calls `ffmpeg`: `-c copy` for the lossless modes, a re-encode for `pad`.

## The problem

Between 2026-11-27 and 2026-12-12, 8 of 14 Valorant clips saved by NVIDIA App Instant Replay (GTX 1660, driver 617.42, NVIDIA App 11.0.9.585, 1080p60 H.264 at about 93 Mbps) opened with 7 to 26 seconds of broken video. The audio was fine. Looking at the files:

- The MP4 structure is intact: `ftyp`, `mdat`, `moov` and the sample tables are fine, and the duration is right.
- Every video sample's 4-byte NAL length prefix is correct (it equals the sample size minus 4).
- The bytes after the prefix are random. Clean samples start with `61 e0`–`61 e3` (P slice) or `65 b8` (IDR). The damaged ones start with about 227 different values, many with `forbidden_zero_bit` set.
- The damage is one contiguous block at the start of the clip. After it, every sample is bit-exact valid and ffmpeg decodes it with zero errors.

| Clip | Corrupted samples | Corrupted span | First clean keyframe |
|---|---|---|---|
| 1 | 421 / 6019 | 0–7.0 s | 7.5 s |
| 2 | 1123 / 6020 | 0–18.7 s | 19.0 s |
| 3 | 1375 / 6002 | 0–22.9 s | 23.0 s |
| 4 | 1545 / 6003 | 0–25.8 s | 26.0 s |
| 5 | 1413 / 6007 | 0–23.5 s | 24.0 s |
| 6 | 1570 / 6029 | 0–26.2 s | 26.5 s |
| 7 | 1296 / 6000 | 0–21.6 s | 22.0 s |
| 8 | 860 / 6007 | 0–14.3 s | 14.5 s |

The recorder wrote correct sizes around garbage, so the bitstream was already broken before it was muxed. The lost frames are not in the file, and no tool can bring them back. Frame interpolation needs good frames on both sides, and inpainting needs a partly intact frame. Here whole seconds are gone. What can be done is to find the damaged samples and cut them out cleanly.

NVIDIA App is closed source, so there is nothing to patch or send a pull request to. Users report similar clips with bitrates above about 50 Mbps or with Desktop Capture on. Neither is confirmed by NVIDIA.

How the diagnosis went, with every measurement, is in [docs/HISTORICO.md](docs/HISTORICO.md) (Portuguese).

## What it does

- **`scan`** lists, per file, the codec, the corrupted time ranges and the clean segments. Exit code 0 means all clean, 1 means corruption found, 2 means error. `--json` gives the same data as JSON.
- **`fix --mode trim`** (default) makes a lossless `-c copy` cut from the first clean keyframe after the last corrupted sample. The output is scanned again and must be clean and start on a keyframe.
- **`fix --mode segments`** exports every clean stretch of at least `--min-seconds` (default 1.0) losslessly, as `name.part1.mp4`, `name.part2.mp4`, and so on.
- **`fix --mode pad`** keeps the full duration and the untouched audio. The video is re-encoded (`--encoder libx264 --crf 18` by default) with the lost part drawn black. For NVENC encoders (`*_nvenc`), the quality is passed as `-rc vbr -cq <crf> -b:v 0`.
- **`refill --from recording.mp4`** fills the lost part with a second recording of the same moment, such as the game's own replay recorded from your view. It lines the two up by picture, keeps your audio and every clean frame, and refuses a recording that does not match. Start the recording before the clip starts, keep going for at least 10 s after the damage ends, and play at normal speed.
- **`watch`** polls a folder and fixes each new clip once its size stops changing, so a clip still being written is left alone.
- **Safe by default:** it never modifies an input, never overwrites an output without `--force`, and skips clean files.

## Numbers

Measured on the clips above (Windows 11, release build):

| Measurement | Result |
|---|---|
| `scan` of a 1.1 GB, 100 s clip | **0.17 s** (the first Python version took 1.84 s, most of it in ffprobe) |
| Random payloads flagged as corrupted (10,000 samples with a valid length prefix) | H.264 **99.87 %**, HEVC **99.91 %** |
| The 8 corrupted clips | Corrupted counts and cut points as in the table above |
| The 6 clean clips and the 16 already-fixed files | 0 corrupted |
| `trim` against a cut made by hand with ffmpeg | Same packet count and duration (to 6 decimals) on all 8 |
| Sample table against `ffprobe` | Positions, sizes and pts identical on every sample |

## Install

Download the binary for your system from the [latest release](https://github.com/di0rio/clipfix/releases/latest): `clipfix-windows-x86_64.exe`, `clipfix-linux-x86_64`, `clipfix-macos-arm64` or `clipfix-macos-x86_64`. Rename it to `clipfix` (`clipfix.exe` on Windows) and put it somewhere on your `PATH`. `SHA256SUMS.txt` lists the checksums. The macOS binaries are not signed: run `xattr -d com.apple.quarantine clipfix` once.

`scan` needs nothing else. `fix` and `watch` need [ffmpeg](https://ffmpeg.org/download.html) on your `PATH`. On Windows: `winget install Gyan.FFmpeg`.

## Usage

```
clipfix scan  PATH... [--json]
clipfix fix   PATH... --out DIR [--mode trim|segments|pad] [--min-seconds 1.0] [--encoder libx264] [--crf 18] [--force]
clipfix refill CLIP --from RECORDING --out DIR [--encoder libx264] [--crf 18] [--force]
clipfix watch DIR     --out DIR [--interval 10]
```

Folders are searched recursively for `.mp4`, `.mov` and `.m4v`.

```
$ clipfix scan "D:\Clips"
D:\Clips\a.mp4: h264, 6003 packets, 1545 corrupted
  corrupted 0.00s .. 8.55s
  corrupted 8.62s .. 25.78s
  clean segment 26.00s .. end
D:\Clips\b.mp4: h264, 6022 packets, 0 corrupted
```

```
clipfix fix "D:\Clips" --out "D:\Clips\fixed"
clipfix fix clip.mp4 --out fixed --mode segments --min-seconds 2
clipfix fix clip.mp4 --out fixed --mode pad --encoder h264_nvenc
clipfix watch "D:\Clips" --out "D:\Clips\fixed" --interval 10
```

In `watch`, files already in the folder at start are ignored and handled files are remembered in memory only. Ctrl+C stops it.

## Desktop app (preview)

The `gui/` folder holds a native desktop app, all Rust, built with [egui](https://github.com/emilk/egui) on top of the same core. There is no web view. It is not in the releases yet: build it from source. The interface is in Portuguese for now.

- **Library:** pick a folder, drop clips on the window or add files. Each clip gets a thumbnail and a badge with the seconds it lost.
- **Detail panel:** plays the clip inside the app, starting at the cut point, with the lost range hatched on the timeline. After a fix, the Original / Cortado switch plays the new file.
- **Cut one clip or all of them** ("Corrigir tudo"). Ctrl+Z undoes the last cut and deletes only the file clipfix wrote.
- **Auto-fix** watches the folder and cuts new clips as they are saved.
- Output goes to `cortado\` next to the clips, in `trim` mode. The original is never changed.
- Scanning works without ffmpeg; cutting and playing need it on your `PATH`, and the app shows a banner when it is missing.
- Keyboard: arrows select, Enter cuts, Ctrl+Z undoes, Space plays or pauses, J and L seek 5 s.

Needs [Rust](https://rustup.rs) and, on Linux, the ALSA headers (`libasound2-dev` on Debian and Ubuntu).

```
cd gui
cargo run --release     # opens the app
cargo build --release   # one executable: gui/target/release/clipfix-gui
```

The design brief is in [docs/INTERFACE.md](docs/INTERFACE.md) and the logo with its usage guide is in [brand/logo/](brand/logo/GUIDELINES.md) (both in Portuguese).

## How corruption is detected

- **H.264** (`avcC`): the NAL lengths must add up exactly to the sample size and `forbidden_zero_bit` must be 0. NAL types must be in a sane set with a matching `nal_ref_idc`, SEI payloads must add up, and the sample needs at least one slice. Slice headers are walked with the SPS/PPS from `avcC`: `slice_type` 0..9, a known `pic_parameter_set_id`, `frame_num` 0 and an intra slice for IDR, plus valid reference-list and marking syntax, `cabac_init_idc`, QP and deblocking ranges.
- **HEVC** (`hvcC`): lengths add up, `forbidden_zero_bit` is 0, `nuh_layer_id` is 0, `temporal_id_plus1` is at least 1 and NAL types are sane. The first slice has `first_slice_segment_in_pic_flag` set and a `slice_pic_parameter_set_id` from the `hvcC` PPS list.
- **AV1**: every OBU has a valid type, no forbidden or reserved bit and a size field, the leb128 sizes add up exactly to the sample size, and a frame OBU is present.
- **Keyframes** come from the container's sync samples (`stss`), which is what an ffmpeg `-ss` cut relies on, not from a parser's guess.
- **Islands:** random bytes pass the checks about 0.1 % of the time, so one or two "clean" samples between corrupted ones count as corrupted.
- Other codecs are reported as unsupported and skipped.

## Limits

- Lost frames cannot be recovered from the file: newer frames were written over them. Only another recording of the same moment (`refill`) brings the picture back. `trim` and `segments` drop them, and `pad` replaces them with black.
- Detection is structural: a damaged sample that still parses as valid is missed.
- `trim` assumes closed GOPs. With open-GOP streams, the leading pictures after the cut keyframe can reference removed frames (players normally skip them).
- Only non-fragmented MP4/MOV is supported, and only the first video track is checked. Anything else is reported as an unsupported container, with exit code 2. `trim` and `segments` keep the first video stream and all audio streams.
- The edit list is reduced to the media time of its first non-empty edit, which matches ffprobe on camera, capture and ffmpeg-made files.

## Research: restoring the lost picture

We are studying whether part of the corrupted stretch can be rebuilt instead of only cut away. Nothing ships yet and there is no promise it will work: in the clips above whole seconds are gone, with no good frames on both sides to interpolate from. If it ever lands, it will be a separate, clearly labelled mode, and `trim` stays the default. The app shows this as "Em pesquisa" in its sidebar.

## Run from source

Needs [Rust](https://rustup.rs). The integration tests also need ffmpeg with libx264, libx265 and an AV1 encoder; a test whose encoder is missing is skipped with a note.

```
cargo install --path .
```

The desktop app is a separate crate in `gui` and is not checked by CI yet; see [Desktop app](#desktop-app-preview).

Before committing (CI runs the same):

```
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
```

Set `CLIPFIX_REAL_CLIPS` to a `;`-separated list of files to cross-check your own clips against `ffprobe`. How a version is released is in [docs/RELEASE.md](docs/RELEASE.md).

## Licenses

clipfix's code is MIT (see [LICENSE](LICENSE)). The command-line tool's only dependency is [clap](https://github.com/clap-rs/clap) (MIT or Apache-2.0); the desktop app adds egui, cpal, rfd and a few smaller crates (see `gui/Cargo.toml`). ffmpeg is not bundled; `fix` and `watch` call the one on your `PATH`. Valorant is a trademark of Riot Games and NVIDIA App is NVIDIA's; they appear here only to describe where the clips came from.
