//! The hover card: a small borderless window above the tray icon with the 3D weather
//! icons from assets/weather, live entrance choreography, ambient hero weather motion,
//! a 24-hour temperature + rain probability curve, and an optional single insight line.
//! Runs on its own thread with its own message loop and follows the taskbar's theme.
//! Zero timers and zero drawing run while the card is hidden.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::core::{w, Error, Result, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Default)]
pub struct Card {
    pub city: String,
    pub temp: String,
    /// Numeric current temperature used to animate the counter on open.
    pub temp_value: Option<f64>,
    /// Unit suffix for the animated counter, e.g. "°C" or "°F".
    pub temp_unit: &'static str,
    pub icon: &'static str,
    /// Single actionable line shown only when relevant; empty hides the strip.
    pub insight: String,
    /// Today and tomorrow; empty while there is no weather yet.
    pub days: Vec<Day>,
    pub footer: String,
    /// Secondary line parts; empty while there is no weather yet.
    pub wind: String,
    pub humidity: String,
    /// "UV n" by day, "Feels t°" otherwise.
    pub third: String,
    /// `weather::uv_level` when `third` shows UV, for its color.
    pub uv_level: Option<u8>,
    /// Up to 25 hourly points (Now .. +24h) for the temperature curve and rain bars.
    pub curve: Vec<CurvePoint>,
    /// Fractional progress (0.0..1.0) within the current hour for the "Now" marker.
    pub now_frac: f32,
    /// Fallback 6-hourly stations when hourly curve data is unavailable.
    pub hours: Vec<Hour>,
    /// Today's sunrise and sunset labels; empty hides the sun strip.
    pub sunrise: String,
    pub sunset: String,
    /// Fractional progress (0.0..=1.0) through today's daylight, or None at night.
    pub daylight_progress: Option<f32>,
}

#[derive(Clone)]
pub struct CurvePoint {
    pub label: String,
    pub temp: f64,
    pub rain_prob: u32,
}

#[derive(Clone)]
pub struct Hour {
    pub time: String,
    pub icon: &'static str,
    pub temp: String,
    /// "40%" when the chance is at least 20%, else empty.
    pub rain: String,
}

#[derive(Clone)]
pub struct Day {
    pub name: &'static str,
    pub icon: &'static str,
    /// The day's min and max, already in the user's unit.
    pub lo: f64,
    pub hi: f64,
    pub rain: String,
}

/// Snapshot of animation progress passed into `Paint::draw`.
#[derive(Clone, Copy)]
struct FrameState {
    /// Milliseconds since the card started opening (>= ENTRANCE_MS when settled).
    entrance_ms: f32,
    /// Elapsed seconds for continuous ambient weather icon motion.
    ambient_s: f32,
}

impl FrameState {
    fn settled(ambient_s: f32) -> Self {
        Self { entrance_ms: ENTRANCE_MS + 10.0, ambient_s }
    }
}

struct Shared {
    card: Option<Card>,
    /// Tray icon rect in physical pixels (left, top, right, bottom) while the cursor is on it.
    hover: Option<(i32, i32, i32, i32)>,
    since: Option<Instant>,
    /// Set by a click; cleared once the cursor leaves the icon.
    blocked: bool,
    dirty: bool,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    card: None,
    hover: None,
    since: None,
    blocked: false,
    dirty: false,
});
static RUNNING: AtomicBool = AtomicBool::new(false);
const DELAY: Duration = Duration::from_millis(180);
const POLL_MS: u32 = 30;
const FAST_FRAME_MS: u32 = 16;
const AMBIENT_FRAME_MS: u32 = 33;
const OPEN_MS: f32 = 130.0;
const CLOSE_MS: f32 = 80.0;
const ENTRANCE_MS: f32 = 480.0;
const RISE_DIP: f32 = 6.0;
const DARK_BG: [u8; 3] = [32, 32, 32];
const LIGHT_BG: [u8; 3] = [249, 249, 249];

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

#[allow(unexpected_cfgs)]
#[cfg(any(debug_assertions, hoversky_isolated))]
pub fn force_visible_for_bench(show_card: bool) {
    let mut s = shared();
    if show_card {
        s.hover = Some((100, 100, 124, 124));
        s.since = Some(Instant::now() - Duration::from_secs(5));
        s.blocked = false;
        s.dirty = true;
    } else {
        s.hover = None;
        s.since = None;
    }
    drop(s);
    poke();
}

/// Starts the card's thread; false if the window could not be made (the caller keeps the tooltip).
pub fn start() -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Err(e) = run(&tx) {
            let _ = tx.send(false);
            eprintln!("popup: {e}");
        }
    });
    let ok = rx.recv_timeout(Duration::from_secs(3)).unwrap_or(false);
    RUNNING.store(ok, Ordering::SeqCst);
    ok
}

/// True once the card window is up; until then the plain tooltip is used.
pub fn running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

pub fn update(card: Card) {
    let mut s = shared();
    s.card = Some(card);
    s.dirty = true;
    drop(s);
    poke();
}

pub fn hover(rect: &tray_icon::Rect) {
    let (x, y) = (rect.position.x.round() as i32, rect.position.y.round() as i32);
    let mut s = shared();
    if s.hover.is_none() {
        s.since = Some(Instant::now());
    }
    s.hover = Some((x, y, x + rect.size.width as i32, y + rect.size.height as i32));
    drop(s);
    poke();
}

/// A click hides the card until the cursor leaves the icon and comes back.
pub fn dismiss() {
    let mut s = shared();
    if s.hover.is_some() {
        s.blocked = true;
    }
    drop(s);
    poke();
}

macro_rules! icons {
    ($($name:literal),*) => {
        fn icon_png(name: &str, light: bool) -> &'static [u8] {
            match (name, light) {
                $(($name, false) => include_bytes!(concat!("../assets/weather/", $name, "-dark.png")),
                  ($name, true) => include_bytes!(concat!("../assets/weather/", $name, "-light.png")),)*
                (_, false) => include_bytes!("../assets/weather/cloudy-dark.png"),
                (_, true) => include_bytes!("../assets/weather/cloudy-light.png"),
            }
        }
    };
}
icons!("sun", "moon", "partly", "cloudy", "rain", "heavy-rain", "thunder", "snow", "fog", "wind");

/// Decodes one embedded PNG at its final pixel size; HighQualityCubic keeps the 3D icons sharp when shrunk.
fn decode(wic: &IWICImagingFactory, png: &'static [u8], px: u32) -> Result<IWICBitmap> {
    unsafe {
        let stream = wic.CreateStream()?;
        stream.InitializeFromMemory(png)?;
        let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(&decoder.GetFrame(0)?, px, px, WICBitmapInterpolationModeHighQualityCubic)?;
        let converter = wic.CreateFormatConverter()?;
        converter.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut)?;
        wic.CreateBitmapFromSource(&converter, WICBitmapCacheOnLoad)
    }
}

fn taskbar_is_light() -> bool {
    crate::autostart::taskbar_is_light()
}

fn color([r, g, b]: [u8; 3], a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a }
}

/// Card-relative coordinates; the transparent margin keeps the shadow inside the surface.
fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x + MARGIN, top: y + MARGIN, right: x + MARGIN + w, bottom: y + MARGIN + h }
}

/// `windows_numerics::Vector2` has no path through `windows`, and both are `#[repr(C)]` pairs of f32.
macro_rules! point {
    ($x:expr, $y:expr) => {{
        #[allow(unused_unsafe)]
        unsafe { std::mem::transmute::<[f32; 2], _>([$x, $y]) }
    }};
}

const WIDTH: f32 = 312.0;
const MARGIN: f32 = 16.0;
const PILL_X: f32 = 172.0;
const PILL_W: f32 = 42.0;
const PILL_H: f32 = 4.0;
const PILL_MIN: f32 = 4.0;
const WM_POKE: u32 = WM_APP + 1;

/// Weather tint mixed into the rim and subtle accents so the card hints at the sky outside.
fn tint(icon: &str) -> [u8; 3] {
    match icon {
        "sun" | "partly" => [0xF2, 0xB3, 0x3D],
        "moon" => [0x8C, 0x9E, 0xFF],
        "rain" | "heavy-rain" => [0x4A, 0xA3, 0xFF],
        "thunder" => [0xB0, 0x7C, 0xFF],
        "snow" => [0xBF, 0xE3, 0xFF],
        "wind" => [0x5F, 0xD1, 0xC1],
        _ => [0x9A, 0xA4, 0xAE],
    }
}

fn uv_color(level: u8, light: bool) -> [u8; 3] {
    const DARK: [[u8; 3]; 5] = [
        [0x4C, 0xC3, 0x8A],
        [0xE3, 0xB3, 0x41],
        [0xF0, 0x88, 0x3E],
        [0xF8, 0x51, 0x49],
        [0xBC, 0x8C, 0xFF],
    ];
    const LIGHT: [[u8; 3]; 5] = [
        [0x1A, 0x7F, 0x37],
        [0x9A, 0x67, 0x00],
        [0xBC, 0x4C, 0x00],
        [0xCF, 0x22, 0x2E],
        [0x82, 0x50, 0xDF],
    ];
    if light { LIGHT[level.min(4) as usize] } else { DARK[level.min(4) as usize] }
}

fn blend(base: [u8; 3], top: [u8; 3], amount: f32) -> [u8; 3] {
    std::array::from_fn(|i| (base[i] as f32 + (top[i] as f32 - base[i] as f32) * amount).round() as u8)
}

/// Heights depend only on which blocks are present, so the surface and the card agree.
struct Metrics {
    insight_y: Option<f32>,
    chart_y: f32,
    has_curve: bool,
    has_stations: bool,
    rows: f32,
    sun_y: Option<f32>,
    footer: f32,
    card_h: f32,
}

fn metrics(card: &Card) -> Metrics {
    let has_curve = card.curve.len() >= 2;
    let has_stations = !has_curve && !card.hours.is_empty();
    let has_weather = !card.days.is_empty() || has_curve || has_stations || !card.wind.is_empty();
    if !has_weather {
        return Metrics {
            insight_y: None,
            chart_y: 0.0,
            has_curve: false,
            has_stations: false,
            rows: 0.0,
            sun_y: None,
            footer: 98.0,
            card_h: 128.0,
        };
    }
    let mut y = 96.0;
    let insight_y = if card.insight.is_empty() {
        None
    } else {
        let iy = y + 2.0;
        y += 30.0;
        Some(iy)
    };
    let chart_y = y;
    if has_curve {
        y += 102.0;
    } else if has_stations {
        y += 92.0;
    } else {
        y += 4.0;
    }
    let rows = y;
    let day_count = card.days.len().min(2) as f32;
    let has_sun = !card.sunrise.is_empty() && !card.sunset.is_empty();
    let (sun_y, footer) = if has_sun {
        let sy = rows + if day_count > 0.0 { day_count * 30.0 + 6.0 } else { 4.0 };
        (Some(sy), sy + 28.0)
    } else {
        (None, rows + if day_count > 0.0 { day_count * 30.0 + 8.0 } else { 4.0 })
    };
    Metrics {
        insight_y,
        chart_y,
        has_curve,
        has_stations,
        rows,
        sun_y,
        footer,
        card_h: footer + 30.0,
    }
}

/// Horizontal extent of a day's band inside the pill, with a 4 DIP dot for a flat range.
fn pill_range(lo: f64, hi: f64, gmin: f64, gmax: f64) -> (f32, f32) {
    if gmax - gmin < 1.0 {
        return (0.0, PILL_W);
    }
    let scale = PILL_W as f64 / (gmax - gmin);
    let clamp = |v: f64| (v * scale).clamp(0.0, PILL_W as f64) as f32;
    let (mut a, mut b) = (clamp(lo - gmin), clamp(hi - gmin));
    if b - a < PILL_MIN {
        b = (a + PILL_MIN).min(PILL_W);
        a = b - PILL_MIN;
    }
    (a, b)
}

