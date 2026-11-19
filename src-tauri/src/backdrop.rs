//! A live picture of what is on screen behind the dock.
//!
//! This is what makes the glass real: instead of only showing the
//! wallpaper, the dock shows (bent and blurred by the UI's shader) whatever
//! window happens to be underneath it.
//!
//! Windows' own screen-capture service (Windows.Graphics.Capture) hands us
//! a frame of the primary monitor whenever something on screen changes, and
//! nothing at all while the screen is still. From each frame we read back
//! only the small rectangle the UI asked for (the dock, plus a menu when
//! one is open), shrink it, and tell the UI if it differs from last time.
//!
//! Keeping this cheap matters more than keeping it sharp, since the glass
//! blurs the picture anyway:
//!   - only the wanted rectangle is copied off the graphics card,
//!   - each kept pixel is made from four samples rather than every pixel,
//!   - Windows is asked to send frames no faster than we use them,
//!   - an unchanged picture is never sent to the UI.
//!
//! The dock window itself is excluded from capture (see
//! `dock::set_capture_exclusion`); otherwise the glass would photograph
//! itself and feed back. The side effect: while live glass is on, the dock
//! does not appear in screenshots or screen recordings.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

use crate::util;

type AnyError = Box<dyn std::error::Error + Send + Sync>;

/// Where the dock window sits on the monitor.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Band {
    /// Monitor pixels: left, top, right, bottom of the dock window.
    pub px: [u32; 4],
    /// Monitor pixels per CSS pixel.
    pub scale: f32,
    /// The monitor the dock is on (an HMONITOR).
    pub monitor: isize,
}

#[derive(Default)]
struct Store {
    band: Option<Band>,
    /// The part of the window the UI wants: x, y, w, h in CSS px.
    target: Option<[f32; 4]>,
}

#[derive(Default)]
struct Latest {
    seq: u32,
    width: u16,
    height: u16,
    /// The area the pixels cover in the dock window: x, y, w, h (CSS px).
    css: [f32; 4],
    /// BGRA, top row first.
    pixels: Vec<u8>,
}

struct State {
    store: Mutex<Store>,
    latest: Mutex<Latest>,
    /// Tells the UI a new picture (with this sequence number) is ready.
    notify: Box<dyn Fn(u32) + Send + Sync>,
    control: Mutex<Option<CaptureControl<Handler, AnyError>>>,
    warned: AtomicBool,
    /// Milliseconds between pictures, and CSS-pixel size of one kept pixel
    /// times ten (so 30 = each kept pixel covers 3 x 3 CSS pixels).
    interval_ms: AtomicU32,
    coarseness_x10: AtomicU32,
    /// Number of the last picture sent. Lives here, not in the capture
    /// handler, so numbering continues across capture restarts and the UI
    /// never mistakes a new picture for one it already has.
    seq: AtomicU32,
}

static STATE: OnceLock<State> = OnceLock::new();

/// Frames are ignored until this moment (milliseconds since the first
/// call). Used while the dock is temporarily visible to screen capture,
/// so that the glass never takes a picture of the dock itself.
static PAUSED_UNTIL: AtomicU64 = AtomicU64::new(0);
static CLOCK: OnceLock<Instant> = OnceLock::new();

fn clock_ms() -> u64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Stops looking at frames until `resume_in` is called.
pub fn pause() {
    PAUSED_UNTIL.store(u64::MAX, Ordering::SeqCst);
}

/// Starts looking at frames again after `delay_ms`.
pub fn resume_in(delay_ms: u64) {
    PAUSED_UNTIL.store(clock_ms() + delay_ms, Ordering::SeqCst);
}

pub fn init(notify: impl Fn(u32) + Send + Sync + 'static) {
    let _ = STATE.set(State {
        store: Mutex::new(Store::default()),
        latest: Mutex::new(Latest::default()),
        notify: Box::new(notify),
        control: Mutex::new(None),
        warned: AtomicBool::new(false),
        interval_ms: AtomicU32::new(40),
        coarseness_x10: AtomicU32::new(30),
        seq: AtomicU32::new(0),
    });
}

/// "low", "balanced" (default) or "high": trades smoothness and sharpness
/// of the glass for processor time. Takes effect on the next `start`.
pub fn set_quality(name: &str) {
    let Some(state) = STATE.get() else { return };
    let (interval, coarse) = match name {
        "low" => (66, 40),
        "high" => (33, 20),
        _ => (40, 30),
    };
    state.interval_ms.store(interval, Ordering::SeqCst);
    state.coarseness_x10.store(coarse, Ordering::SeqCst);
}

/// Called whenever the dock window is (re)positioned.
/// Returns true if the dock moved to another monitor while capture is
/// running; the caller should then stop the capture so it restarts there.
pub fn set_band(band: Band) -> bool {
    let Some(state) = STATE.get() else { return false };
    let moved = {
        let mut store = state.store.lock().unwrap();
        let moved = store.band.map(|b| b.monitor != band.monitor).unwrap_or(false);
        store.band = Some(band);
        moved
    };
    moved && is_running()
}

