//! Preview player. ffmpeg, already required for cutting, decodes to raw frames and samples over two
//! pipes, so no codec library is linked in. Nothing is spawned until the first play or seek.
use crate::backend::ffmpeg_command;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

/// Frames decoded ahead. Bounded: a paused player blocks ffmpeg instead of filling the memory.
const VIDEO_AHEAD: usize = 8;
/// Audio blocks decoded ahead, about 20 ms each.
const AUDIO_AHEAD: usize = 25;

pub const PANEL_SIZE: [usize; 2] = [640, 360];
pub const FULL_SIZE: [usize; 2] = [1280, 720];

/// Kills ffmpeg on drop and waits for it, so the file is free (undo deletes it) right after.
struct Decoder(Child);

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs ffmpeg from `at` seconds and sends its output in blocks of `block` bytes. The channel closes
/// at the end of the stream, on a decode failure, or when the file has no such stream.
fn decode(
    path: &Path,
    at: f64,
    output: &[&str],
    block: usize,
    ahead: usize,
    ctx: &egui::Context,
) -> Option<(Decoder, Receiver<Vec<u8>>)> {
    let mut child = ffmpeg_command()
        .args(["-v", "quiet", "-nostdin", "-ss", &format!("{at:.3}"), "-i"])
        .arg(path)
        .args(output)
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut pipe = child.stdout.take()?;
    let (tx, rx) = sync_channel(ahead);
    let ctx = ctx.clone();
    thread::spawn(move || {
        loop {
            let mut buf = vec![0; block];
            match pipe.read_exact(&mut buf) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
            if tx.send(buf).is_err() {
                return;
            }
            ctx.request_repaint();
        }
        drop(tx);
        ctx.request_repaint();
    });
    Some((Decoder(child), rx))
}

/// Audio blocks waiting for the sound card, consumed by its callback.
struct Source {
    rx: Receiver<Vec<u8>>,
    block: Vec<u8>,
    pos: usize,
}

impl Source {
    /// Has sound to play, or never will (no audio track, end of the clip).
    fn ready(&mut self) -> bool {
        if self.pos < self.block.len() {
            return true;
        }
        match self.rx.try_recv() {
            Ok(block) => {
                self.block = block;
                self.pos = 0;
                true
            }
            Err(e) => e == TryRecvError::Disconnected,
        }
    }

    fn next(&mut self) -> Option<f32> {
        if self.pos >= self.block.len() {
            self.block = self.rx.try_recv().ok()?;
            self.pos = 0;
        }
        let b = self.block.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// The default output device. Opened on the first play and kept, since opening it is slow.
pub struct AudioOut {
    stream: cpal::Stream,
    rate: u32,
    channels: u16,
    source: Arc<Mutex<Option<Source>>>,
    playing: Arc<AtomicBool>,
}

impl AudioOut {
    /// None when there is no usable device: the video then plays without sound.
    pub fn open() -> Option<AudioOut> {
        let device = cpal::default_host().default_output_device()?;
        let supported = device.default_output_config().ok()?;
        let config = supported.config();
        let source = Arc::new(Mutex::new(None));
        let playing = Arc::new(AtomicBool::new(false));
        let shared = (source.clone(), playing.clone());
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, config, shared),
            SampleFormat::I32 => build::<i32>(&device, config, shared),
            SampleFormat::I16 => build::<i16>(&device, config, shared),
            _ => None,
        }?;
        Some(AudioOut {
            stream,
            rate: supported.sample_rate(),
            channels: supported.channels(),
            source,
            playing,
        })
    }

    fn ready(&self) -> bool {
        self.source
            .lock()
            .unwrap()
            .as_mut()
            .is_none_or(Source::ready)
    }

    fn set_playing(&self, on: bool) {
        self.playing.store(on, Ordering::SeqCst);
        // An open stream keeps the computer awake on Windows, so it only runs during playback.
        let _ = if on {
            self.stream.play()
        } else {
            self.stream.pause()
        };
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    (source, playing): (Arc<Mutex<Option<Source>>>, Arc<AtomicBool>),
) -> Option<cpal::Stream> {
    device
        .build_output_stream(
            config,
            move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
                let mut source = source.lock().unwrap();
                let on = playing.load(Ordering::SeqCst);
                for sample in out {
                    let v = source.as_mut().filter(|_| on).and_then(Source::next);
                    *sample = T::from_sample(v.unwrap_or(0.0));
                }
            },
            |_| {},
            None,
        )
        .ok()
}