/// Secondary line plus the UTF-16 range of its third part when UV color is needed.
fn secondary(card: &Card) -> (String, Option<(u32, u32)>) {
    let mut text = String::new();
    let mut uv = None;
    for (i, part) in [card.wind.as_str(), card.humidity.as_str(), card.third.as_str()].iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str("  \u{b7}  ");
        }
        if i == 2 {
            uv = Some((text.encode_utf16().count() as u32, part.encode_utf16().count() as u32));
        }
        text.push_str(part);
    }
    (text, uv)
}

/// Starting value for the opening temperature count-up so motion is clear without spinning wildly.
fn counter_start(target: f64) -> f64 {
    if target.abs() <= 24.0 {
        0.0
    } else {
        target - 18.0 * target.signum()
    }
}

/// Calm lightning pulse intensity (0..1) once every 4.6 seconds — never rapid flashing.
fn lightning_pulse(ambient_s: f32) -> f32 {
    const PERIOD: f32 = 4.6;
    let phase = ambient_s.rem_euclid(PERIOD);
    if phase < 0.07 {
        phase / 0.07
    } else if phase < 0.28 {
        1.0 - (phase - 0.07) / 0.21
    } else {
        0.0
    }
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);

fn poke() {
    let h = WINDOW.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as _)), WM_POKE, WPARAM(0), LPARAM(0));
        }
    }
}

/// The baked card: a 32-bit premultiplied DIB selected into a memory DC, handed to UpdateLayeredWindow.
struct Surface {
    dc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    #[cfg(any(debug_assertions, hoversky_isolated))]
    bits: *mut u8,
    size: (i32, i32),
}

impl Surface {
    fn new(w: i32, h: i32) -> Result<Surface> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(Error::from_thread());
            }
            let mut info = BITMAPINFO::default();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let dib = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e);
                }
            };
            let old = SelectObject(dc, dib.into());
            Ok(Surface {
                dc,
                dib,
                old,
                #[cfg(any(debug_assertions, hoversky_isolated))]
                bits: bits as *mut u8,
                size: (w, h),
            })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Ease-out cubic: quick off the mark, soft at the end.
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Windowed ease-out progress for a sub-animation starting at `start_ms` over `dur_ms`.
fn phase_ease(ms: f32, start_ms: f32, dur_ms: f32) -> f32 {
    if dur_ms <= 0.0 {
        return 1.0;
    }
    ease(((ms - start_ms) / dur_ms).clamp(0.0, 1.0))
}

/// The window's constant alpha for a 0..1 progress.
fn alpha(p: f32) -> u8 {
    (255.0 * p.clamp(0.0, 1.0)).round() as u8
}

fn layer_blend(alpha: u8) -> BLENDFUNCTION {
    BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    }
}

/// Windows' "Animate controls and elements inside windows" preference.
fn animations_on() -> bool {
    let mut on = BOOL(0);
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut BOOL as _), Default::default())
            .is_ok()
            && on.as_bool()
    }
}

#[derive(Clone, Copy)]
struct Anim {
    opening: bool,
    start: Instant,
    from: f32,
}

struct Ui {
    hwnd: HWND,
    d2d: ID2D1Factory,
    wic: IWICImagingFactory,
    dw: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    round_stroke: ID2D1StrokeStyle,
    city: IDWriteTextFormat,
    temp: IDWriteTextFormat,
    secondary: IDWriteTextFormat,
    insight: IDWriteTextFormat,
    hour: IDWriteTextFormat,
    hour_temp: IDWriteTextFormat,
    axis_left: IDWriteTextFormat,
    axis_center: IDWriteTextFormat,
    axis_right: IDWriteTextFormat,
    peak: IDWriteTextFormat,
    day: IDWriteTextFormat,
    day_lo: IDWriteTextFormat,
    day_hi: IDWriteTextFormat,
    day_rain: IDWriteTextFormat,
    footer: IDWriteTextFormat,
    surface: Option<Surface>,
    /// Decoded icons by (name, pixel size), valid for the theme and DPI in `icons_for`.
    icons: HashMap<(&'static str, u32), IWICBitmap>,
    icons_for: (bool, u32),
    /// Theme and DPI the surface was last drawn for.
    baked: Option<(bool, u32)>,
    /// Card currently shown on screen (used by entrance and ambient hero frames).
    live_card: Option<Card>,
    visible: bool,
    polling: bool,
    /// Active frame-timer cadence in ms (0 when stopped).
    timer_ms: u32,
    /// Final top-left of the window (surface origin) for the current show, in pixels.
    at: POINT,
    /// Rise distance in pixels for the current DPI.
    rise: i32,
    /// 0.0 hidden .. 1.0 fully shown; drives alpha (and the rise while opening).
    shown: f32,
    anim: Option<Anim>,
    /// When the card opened; drives entrance choreography and continuous hero weather motion.
    open_at: Option<Instant>,
    /// True once the entrance choreography finished and only the hero icon needs ambient ticks.
    settled: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn dc_target(d2d: &ID2D1Factory) -> Result<ID2D1DCRenderTarget> {
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        // Software: keeps RAM tiny and avoids spinning up a GPU context for a 312px tray popup.
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        ..Default::default()
    };
    unsafe { d2d.CreateDCRenderTarget(&props) }
}

impl Ui {
    fn new() -> Result<Ui> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let round_stroke = d2d.CreateStrokeStyle(&stroke_props, None)?;
            let font = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT, ellipsis: bool| -> Result<IDWriteTextFormat> {
                let f = dw.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetTextAlignment(align)?;
                if ellipsis {
                    let sign = dw.CreateEllipsisTrimmingSign(&f)?;
                    let trim = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    f.SetTrimming(&trim, Some(&sign))?;
                }
                Ok(f)
            };
            let leading = DWRITE_TEXT_ALIGNMENT_LEADING;
            let trailing = DWRITE_TEXT_ALIGNMENT_TRAILING;
            let center = DWRITE_TEXT_ALIGNMENT_CENTER;
            let (normal, semibold) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
            let city = font(13.0, normal, leading, true)?;
            let temp = font(32.0, semibold, leading, false)?;
            let secondary = font(12.5, normal, leading, true)?;
            let insight = font(12.0, semibold, leading, true)?;
            let hour = font(12.0, normal, center, false)?;
            let hour_temp = font(14.0, semibold, center, false)?;
            let axis_left = font(11.0, normal, leading, false)?;
            let axis_center = font(11.0, normal, center, false)?;
            let axis_right = font(11.0, normal, trailing, false)?;
            let peak = font(11.0, semibold, center, false)?;
            let day = font(15.0, normal, leading, false)?;
            let day_lo = font(15.0, normal, trailing, false)?;
            let day_hi = font(15.0, semibold, leading, false)?;
            let day_rain = font(12.0, normal, trailing, false)?;
            let footer = font(12.0, normal, leading, true)?;
            let rt = dc_target(&d2d)?;

