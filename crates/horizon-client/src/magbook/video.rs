//! Mag Book v2 `MBV2` binary video bundle parser & smooth off-thread prefetch player.
//!
//! Ported from `MediaBookPlayerScreen.java` in `OnekkYt/mag-book` v2.0.2–v2.1.1.
//!
//! Binary layout (big-endian):
//! - 4 bytes magic `"MBV2"`
//! - `i32` fps (clamped 1..=60)
//! - `i32` width (16..=1920)
//! - `i32` height (16..=1080)
//! - `i32` frame_count (1..=12000)
//! - Repeated `frame_count` times: `i32 jpeg_len` (1..=4 MiB) + `jpeg_len` JPEG bytes

use image::{GenericImageView, imageops::FilterType};
use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub const MBV_MAGIC: &[u8; 4] = b"MBV2";
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
const PREFETCH_AHEAD: usize = 16;

#[derive(Clone, Debug)]
pub struct MbvBundle {
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub frames: Vec<Vec<u8>>,
}

impl MbvBundle {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 20 {
            return Err("Video bundle too small".to_owned());
        }
        if &bytes[0..4] != MBV_MAGIC {
            return Err("Invalid video bundle magic (expected MBV2)".to_owned());
        }
        let read_i32 = |off: usize| -> Result<i32, String> {
            let slice: [u8; 4] = bytes
                .get(off..off + 4)
                .ok_or_else(|| "Unexpected EOF in MBV2 header".to_owned())?
                .try_into()
                .map_err(|_| "Header read error".to_owned())?;
            Ok(i32::from_be_bytes(slice))
        };

        let fps = read_i32(4)?.clamp(1, 60) as u32;
        let width = read_i32(8)?.clamp(16, 1920) as u32;
        let height = read_i32(12)?.clamp(16, 1080) as u32;
        let count = read_i32(16)?;
        if !(1..=12_000).contains(&count) {
            return Err(format!("Invalid MBV2 frame count: {count}"));
        }

        let mut frames = Vec::with_capacity(count as usize);
        let mut off = 20usize;
        for idx in 0..count as usize {
            if off + 4 > bytes.len() {
                return Err(format!("Truncated MBV2 frame {idx} length"));
            }
            let len = read_i32(off)?;
            off += 4;
            if len <= 0 || (len as usize) > MAX_FRAME_BYTES {
                return Err(format!("Corrupt MBV2 frame {idx} length: {len}"));
            }
            let end = off + len as usize;
            if end > bytes.len() {
                return Err(format!("Truncated MBV2 frame {idx} payload"));
            }
            frames.push(bytes[off..end].to_vec());
            off = end;
        }

        Ok(Self {
            fps,
            width,
            height,
            frames,
        })
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("Failed reading video bundle: {e}"))?;
        Self::parse(&bytes)
    }

    pub fn duration_secs(&self) -> f64 {
        self.frames.len() as f64 / self.fps.max(1) as f64
    }
}

pub fn decode_jpeg_rgba(jpeg_bytes: &[u8], max_w: u32, max_h: u32) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::load_from_memory(jpeg_bytes).ok()?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || max_w == 0 || max_h == 0 {
        return None;
    }
    let rgba = if w <= max_w && h <= max_h {
        img.to_rgba8()
    } else {
        let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
        let nw = ((w as f64 * scale).round() as u32).clamp(1, max_w);
        let nh = ((h as f64 * scale).round() as u32).clamp(1, max_h);
        image::imageops::resize(&img.to_rgba8(), nw, nh, FilterType::Triangle)
    };
    let (rw, rh) = rgba.dimensions();
    Some((rw, rh, rgba.into_raw()))
}