/// One ffmpeg run, from `start` to the end of the clip or the next seek.
struct Session {
    video: Receiver<Vec<u8>>,
    _video: Decoder,
    _audio: Option<Decoder>,
    start: f64,
    /// Frames taken from the channel so far; frame n is shown at `start + n / fps`.
    taken: u64,
    next: Option<Vec<u8>>,
    shown: bool,
    ended: bool,
}

pub struct Player {
    pub path: PathBuf,
    pub duration: f64,
    pub playing: bool,
    /// Nothing could be decoded.
    pub failed: bool,
    pub texture: Option<TextureHandle>,
    fps: f64,
    size: [usize; 2],
    position: f64,
    /// Playback runs on the wall clock from here; None while paused or waiting for the first frame.
    clock: Option<(Instant, f64)>,
    session: Option<Session>,
    /// A seek that arrived while the previous one was still decoding its first frame.
    pending: Option<f64>,
}

impl Player {
    pub fn new(path: PathBuf, duration: f64, fps: f64, position: f64) -> Player {
        Player {
            path,
            duration,
            playing: false,
            failed: false,
            texture: None,
            fps,
            size: PANEL_SIZE,
            position,
            clock: None,
            session: None,
            pending: None,
        }
    }

    pub fn position(&self) -> f64 {
        let now = self.clock.map_or(self.position, |(at, from)| {
            from + at.elapsed().as_secs_f64()
        });
        self.pending.unwrap_or(now).clamp(0.0, self.duration)
    }

    pub fn toggle(&mut self, ctx: &egui::Context, audio: &mut Option<AudioOut>) {
        if self.playing {
            self.pause(audio);
            return;
        }
        if audio.is_none() {
            *audio = AudioOut::open();
        }
        // The sound of a session is wired when it starts, so one opened by a paused seek has none.
        let silent = audio.is_some() && self.session.as_ref().is_some_and(|s| s._audio.is_none());
        let from = if self.position() >= self.duration {
            0.0
        } else {
            self.position()
        };
        self.playing = true;
        if self.session.is_none() || silent || from != self.position() {
            self.start(from, ctx, audio);
        }
    }

    pub fn pause(&mut self, audio: &Option<AudioOut>) {
        self.position = self.position();
        self.clock = None;
        self.playing = false;
        if let Some(a) = audio {
            a.set_playing(false);
        }
    }

    pub fn seek(&mut self, to: f64, ctx: &egui::Context, audio: &Option<AudioOut>) {
        let to = to.clamp(0.0, self.duration);
        // Dragging the bar sends a seek per frame; each one starts ffmpeg, so finish one at a time.
        if self.session.as_ref().is_some_and(|s| !s.shown && !s.ended) {
            self.pending = Some(to);
        } else {
            self.start(to, ctx, audio);
        }
    }

    /// Decode at another size (full screen and back) without losing the position.
    pub fn resize(&mut self, size: [usize; 2], ctx: &egui::Context, audio: &Option<AudioOut>) {
        if self.size != size {
            self.size = size;
            if self.session.is_some() {
                self.start(self.position(), ctx, audio);
            }
        }
    }

    fn start(&mut self, at: f64, ctx: &egui::Context, audio: &Option<AudioOut>) {
        self.stop(audio);
        self.position = at;
        let [w, h] = self.size;
        // start_time=0 repeats the first good frame over the ones the decoder drops, so counting
        // frames still gives the right time inside a corrupted stretch.
        let filter = format!(
            "fps={:.4}:start_time=0,scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2",
            self.fps
        );
        let args = [
            "-map", "0:v:0", "-vf", &filter, "-pix_fmt", "rgb24", "-f", "rawvideo",
        ];
        let Some((decoder, video)) = decode(&self.path, at, &args, w * h * 3, VIDEO_AHEAD, ctx)
        else {
            self.failed = true;
            self.playing = false;
            return;
        };
        let mut audio_decoder = None;
        if let Some(a) = audio.as_ref().filter(|_| self.playing) {
            let (rate, channels) = (a.rate.to_string(), a.channels.to_string());
            let args = [
                "-map", "0:a:0", "-ar", &rate, "-ac", &channels, "-f", "f32le",
            ];
            let block = (a.rate as usize / 50) * a.channels as usize * 4;
            if let Some((d, rx)) = decode(&self.path, at, &args, block, AUDIO_AHEAD, ctx) {
                *a.source.lock().unwrap() = Some(Source {
                    rx,
                    block: Vec::new(),
                    pos: 0,
                });
                audio_decoder = Some(d);
            }
        }
        self.session = Some(Session {
            video,
            _video: decoder,
            _audio: audio_decoder,
            start: at,
            taken: 0,
            next: None,
            shown: false,
            ended: false,
        });
    }

