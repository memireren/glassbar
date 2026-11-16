//! A live picture of what is on screen behind the dock.
//!
//! This is what makes the glass real: instead of only showing the
//! wallpaper, the dock shows (bent and blurred by the UI's shader) whatever
//! window happens to be underneath it.
//!
//! Windows' own screen-capture service (Windows.Graphics.Capture) hands us
//! a frame of the primary monitor whenever something on screen changes, and
//! nothing at all while the screen is still. From each frame we keep a
//! shrunken copy of the band of screen that the dock window covers. The UI
//! asks for the part of that band it currently needs (the dock, plus a
//! menu when one is open) and gets it immediately, even if the screen has
//! not changed since.
//!
//! The dock window itself is excluded from capture (see
//! `dock::set_capture_exclusion`); otherwise the glass would photograph
//! itself and feed back. The side effect: while live glass is on, the dock
//! does not appear in screenshots or screen recordings.

use std::sync::atomic::{AtomicBool, Ordering};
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

/// At most this many frames per second are looked at.
const MIN_FRAME_GAP: Duration = Duration::from_millis(33);

/// The band of the monitor that the dock window covers.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Band {
    /// Monitor pixels: left, top, right, bottom.
    pub px: [u32; 4],
    /// Monitor pixels per CSS pixel.
    pub scale: f32,
    /// Shrink factor: each kept pixel averages `factor` x `factor` screen
    /// pixels. The glass blurs anyway, and small pictures are cheap.
    pub factor: u32,
}

#[derive(Default)]
struct Store {
    band: Option<Band>,
    /// The part of the window the UI wants: x, y, w, h in CSS px.
    target: Option<[f32; 4]>,
    /// Shrunken copy of the band (BGRA, top row first) and the geometry it
    /// was taken with.
    low: Vec<u8>,
    low_w: usize,
    low_h: usize,
    low_band: Option<Band>,
    sent_hash: u64,
    seq: u32,
}

#[derive(Default)]
struct Latest {
    seq: u32,
    width: u16,
    height: u16,
    /// The area the pixels cover in the dock window: x, y, w, h (CSS px).
    css: [f32; 4],
    pixels: Vec<u8>,
}

struct State {
    store: Mutex<Store>,
    latest: Mutex<Latest>,
    /// Tells the UI a new picture (with this sequence number) is ready.
    notify: Box<dyn Fn(u32) + Send + Sync>,
    control: Mutex<Option<CaptureControl<Handler, AnyError>>>,
    warned: AtomicBool,
}

static STATE: OnceLock<State> = OnceLock::new();

pub fn init(notify: impl Fn(u32) + Send + Sync + 'static) {
    let _ = STATE.set(State {
        store: Mutex::new(Store::default()),
        latest: Mutex::new(Latest::default()),
        notify: Box::new(notify),
        control: Mutex::new(None),
        warned: AtomicBool::new(false),
    });
}

/// Called whenever the dock window is (re)positioned.
pub fn set_band(band: Band) {
    if let Some(state) = STATE.get() {
        state.store.lock().unwrap().band = Some(band);
    }
}