#[derive(Clone)]
pub struct DecodedVideoFrame {
    pub frame_index: usize,
    pub revision: u64,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

struct SharedDecoder {
    bundle: MbvBundle,
    max_w: u32,
    max_h: u32,
    target_frame: AtomicUsize,
    looping: AtomicBool,
    closed: AtomicBool,
    cache: Mutex<HashMap<usize, (u32, u32, Vec<u8>)>>,
    wake: (Mutex<bool>, Condvar),
}

impl SharedDecoder {
    fn notify(&self) {
        let (lock, cvar) = &self.wake;
        let mut ready = lock.lock().unwrap_or_else(|e| e.into_inner());
        *ready = true;
        cvar.notify_all();
    }
}

/// Reusable smooth MP4 (`MBV2`) video playback engine shared by Launcher & In-Game readers.
pub struct VideoPlayer {
    shared: Arc<SharedDecoder>,
    playing: bool,
    looping: bool,
    current_frame: usize,
    uploaded_frame: Option<usize>,
    play_start: Instant,
    paused_offset: Duration,
    revision: u64,
    pub last_frame: Option<DecodedVideoFrame>,
}

impl VideoPlayer {
    pub fn start(bundle: MbvBundle, max_w: u32, max_h: u32) -> Self {
        let shared = Arc::new(SharedDecoder {
            bundle,
            max_w: max_w.max(64),
            max_h: max_h.max(64),
            target_frame: AtomicUsize::new(0),
            looping: AtomicBool::new(true),
            closed: AtomicBool::new(false),
            cache: Mutex::new(HashMap::new()),
            wake: (Mutex::new(false), Condvar::new()),
        });

        let bg = Arc::clone(&shared);
        let _ = thread::Builder::new()
            .name("magbook-video-dec".to_owned())
            .spawn(move || decoder_loop(bg));

        let mut player = Self {
            shared,
            playing: true,
            looping: true,
            current_frame: 0,
            uploaded_frame: None,
            play_start: Instant::now(),
            paused_offset: Duration::ZERO,
            revision: 0,
            last_frame: None,
        };
        // Decode frame 0 immediately if tiny, otherwise let worker catch up on first tick.
        player.shared.notify();
        player.advance();
        player
    }

    pub fn fps(&self) -> u32 {
        self.shared.bundle.fps
    }

    pub fn video_dims(&self) -> (u32, u32) {
        (self.shared.bundle.width, self.shared.bundle.height)
    }

    pub fn frame_count(&self) -> usize {
        self.shared.bundle.frames.len()
    }