            let instance = GetModuleHandleW(None)?;
            let class = w!("HoverSkyCard");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            // Ignore ERROR_CLASS_ALREADY_EXISTS so snapshot helpers in the same process can reuse the class.
            let _ = RegisterClassW(&wc);
            // Layered for per-pixel alpha; tool window has no taskbar button; never takes focus.
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("HoverSky"),
                WS_POPUP,
                0, 0, 0, 0,
                None, None, Some(instance.into()), None,
            )?;
            Ok(Ui {
                hwnd,
                d2d,
                wic,
                dw,
                rt,
                round_stroke,
                city,
                temp,
                secondary,
                insight,
                hour,
                hour_temp,
                axis_left,
                axis_center,
                axis_right,
                peak,
                day,
                day_lo,
                day_hi,
                day_rain,
                footer,
                surface: None,
                icons: HashMap::new(),
                icons_for: (false, 0),
                baked: None,
                live_card: None,
                visible: false,
                polling: false,
                timer_ms: 0,
                at: POINT::default(),
                rise: 0,
                shown: 0.0,
                anim: None,
                open_at: None,
                settled: false,
            })
        }
    }

    fn hide(&mut self) {
        if !self.visible {
            return;
        }
        if !animations_on() || self.shown <= 0.0 {
            return self.finish_close();
        }
        if self.anim.is_some_and(|a| !a.opening) {
            return;
        }
        self.anim = Some(Anim { opening: false, start: Instant::now(), from: self.shown });
        self.set_frame_timer(FAST_FRAME_MS);
    }

    /// Hides at once; stops all animation timers so the hidden card uses zero CPU.
    fn finish_close(&mut self) {
        self.shown = 0.0;
        self.anim = None;
        self.open_at = None;
        self.settled = false;
        self.set_frame_timer(0);
        self.visible = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn poll(&mut self, on: bool) {
        if std::mem::replace(&mut self.polling, on) != on {
            unsafe {
                if on {
                    SetTimer(Some(self.hwnd), 1, POLL_MS, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), 1);
                }
            }
        }
    }

    /// Sets Timer 2 to `ms` (0 kills it), avoiding redundant Win32 timer resets.
    fn set_frame_timer(&mut self, ms: u32) {
        if self.timer_ms == ms {
            return;
        }
        self.timer_ms = ms;
        unsafe {
            if ms == 0 {
                let _ = KillTimer(Some(self.hwnd), 2);
            } else {
                SetTimer(Some(self.hwnd), 2, ms, None);
            }
        }
    }

    /// Current progress, rise offset and completion for the open/close window fade.
    fn anim_state(&self) -> (f32, i32, bool) {
        let Some(a) = self.anim else {
            return (self.shown, 0, true);
        };
        let span = if a.opening { OPEN_MS * (1.0 - a.from) } else { CLOSE_MS * a.from };
        let t = if span <= 0.0 {
            1.0
        } else {
            (a.start.elapsed().as_secs_f32() * 1000.0 / span).clamp(0.0, 1.0)
        };
        let p = if a.opening { a.from + (1.0 - a.from) * ease(t) } else { a.from * (1.0 - t) };
        let offset = if a.opening { (self.rise as f32 * (1.0 - p)).round() as i32 } else { 0 };
        (p, offset, t >= 1.0)
    }

    /// Drives opening fade, entrance choreography (~480ms), and steady-state hero icon motion.
    fn frame(&mut self) {
        if !self.visible {
            self.set_frame_timer(0);
            return;
        }
        // Closing fade reuses the current surface pixels without any Direct2D redraw.
        if let Some(a) = self.anim.filter(|a| !a.opening) {
            let (p, _, done) = self.anim_state();
            self.shown = p;
            self.present(self.at, alpha(p));
            if done {
                let _ = a;
                self.finish_close();
            }
            return;
        }

        let (p, offset, fade_done) = if self.anim.is_some() {
            self.anim_state()
        } else {
            (1.0, 0, true)
        };
        self.shown = p;
        if fade_done {
            self.anim = None;
        }

        let elapsed = self.open_at.map(|t| t.elapsed().as_secs_f32()).unwrap_or(1.0);
        let entrance_ms = elapsed * 1000.0;
        let Some((light, dpi)) = self.baked else { return };
        let Some(card) = self.live_card.clone() else { return };

        if !self.settled {
            let entering = entrance_ms < ENTRANCE_MS;
            let state = FrameState {
                entrance_ms: if entering { entrance_ms } else { ENTRANCE_MS + 10.0 },
                ambient_s: elapsed,
            };
            if self.bake_frame(&card, light, dpi, state).is_ok() {
                let _ = self.upload(POINT { x: self.at.x, y: self.at.y + offset }, alpha(p));
            }
            if !entering && self.anim.is_none() {
                self.settled = true;
                self.set_frame_timer(AMBIENT_FRAME_MS);
            }
        } else {
            // Steady-state ambient motion: repaint only the 72x72 hero icon zone to keep CPU tiny.
            if self.repaint_hero_only(&card, light, dpi, elapsed).is_ok() {
                let _ = self.upload(self.at, 255);
            }
        }
    }

    fn tick(&mut self) {
        let mut s = shared();
        let Some(r) = s.hover else {
            drop(s);
            self.poll(false);
            return self.hide();
        };
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        #[allow(unexpected_cfgs)]
        let bench_pinned = cfg!(any(debug_assertions, hoversky_isolated))
            && std::env::var("HOVERSKY_BENCH_MODE").as_deref() == Ok("visible");
        if !bench_pinned && (p.x < r.0 - 1 || p.x > r.2 + 1 || p.y < r.1 - 1 || p.y > r.3 + 1) {
            (s.hover, s.since, s.blocked) = (None, None, false);
            drop(s);
            self.poll(false);
            return self.hide();
        }
        self.poll(true);
        if s.blocked {
            drop(s);
            return self.hide();
        }
        // Returning while the card fades out revives it at once.
        let closing = self.anim.is_some_and(|a| !a.opening);
        if !closing && s.since.map_or(true, |t| t.elapsed() < DELAY) {
            return;
        }
        let dirty = std::mem::take(&mut s.dirty);
        let card = s.card.clone();
        drop(s);
        let reopening = !self.visible || closing;
        if let Some(card) = card.filter(|_| dirty || reopening) {
            if let Err(e) = self.show(&card, r, dirty) {
                // Give the tray its tooltip back rather than showing a broken card.
                eprintln!("popup: {e}");
                RUNNING.store(false, Ordering::SeqCst);
                self.hide();
            }
        }
    }

    /// Cached icon for the current theme and DPI, decoded on first use.
    fn icon(&mut self, name: &'static str, light: bool, px: u32) -> Result<IWICBitmap> {
        if let Some(b) = self.icons.get(&(name, px)) {
            return Ok(b.clone());
        }
        let b = decode(&self.wic, icon_png(name, light), px)?;
        self.icons.insert((name, px), b.clone());
        Ok(b)
    }

    /// Draws the whole card into the surface for a given animation state.
    fn bake_frame(&mut self, card: &Card, light: bool, dpi: u32, frame: FrameState) -> Result<()> {
        if self.icons_for != (light, dpi) {
            self.icons.clear();
            self.icons_for = (light, dpi);
        }
        let k = dpi as f32 / 96.0;
        let m = metrics(card);
        let size = (
            ((WIDTH + 2.0 * MARGIN) * k).round() as i32,
            ((m.card_h + 2.0 * MARGIN) * k).round() as i32,
        );
        if self.surface.as_ref().map(|s| s.size) != Some(size) {
            self.surface = None;
            self.surface = Some(Surface::new(size.0, size.1)?);
        }
        let hero = self.icon(card.icon, light, (56.0 * k).round() as u32)?;
        let small_icons = self.small_icons(card, light, k, &m)?;
        if let Err(e) = self.paint(card, &m, light, dpi, k, &hero, &small_icons, frame) {
            // A lost target (rare with software rendering) gets a fresh one for the next try.
            self.rt = dc_target(&self.d2d)?;
            self.baked = None;
            return Err(e);
        }
        self.baked = Some((light, dpi));
        Ok(())
    }

    /// Repaints only the 72x72 DIP hero icon region in-place on the existing surface.
    fn repaint_hero_only(&mut self, card: &Card, light: bool, dpi: u32, ambient_s: f32) -> Result<()> {
        let k = dpi as f32 / 96.0;
        let hero = self.icon(card.icon, light, (56.0 * k).round() as u32)?;
        let surface = self.surface.as_ref().ok_or_else(|| Error::from_hresult(E_FAIL))?;
        let clip = rect(8.0, 8.0, 72.0, 72.0);
        unsafe {
            self.rt.BindDC(
                surface.dc,
                &RECT { left: 0, top: 0, right: surface.size.0, bottom: surface.size.1 },
            )?;
            self.rt.SetDpi(dpi as f32, dpi as f32);
            self.rt.BeginDraw();
            self.rt.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
        }
        let bg_rgb = if light { LIGHT_BG } else { DARK_BG };
        let res = (|| -> Result<()> {
            let bg = unsafe { self.rt.CreateSolidColorBrush(&color(bg_rgb, 1.0), None)? };
            unsafe { self.rt.FillRectangle(&clip, &bg); }
            draw_animated_hero(&self.rt, &self.round_stroke, &hero, card.icon, light, k, ambient_s)
        })();
        unsafe {
            self.rt.PopAxisAlignedClip();
        }
        let ended = unsafe { self.rt.EndDraw(None, None) };
        res.and(ended)
    }

    /// Decodes small row/station icons before drawing so a failure never leaves BeginDraw open.
    fn small_icons(
        &mut self,
        card: &Card,
        light: bool,
        k: f32,
        m: &Metrics,
    ) -> Result<Vec<(IWICBitmap, f32, f32, f32)>> {
        let px = (22.0 * k).round() as u32;
        let mut icons = Vec::new();
        if m.has_stations {
            for (i, h) in card.hours.iter().take(4).enumerate() {
                icons.push((self.icon(h.icon, light, px)?, 40.0 + 70.0 * i as f32, m.chart_y + 20.0, 22.0));
            }
        }
        for (i, d) in card.days.iter().take(2).enumerate() {
            icons.push((self.icon(d.icon, light, px)?, 96.0, m.rows + 30.0 * i as f32 + 4.0, 22.0));
        }
        Ok(icons)
    }

    /// Pairs BeginDraw with EndDraw even when a brush or layout fails.
    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        card: &Card,
        m: &Metrics,
        light: bool,
        dpi: u32,
        k: f32,
        hero: &IWICBitmap,
        small_icons: &[(IWICBitmap, f32, f32, f32)],
        frame: FrameState,
    ) -> Result<()> {
        let paint = Paint::new(self, card.uv_level, light)?;
        let surface = self.surface.as_ref().expect("surface was just made");
        unsafe {
            self.rt.BindDC(
                surface.dc,
                &RECT { left: 0, top: 0, right: surface.size.0, bottom: surface.size.1 },
            )?;
            self.rt.SetDpi(dpi as f32, dpi as f32);
            self.rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.rt.BeginDraw();
            self.rt.Clear(Some(&color([0; 3], 0.0)));
        }
        let drawn = paint.draw(card, m, light, k, hero, small_icons, frame);
        let ended = unsafe { self.rt.EndDraw(None, None) };
        drawn.and(ended)
    }

    /// Uploads the baked surface; closing frames after it reuse these pixels.
    fn upload(&self, at: POINT, alpha: u8) -> Result<()> {
        let surface = self.surface.as_ref().expect("baked before show");
        let blend = layer_blend(alpha);
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&at),
                Some(&SIZE { cx: surface.size.0, cy: surface.size.1 }),
                Some(surface.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    /// Moves or blends only: no surface DC, so Windows keeps the uploaded pixels.
    fn present(&self, at: POINT, alpha: u8) {
        let blend = layer_blend(alpha);
        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&at),
                None,
                None,
                None,
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    /// Starts the opening motion, or shows instantly when animations are off.
    fn start_open(&mut self) -> Result<()> {
        if !animations_on() {
            self.shown = 1.0;
            self.anim = None;
            self.open_at = None;
            self.settled = true;
            self.set_frame_timer(0);
            return self.upload(self.at, 255);
        }
        let offset = (self.rise as f32 * (1.0 - self.shown)).round() as i32;
        self.upload(POINT { x: self.at.x, y: self.at.y + offset }, alpha(self.shown))?;
        self.anim = Some(Anim { opening: true, start: Instant::now(), from: self.shown });
        if self.open_at.is_none() {
            self.open_at = Some(Instant::now());
        }
        self.settled = false;
        self.set_frame_timer(FAST_FRAME_MS);
        Ok(())
    }

    fn show(&mut self, card: &Card, r: (i32, i32, i32, i32), dirty: bool) -> Result<()> {
        let center = POINT { x: (r.0 + r.2) / 2, y: (r.1 + r.3) / 2 };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        unsafe {
            let mon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(mon, &mut info);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        }
        let dpi = dpi.max(96);
        let light = taskbar_is_light();
        let animate = animations_on();
        let closing = self.anim.is_some_and(|a| !a.opening);
        let fresh_open = !self.visible || closing;
        self.live_card = Some(card.clone());

        if fresh_open && animate {
            self.open_at = Some(Instant::now());
            self.settled = false;
        }
        let frame = if animate && !self.settled {
            let elapsed = self.open_at.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
            FrameState { entrance_ms: elapsed * 1000.0, ambient_s: elapsed }
        } else {
            let elapsed = self.open_at.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
            FrameState::settled(if animate { elapsed } else { 0.0 })
        };

        if dirty || fresh_open || self.baked != Some((light, dpi)) {
            self.bake_frame(card, light, dpi, frame)?;
        }
        let surface = self.surface.as_ref().expect("baked above");
        let (w, h) = surface.size;
        let margin_px = (MARGIN * dpi as f32 / 96.0).round() as i32;
        let (card_w, card_h) = (w - 2 * margin_px, h - 2 * margin_px);

        // Above the icon when there is room (bottom taskbar), else below it; always inside the work area.
        let (gap, wa) = ((8.0 * dpi as f32 / 96.0).round() as i32, info.rcWork);
        let x = (center.x - card_w / 2).clamp(wa.left + gap, (wa.right - card_w - gap).max(wa.left));
        let mut y = r.1.min(wa.bottom) - card_h - gap;
        if y < wa.top {
            y = r.3.max(wa.top) + gap;
        }
        let y = y.clamp(wa.top, (wa.bottom - card_h).max(wa.top));
        self.at = POINT { x: x - margin_px, y: y - margin_px };
        self.rise = (RISE_DIP * dpi as f32 / 96.0).round() as i32;

        let opening = self.anim.is_some_and(|a| a.opening);
        if opening && self.visible {
            let (p, offset, _) = self.anim_state();
            self.shown = p;
            self.upload(POINT { x: self.at.x, y: self.at.y + offset }, alpha(p))?;
        } else if self.visible && !closing && self.shown >= 1.0 {
            self.upload(self.at, 255)?;
        } else {
            self.start_open()?;
            self.visible = true;
        }
        // Above other topmost windows (taskbar overflow) without taking focus from the user's app.
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
        Ok(())
    }
}