    /// Ends the ffmpeg processes and lets go of the file.
    pub fn stop(&mut self, audio: &Option<AudioOut>) {
        if let Some(a) = audio {
            a.set_playing(false);
            *a.source.lock().unwrap() = None;
        }
        self.clock = None;
        self.pending = None;
        self.session = None;
    }

    /// Advances to the current time. Call once per UI frame.
    pub fn update(&mut self, ctx: &egui::Context, audio: &Option<AudioOut>) {
        let now = self.position();
        let Some(s) = &mut self.session else { return };
        let mut frame = None;
        loop {
            if s.next.is_none() {
                match s.video.try_recv() {
                    Ok(f) => s.next = Some(f),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        s.ended = true;
                        break;
                    }
                }
            }
            // The first frame shows as soon as it is there, also while paused.
            let due =
                !s.shown || (self.clock.is_some() && s.start + s.taken as f64 / self.fps <= now);
            if !due {
                break;
            }
            frame = s.next.take();
            s.taken += 1;
            s.shown = true;
        }
        let (shown, ended) = (s.shown, s.ended);
        if let Some(rgb) = frame {
            let image = ColorImage::from_rgb(self.size, &rgb);
            match &mut self.texture {
                Some(t) => t.set(image, TextureOptions::LINEAR),
                None => {
                    self.texture = Some(ctx.load_texture("player", image, TextureOptions::LINEAR))
                }
            }
        }
        if ended && !shown && self.texture.is_none() {
            self.failed = true;
            self.pause(audio);
            return;
        }
        if shown || ended {
            if let Some(to) = self.pending.take() {
                self.start(to, ctx, audio);
                return;
            }
        }
        if !self.playing {
            return;
        }
        if self.clock.is_none() && (shown || ended) && audio.as_ref().is_none_or(AudioOut::ready) {
            // Sound and picture leave together, once both have something to give.
            self.clock = Some((Instant::now(), self.position));
            if let Some(a) = audio {
                a.set_playing(true);
            }
        }
        if self.position() >= self.duration {
            self.pause(audio);
            return;
        }
        if self.clock.is_some() {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::tests::sample;
    use std::time::Duration;

    fn run_until(p: &mut Player, ctx: &egui::Context, done: impl Fn(&Player) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(p) {
            assert!(Instant::now() < deadline, "player got stuck");
            p.update(ctx, &None);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn plays_to_the_end_after_a_seek() {
        let Some(s) = sample("play", false) else {
            return;
        };
        let ctx = egui::Context::default();
        let mut p = Player::new(s.clip.clone(), 6.0, 30.0, 0.0);
        p.seek(5.0, &ctx, &None);
        p.seek(5.2, &ctx, &None); // while the first is still decoding: queued, not lost
        run_until(&mut p, &ctx, |p| {
            p.pending.is_none() && p.session.as_ref().is_some_and(|s| s.shown)
        });
        assert!(!p.playing);
        assert_eq!(p.position(), 5.2);
        p.playing = true;
        let began = Instant::now();
        run_until(&mut p, &ctx, |p| !p.playing);
        assert_eq!(p.position(), 6.0);
        let took = began.elapsed().as_secs_f64();
        assert!((0.7..2.0).contains(&took), "took {took}");
    }

    #[test]
    fn corrupted_start_still_reaches_the_clean_part() {
        let Some(s) = sample("play-bad", true) else {
            return;
        };
        let ctx = egui::Context::default();
        let mut p = Player::new(s.clip.clone(), 6.0, 30.0, 0.0);
        p.seek(0.0, &ctx, &None);
        run_until(&mut p, &ctx, |p| {
            p.session.as_ref().is_some_and(|s| s.shown)
        });
        assert!(!p.failed);
    }

    #[test]
    fn unreadable_file_fails_instead_of_hanging() {
        let ctx = egui::Context::default();
        let mut p = Player::new("/nonexistent.mp4".into(), 6.0, 30.0, 0.0);
        p.seek(1.0, &ctx, &None);
        run_until(&mut p, &ctx, |p| p.failed);
    }
}