/// The UI's current wish: which part of the window it needs a picture of.
pub fn set_target(target: Option<[f32; 4]>) {
    let Some(state) = STATE.get() else { return };
    let seq = {
        let mut store = state.store.lock().unwrap();
        store.target = target;
        publish(state, &mut store)
    };
    if let Some(seq) = seq {
        (state.notify)(seq);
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

/// Starts capturing the primary monitor. Fails on Windows versions that
/// cannot capture without drawing a yellow border around the screen.
pub fn start() -> Result<(), String> {
    let Some(state) = STATE.get() else { return Err("backdrop not initialised".into()) };
    let mut control = state.control.lock().unwrap();
    if control.is_some() {
        return Ok(());
    }
    let monitor = Monitor::primary().map_err(|e| format!("no primary monitor: {e:?}"))?;
    let settings = Settings::new(
        monitor,
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        (),
    );
    let started = Handler::start_free_threaded(settings).map_err(|e| format!("{e:?}"))?;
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
    let mut store = state.store.lock().unwrap();
    store.low.clear();
    store.sent_hash = 0;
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

/// Cuts the wanted part out of the stored band. Returns the new sequence
/// number if that part differs from what the UI was last told about.
fn publish(state: &State, store: &mut Store) -> Option<u32> {
    let (target, band) = (store.target?, store.low_band?);
    if store.low.is_empty() || store.low_w == 0 || store.low_h == 0 {
        return None;
    }
    // One kept pixel covers this many CSS pixels.
    let step = band.factor as f32 / band.scale;
    let clamp = |v: f32, max: usize| (v.max(0.0) as usize).min(max);
    let x0 = clamp((target[0] / step).floor(), store.low_w);
    let y0 = clamp((target[1] / step).floor(), store.low_h);
    let x1 = clamp(((target[0] + target[2]) / step).ceil(), store.low_w);
    let y1 = clamp(((target[1] + target[3]) / step).ceil(), store.low_h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (w, h) = (x1 - x0, y1 - y0);
    if w > u16::MAX as usize || h > u16::MAX as usize {
        return None;
    }

    let mut pixels = Vec::with_capacity(w * h * 4);
    for y in y0..y1 {
        let row = (y * store.low_w + x0) * 4;
        pixels.extend_from_slice(&store.low[row..row + w * 4]);
    }

    // FNV-1a over the pixels and their placement: the screen may have
    // changed somewhere else in the band, which the UI need not hear about.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |v: u64| {
        hash ^= v;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix((x0 as u64) << 32 | y0 as u64);
    mix((w as u64) << 32 | h as u64);
    for chunk in pixels.chunks_exact(8) {
        mix(u64::from_le_bytes(chunk.try_into().unwrap()));
    }
    if hash == store.sent_hash {
        return None;
    }
    store.sent_hash = hash;
    store.seq = store.seq.wrapping_add(1).max(1);

    let mut latest = state.latest.lock().unwrap();
    latest.seq = store.seq;
    latest.width = w as u16;
    latest.height = h as u16;
    latest.css = [x0 as f32 * step, y0 as f32 * step, w as f32 * step, h as f32 * step];
    latest.pixels = pixels;
    Some(store.seq)
}

struct Handler {
    last_frame: Instant,
    scratch: Vec<u8>,
    // For the occasional log line about how much work this is.
    frames: u32,
    busy: Duration,
    report_at: Instant,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = ();
    type Error = AnyError;

    fn new(_ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Handler {
            last_frame: Instant::now() - MIN_FRAME_GAP,
            scratch: Vec::new(),
            frames: 0,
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
        if self.last_frame.elapsed() < MIN_FRAME_GAP {
            return Ok(());
        }
        let Some(band) = state.store.lock().unwrap().band else { return Ok(()) };
        let started = Instant::now();
        self.last_frame = started;

        let f = band.factor.max(1) as usize;
        let (fw, fh) = (frame.width(), frame.height());
        let (x0, y0) = (band.px[0].min(fw), band.px[1].min(fh));
        let (x1, y1) = (band.px[2].min(fw), band.px[3].min(fh));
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

        // Shrink by averaging factor x factor blocks.
        let (ow, oh) = (w / f, h / f);
        // The last row may stop at the last pixel instead of the full pitch.
        if ow == 0 || oh == 0 || raw.len() < (oh * f - 1) * pitch + ow * f * 4 {
            return Ok(());
        }
        let out = &mut self.scratch;
        out.clear();
        out.resize(ow * oh * 4, 255);
        let area = (f * f) as u32;
        for oy in 0..oh {
            for ox in 0..ow {
                let (mut b, mut g, mut r) = (0u32, 0u32, 0u32);
                for dy in 0..f {
                    let row = (oy * f + dy) * pitch + ox * f * 4;
                    for dx in 0..f {
                        let i = row + dx * 4;
                        b += raw[i] as u32;
                        g += raw[i + 1] as u32;
                        r += raw[i + 2] as u32;
                    }
                }
                let o = (oy * ow + ox) * 4;
                out[o] = (b / area) as u8;
                out[o + 1] = (g / area) as u8;
                out[o + 2] = (r / area) as u8;
            }
        }

        let seq = {
            let mut store = state.store.lock().unwrap();
            std::mem::swap(&mut store.low, &mut self.scratch);
            store.low_w = ow;
            store.low_h = oh;
            store.low_band = Some(Band {
                px: [x0, y0, x1, y1],
                ..band
            });
            publish(state, &mut store)
        };
        if let Some(seq) = seq {
            (state.notify)(seq);
        }

        self.frames += 1;
        self.busy += started.elapsed();
        if started >= self.report_at {
            util::log(format!(
                "backdrop: {} frames in the last minute, {:.1} ms each ({}x{} kept)",
                self.frames,
                self.busy.as_secs_f64() * 1000.0 / self.frames.max(1) as f64,
                ow,
                oh
            ));
            self.frames = 0;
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