/// Draws the 3D hero icon enhanced with subtle, condition-matched live motion inside (8..80, 8..80).
fn draw_animated_hero(
    rt: &ID2D1DCRenderTarget,
    stroke: &ID2D1StrokeStyle,
    hero: &IWICBitmap,
    icon_name: &str,
    light: bool,
    k: f32,
    t: f32,
) -> Result<()> {
    let snap = |v: f32| ((v + MARGIN) * k).round() / k;
    let side = (56.0 * k).round() / k;
    let cx = 44.0 + MARGIN;
    let cy = 44.0 + MARGIN;

    // 1. Background glow behind the 3D icon (sun / moon / partly / thunder flash).
    match icon_name {
        "sun" => {
            let pulse = 0.5 + 0.5 * (t * 1.9).sin();
            let r = 25.0 + 8.0 * pulse;
            let peak_a = if light { 0.28 + 0.18 * pulse } else { 0.22 + 0.20 * pulse };
            draw_radial_glow(rt, cx, cy, r, [0xFF, 0xC6, 0x3D], peak_a)?;
        }
        "partly" => {
            let pulse = 0.5 + 0.5 * (t * 1.6).sin();
            let r = 18.0 + 4.5 * pulse;
            let peak_a = if light { 0.18 + 0.10 * pulse } else { 0.14 + 0.12 * pulse };
            draw_radial_glow(rt, cx + 6.0, cy - 6.0, r, [0xFF, 0xC6, 0x3D], peak_a)?;
        }
        "moon" => {
            let pulse = 0.5 + 0.5 * (t * 1.3).sin();
            let r = 22.0 + 5.0 * pulse;
            let peak_a = if light { 0.14 + 0.08 * pulse } else { 0.16 + 0.12 * pulse };
            draw_radial_glow(rt, cx, cy, r, [0x8C, 0xA4, 0xFF], peak_a)?;
        }
        "thunder" => {
            let flash = lightning_pulse(t);
            if flash > 0.01 {
                draw_radial_glow(rt, cx, cy + 6.0, 26.0, [0xFF, 0xEC, 0x99], 0.38 * flash)?;
            }
        }
        _ => {}
    }

    // 2. Gentle motion offset for the 3D bitmap itself.
    let (dx, dy) = match icon_name {
        "sun" => (0.0, (t * 1.5).sin() * 1.1),
        "moon" => (0.0, (t * 1.1).sin() * 1.0),
        "partly" | "cloudy" => ((t * 1.1).sin() * 1.8, (t * 1.6).cos() * 0.5),
        "rain" | "heavy-rain" | "thunder" => (0.0, (t * 2.1).sin() * 0.8),
        "snow" => ((t * 1.0).sin() * 1.0, (t * 1.4).sin() * 0.6),
        "fog" => ((t * 0.9).sin() * 1.0, 0.0),
        "wind" => ((t * 2.2).sin() * 1.2, (t * 1.7).cos() * 0.6),
        _ => (0.0, 0.0),
    };

    let b = unsafe { rt.CreateBitmapFromWicBitmap(hero, None)? };
    // Smooth linear interpolation when sub-pixel translating, nearest when static (t == 0).
    let (ix, iy, mode) = if t == 0.0 {
        (snap(16.0), snap(16.0), D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR)
    } else {
        (16.0 + MARGIN + dx, 16.0 + MARGIN + dy, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR)
    };
    let dst = D2D_RECT_F { left: ix, top: iy, right: ix + side, bottom: iy + side };
    unsafe {
        rt.DrawBitmap(&b, Some(&dst), 1.0, mode, None);
    }

    // 3. Foreground weather motion overlays (rain streaks, snow, mist, lightning, wind, stars).
    match icon_name {
        "rain" | "heavy-rain" => {
            let heavy = icon_name == "heavy-rain";
            let count = if heavy { 8 } else { 5 };
            let speed = if heavy { 1.45 } else { 1.05 };
            let drop_rgb = if light { [0x15, 0x70, 0xE6] } else { [0x6E, 0xBC, 0xFF] };
            for i in 0..count {
                let f = i as f32;
                let phase = (t * speed + f * 0.37).fract();
                let x_base = 22.0 + (f + 0.5) * (44.0 / count as f32) + MARGIN;
                let y_top = 48.0 + MARGIN + phase * 20.0;
                let len = if heavy { 7.0 } else { 5.5 };
                let a = (phase * 4.0).min(1.0) * ((1.0 - phase) * 3.5).min(1.0) * 0.68;
                if a > 0.03 {
                    let br = unsafe { rt.CreateSolidColorBrush(&color(drop_rgb, a), None)? };
                    unsafe {
                        rt.DrawLine(
                            point!(x_base, y_top),
                            point!(x_base - 2.0, y_top + len),
                            &br,
                            if heavy { 1.7 } else { 1.5 },
                            Some(stroke),
                        );
                    }
                }
            }
        }
        "thunder" => {
            let drop_rgb = if light { [0x26, 0x72, 0xDC] } else { [0x78, 0xBA, 0xFF] };
            for i in 0..5 {
                let f = i as f32;
                let phase = (t * 1.3 + f * 0.41).fract();
                let x_base = 23.0 + (f + 0.5) * 8.4 + MARGIN;
                let y_top = 48.0 + MARGIN + phase * 20.0;
                let a = (phase * 4.0).min(1.0) * ((1.0 - phase) * 3.5).min(1.0) * 0.72;
                if a > 0.03 {
                    let br = unsafe { rt.CreateSolidColorBrush(&color(drop_rgb, a), None)? };
                    unsafe {
                        rt.DrawLine(point!(x_base, y_top), point!(x_base - 1.8, y_top + 6.0), &br, 1.4, Some(stroke));
                    }
                }
            }
            let flash = lightning_pulse(t);
            if flash > 0.05 {
                let bolt = unsafe { rt.CreateSolidColorBrush(&color([0xFF, 0xF3, 0xA8], 0.95 * flash), None)? };
                let x0 = 45.0 + MARGIN;
                let y0 = 44.0 + MARGIN;
                unsafe {
                    rt.DrawLine(point!(x0, y0), point!(x0 - 4.5, y0 + 9.0), &bolt, 2.2, Some(stroke));
                    rt.DrawLine(point!(x0 - 4.5, y0 + 9.0), point!(x0 + 1.0, y0 + 9.5), &bolt, 2.0, Some(stroke));
                    rt.DrawLine(point!(x0 + 1.0, y0 + 9.5), point!(x0 - 4.0, y0 + 19.0), &bolt, 1.8, Some(stroke));
                }
            }
        }
        "snow" => {
            let flake_rgb = if light { [0x5B, 0x9B, 0xD5] } else { [0xE6, 0xF4, 0xFF] };
            for i in 0..7 {
                let f = i as f32;
                let phase = (t * 0.42 + f * 0.29).fract();
                let x_base = 20.0 + (f + 0.5) * 6.8 + MARGIN + (t * 2.0 + f * 1.3).sin() * 3.2;
                let y = 44.0 + MARGIN + phase * 25.0;
                let r = if i % 2 == 0 { 1.9 } else { 1.4 };
                let a = (phase * 4.0).min(1.0) * ((1.0 - phase) * 3.0).min(1.0) * 0.88;
                if a > 0.03 {
                    let br = unsafe { rt.CreateSolidColorBrush(&color(flake_rgb, a), None)? };
                    let el = D2D1_ELLIPSE { point: point!(x_base, y), radiusX: r, radiusY: r };
                    unsafe { rt.FillEllipse(&el, &br); }
                }
            }
        }
        "fog" => {
            let mist_rgb = if light { [0x6B, 0x7A, 0x8A] } else { [0xD2, 0xDE, 0xEA] };
            let bands = [(46.0f32, 30.0f32, 0.22f32, 0.0f32), (54.0, 36.0, 0.16, 0.38), (62.0, 26.0, 0.26, 0.71)];
            for (y_rel, w, speed, off) in bands {
                let p = (t * speed + off).fract();
                let x = 10.0 + p * (70.0 - w) * 0.85 + (1.0 - p) * 2.0;
                let a = (p * 3.0).min(1.0) * ((1.0 - p) * 3.0).min(1.0) * if light { 0.34 } else { 0.38 };
                if a > 0.02 {
                    let br = unsafe { rt.CreateSolidColorBrush(&color(mist_rgb, a), None)? };
                    let rr = D2D1_ROUNDED_RECT { rect: rect(x, y_rel, w, 3.6), radiusX: 1.8, radiusY: 1.8 };
                    unsafe { rt.FillRoundedRectangle(&rr, &br); }
                }
            }
        }
        "wind" => {
            let gust_rgb = if light { [0x1F, 0x8A, 0x80] } else { [0x76, 0xE4, 0xD6] };
            let lines = [(28.0f32, 22.0f32, 0.70f32, 0.0f32), (44.0, 26.0, 0.90, 0.35), (58.0, 18.0, 0.78, 0.68)];
            for (y_rel, len, speed, off) in lines {
                let p = (t * speed + off).fract();
                let x = 12.0 + MARGIN + p * (64.0 - len);
                let y = y_rel + MARGIN + (p * std::f32::consts::PI * 2.0).sin() * 1.4;
                let a = (p * 3.5).min(1.0) * ((1.0 - p) * 3.5).min(1.0) * 0.55;
                if a > 0.03 {
                    let br = unsafe { rt.CreateSolidColorBrush(&color(gust_rgb, a), None)? };
                    unsafe { rt.DrawLine(point!(x, y), point!(x + len, y), &br, 1.6, Some(stroke)); }
                }
            }
        }
        "moon" => {
            let star_rgb = if light { [0x58, 0x6A, 0xCC] } else { [0xE4, 0xEC, 0xFF] };
            let stars = [(22.0f32, 20.0f32, 1.9f32, 0.0f32), (65.0, 24.0, 1.4, 2.1), (62.0, 58.0, 1.7, 4.2)];
            for (sx, sy, speed, off) in stars {
                let a = 0.25 + 0.65 * (0.5 + 0.5 * (t * speed + off).sin());
                let br = unsafe { rt.CreateSolidColorBrush(&color(star_rgb, a), None)? };
                let el = D2D1_ELLIPSE { point: point!(sx + MARGIN, sy + MARGIN), radiusX: 1.4, radiusY: 1.4 };
                unsafe { rt.FillEllipse(&el, &br); }
            }
        }
        "sun" => {
            // Soft outer shimmer ring that enhances the 3D sun without cluttering its sculpted rays.
            let pulse = 0.5 + 0.5 * (t * 1.9).sin();
            let ring_r = 24.0 + 3.0 * pulse;
            let br = unsafe {
                rt.CreateSolidColorBrush(&color([0xFF, 0xD2, 0x60], if light { 0.18 } else { 0.14 } * pulse), None)?
            };
            let el = D2D1_ELLIPSE { point: point!(cx, cy), radiusX: ring_r, radiusY: ring_r };
            unsafe { rt.DrawEllipse(&el, &br, 1.4, None); }
        }
        _ => {}
    }
    Ok(())
}

fn draw_radial_glow(
    rt: &ID2D1DCRenderTarget,
    cx: f32,
    cy: f32,
    r: f32,
    rgb: [u8; 3],
    peak_alpha: f32,
) -> Result<()> {
    let stops = [
        D2D1_GRADIENT_STOP { position: 0.0, color: color(rgb, peak_alpha) },
        D2D1_GRADIENT_STOP { position: 0.55, color: color(rgb, peak_alpha * 0.35) },
        D2D1_GRADIENT_STOP { position: 1.0, color: color(rgb, 0.0) },
    ];
    let col = unsafe { rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)? };
    let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
        center: point!(cx, cy),
        gradientOriginOffset: point!(0.0, 0.0),
        radiusX: r,
        radiusY: r,
    };
    let brush = unsafe { rt.CreateRadialGradientBrush(&props, None, &col)? };
    let el = D2D1_ELLIPSE { point: point!(cx, cy), radiusX: r, radiusY: r };
    unsafe { rt.FillEllipse(&el, &brush); }
    Ok(())
}

/// Brushes and formats for one draw pass.
struct Paint<'a> {
    rt: &'a ID2D1DCRenderTarget,
    ui: &'a Ui,
    text: ID2D1SolidColorBrush,
    dim: ID2D1SolidColorBrush,
    track: ID2D1SolidColorBrush,
    uv: Option<ID2D1SolidColorBrush>,
    pill: ID2D1LinearGradientBrush,
    light: bool,
}