    pub fn current_frame(&self) -> usize {
        self.current_frame
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn is_looping(&self) -> bool {
        self.looping
    }

    pub fn progress_ratio(&self) -> f32 {
        let total = self.frame_count();
        if total <= 1 {
            1.0
        } else {
            (self.current_frame as f32 / (total - 1) as f32).clamp(0.0, 1.0)
        }
    }

    pub fn time_label(&self) -> String {
        let fps = self.fps().max(1) as usize;
        let cur_s = self.current_frame / fps;
        let tot_s = self.frame_count() / fps;
        format!(
            "{:02}:{:02} / {:02}:{:02}",
            cur_s / 60,
            cur_s % 60,
            tot_s / 60,
            tot_s % 60
        )
    }

    fn total_duration(&self) -> Duration {
        let total = self.frame_count();
        if total == 0 {
            return Duration::from_secs(1);
        }
        let ns = (total as u128 * 1_000_000_000u128) / self.fps().max(1) as u128;
        Duration::from_nanos(ns.max(100_000_000) as u64)
    }

    fn elapsed(&self) -> Duration {
        if !self.playing {
            return self.paused_offset;
        }
        self.play_start.elapsed()
    }

    pub fn toggle_play_pause(&mut self) {
        if self.frame_count() == 0 {
            return;
        }
        if self.playing {
            self.paused_offset = self.elapsed();
            self.playing = false;
        } else {
            let total = self.total_duration();
            if self.paused_offset + Duration::from_millis(50) >= total {
                self.paused_offset = Duration::ZERO;
            }
            self.playing = true;
            self.play_start = Instant::now()
                .checked_sub(self.paused_offset)
                .unwrap_or_else(Instant::now);
            self.shared.notify();
        }
    }

    pub fn toggle_loop(&mut self) {
        self.looping = !self.looping;
        self.shared.looping.store(self.looping, Ordering::Relaxed);
        self.shared.notify();
    }

    pub fn seek_ratio(&mut self, ratio: f32) {
        let total = self.frame_count();
        if total == 0 {
            return;
        }
        let target = (ratio.clamp(0.0, 1.0) * (total - 1) as f32).round() as usize;
        self.seek_frame(target);
    }

    pub fn seek_relative_secs(&mut self, delta_secs: i32) {
        let delta_frames = delta_secs as isize * self.fps().max(1) as isize;
        let next = (self.current_frame as isize + delta_frames)
            .clamp(0, self.frame_count().saturating_sub(1) as isize) as usize;
        self.seek_frame(next);
    }

    pub fn seek_frame(&mut self, target: usize) {
        let total = self.frame_count();
        if total == 0 {
            return;
        }
        let clamped = target.min(total - 1);
        self.current_frame = clamped;
        self.shared.target_frame.store(clamped, Ordering::Relaxed);
        let ns = (clamped as u128 * 1_000_000_000u128) / self.fps().max(1) as u128;
        self.paused_offset = Duration::from_nanos(ns as u64);
        self.play_start = Instant::now()
            .checked_sub(self.paused_offset)
            .unwrap_or_else(Instant::now);
        self.shared.notify();
        self.pull_frame(clamped, true);
    }

    /// Advances playback clock and pulls the current decoded frame if ready.
    /// Returns `true` if a new frame became available.
    pub fn advance(&mut self) -> bool {
        let total = self.frame_count();
        if total == 0 {
            return false;
        }
        if self.playing {
            let total_dur = self.total_duration();
            let elapsed = self.elapsed();
            if elapsed >= total_dur {
                if self.looping {
                    self.play_start = Instant::now();
                    self.paused_offset = Duration::ZERO;
                    self.current_frame = 0;
                    self.shared.target_frame.store(0, Ordering::Relaxed);
                    self.shared.notify();
                } else {
                    self.paused_offset = total_dur;
                    self.current_frame = total - 1;
                    self.playing = false;
                }
            } else {
                let target =
                    ((elapsed.as_nanos() * self.fps().max(1) as u128) / 1_000_000_000u128) as usize;
                let clamped = target.min(total - 1);
                if clamped != self.current_frame {
                    self.current_frame = clamped;
                    self.shared.target_frame.store(clamped, Ordering::Relaxed);
                    self.shared.notify();
                }
            }
        }
        if self.uploaded_frame != Some(self.current_frame) {
            return self.pull_frame(
                self.current_frame,
                !self.playing || self.uploaded_frame.is_none(),
            );
        }
        false
    }

    fn pull_frame(&mut self, idx: usize, allow_sync_decode: bool) -> bool {
        let cached = {
            let cache = self.shared.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.get(&idx).cloned()
        };
        let frame = match cached {
            Some(f) => Some(f),
            None if allow_sync_decode => self
                .shared
                .bundle
                .frames
                .get(idx)
                .and_then(|jpg| decode_jpeg_rgba(jpg, self.shared.max_w, self.shared.max_h)),
            None => {
                self.shared.notify();
                None
            }
        };
        if let Some((w, h, rgba)) = frame {
            self.revision = self.revision.wrapping_add(1);
            self.uploaded_frame = Some(idx);
            self.last_frame = Some(DecodedVideoFrame {
                frame_index: idx,
                revision: self.revision,
                w,
                h,
                rgba,
            });
            true
        } else {
            false
        }
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        self.shared.notify();
    }
}

fn decoder_loop(shared: Arc<SharedDecoder>) {
    let total = shared.bundle.frames.len();
    if total == 0 {
        return;
    }
    while !shared.closed.load(Ordering::Relaxed) {
        let cur = shared.target_frame.load(Ordering::Relaxed);
        let looping = shared.looping.load(Ordering::Relaxed);

        // Evict frames outside sliding window [cur - 2, cur + PREFETCH_AHEAD + 3]
        {
            let mut cache = shared.cache.lock().unwrap_or_else(|e| e.into_inner());
            let low = cur.saturating_sub(2);
            let high = cur + PREFETCH_AHEAD + 3;
            cache.retain(|&idx, _| {
                if looping && cur + PREFETCH_AHEAD >= total {
                    let wrap_end = (cur + PREFETCH_AHEAD) % total + 2;
                    if idx <= wrap_end {
                        return true;
                    }
                }
                idx >= low && idx <= high
            });
        }

        let mut decoded_any = false;
        for offset in 0..=PREFETCH_AHEAD {
            if shared.closed.load(Ordering::Relaxed) {
                return;
            }
            let mut target = cur + offset;
            if target >= total {
                if !looping {
                    break;
                }
                target %= total;
            }
            let live_cur = shared.target_frame.load(Ordering::Relaxed);
            if live_cur.abs_diff(cur) > PREFETCH_AHEAD {
                break;
            }
            let already = {
                let cache = shared.cache.lock().unwrap_or_else(|e| e.into_inner());
                cache.contains_key(&target)
            };
            if !already {
                if let Some(decoded) =
                    decode_jpeg_rgba(&shared.bundle.frames[target], shared.max_w, shared.max_h)
                {
                    let mut cache = shared.cache.lock().unwrap_or_else(|e| e.into_inner());
                    cache.insert(target, decoded);
                }
                decoded_any = true;
            }
        }

        if !decoded_any {
            let (lock, cvar) = &shared.wake;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let (mut guard, _) = cvar
                .wait_timeout(guard, Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner());
            *guard = false;
        }
    }
}
