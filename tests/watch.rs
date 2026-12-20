//! The watch loop: a new file is fixed once its size is stable across two polls.
mod common;
use clipfix::fix::{Mode, Options};
use clipfix::watch::watch;
use common::*;
use std::fs;

#[test]
fn new_file_is_fixed_and_old_one_ignored() {
    if !has_encoder(H264.name) {
        eprintln!("skipping watch test: ffmpeg/ffprobe or libx264 not available");
        return;
    }
    let tmp = TempDir::new();
    let (watched, out) = (tmp.join("watch"), tmp.join("out"));
    fs::create_dir(&watched).unwrap();
    make_clip(&tmp.join("clean.mp4"), &H264);
    corrupt(&tmp.join("clean.mp4"), &tmp.join("bad.mp4"), 0..20, true);
    fs::copy(tmp.join("bad.mp4"), watched.join("old.mp4")).unwrap(); // present at start: not "new"

    let opts = Options {
        out: out.clone(),
        mode: Mode::Trim,
        force: false,
        min_seconds: 1.0,
        encoder: "libx264".into(),
        crf: 18,
    };
    let mut polls = 0;
    watch(&watched, &opts, || {
        polls += 1;
        if polls == 1 {
            fs::copy(tmp.join("bad.mp4"), watched.join("new.mp4")).unwrap();
        }
        polls < 4
    })
    .unwrap();
    let names: Vec<_> = fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["new.mp4"]);
}