/// The UI's current wish: which part of the window it needs a picture of.
pub fn set_target(target: Option<[f32; 4]>) {
    if let Some(state) = STATE.get() {
        state.store.lock().unwrap().target = target;
    }
}

pub fn is_running() -> bool {
    STATE
        .get()
        .map(|s| s.control.lock().unwrap().is_some())
        .unwrap_or(false)
}

/// True if capture was started but its thread has ended on its own (the
/// session failed). `stop()` then reports why.
pub fn has_died() -> bool {
    STATE
        .get()
        .and_then(|s| s.control.lock().unwrap().as_ref().map(|c| c.is_finished()))
        .unwrap_or(false)
}

fn settings(pace: MinimumUpdateIntervalSettings) -> Result<Settings<(), Monitor>, String> {
    // The monitor the dock is on, or the primary one before that is known.
    let wanted = STATE
        .get()
        .and_then(|s| s.store.lock().unwrap().band)
        .map(|b| b.monitor)
        .unwrap_or(0);
    let monitor = if wanted != 0 {
        Monitor::from_raw_hmonitor(wanted as *mut std::ffi::c_void)
    } else {
        Monitor::primary().map_err(|e| format!("no primary monitor: {e:?}"))?
    };
    Ok(Settings::new(
        monitor,
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        pace,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        (),
    ))
}

/// Starts capturing the primary monitor. Fails on Windows versions that
/// cannot capture without drawing a yellow border around the screen.
pub fn start() -> Result<(), String> {
    let Some(state) = STATE.get() else { return Err("backdrop not initialised".into()) };
    let mut control = state.control.lock().unwrap();
    if control.is_some() {
        return Ok(());
    }
    let interval = Duration::from_millis(state.interval_ms.load(Ordering::SeqCst) as u64);

    // Newer Windows 11 builds can pace the frames themselves, which saves
    // the system work on every frame we would have thrown away. Older ones
    // refuse the request; then we take every frame and skip the extras.
    let paced = Handler::start_free_threaded(settings(MinimumUpdateIntervalSettings::Custom(interval))?);
    let started = match paced {
        Ok(c) => c,
        Err(first) => {
            util::log(format!("backdrop: paced capture refused ({first:?}), using unpaced"));
            Handler::start_free_threaded(settings(MinimumUpdateIntervalSettings::Default)?)
                .map_err(|e| format!("{e:?}"))?
        }
    };
    *control = Some(started);
    Ok(())
}

pub fn stop() {
    let Some(state) = STATE.get() else { return };
    let taken = state.control.lock().unwrap().take();
    if let Some(control) = taken {
        if let Err(e) = control.stop() {
            util::log(format!("backdrop: stop reported {e:?}"));
        }
    }
    // Do not leave a stale picture for the next start.
    state.latest.lock().unwrap().pixels.clear();
}

