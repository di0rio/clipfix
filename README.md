# clipfix

Find corrupted video samples in MP4 clips and cut or pad them out. Written for NVIDIA App
Instant Replay clips whose first seconds show gray, green or smeared video, but it checks the
bitstream itself, so it works for any H.264, HEVC or AV1 clip stored in MP4/MOV.

A single self-contained executable written in Rust. `scan` reads the MP4 sample tables itself,
so it needs nothing else; only `fix` and `watch` call `ffmpeg`, which must be on your `PATH`.

## The problem

Sometimes NVIDIA App Instant Replay saves a clip whose video starts with a contiguous block of
garbage. Looking at the files, the evidence is:

- The MP4 structure is intact: `ftyp`, `mdat`, `moov` and the sample tables are fine.
- Every sample's 4-byte NAL length prefix is correct (it equals the sample size minus 4).
- The bytes after the prefix are random: no valid NAL header, no valid slice header.
- After the block, the video is bit-exact intact. The audio is intact throughout.

The lost image data cannot be recovered. What can be done is to find the damaged samples and
cut the clip losslessly at the first clean keyframe after them (or keep the full duration and
black out the damaged part). That is what `clipfix` does.

## Install

Download `clipfix.exe` (Windows) or `clipfix-linux-x86_64` (Linux) from the
[Releases](../../releases) page and put it somewhere on your `PATH`, or build it from source
(needs [Rust](https://rustup.rs)):

```
cargo install --path .
```

`fix` and `watch` also need [`ffmpeg`](https://ffmpeg.org/download.html) on your `PATH`.

## Usage

```
clipfix scan  PATH... [--json]
clipfix fix   PATH... --out DIR [--mode trim|segments|pad] [--force]
clipfix watch DIR     --out DIR [--interval 10] [fix options]
```

Folders are searched recursively for `.mp4`, `.mov` and `.m4v`.

### scan

Prints, per file, the codec, packet count, number of corrupted packets, the corrupted time
ranges and the clean segments (each starts at a keyframe and ends before the next corrupted
packet). Exit code: 0 all clean, 1 corruption found, 2 error. `--json` prints the same as JSON.

```
$ clipfix scan clips/
clips/a.mp4: h264, 6019 packets, 421 corrupted
  corrupted 0.00s .. 7.00s
  clean segment 7.50s .. end
clips/b.mp4: h264, 6022 packets, 0 corrupted
```

### fix

Never modifies inputs, never overwrites an output unless `--force`, skips clean files.

| mode       | result                                                                                      |
|------------|---------------------------------------------------------------------------------------------|
| `trim`     | default. Lossless `-c copy` cut starting at the first clean keyframe after the last corrupted packet. Output keeps the input's name. The output is re-scanned and must be clean and start on a keyframe. |
| `segments` | Lossless export of every clean segment of at least `--min-seconds` (default 1.0), as `name.part1.mp4`, `name.part2.mp4`, ... |
| `pad`      | Keeps the full duration and the untouched audio. The video is re-encoded (`--encoder libx264`, `--crf 18` by default; e.g. `--encoder h264_nvenc`) with the corrupted spans drawn black, up to the next keyframe. The video becomes constant frame rate. For NVENC encoders (`*_nvenc`) the quality is passed as `-rc vbr -cq <crf> -b:v 0`. |

```
clipfix fix clips/ --out fixed/
clipfix fix clip.mp4 --out fixed/ --mode segments --min-seconds 2
clipfix fix clip.mp4 --out fixed/ --mode pad --encoder h264_nvenc
```

### watch

Polls a folder. A file that appears after the watcher started is scanned and fixed once its size
is the same on two consecutive polls (so a clip that is still being written is left alone).
Files already in the folder at start are ignored. Handled files are remembered in memory only.
Ctrl+C exits cleanly.

```
clipfix watch "D:\Clips" --out "D:\Clips\fixed" --interval 10
```

## How corruption is detected

`clipfix` parses the MP4/MOV sample tables of the first video track itself (`stts`, `ctts`,
`stss`, `stsc`, `stsz`, `stco`/`co64` and the edit list), which gives the position, size, timestamps
and keyframe flag of every sample. It then reads each sample's bytes and checks that it is
structurally plausible. It never decodes. Keyframes are the container's sync samples (`stss`);
the sample table matches `ffprobe`'s packet list (position, size, pts, and keyframe flags on undamaged clips) on every clip tested.
On a 1.1 GB, 60 s clip a scan takes about 0.2 s.

- **H.264** (`avcC`): the NAL lengths must chain exactly to the sample size; `forbidden_zero_bit`
  is 0; NAL types are in a sane set with matching `nal_ref_idc`; SEI payloads chain; at least one
  slice is present. Slice headers are walked using the SPS/PPS from `avcC`: `slice_type` 0..9,
  `pic_parameter_set_id` known, `frame_num` 0 and intra type for IDR, reference list and marking
  syntax, `cabac_init_idc`, QP and deblocking ranges.
- **HEVC** (`hvcC`): lengths chain; `forbidden_zero_bit` 0, `nuh_layer_id` 0,
  `temporal_id_plus1` >= 1; sane NAL types; the first slice of a sample has
  `first_slice_segment_in_pic_flag` set; `slice_pic_parameter_set_id` is in the `hvcC` PPS list.
- **AV1**: every OBU has a valid type, no forbidden or reserved bit, a size field, and the
  leb128 sizes chain exactly to the sample size; a frame OBU is present.
- Other codecs are reported as unsupported and skipped.

Random bytes can still pass these checks occasionally. On 10,000 random payloads with a valid
length prefix, the unit tests measure about 99.9 % flagged for both H.264 and HEVC. To
compensate, one or two "clean" samples sandwiched between corrupted ones are treated as corrupted.

## Limits

- Lost frames cannot be recovered. `trim` and `segments` drop them, `pad` replaces them with black.
- Detection is structural. A damaged sample that still parses as valid would be missed.
- `trim` assumes the clip starts at a closed GOP. With open-GOP streams, leading pictures that
  follow the cut keyframe may reference removed frames (players normally skip them).
- Only non-fragmented MP4/MOV files are supported (anything else is reported as an unsupported
  container, exit code 2), and only the first video track is checked. `trim` and `segments` keep
  the first video and all audio streams.
- The edit list is reduced to the media time of its first non-empty edit, which is what makes
  timestamps start where `ffprobe`'s do for normal camera, capture and ffmpeg-made files.
- AV1 samples must carry OBU size fields (as ffmpeg and encoders write them in MP4).

## Tests

```
cargo test
```

Unit tests cover the exp-Golomb reader, the MP4 box parser and the false-positive rate of the
validators. The integration tests generate small clips with ffmpeg (H.264, HEVC and AV1, whichever
encoders exist), corrupt them, check scan, trim, segments, pad and watch, and compare the native
sample table with `ffprobe`. They are skipped with a note when ffmpeg or an encoder is missing.
Set `CLIPFIX_REAL_CLIPS` to a `;`-separated list of files to cross-check real clips against `ffprobe`.

## License

MIT