impl<'a> Paint<'a> {
    fn new(ui: &'a Ui, uv_level: Option<u8>, light: bool) -> Result<Paint<'a>> {
        let brush = |rgb: [u8; 3], a: f32| unsafe { ui.rt.CreateSolidColorBrush(&color(rgb, a), None) };
        let text_rgb = if light { [26; 3] } else { [255; 3] };
        let rain_rgb = if light { [0x09, 0x69, 0xDA] } else { [0x4A, 0xA3, 0xFF] };
        let hot_rgb = if light { [0xBC, 0x4C, 0x00] } else { [0xF0, 0x88, 0x3E] };
        let text = brush(text_rgb, 1.0)?;
        let dim = brush(if light { [95; 3] } else { [197; 3] }, 1.0)?;
        let track = brush(text_rgb, 0.14)?;
        let uv = uv_level.map(|n| brush(uv_color(n, light), 1.0)).transpose()?;
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: color(rain_rgb, 1.0) },
            D2D1_GRADIENT_STOP { position: 1.0, color: color(hot_rgb, 1.0) },
        ];
        let stops = unsafe { ui.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)? };
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: point!(MARGIN + PILL_X, 0.0),
            endPoint: point!(MARGIN + PILL_X + PILL_W, 0.0),
        };
        let pill = unsafe { ui.rt.CreateLinearGradientBrush(&props, None, &stops)? };
        Ok(Paint { rt: &ui.rt, ui, text, dim, track, uv, pill, light })
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        &self,
        card: &Card,
        m: &Metrics,
        light: bool,
        k: f32,
        hero: &IWICBitmap,
        small_icons: &[(IWICBitmap, f32, f32, f32)],
        frame: FrameState,
    ) -> Result<()> {
        self.shadow(light, m.card_h)?;
        self.body(card, m.card_h, light)?;
        // Clip hero weather effects strictly to the hero zone so they never bleed into text.
        let hero_clip = rect(8.0, 8.0, 72.0, 72.0);
        unsafe { self.rt.PushAxisAlignedClip(&hero_clip, D2D1_ANTIALIAS_MODE_ALIASED); }
        let hero_res = draw_animated_hero(
            self.rt,
            &self.ui.round_stroke,
            hero,
            card.icon,
            light,
            k,
            frame.ambient_s,
        );
        unsafe { self.rt.PopAxisAlignedClip(); }
        hero_res?;

        self.icons(small_icons, k)?;
        self.top(card, frame)?;
        if let Some(iy) = m.insight_y {
            self.insight(card, iy, frame)?;
        }
        if m.has_curve {
            self.curve(card, m.chart_y, frame)?;
        } else if m.has_stations {
            self.hours(card, m.chart_y, frame)?;
        }
        if !card.days.is_empty() {
            self.days(card, m.rows, frame);
        }
        if let Some(sy) = m.sun_y {
            self.sun_row(card, sy, frame)?;
        }
        self.footer(&card.footer, m.footer);
        Ok(())
    }

    /// Eight stacked rounded rects fake a blur because the DC target has no effects.
    fn shadow(&self, light: bool, h: f32) -> Result<()> {
        let alpha = if light { 0.014 } else { 0.022 };
        let brush = unsafe { self.rt.CreateSolidColorBrush(&color([0; 3], alpha), None)? };
        for i in 1..=8 {
            let i = i as f32;
            let rr = D2D1_ROUNDED_RECT {
                rect: rect(-i, 3.0 - i, WIDTH + 2.0 * i, h + 2.0 * i),
                radiusX: 8.0 + i,
                radiusY: 8.0 + i,
            };
            unsafe { self.rt.FillRoundedRectangle(&rr, &brush); }
        }
        Ok(())
    }

    fn body(&self, card: &Card, h: f32, light: bool) -> Result<()> {
        let bg = unsafe { self.rt.CreateSolidColorBrush(&color(if light { LIGHT_BG } else { DARK_BG }, 1.0), None)? };
        let base = if light { [0; 3] } else { [255; 3] };
        let rim = unsafe { self.rt.CreateSolidColorBrush(&color(blend(base, tint(card.icon), 0.15), 0.18), None)? };
        let round = |inset: f32| D2D1_ROUNDED_RECT {
            rect: rect(inset, inset, WIDTH - 2.0 * inset, h - 2.0 * inset),
            radiusX: 8.0,
            radiusY: 8.0,
        };
        unsafe {
            self.rt.FillRoundedRectangle(&round(0.0), &bg);
            self.rt.DrawRoundedRectangle(&round(0.5), &rim, 1.0, None);
        }
        Ok(())
    }

    /// Small icons land on whole pixels so the cached bitmap is copied, never resampled.
    fn icons(&self, icons: &[(IWICBitmap, f32, f32, f32)], k: f32) -> Result<()> {
        let snap = |v: f32| ((v + MARGIN) * k).round() / k;
        for (bmp, x, y, s) in icons {
            let b = unsafe { self.rt.CreateBitmapFromWicBitmap(bmp, None)? };
            let side = (s * k).round() / k;
            let (x, y) = (snap(*x), snap(*y));
            let dst = D2D_RECT_F { left: x, top: y, right: x + side, bottom: y + side };
            unsafe {
                self.rt.DrawBitmap(&b, Some(&dst), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            }
        }
        Ok(())
    }

    fn top(&self, card: &Card, frame: FrameState) -> Result<()> {
        self.label(&card.city, &self.ui.city, &self.dim, 84.0, 14.0, 212.0, 18.0);
        // Live count-up from a nearby baseline to the real temperature during opening.
        let temp_str = match card.temp_value {
            Some(target) if frame.entrance_ms < 340.0 => {
                let p = phase_ease(frame.entrance_ms, 0.0, 340.0) as f64;
                let start = counter_start(target);
                let cur = start + (target - start) * p;
                format!("{}{}", crate::weather::fmt_temp1(cur), card.temp_unit)
            }
            _ => card.temp.clone(),
        };
        self.label(&temp_str, &self.ui.temp, &self.text, 84.0, 30.0, 212.0, 40.0);

        let (line, range) = secondary(card);
        if line.is_empty() {
            return Ok(());
        }
        let units: Vec<u16> = line.encode_utf16().collect();
        let layout = unsafe { self.ui.dw.CreateTextLayout(&units, &self.ui.secondary, 212.0, 18.0)? };
        if let (Some(brush), Some((start, length))) = (&self.uv, range) {
            unsafe {
                layout.SetDrawingEffect(brush, DWRITE_TEXT_RANGE { startPosition: start, length })?;
            }
        }
        let origin = point!(84.0 + MARGIN, 72.0 + MARGIN);
        unsafe {
            self.rt.DrawTextLayout(origin, &layout, &self.dim, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        Ok(())
    }

    /// Single actionable insight strip, shown only when `card.insight` is non-empty.
    fn insight(&self, card: &Card, y: f32, frame: FrameState) -> Result<()> {
        let p = phase_ease(frame.entrance_ms, 30.0, 200.0);
        let accent = tint(card.icon);
        let fill_a = if self.light { 0.10 } else { 0.13 } * p;
        let bar_a = if self.light { 0.85 } else { 0.90 } * p;
        let bg = unsafe { self.rt.CreateSolidColorBrush(&color(accent, fill_a), None)? };
        let bar = unsafe { self.rt.CreateSolidColorBrush(&color(accent, bar_a), None)? };
        let text_rgb = if self.light { [26; 3] } else { [248; 3] };
        let fg = unsafe { self.rt.CreateSolidColorBrush(&color(text_rgb, p), None)? };

        let pill = D2D1_ROUNDED_RECT { rect: rect(16.0, y, WIDTH - 32.0, 22.0), radiusX: 5.0, radiusY: 5.0 };
        let accent_bar = D2D1_ROUNDED_RECT { rect: rect(16.0, y + 3.0, 3.0, 16.0), radiusX: 1.5, radiusY: 1.5 };
        unsafe {
            self.rt.FillRoundedRectangle(&pill, &bg);
            self.rt.FillRoundedRectangle(&accent_bar, &bar);
        }
        self.label(&card.insight, &self.ui.insight, &fg, 26.0, y + 3.0, WIDTH - 48.0, 16.0);
        Ok(())
    }

    /// 24-hour continuous temperature curve + rain probability bars + "Now" marker.
    fn curve(&self, card: &Card, y: f32, frame: FrameState) -> Result<()> {
        let pts = &card.curve;
        let n = pts.len();
        if n < 2 {
            return Ok(());
        }
        let plot_l = 20.0f32;
        let plot_r = WIDTH - 20.0;
        let plot_w = plot_r - plot_l;
        let plot_top = y + 18.0;
        let plot_bot = y + 76.0;
        let plot_h = plot_bot - plot_top;

        // Faint baseline along the bottom of the chart.
        let base_rgb = if self.light { [0; 3] } else { [255; 3] };
        let base_br = unsafe { self.rt.CreateSolidColorBrush(&color(base_rgb, 0.08), None)? };
        unsafe {
            self.rt.DrawLine(
                point!(plot_l + MARGIN, plot_bot + MARGIN),
                point!(plot_r + MARGIN, plot_bot + MARGIN),
                &base_br,
                1.0,
                None,
            );
        }

        // 1. Rain probability bars rising sequentially left-to-right.
        let bar_w = (plot_w / n as f32 * 0.56).clamp(3.0, 7.0);
        let rain_rgb = if self.light { [0x09, 0x69, 0xDA] } else { [0x4A, 0xA3, 0xFF] };
        let bar_br = unsafe {
            self.rt.CreateSolidColorBrush(&color(rain_rgb, if self.light { 0.24 } else { 0.28 }), None)?
        };
        let mut max_rain = (0usize, 0u32);
        for (i, pt) in pts.iter().enumerate() {
            if pt.rain_prob > max_rain.1 {
                max_rain = (i, pt.rain_prob);
            }
            if pt.rain_prob < 10 {
                continue;
            }
            let frac = i as f32 / (n - 1) as f32;
            let bar_p = phase_ease(frame.entrance_ms, 40.0 + frac * 180.0, 180.0);
            let h = (pt.rain_prob as f32 / 100.0) * (plot_h * 0.72) * bar_p;
            if h < 1.5 {
                continue;
            }
            let cx = plot_l + frac * plot_w;
            let rr = D2D1_ROUNDED_RECT {
                rect: rect(cx - bar_w * 0.5, plot_bot - h, bar_w, h),
                radiusX: bar_w * 0.35,
                radiusY: bar_w * 0.35,
            };
            unsafe { self.rt.FillRoundedRectangle(&rr, &bar_br); }
        }

        // 2. Map temperatures to screen coordinates with comfortable top/bottom headroom.
        let tmin = pts.iter().map(|p| p.temp).fold(f64::INFINITY, f64::min);
        let tmax = pts.iter().map(|p| p.temp).fold(f64::NEG_INFINITY, f64::max);
        let span = (tmax - tmin).max(2.0);
        let pad_top = 6.0f32;
        let pad_bot = 10.0f32;
        let usable_h = (plot_h - pad_top - pad_bot).max(12.0);
        let coords: Vec<(f32, f32)> = pts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let x = plot_l + (i as f32 / (n - 1) as f32) * plot_w + MARGIN;
                let norm = ((p.temp - tmin) / span) as f32;
                let cy = plot_bot - pad_bot - norm * usable_h + MARGIN;
                (x, cy)
            })
            .collect();

        // Build smooth Catmull-Rom cubic Bezier curve + closed area fill geometry.
        let clamp_y = |v: f32| v.clamp(plot_top + MARGIN, plot_bot - 2.0 + MARGIN);
        let line_geom = unsafe { self.ui.d2d.CreatePathGeometry()? };
        let fill_geom = unsafe { self.ui.d2d.CreatePathGeometry()? };
        unsafe {
            let ls = line_geom.Open()?;
            let fs = fill_geom.Open()?;
            ls.BeginFigure(point!(coords[0].0, coords[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
            fs.BeginFigure(point!(coords[0].0, coords[0].1), D2D1_FIGURE_BEGIN_FILLED);
            for i in 0..(n - 1) {
                let p0 = coords[i.saturating_sub(1)];
                let p1 = coords[i];
                let p2 = coords[i + 1];
                let p3 = coords[(i + 2).min(n - 1)];
                let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, clamp_y(p1.1 + (p2.1 - p0.1) / 6.0));
                let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, clamp_y(p2.1 - (p3.1 - p1.1) / 6.0));
                let seg = D2D1_BEZIER_SEGMENT {
                    point1: point!(c1.0, c1.1),
                    point2: point!(c2.0, c2.1),
                    point3: point!(p2.0, p2.1),
                };
                ls.AddBezier(&seg);
                fs.AddBezier(&seg);
            }
            ls.EndFigure(D2D1_FIGURE_END_OPEN);
            ls.Close()?;

            fs.AddLine(point!(coords[n - 1].0, plot_bot + MARGIN));
            fs.AddLine(point!(coords[0].0, plot_bot + MARGIN));
            fs.EndFigure(D2D1_FIGURE_END_CLOSED);
            fs.Close()?;
        }

        // Vertical gradient brush: warm orange/amber near peaks, cool sky blue near troughs.
        let hot_rgb = if self.light { [0xC9, 0x56, 0x08] } else { [0xF5, 0x9E, 0x42] };
        let cool_rgb = if self.light { [0x09, 0x69, 0xDA] } else { [0x58, 0xB4, 0xFF] };
        let line_stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: color(hot_rgb, 1.0) },
            D2D1_GRADIENT_STOP { position: 1.0, color: color(cool_rgb, 1.0) },
        ];
        let line_sc = unsafe { self.rt.CreateGradientStopCollection(&line_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)? };
        let line_brush = unsafe {
            self.rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: point!(0.0, plot_top + MARGIN),
                    endPoint: point!(0.0, plot_bot + MARGIN),
                },
                None,
                &line_sc,
            )?
        };
        let fill_tint = tint(card.icon);
        let fill_stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: color(fill_tint, if self.light { 0.18 } else { 0.20 }) },
            D2D1_GRADIENT_STOP { position: 1.0, color: color(fill_tint, 0.0) },
        ];
        let fill_sc = unsafe { self.rt.CreateGradientStopCollection(&fill_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)? };
        let fill_brush = unsafe {
            self.rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: point!(0.0, plot_top + MARGIN),
                    endPoint: point!(0.0, plot_bot + MARGIN),
                },
                None,
                &fill_sc,
            )?
        };

        // Sweep-reveal the curve smoothly left-to-right during opening.
        let reveal = phase_ease(frame.entrance_ms, 50.0, 340.0);
        let clip_right = plot_l + plot_w * reveal + 4.0;
        let reveal_clip = D2D_RECT_F {
            left: plot_l - 4.0 + MARGIN,
            top: plot_top - 4.0 + MARGIN,
            right: clip_right + MARGIN,
            bottom: plot_bot + 4.0 + MARGIN,
        };
        unsafe {
            self.rt.PushAxisAlignedClip(&reveal_clip, D2D1_ANTIALIAS_MODE_ALIASED);
            self.rt.FillGeometry(&fill_geom, &fill_brush, None);
            self.rt.DrawGeometry(&line_geom, &line_brush, 2.2, Some(&self.ui.round_stroke));
            self.rt.PopAxisAlignedClip();
        }

        // 3. Peak max & min labels + peak rain label (each fades in once the sweep reaches it).
        let max_idx = pts
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.temp.total_cmp(&b.1.temp))
            .map(|(i, _)| i)
            .unwrap_or(0);
        let min_idx = pts
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.temp.total_cmp(&b.1.temp))
            .map(|(i, _)| i)
            .unwrap_or(0);
        let reached_alpha = |idx: usize| -> f32 {
            let frac = idx as f32 / (n - 1) as f32;
            let start = 50.0 + frac * 260.0;
            phase_ease(frame.entrance_ms, start, 150.0)
        };
        let max_x = (coords[max_idx].0 - MARGIN).clamp(28.0, WIDTH - 28.0);
        let max_a = reached_alpha(max_idx);
        if max_a > 0.02 {
            let max_y = (coords[max_idx].1 - MARGIN - 16.0).max(y + 1.0);
            let fg_max = unsafe {
                self.rt.CreateSolidColorBrush(&color(if self.light { [26; 3] } else { [255; 3] }, max_a), None)?
            };
            self.label(
                &format!("{}\u{b0}", crate::weather::fmt_temp0(pts[max_idx].temp)),
                &self.ui.peak,
                &fg_max,
                max_x - 18.0,
                max_y,
                36.0,
                14.0,
            );
        }

        let min_a = reached_alpha(min_idx);
        let mut min_box: Option<(f32, f32)> = None;
        if min_a > 0.02 && tmax - tmin >= 1.5 && (coords[min_idx].0 - coords[max_idx].0).abs() > 34.0 {
            let min_x = (coords[min_idx].0 - MARGIN).clamp(28.0, WIDTH - 28.0);
            let min_y = (coords[min_idx].1 - MARGIN - 15.0).max(y + 1.0);
            min_box = Some((min_x, min_y));
            let fg_min = unsafe {
                self.rt.CreateSolidColorBrush(&color(if self.light { [85; 3] } else { [195; 3] }, min_a), None)?
            };
            self.label(
                &format!("{}\u{b0}", crate::weather::fmt_temp0(pts[min_idx].temp)),
                &self.ui.peak,
                &fg_min,
                min_x - 18.0,
                min_y,
                36.0,
                14.0,
            );
        }

        // Compact rain peak callout anchored above the tallest rain bar (clear of both max° and min°).
        let rain_a = reached_alpha(max_rain.0);
        if rain_a > 0.02 && max_rain.1 >= 25 {
            let rx = (coords[max_rain.0].0 - MARGIN).clamp(28.0, WIDTH - 28.0);
            let bar_top = plot_bot - (max_rain.1 as f32 / 100.0) * (plot_h * 0.72);
            let curve_top = coords[max_rain.0].1 - MARGIN;
            let mut ry = (bar_top.min(curve_top) - 16.0).max(y + 1.0);
            let clear_max = (rx - max_x).abs() > 32.0;
            let clear_min = match min_box {
                Some((mx, my)) if (rx - mx).abs() <= 32.0 => {
                    if (ry - my).abs() < 15.0 {
                        // Lift above min° if headroom allows, else skip to prevent overlapping text.
                        let lifted = my - 15.0;
                        if lifted >= y + 1.0 {
                            ry = lifted;
                            true
                        } else {
                            false
                        }
                    } else {
                        true
                    }
                }
                _ => true,
            };
            if clear_max && clear_min {
                let fg_rain = unsafe { self.rt.CreateSolidColorBrush(&color(rain_rgb, rain_a), None)? };
                self.label(&format!("{}%", max_rain.1), &self.ui.peak, &fg_rain, rx - 18.0, ry, 36.0, 14.0);
            }
        }

        // 4. "Now" dot anchored on the curve at the current fractional hour.
        let now_f = card.now_frac.clamp(0.0, 1.0);
        let now_x = coords[0].0 + (coords[1].0 - coords[0].0) * now_f;
        let now_y = coords[0].1 + (coords[1].1 - coords[0].1) * now_f;
        let dot_p = phase_ease(frame.entrance_ms, 20.0, 170.0);
        if dot_p > 0.02 {
            let dot_rgb = if self.light { [0x09, 0x69, 0xDA] } else { [0xFF, 0xFF, 0xFF] };
            let halo_rgb = if self.light { [0x09, 0x69, 0xDA] } else { [0x58, 0xB4, 0xFF] };
            let bg_rgb = if self.light { LIGHT_BG } else { DARK_BG };
            let halo = unsafe { self.rt.CreateSolidColorBrush(&color(halo_rgb, 0.28 * dot_p), None)? };
            let ring = unsafe { self.rt.CreateSolidColorBrush(&color(bg_rgb, dot_p), None)? };
            let core = unsafe { self.rt.CreateSolidColorBrush(&color(dot_rgb, dot_p), None)? };
            let p = point!(now_x, now_y);
            unsafe {
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: p, radiusX: 6.5 * dot_p, radiusY: 6.5 * dot_p }, &halo);
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: p, radiusX: 4.3 * dot_p, radiusY: 4.3 * dot_p }, &ring);
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: p, radiusX: 2.9 * dot_p, radiusY: 2.9 * dot_p }, &core);
            }
        }

        // 5. Five time-axis labels entering sequentially left-to-right ("Now", +6h, +12h, +18h, +24h).
        let tick_indices: Vec<usize> = if n >= 25 {
            vec![0, 6, 12, 18, 24]
        } else {
            let last = n - 1;
            let mut v = vec![0, last / 4, last / 2, (3 * last) / 4, last];
            v.dedup();
            v
        };
        let axis_y = plot_bot + 5.0;
        let dim_rgb = if self.light { [95; 3] } else { [186; 3] };
        let now_rgb = if self.light { [26; 3] } else { [245; 3] };
        for (ti, &idx) in tick_indices.iter().enumerate() {
            let a = phase_ease(frame.entrance_ms, 55.0 + ti as f32 * 55.0, 150.0);
            if a <= 0.02 {
                continue;
            }
            let cx = coords[idx].0 - MARGIN;
            let is_first = ti == 0;
            let is_last = ti + 1 == tick_indices.len();
            let text = if is_first { "Now" } else { pts[idx].label.as_str() };
            let br = unsafe {
                self.rt.CreateSolidColorBrush(&color(if is_first { now_rgb } else { dim_rgb }, a), None)?
            };
            if is_first {
                self.label(text, &self.ui.axis_left, &br, 16.0, axis_y, 44.0, 15.0);
            } else if is_last {
                self.label(text, &self.ui.axis_right, &br, WIDTH - 64.0, axis_y, 48.0, 15.0);
            } else {
                self.label(text, &self.ui.axis_center, &br, cx - 24.0, axis_y, 48.0, 15.0);
            }
        }
        Ok(())
    }

    /// Fallback 4-station row when hourly curve data is absent, staggered on open.
    fn hours(&self, card: &Card, y: f32, frame: FrameState) -> Result<()> {
        let text_rgb = if self.light { [26; 3] } else { [255; 3] };
        let dim_rgb = if self.light { [95; 3] } else { [197; 3] };
        let rain_rgb = if self.light { [0x09, 0x69, 0xDA] } else { [0x4A, 0xA3, 0xFF] };
        for i in 0..4 {
            let Some(h) = card.hours.get(i) else { break };
            let p = phase_ease(frame.entrance_ms, 60.0 + i as f32 * 60.0, 170.0);
            let slide = (1.0 - p) * 5.0;
            let x = 16.0 + 70.0 * i as f32;
            let br_dim = unsafe { self.rt.CreateSolidColorBrush(&color(dim_rgb, p), None)? };
            let br_txt = unsafe { self.rt.CreateSolidColorBrush(&color(text_rgb, p), None)? };
            let br_rain = unsafe { self.rt.CreateSolidColorBrush(&color(rain_rgb, p), None)? };
            self.label(&h.time, &self.ui.hour, &br_dim, x, y + 2.0 + slide, 70.0, 16.0);
            self.label(&h.temp, &self.ui.hour_temp, &br_txt, x, y + 44.0 + slide, 70.0, 18.0);
            if !h.rain.is_empty() {
                self.label(&h.rain, &self.ui.hour, &br_rain, x, y + 62.0 + slide, 70.0, 16.0);
            }
        }
        Ok(())
    }

    fn days(&self, card: &Card, rows: f32, frame: FrameState) {
        let gmin = card.days.iter().take(2).map(|d| d.lo).fold(f64::INFINITY, f64::min);
        let gmax = card.days.iter().take(2).map(|d| d.hi).fold(f64::NEG_INFINITY, f64::max);
        for (i, d) in card.days.iter().take(2).enumerate() {
            let y = rows + 30.0 * i as f32;
            self.label(d.name, &self.ui.day, &self.text, 16.0, y + 5.0, 80.0, 20.0);
            self.label(
                &format!("{}\u{b0}", crate::weather::fmt_temp0(d.lo)),
                &self.ui.day_lo,
                &self.dim,
                124.0,
                y + 5.0,
                40.0,
                20.0,
            );
            self.label(
                &format!("{}\u{b0}", crate::weather::fmt_temp0(d.hi)),
                &self.ui.day_hi,
                &self.text,
                222.0,
                y + 5.0,
                40.0,
                20.0,
            );
            self.label(&d.rain, &self.ui.day_rain, &self.dim, 262.0, y + 5.0, 34.0, 20.0);
            let (a, b) = pill_range(d.lo, d.hi, gmin, gmax);
            // Today and Tomorrow pills extend smoothly in sequence when the card opens.
            let pill_p = phase_ease(frame.entrance_ms, 130.0 + i as f32 * 80.0, 260.0);
            let fill_w = (b - a) * pill_p;
            let track = D2D1_ROUNDED_RECT {
                rect: rect(PILL_X, y + 13.0, PILL_W, PILL_H),
                radiusX: 2.0,
                radiusY: 2.0,
            };
            unsafe {
                self.rt.FillRoundedRectangle(&track, &self.track);
                if fill_w > 0.5 {
                    let fill = D2D1_ROUNDED_RECT {
                        rect: rect(PILL_X + a, y + 13.0, fill_w, PILL_H),
                        radiusX: 2.0,
                        radiusY: 2.0,
                    };
                    self.rt.FillRoundedRectangle(&fill, &self.pill);
                }
            }
        }
    }

    /// Compact sunrise / daylight progress / sunset strip above the footer.
    fn sun_row(&self, card: &Card, y: f32, frame: FrameState) -> Result<()> {
        let p = phase_ease(frame.entrance_ms, 190.0, 230.0);
        let rise_rgb = if self.light { [0xB8, 0x6E, 0x00] } else { [0xF2, 0xB3, 0x3D] };
        let set_rgb = if self.light { [0xBC, 0x4C, 0x00] } else { [0xF0, 0x88, 0x3E] };

        self.draw_sun_glyph(16.0, y + 4.0, true, rise_rgb)?;
        self.label(&card.sunrise, &self.ui.footer, &self.dim, 35.0, y + 2.0, 56.0, 16.0);

        // Daylight progress track between sunrise and sunset.
        let track_x = 97.0f32;
        let track_w = 118.0f32;
        let track_y = y + 9.0;
        let track_h = 3.0f32;
        let track = D2D1_ROUNDED_RECT {
            rect: rect(track_x, track_y, track_w, track_h),
            radiusX: 1.5,
            radiusY: 1.5,
        };
        unsafe {
            self.rt.FillRoundedRectangle(&track, &self.track);
        }
        if let Some(prog) = card.daylight_progress {
            let clamped = prog.clamp(0.0, 1.0);
            let fill_w = track_w * clamped * p;
            if fill_w > 0.5 {
                let stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: color(rise_rgb, 0.92) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: color(set_rgb, 0.95) },
                ];
                let sc = unsafe {
                    self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?
                };
                let grad = unsafe {
                    self.rt.CreateLinearGradientBrush(
                        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                            startPoint: point!(track_x + MARGIN, 0.0),
                            endPoint: point!(track_x + track_w + MARGIN, 0.0),
                        },
                        None,
                        &sc,
                    )?
                };
                let fill = D2D1_ROUNDED_RECT {
                    rect: rect(track_x, track_y, fill_w, track_h),
                    radiusX: 1.5,
                    radiusY: 1.5,
                };
                unsafe {
                    self.rt.FillRoundedRectangle(&fill, &grad);
                }
            }
            if p > 0.05 {
                let dot_x = track_x + fill_w + MARGIN;
                let dot_y = track_y + track_h * 0.5 + MARGIN;
                let dot_rgb = if self.light { [0xC9, 0x6A, 0x00] } else { [0xFF, 0xD2, 0x60] };
                let halo = unsafe { self.rt.CreateSolidColorBrush(&color(rise_rgb, 0.28 * p), None)? };
                let core = unsafe { self.rt.CreateSolidColorBrush(&color(dot_rgb, p), None)? };
                let pt = point!(dot_x, dot_y);
                unsafe {
                    self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt, radiusX: 4.4 * p, radiusY: 4.4 * p }, &halo);
                    self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt, radiusX: 2.3 * p, radiusY: 2.3 * p }, &core);
                }
            }
        }

        self.label(&card.sunset, &self.ui.day_rain, &self.dim, 221.0, y + 2.0, 56.0, 16.0);
        self.draw_sun_glyph(282.0, y + 4.0, false, set_rgb)?;
        Ok(())
    }

    /// Minimal 14x12 vector sunrise (arrow up) or sunset (arrow down) glyph.
    fn draw_sun_glyph(&self, x: f32, y: f32, rising: bool, rgb: [u8; 3]) -> Result<()> {
        let br = unsafe { self.rt.CreateSolidColorBrush(&color(rgb, 0.92), None)? };
        let horizon_y = y + 9.5 + MARGIN;
        let cx = x + 7.0 + MARGIN;
        let clip = D2D_RECT_F {
            left: x + MARGIN,
            top: y + MARGIN,
            right: x + 14.0 + MARGIN,
            bottom: horizon_y,
        };
        unsafe {
            self.rt.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
            let sun = D2D1_ELLIPSE { point: point!(cx, horizon_y), radiusX: 3.2, radiusY: 3.2 };
            self.rt.FillEllipse(&sun, &br);
            self.rt.PopAxisAlignedClip();

            self.rt.DrawLine(
                point!(x + 1.0 + MARGIN, horizon_y),
                point!(x + 13.0 + MARGIN, horizon_y),
                &br,
                1.2,
                Some(&self.ui.round_stroke),
            );
            let (tip_y, wing_y) = if rising {
                (y + 1.6 + MARGIN, y + 3.9 + MARGIN)
            } else {
                (y + 4.0 + MARGIN, y + 1.7 + MARGIN)
            };
            self.rt.DrawLine(point!(cx - 2.2, wing_y), point!(cx, tip_y), &br, 1.2, Some(&self.ui.round_stroke));
            self.rt.DrawLine(point!(cx, tip_y), point!(cx + 2.2, wing_y), &br, 1.2, Some(&self.ui.round_stroke));
        }
        Ok(())
    }

    fn footer(&self, text: &str, y: f32) {
        self.label(text, &self.ui.footer, &self.dim, 16.0, y, 280.0, 18.0);
    }

    fn label(&self, s: &str, f: &IDWriteTextFormat, b: &ID2D1SolidColorBrush, x: f32, y: f32, w: f32, h: f32) {
        let s: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            self.rt.DrawText(
                &s,
                f,
                &rect(x, y, w, h),
                b,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if wp.0 == 2 => {
            UI.with(|ui| {
                if let Ok(mut ui) = ui.try_borrow_mut() {
                    if let Some(ui) = ui.as_mut() {
                        ui.frame();
                    }
                }
            });
            LRESULT(0)
        }
        WM_POKE | WM_TIMER => {
            UI.with(|ui| {
                // A message sent from inside tick (while it holds the borrow) is simply skipped.
                if let Ok(mut ui) = ui.try_borrow_mut() {
                    if let Some(ui) = ui.as_mut() {
                        ui.tick();
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn run(ready: &std::sync::mpsc::Sender<bool>) -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let ui = Ui::new()?;
    WINDOW.store(ui.hwnd.0 as isize, Ordering::SeqCst);
    UI.with(|u| *u.borrow_mut() = Some(ui));
    let _ = ready.send(true);
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    }
    // COM objects and the GDI surface go before COM itself.
    UI.with(|u| drop(u.borrow_mut().take()));
    unsafe { CoUninitialize() };
    Ok(())
}

/// Minimal uncompressed PNG writer for debug/isolated visual snapshot inspection.
#[cfg(any(debug_assertions, hoversky_isolated))]
fn write_bgra_png(path: &std::path::Path, w: u32, h: u32, bgra: &[u8]) -> std::io::Result<()> {
    fn crc32(data: &[u8]) -> u32 {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
            *slot = c;
        }
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
        }
        !c
    }
    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in data {
            a = (a + byte as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    let stride = (w * 4) as usize;
    let mut raw = Vec::with_capacity((stride + 1) * h as usize);
    for y in 0..h as usize {
        raw.push(0); // filter: None
        let row = &bgra[y * stride..(y + 1) * stride];
        for px in row.chunks_exact(4) {
            raw.extend_from_slice(&[px[2], px[1], px[0], px[3]]); // BGRA -> RGBA
        }
    }
    // Uncompressed zlib stream (stored deflate blocks of max 65535 bytes).
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut pos = 0;
    while pos < raw.len() {
        let end = (pos + 65535).min(raw.len());
        let len = (end - pos) as u16;
        zlib.push(if end == raw.len() { 1 } else { 0 });
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw[pos..end]);
        pos = end;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::new();
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    std::fs::write(path, png)
}

/// Debug / isolated-build visual snapshot renderer directly from the real Direct2D
/// surface and tray icon renderer. Zero bytes in normal release builds.
#[cfg(any(debug_assertions, hoversky_isolated))]
pub fn dump_visual_snapshots(out_dir: &std::path::Path) -> Result<()> {
    let _ = std::fs::create_dir_all(out_dir);
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };

    let save_bgra_png = |_wic: &IWICImagingFactory, path: &std::path::Path, w: u32, h: u32, bgra: &[u8]| -> Result<()> {
        write_bgra_png(path, w, h, bgra).map_err(|_| Error::from_hresult(E_FAIL))
    };

    // Composites a premultiplied BGRA surface onto a solid backdrop so shadows read cleanly.
    let composite_surface = |s: &Surface, backdrop: [u8; 3]| -> Vec<u8> {
        let (w, h) = (s.size.0 as usize, s.size.1 as usize);
        let src = unsafe { std::slice::from_raw_parts(s.bits, w * h * 4) };
        let mut out = vec![0u8; w * h * 4];
        for i in 0..(w * h) {
            let b = src[i * 4] as f32;
            let g = src[i * 4 + 1] as f32;
            let r = src[i * 4 + 2] as f32;
            let a = src[i * 4 + 3] as f32 / 255.0;
            out[i * 4] = (b + backdrop[2] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
            out[i * 4 + 1] = (g + backdrop[1] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
            out[i * 4 + 2] = (r + backdrop[0] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
            out[i * 4 + 3] = 255;
        }
        out
    };

    let res = (|| -> Result<()> {
        let mut ui = Ui::new()?;

        let make_curve = |temps: &[f64], rains: &[u32], start_h: u32, celsius: bool| -> Vec<CurvePoint> {
            temps
                .iter()
                .zip(rains.iter())
                .enumerate()
                .map(|(i, (&t, &r))| CurvePoint {
                    label: crate::weather::hour_label((start_h + i as u32) % 24, celsius),
                    temp: t,
                    rain_prob: r,
                })
                .collect()
        };

        let london_temps = [
            11.2, 11.8, 12.1, 12.4, 11.9, 11.0, 10.2, 9.5, 8.9, 8.4, 8.0, 7.6, 7.2, 6.9, 6.5, 6.4,
            6.8, 7.9, 9.4, 11.0, 12.6, 13.5, 14.0, 13.8, 13.1,
        ];
        let london_rains = [
            15, 20, 35, 60, 75, 65, 40, 25, 10, 5, 0, 0, 0, 0, 5, 10, 15, 20, 10, 5, 0, 0, 10, 20,
            15,
        ];

        let card_london = Card {
            city: "London".into(),
            temp: "11.2\u{b0}C".into(),
            temp_value: Some(11.2),
            temp_unit: "\u{b0}C",
            icon: "rain",
            insight: "Rain at 15:00".into(),
            days: vec![
                Day { name: "Today", icon: "rain", lo: 6.0, hi: 12.0, rain: "75%".into() },
                Day { name: "Tomorrow", icon: "partly", lo: 6.0, hi: 14.0, rain: "20%".into() },
            ],
            footer: "Updated 12:15".into(),
            wind: "14 km/h".into(),
            humidity: "84%".into(),
            third: "UV 4".into(),
            uv_level: Some(1),
            curve: make_curve(&london_temps, &london_rains, 12, true),
            now_frac: 0.25,
            hours: vec![],
            sunrise: "06:42".into(),
            sunset: "17:18".into(),
            daylight_progress: Some(0.52),
        };

        // 1. Dark & Light at 100%, 150%, 200% DPI
        for (dpi, tag) in [(96u32, "100"), (144, "150"), (192, "200")] {
            for (light, theme, bg) in [(false, "dark", [20, 22, 26]), (true, "light", [235, 238, 242])] {
                ui.bake_frame(&card_london, light, dpi, FrameState::settled(0.65))?;
                let s = ui.surface.as_ref().unwrap();
                let pixels = composite_surface(s, bg);
                save_bgra_png(
                    &ui.wic,
                    &out_dir.join(format!("card-london-{theme}-{tag}.png")),
                    s.size.0 as u32,
                    s.size.1 as u32,
                    &pixels,
                )?;
            }
        }

        // 2. Arabic city (Riyadh) + sun + heat + no rain bars + high UV insight (Dark & Light, 150%)
        let riyadh_temps = [
            36.4, 38.2, 39.8, 41.0, 41.4, 40.5, 38.8, 36.2, 33.5, 31.2, 29.5, 28.1, 27.0, 26.2,
            25.6, 25.3, 25.8, 27.5, 30.1, 33.0, 35.8, 38.0, 39.6, 40.8, 41.2,
        ];
        let zero_rains = [0u32; 25];
        let card_arabic = Card {
            city: "الرياض — مكة المكرمة".into(),
            temp: "36.4\u{b0}C".into(),
            temp_value: Some(36.4),
            temp_unit: "\u{b0}C",
            icon: "sun",
            insight: "High UV until 16:00".into(),
            days: vec![
                Day { name: "Today", icon: "sun", lo: 25.0, hi: 41.0, rain: String::new() },
                Day { name: "Tomorrow", icon: "sun", lo: 26.0, hi: 42.0, rain: String::new() },
            ],
            footer: "Updated 11:30".into(),
            wind: "18 km/h".into(),
            humidity: "16%".into(),
            third: "UV 9".into(),
            uv_level: Some(3),
            curve: make_curve(&riyadh_temps, &zero_rains, 11, true),
            now_frac: 0.5,
            hours: vec![],
            sunrise: "05:54".into(),
            sunset: "17:22".into(),
            daylight_progress: Some(0.49),
        };
        for (light, theme, bg) in [(false, "dark", [20, 22, 26]), (true, "light", [235, 238, 242])] {
            ui.bake_frame(&card_arabic, light, 144, FrameState::settled(0.8))?;
            let s = ui.surface.as_ref().unwrap();
            save_bgra_png(
                &ui.wic,
                &out_dir.join(format!("card-arabic-{theme}-150.png")),
                s.size.0 as u32,
                s.size.1 as u32,
                &composite_surface(s, bg),
            )?;
        }

        // 3. Long city name + freezing Fahrenheit + snow + insight "Freezing until 9 AM"
        let freeze_temps = [
            28.0, 29.0, 31.0, 34.0, 38.0, 41.0, 43.0, 44.0, 42.0, 39.0, 36.0, 33.0, 31.0, 29.0,
            27.0, 26.0, 25.0, 25.0, 26.0, 27.0, 28.0, 30.0, 33.0, 36.0, 39.0,
        ];
        let snow_rains = [
            50, 45, 30, 15, 5, 0, 0, 0, 0, 0, 10, 20, 40, 55, 60, 45, 30, 20, 10, 5, 0, 0, 0, 0, 0,
        ];
        let card_long = Card {
            city: "Llanfairpwllgwyngyllgogerychwyrndrobwllllantysiliogogogoch".into(),
            temp: "28.0\u{b0}F".into(),
            temp_value: Some(28.0),
            temp_unit: "\u{b0}F",
            icon: "snow",
            insight: "Freezing until 9 AM".into(),
            days: vec![
                Day { name: "Today", icon: "snow", lo: 25.0, hi: 44.0, rain: "60%".into() },
                Day { name: "Tomorrow", icon: "cloudy", lo: 26.0, hi: 41.0, rain: "20%".into() },
            ],
            footer: "Offline  \u{b7}  Updated 06:15".into(),
            wind: "12 mph".into(),
            humidity: "78%".into(),
            third: "Feels 20\u{b0}".into(),
            uv_level: None,
            curve: make_curve(&freeze_temps, &snow_rains, 6, false),
            now_frac: 0.25,
            hours: vec![],
            sunrise: "7:14 AM".into(),
            sunset: "5:02 PM".into(),
            daylight_progress: None,
        };
        ui.bake_frame(&card_long, false, 144, FrameState::settled(1.1))?;
        let s = ui.surface.as_ref().unwrap();
        save_bgra_png(
            &ui.wic,
            &out_dir.join("card-long-freeze-dark-150.png"),
            s.size.0 as u32,
            s.size.1 as u32,
            &composite_surface(s, [20, 22, 26]),
        )?;

        // 4. Thunder flash frame + Fog frame + First-run no-city card
        let mut card_thunder = card_london.clone();
        card_thunder.city = "Dallas".into();
        card_thunder.icon = "thunder";
        card_thunder.insight = "Rain eases around 18:00".into();
        ui.bake_frame(&card_thunder, false, 144, FrameState::settled(0.08))?;
        let s = ui.surface.as_ref().unwrap();
        save_bgra_png(
            &ui.wic,
            &out_dir.join("card-thunder-flash-dark-150.png"),
            s.size.0 as u32,
            s.size.1 as u32,
            &composite_surface(s, [20, 22, 26]),
        )?;

        let mut card_fog = card_london.clone();
        card_fog.city = "San Francisco".into();
        card_fog.icon = "fog";
        card_fog.insight.clear();
        ui.bake_frame(&card_fog, false, 144, FrameState::settled(1.4))?;
        let s = ui.surface.as_ref().unwrap();
        save_bgra_png(
            &ui.wic,
            &out_dir.join("card-fog-noinsight-dark-150.png"),
            s.size.0 as u32,
            s.size.1 as u32,
            &composite_surface(s, [20, 22, 26]),
        )?;

        let card_firstrun = Card {
            city: "No city selected".into(),
            temp: "--".into(),
            icon: "cloudy",
            footer: "Choose a city to see the weather".into(),
            ..Default::default()
        };
        ui.bake_frame(&card_firstrun, false, 144, FrameState::settled(0.0))?;
        let s = ui.surface.as_ref().unwrap();
        save_bgra_png(
            &ui.wic,
            &out_dir.join("card-firstrun-dark-150.png"),
            s.size.0 as u32,
            s.size.1 as u32,
            &composite_surface(s, [20, 22, 26]),
        )?;

        // 5. Entrance animation mid-frame (200ms) so we can verify counter + curve sweep + bar growth.
        ui.bake_frame(&card_london, false, 144, FrameState { entrance_ms: 200.0, ambient_s: 0.2 })?;
        let s = ui.surface.as_ref().unwrap();
        save_bgra_png(
            &ui.wic,
            &out_dir.join("card-entrance-200ms-dark-150.png"),
            s.size.0 as u32,
            s.size.1 as u32,
            &composite_surface(s, [20, 22, 26]),
        )?;

        // 6. Tray icon showcase sheet: 16px, 24px, 32px on Light, Dark, and Blue taskbars (4x zoomed + 1x actual).
        let cases: [(&str, f64, bool, bool, bool); 6] = [
            ("24C", 24.0, true, false, false),
            ("104F", 104.0, false, false, false),
            ("-5C", -5.0, true, false, false),
            ("-15C", -15.0, true, false, false),
            ("rain", 14.0, true, true, false),
            ("stale", -2.0, true, false, true),
        ];
        let bars: [([u8; 3], bool); 3] = [
            ([243, 243, 243], true),  // Light taskbar
            ([28, 28, 28], false),    // Dark taskbar
            ([52, 101, 190], false),  // Exact blue taskbar matching cold-blue tile!
        ];
        let sizes = [16u32, 24, 32];
        let zoom = 3u32;
        let cell = 42 + 32 * zoom + 16;
        let sheet_w = cell * cases.len() as u32 + 24;
        let row_h = 32 * zoom + 24;
        let sheet_h = row_h * (bars.len() * sizes.len()) as u32 + 20;
        let mut sheet = vec![0u8; (sheet_w * sheet_h * 4) as usize];
        // Neutral dark frame background
        for px in sheet.chunks_exact_mut(4) {
            px.copy_from_slice(&[18, 18, 20, 255]);
        }
        let mut row_idx = 0u32;
        for (bar_rgb, light_tb) in bars {
            for &sz in &sizes {
                let ry = 10 + row_idx * row_h;
                // Fill taskbar strip
                for y in ry..(ry + row_h - 6) {
                    for x in 10..(sheet_w - 10) {
                        let i = ((y * sheet_w + x) * 4) as usize;
                        sheet[i] = bar_rgb[2];
                        sheet[i + 1] = bar_rgb[1];
                        sheet[i + 2] = bar_rgb[0];
                        sheet[i + 3] = 255;
                    }
                }
                for (ci, &(_, temp, cel, rain, stale)) in cases.iter().enumerate() {
                    let (rgba, iw, ih) = crate::icon::render_at(temp, cel, rain, stale, light_tb, sz);
                    let base_x = 18 + ci as u32 * cell;
                    // Draw 1x actual size on the left of the cell
                    let y1 = ry + (row_h - 6 - ih) / 2;
                    blit_rgba(&mut sheet, sheet_w, base_x, y1, &rgba, iw, ih, 1);
                    // Draw 3x nearest-neighbor zoomed on the right to inspect pixel crispness
                    let yz = ry + (row_h - 6 - ih * zoom) / 2;
                    blit_rgba(&mut sheet, sheet_w, base_x + 38, yz, &rgba, iw, ih, zoom);
                }
                row_idx += 1;
            }
        }
        save_bgra_png(&ui.wic, &out_dir.join("tray-icons-sheet.png"), sheet_w, sheet_h, &sheet)?;
        Ok(())
    })();

    unsafe { CoUninitialize() };
    res
}

#[allow(unexpected_cfgs)]
#[cfg(any(debug_assertions, hoversky_isolated))]
fn blit_rgba(dst: &mut [u8], dst_w: u32, ox: u32, oy: u32, src: &[u8], w: u32, h: u32, scale: u32) {
    for sy in 0..h {
        for sx in 0..w {
            let si = ((sy * w + sx) * 4) as usize;
            let (r, g, b, a) = (src[si] as f32, src[si + 1] as f32, src[si + 2] as f32, src[si + 3] as f32 / 255.0);
            if a <= 0.0 {
                continue;
            }
            for dy in 0..scale {
                for dx in 0..scale {
                    let tx = ox + sx * scale + dx;
                    let ty = oy + sy * scale + dy;
                    let di = ((ty * dst_w + tx) * 4) as usize;
                    if di + 3 < dst.len() {
                        dst[di] = (dst[di] as f32 * (1.0 - a) + b * a).round() as u8;
                        dst[di + 1] = (dst[di + 1] as f32 * (1.0 - a) + g * a).round() as u8;
                        dst[di + 2] = (dst[di + 2] as f32 * (1.0 - a) + r * a).round() as u8;
                        dst[di + 3] = 255;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lightning_pulse_is_calm_and_not_rapidly_flashing() {
        // Only one brief pulse per 4.6-second cycle.
        let active_steps = (0..46)
            .filter(|i| lightning_pulse(*i as f32 * 0.1) > 0.1)
            .count();
        assert!(active_steps >= 1 && active_steps <= 4, "expected calm brief flash, got {active_steps} steps");
        assert_eq!(lightning_pulse(1.0), 0.0);
        assert_eq!(lightning_pulse(3.5), 0.0);
    }

    #[test]
    fn counter_starts_close_to_large_values_and_zero_for_small() {
        assert_eq!(counter_start(12.0), 0.0);
        assert_eq!(counter_start(-10.0), 0.0);
        assert_eq!(counter_start(72.0), 54.0);
    }
}