/// The newest picture as bytes for the UI, or empty if the UI already has
/// it.
///
/// Layout (little-endian): u32 sequence, u16 width, u16 height, four f32
/// (x, y, w, h of the covered area in CSS px), then width*height*4 BGRA.
pub fn latest_frame(after: u32) -> Vec<u8> {
    let Some(state) = STATE.get() else { return Vec::new() };
    let latest = state.latest.lock().unwrap();
    if latest.pixels.is_empty() || latest.seq == after {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(24 + latest.pixels.len());
    out.extend_from_slice(&latest.seq.to_le_bytes());
    out.extend_from_slice(&latest.width.to_le_bytes());
    out.extend_from_slice(&latest.height.to_le_bytes());
    for v in latest.css {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&latest.pixels);
    out
}

struct Handler {
    last_frame: Instant,
    last_hash: u64,
    first: bool,
    scratch: Vec<u8>,
    // For the occasional log line about how much work this is.
    frames: u32,
    sent: u32,
    busy: Duration,
    report_at: Instant,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = ();
    type Error = AnyError;

    fn new(_ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Handler {
            last_frame: Instant::now(),
            last_hash: 0,
            first: true,
            scratch: Vec::new(),
            frames: 0,
            sent: 0,
            busy: Duration::ZERO,
            report_at: Instant::now() + Duration::from_secs(60),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        // Errors are logged, never returned: returning one would end the
        // capture for good.
        let Some(state) = STATE.get() else { return Ok(()) };
        if clock_ms() < PAUSED_UNTIL.load(Ordering::SeqCst) {
            return Ok(());
        }
        let gap = Duration::from_millis(state.interval_ms.load(Ordering::SeqCst) as u64);
        // The very first frame is always taken; later ones are spaced out.
        if !self.first && self.last_frame.elapsed() + Duration::from_millis(4) < gap {
            return Ok(());
        }
        let (band, target) = {
            let store = state.store.lock().unwrap();
            match (store.band, store.target) {
                (Some(b), Some(t)) => (b, t),
                _ => return Ok(()),
            }
        };
        let started = Instant::now();
        self.last_frame = started;
        self.first = false;

        // The wanted rectangle in monitor pixels, kept inside the frame.
        let scale = band.scale.max(0.25);
        let (fw, fh) = (frame.width(), frame.height());
        let to_px = |css: f32, origin: u32, max: u32| -> u32 {
            ((origin as f32 + css * scale).max(0.0) as u32).min(max)
        };
        let x0 = to_px(target[0], band.px[0], fw);
        let y0 = to_px(target[1], band.px[1], fh);
        let x1 = to_px(target[0] + target[2], band.px[0], fw).min(band.px[2]);
        let y1 = to_px(target[1] + target[3], band.px[1], fh).min(band.px[3]);

        // One kept pixel covers `f` x `f` monitor pixels.
        let coarse = state.coarseness_x10.load(Ordering::SeqCst) as f32 / 10.0;
        let f = ((coarse * scale).round() as usize).max(1);
        if (x1 as usize) < x0 as usize + f || (y1 as usize) < y0 as usize + f {
            return Ok(());
        }

        let mut buffer = match frame.buffer_crop(x0, y0, x1, y1) {
            Ok(b) => b,
            Err(e) => {
                if !state.warned.swap(true, Ordering::SeqCst) {
                    util::log(format!("backdrop: could not read a frame: {e:?}"));
                }
                return Ok(());
            }
        };
        let (w, h) = (buffer.width() as usize, buffer.height() as usize);
        let pitch = buffer.row_pitch() as usize;
        let raw: &[u8] = buffer.as_raw_buffer();

        let (ow, oh) = (w / f, h / f);
        // The last row may stop at the last pixel instead of the full pitch.
        if ow == 0
            || oh == 0
            || ow > u16::MAX as usize
            || oh > u16::MAX as usize
            || raw.len() < (oh * f - 1) * pitch + ow * f * 4
        {
            return Ok(());
        }

        // Shrink. Four samples per kept pixel, spread over its block, are
        // plenty for something that gets blurred, and far cheaper than
        // averaging every pixel.
        let (a, b) = (f / 4, (f * 3) / 4);
        let taps: [(usize, usize); 4] = [(a, a), (b, a), (a, b), (b, b)];
        let out = &mut self.scratch;
        out.clear();
        out.resize(ow * oh * 4, 255);
        for oy in 0..oh {
            for ox in 0..ow {
                let (mut bl, mut gr, mut rd) = (0u32, 0u32, 0u32);
                for (dx, dy) in taps {
                    let i = (oy * f + dy) * pitch + (ox * f + dx) * 4;
                    bl += raw[i] as u32;
                    gr += raw[i + 1] as u32;
                    rd += raw[i + 2] as u32;
                }
                let o = (oy * ow + ox) * 4;
                out[o] = (bl / 4) as u8;
                out[o + 1] = (gr / 4) as u8;
                out[o + 2] = (rd / 4) as u8;
            }
        }

        // FNV-1a over the pixels and their placement: the screen may have
        // changed somewhere else, which the UI need not hear about.
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |v: u64| {
            hash ^= v;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        };
        mix((x0 as u64) << 32 | y0 as u64);
        mix((ow as u64) << 32 | oh as u64);
        for chunk in out.chunks_exact(8) {
            mix(u64::from_le_bytes(chunk.try_into().unwrap()));
        }

        self.frames += 1;
        if hash != self.last_hash {
            self.last_hash = hash;
            let seq = state.seq.load(Ordering::SeqCst).wrapping_add(1).max(1);
            state.seq.store(seq, Ordering::SeqCst);
            self.sent += 1;
            {
                let mut latest = state.latest.lock().unwrap();
                latest.seq = seq;
                latest.width = ow as u16;
                latest.height = oh as u16;
                latest.css = [
                    (x0 - band.px[0].min(x0)) as f32 / scale,
                    (y0 - band.px[1].min(y0)) as f32 / scale,
                    (ow * f) as f32 / scale,
                    (oh * f) as f32 / scale,
                ];
                // Swap rather than copy: the old buffer becomes scratch.
                std::mem::swap(&mut latest.pixels, &mut self.scratch);
            }
            (state.notify)(seq);
        }

        self.busy += started.elapsed();
        if started >= self.report_at {
            util::log(format!(
                "backdrop: last minute: {} frames read ({:.2} ms each), {} sent to the UI, {}x{} px kept",
                self.frames,
                self.busy.as_secs_f64() * 1000.0 / self.frames.max(1) as f64,
                self.sent,
                ow,
                oh
            ));
            self.frames = 0;
            self.sent = 0;
            self.busy = Duration::ZERO;
            self.report_at = started + Duration::from_secs(60);
        }
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        util::log("backdrop: capture session closed");
        Ok(())
    }
}
