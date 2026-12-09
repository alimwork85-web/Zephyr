//! The hover card: a small borderless window above the tray icon with the 3D weather
//! icons from assets/weather. It runs on its own thread with its own message loop and
//! follows the taskbar's light or dark theme. Direct2D draws the card once into a cached
//! surface; a layered window shows that surface, so hovering costs no drawing.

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
    pub icon: &'static str,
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
    /// Up to four 6-hourly points.
    pub hours: Vec<Hour>,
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

struct Shared {
    card: Option<Card>,
    /// Tray icon rect in physical pixels (left, top, right, bottom) while the cursor is on it.
    hover: Option<(i32, i32, i32, i32)>,
    since: Option<Instant>,
    /// Set by a click; cleared once the cursor leaves the icon.
    blocked: bool,
    dirty: bool,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { card: None, hover: None, since: None, blocked: false, dirty: false });
static RUNNING: AtomicBool = AtomicBool::new(false);
const DELAY: Duration = Duration::from_millis(180);
const POLL_MS: u32 = 30;
const FRAME_MS: u32 = 15;
const OPEN_MS: f32 = 130.0;
const CLOSE_MS: f32 = 80.0;
const RISE_DIP: f32 = 6.0;
const DARK_BG: [u8; 3] = [32, 32, 32];
const LIGHT_BG: [u8; 3] = [249, 249, 249];

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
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

/// The tray follows the "system" theme (taskbar), not the apps theme.
fn taskbar_is_light() -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .map(|v| v != 0)
        .unwrap_or(false)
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
    ($x:expr, $y:expr) => {
        unsafe { std::mem::transmute::<[f32; 2], _>([$x, $y]) }
    };
}

const WIDTH: f32 = 312.0;
const MARGIN: f32 = 16.0;
const PILL_X: f32 = 172.0;
const PILL_W: f32 = 42.0;
const PILL_H: f32 = 4.0;
const PILL_MIN: f32 = 4.0;
const WM_POKE: u32 = WM_APP + 1;

/// Weather tint mixed into the rim so the card hints at the sky outside.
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
    const DARK: [[u8; 3]; 5] = [[0x4C, 0xC3, 0x8A], [0xE3, 0xB3, 0x41], [0xF0, 0x88, 0x3E], [0xF8, 0x51, 0x49], [0xBC, 0x8C, 0xFF]];
    const LIGHT: [[u8; 3]; 5] = [[0x1A, 0x7F, 0x37], [0x9A, 0x67, 0x00], [0xBC, 0x4C, 0x00], [0xCF, 0x22, 0x2E], [0x82, 0x50, 0xDF]];
    if light { LIGHT[level.min(4) as usize] } else { DARK[level.min(4) as usize] }
}

fn blend(base: [u8; 3], top: [u8; 3], amount: f32) -> [u8; 3] {
    std::array::from_fn(|i| (base[i] as f32 + (top[i] as f32 - base[i] as f32) * amount).round() as u8)
}

/// Heights depend only on which blocks are present, so the surface and the card agree.
struct Metrics {
    rows: f32,
    footer: f32,
    card_h: f32,
}

fn metrics(card: &Card) -> Metrics {
    if card.days.is_empty() {
        return Metrics { rows: 0.0, footer: 98.0, card_h: 128.0 };
    }
    let rows = if card.hours.is_empty() { 100.0 } else { 192.0 };
    let footer = rows + 68.0;
    Metrics { rows, footer, card_h: footer + 30.0 }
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
            Ok(Surface { dc, dib, old, size: (w, h) })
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
    1.0 - (1.0 - t).powi(3)
}

/// The window's constant alpha for a 0..1 progress.
fn alpha(p: f32) -> u8 {
    (255.0 * p.clamp(0.0, 1.0)).round() as u8
}

fn layer_blend(alpha: u8) -> BLENDFUNCTION {
    BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 }
}

/// Windows' "Animate controls and elements inside windows" preference.
fn animations_on() -> bool {
    let mut on = BOOL(0);
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut BOOL as _), Default::default()).is_ok() && on.as_bool()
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
    city: IDWriteTextFormat,
    temp: IDWriteTextFormat,
    secondary: IDWriteTextFormat,
    hour: IDWriteTextFormat,
    hour_temp: IDWriteTextFormat,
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
    visible: bool,
    polling: bool,
    /// Final top-left of the window (surface origin) for the current show, in pixels.
    at: POINT,
    /// Rise distance in pixels for the current DPI.
    rise: i32,
    /// 0.0 hidden .. 1.0 fully shown; drives alpha (and the rise while opening).
    shown: f32,
    anim: Option<Anim>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn dc_target(d2d: &ID2D1Factory) -> Result<ID2D1DCRenderTarget> {
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        // Software: the card is drawn only when its data changes, so a GPU device would cost RAM for nothing.
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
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
            let font = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
                let f = dw.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetTextAlignment(align)?;
                Ok(f)
            };
            let leading = DWRITE_TEXT_ALIGNMENT_LEADING;
            let trailing = DWRITE_TEXT_ALIGNMENT_TRAILING;
            let center = DWRITE_TEXT_ALIGNMENT_CENTER;
            let (normal, semibold) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
            let city = font(13.0, normal, leading)?;
            let temp = font(32.0, semibold, leading)?;
            let secondary = font(12.5, normal, leading)?;
            let hour = font(12.0, normal, center)?;
            let hour_temp = font(14.0, semibold, center)?;
            let day = font(15.0, normal, leading)?;
            let day_lo = font(15.0, normal, trailing)?;
            let day_hi = font(15.0, semibold, leading)?;
            let day_rain = font(12.0, normal, trailing)?;
            let footer = font(12.0, normal, leading)?;
            let rt = dc_target(&d2d)?;

            let instance = GetModuleHandleW(None)?;
            let class = w!("HoverSkyCard");
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance.into(), lpszClassName: class, ..Default::default() };
            if RegisterClassW(&wc) == 0 {
                return Err(Error::from_thread());
            }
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
                hwnd, d2d, wic, dw, rt, city, temp, secondary, hour, hour_temp, day, day_lo, day_hi, day_rain, footer,
                surface: None, icons: HashMap::new(), icons_for: (false, 0), baked: None, visible: false, polling: false,
                at: POINT::default(), rise: 0, shown: 0.0, anim: None,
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
        self.frame_timer(true);
    }

    /// Hides at once; used when animations are off or the fade has reached zero.
    fn finish_close(&mut self) {
        self.shown = 0.0;
        self.anim = None;
        self.frame_timer(false);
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

    fn frame_timer(&self, on: bool) {
        unsafe {
            if on {
                SetTimer(Some(self.hwnd), 2, FRAME_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), 2);
            }
        }
    }

    /// Current progress, rise offset and completion for the running animation.
    fn anim_state(&self) -> (f32, i32, bool) {
        let Some(a) = self.anim else {
            return (self.shown, 0, true);
        };
        let span = if a.opening { OPEN_MS * (1.0 - a.from) } else { CLOSE_MS * a.from };
        let t = if span <= 0.0 { 1.0 } else { (a.start.elapsed().as_secs_f32() * 1000.0 / span).clamp(0.0, 1.0) };
        let p = if a.opening { a.from + (1.0 - a.from) * ease(t) } else { a.from * (1.0 - t) };
        let offset = if a.opening { (self.rise as f32 * (1.0 - p)).round() as i32 } else { 0 };
        (p, offset, t >= 1.0)
    }

    /// Applies one animation frame without touching the baked surface.
    fn frame(&mut self) {
        let Some(a) = self.anim else {
            return;
        };
        let (p, offset, done) = self.anim_state();
        self.shown = p;
        self.present(POINT { x: self.at.x, y: self.at.y + offset }, alpha(p));
        if done {
            self.anim = None;
            self.frame_timer(false);
            if !a.opening {
                self.visible = false;
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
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
        if p.x < r.0 - 1 || p.x > r.2 + 1 || p.y < r.1 - 1 || p.y > r.3 + 1 {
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
        // Returning while the card fades out revives it at once, without a re-bake.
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

    /// Draws the whole card once into the surface; showing and moving it later costs no drawing.
    fn bake(&mut self, card: &Card, light: bool, dpi: u32) -> Result<()> {
        if self.icons_for != (light, dpi) {
            self.icons.clear();
            self.icons_for = (light, dpi);
        }
        let k = dpi as f32 / 96.0;
        let m = metrics(card);
        let size = (((WIDTH + 2.0 * MARGIN) * k).round() as i32, ((m.card_h + 2.0 * MARGIN) * k).round() as i32);
        if self.surface.as_ref().map(|s| s.size) != Some(size) {
            self.surface = None;
            self.surface = Some(Surface::new(size.0, size.1)?);
        }
        let icons = self.card_icons(card, light, k, &m)?;
        if let Err(e) = self.paint(card, &m, light, dpi, k, &icons) {
            // A lost target (rare with software rendering) gets a fresh one for the next try.
            self.rt = dc_target(&self.d2d)?;
            self.baked = None;
            return Err(e);
        }
        self.baked = Some((light, dpi));
        Ok(())
    }

    /// Decodes every icon before drawing so a failure never leaves BeginDraw open.
    fn card_icons(&mut self, card: &Card, light: bool, k: f32, m: &Metrics) -> Result<Vec<(IWICBitmap, f32, f32, f32)>> {
        let px = |dip: f32| (dip * k).round() as u32;
        let mut icons = vec![(self.icon(card.icon, light, px(56.0))?, 16.0, 16.0, 56.0)];
        if !card.days.is_empty() {
            if !card.hours.is_empty() {
                for (i, h) in card.hours.iter().take(4).enumerate() {
                    icons.push((self.icon(h.icon, light, px(22.0))?, 40.0 + 70.0 * i as f32, 120.0, 22.0));
                }
            }
            for (i, d) in card.days.iter().take(2).enumerate() {
                icons.push((self.icon(d.icon, light, px(22.0))?, 96.0, m.rows + 30.0 * i as f32 + 4.0, 22.0));
            }
        }
        Ok(icons)
    }

    /// Pairs BeginDraw with EndDraw even when a brush or layout fails.
    fn paint(&self, card: &Card, m: &Metrics, light: bool, dpi: u32, k: f32, icons: &[(IWICBitmap, f32, f32, f32)]) -> Result<()> {
        let paint = Paint::new(self, card.uv_level, light)?;
        let surface = self.surface.as_ref().expect("surface was just made");
        unsafe {
            self.rt.BindDC(surface.dc, &RECT { left: 0, top: 0, right: surface.size.0, bottom: surface.size.1 })?;
            self.rt.SetDpi(dpi as f32, dpi as f32);
            self.rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.rt.BeginDraw();
            self.rt.Clear(Some(&color([0; 3], 0.0)));
        }
        let drawn = paint.draw(card, m, light, k, icons);
        let ended = unsafe { self.rt.EndDraw(None, None) };
        drawn.and(ended)
    }

    /// Uploads the baked surface; the motion frames after it reuse these pixels.
    fn upload(&self, at: POINT, alpha: u8) -> Result<()> {
        let surface = self.surface.as_ref().expect("baked before show");
        let blend = layer_blend(alpha);
        unsafe {
            UpdateLayeredWindow(self.hwnd, None, Some(&at), Some(&SIZE { cx: surface.size.0, cy: surface.size.1 }), Some(surface.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA)
        }
    }

    /// Moves or blends only: no surface DC, so Windows keeps the uploaded pixels.
    fn present(&self, at: POINT, alpha: u8) {
        let blend = layer_blend(alpha);
        unsafe {
            let _ = UpdateLayeredWindow(self.hwnd, None, Some(&at), None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }

    /// Starts the opening motion, or shows instantly when animations are off or already open.
    fn start_open(&mut self) -> Result<()> {
        if !animations_on() || self.shown >= 1.0 {
            self.shown = 1.0;
            self.anim = None;
            self.frame_timer(false);
            return self.upload(self.at, 255);
        }
        // A reversed open resumes from the rise offset that matches its current alpha.
        let offset = (self.rise as f32 * (1.0 - self.shown)).round() as i32;
        self.upload(POINT { x: self.at.x, y: self.at.y + offset }, alpha(self.shown))?;
        self.anim = Some(Anim { opening: true, start: Instant::now(), from: self.shown });
        self.frame_timer(true);
        Ok(())
    }

    fn show(&mut self, card: &Card, r: (i32, i32, i32, i32), dirty: bool) -> Result<()> {
        let center = POINT { x: (r.0 + r.2) / 2, y: (r.1 + r.3) / 2 };
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        unsafe {
            let mon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(mon, &mut info);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        }
        let dpi = dpi.max(96);
        let light = taskbar_is_light();
        // Redraw only when the data, the theme or the monitor's DPI changed.
        if dirty || self.baked != Some((light, dpi)) {
            self.bake(card, light, dpi)?;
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
        let closing = self.anim.is_some_and(|a| !a.opening);
        if opening && self.visible {
            // New data during the open: swap the pixels at the current frame, keep the motion.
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
            SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW)?;
        }
        Ok(())
    }
}

/// Brushes and formats for one bake; created once per redraw, never per frame.
struct Paint<'a> {
    rt: &'a ID2D1DCRenderTarget,
    ui: &'a Ui,
    text: ID2D1SolidColorBrush,
    dim: ID2D1SolidColorBrush,
    rain: ID2D1SolidColorBrush,
    track: ID2D1SolidColorBrush,
    uv: Option<ID2D1SolidColorBrush>,
    pill: ID2D1LinearGradientBrush,
}

impl<'a> Paint<'a> {
    fn new(ui: &'a Ui, uv_level: Option<u8>, light: bool) -> Result<Paint<'a>> {
        let brush = |rgb: [u8; 3], a: f32| unsafe { ui.rt.CreateSolidColorBrush(&color(rgb, a), None) };
        let text_rgb = if light { [26; 3] } else { [255; 3] };
        let rain_rgb = if light { [0x09, 0x69, 0xDA] } else { [0x4A, 0xA3, 0xFF] };
        let hot_rgb = if light { [0xBC, 0x4C, 0x00] } else { [0xF0, 0x88, 0x3E] };
        let text = brush(text_rgb, 1.0)?;
        let dim = brush(if light { [95; 3] } else { [197; 3] }, 1.0)?;
        let rain = brush(rain_rgb, 1.0)?;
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
        Ok(Paint { rt: &ui.rt, ui, text, dim, rain, track, uv, pill })
    }

    fn draw(&self, card: &Card, m: &Metrics, light: bool, k: f32, icons: &[(IWICBitmap, f32, f32, f32)]) -> Result<()> {
        self.shadow(light, m.card_h)?;
        self.body(card, m.card_h, light)?;
        self.icons(icons, k)?;
        self.top(card)?;
        if !card.days.is_empty() {
            if !card.hours.is_empty() {
                self.hours(card);
            }
            self.days(card, m.rows);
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
            let rr = D2D1_ROUNDED_RECT { rect: rect(-i, 3.0 - i, WIDTH + 2.0 * i, h + 2.0 * i), radiusX: 8.0 + i, radiusY: 8.0 + i };
            unsafe { self.rt.FillRoundedRectangle(&rr, &brush); }
        }
        Ok(())
    }

    fn body(&self, card: &Card, h: f32, light: bool) -> Result<()> {
        let bg = unsafe { self.rt.CreateSolidColorBrush(&color(if light { LIGHT_BG } else { DARK_BG }, 1.0), None)? };
        let base = if light { [0; 3] } else { [255; 3] };
        let rim = unsafe { self.rt.CreateSolidColorBrush(&color(blend(base, tint(card.icon), 0.15), 0.18), None)? };
        let round = |inset: f32| D2D1_ROUNDED_RECT { rect: rect(inset, inset, WIDTH - 2.0 * inset, h - 2.0 * inset), radiusX: 8.0, radiusY: 8.0 };
        unsafe {
            self.rt.FillRoundedRectangle(&round(0.0), &bg);
            self.rt.DrawRoundedRectangle(&round(0.5), &rim, 1.0, None);
        }
        Ok(())
    }

    /// Icons land on whole pixels so the cached bitmap is copied, never resampled.
    fn icons(&self, icons: &[(IWICBitmap, f32, f32, f32)], k: f32) -> Result<()> {
        let snap = |v: f32| ((v + MARGIN) * k).round() / k;
        for (bmp, x, y, s) in icons {
            let b = unsafe { self.rt.CreateBitmapFromWicBitmap(bmp, None)? };
            let side = (s * k).round() / k;
            let (x, y) = (snap(*x), snap(*y));
            let dst = D2D_RECT_F { left: x, top: y, right: x + side, bottom: y + side };
            unsafe { self.rt.DrawBitmap(&b, Some(&dst), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None); }
        }
        Ok(())
    }

    fn top(&self, card: &Card) -> Result<()> {
        self.label(&card.city, &self.ui.city, &self.dim, 84.0, 14.0, 212.0, 18.0);
        self.label(&card.temp, &self.ui.temp, &self.text, 84.0, 30.0, 212.0, 40.0);
        if card.days.is_empty() {
            return Ok(());
        }
        let (line, range) = secondary(card);
        let units: Vec<u16> = line.encode_utf16().collect();
        let layout = unsafe { self.ui.dw.CreateTextLayout(&units, &self.ui.secondary, 212.0, 18.0)? };
        if let (Some(brush), Some((start, length))) = (&self.uv, range) {
            unsafe { layout.SetDrawingEffect(brush, DWRITE_TEXT_RANGE { startPosition: start, length })?; }
        }
        let origin = point!(84.0 + MARGIN, 72.0 + MARGIN);
        unsafe { self.rt.DrawTextLayout(origin, &layout, &self.dim, D2D1_DRAW_TEXT_OPTIONS_CLIP); }
        Ok(())
    }

    fn hours(&self, card: &Card) {
        for i in 0..4 {
            let Some(h) = card.hours.get(i) else { break };
            let x = 16.0 + 70.0 * i as f32;
            self.label(&h.time, &self.ui.hour, &self.dim, x, 102.0, 70.0, 16.0);
            self.label(&h.temp, &self.ui.hour_temp, &self.text, x, 144.0, 70.0, 18.0);
            if !h.rain.is_empty() {
                self.label(&h.rain, &self.ui.hour, &self.rain, x, 162.0, 70.0, 16.0);
            }
        }
    }

    fn days(&self, card: &Card, rows: f32) {
        let gmin = card.days.iter().take(2).map(|d| d.lo).fold(f64::INFINITY, f64::min);
        let gmax = card.days.iter().take(2).map(|d| d.hi).fold(f64::NEG_INFINITY, f64::max);
        for (i, d) in card.days.iter().take(2).enumerate() {
            let y = rows + 30.0 * i as f32;
            self.label(d.name, &self.ui.day, &self.text, 16.0, y + 5.0, 80.0, 20.0);
            self.label(&format!("{:.0}\u{b0}", d.lo), &self.ui.day_lo, &self.dim, 124.0, y + 5.0, 40.0, 20.0);
            self.label(&format!("{:.0}\u{b0}", d.hi), &self.ui.day_hi, &self.text, 222.0, y + 5.0, 40.0, 20.0);
            self.label(&d.rain, &self.ui.day_rain, &self.dim, 262.0, y + 5.0, 34.0, 20.0);
            let (a, b) = pill_range(d.lo, d.hi, gmin, gmax);
            let track = D2D1_ROUNDED_RECT { rect: rect(PILL_X, y + 13.0, PILL_W, PILL_H), radiusX: 2.0, radiusY: 2.0 };
            let fill = D2D1_ROUNDED_RECT { rect: rect(PILL_X + a, y + 13.0, b - a, PILL_H), radiusX: 2.0, radiusY: 2.0 };
            unsafe {
                self.rt.FillRoundedRectangle(&track, &self.track);
                self.rt.FillRoundedRectangle(&fill, &self.pill);
            }
        }
    }

    fn footer(&self, text: &str, y: f32) {
        self.label(text, &self.ui.footer, &self.dim, 16.0, y, 280.0, 18.0);
    }

    fn label(&self, s: &str, f: &IDWriteTextFormat, b: &ID2D1SolidColorBrush, x: f32, y: f32, w: f32, h: f32) {
        let s: Vec<u16> = s.encode_utf16().collect();
        unsafe { self.rt.DrawText(&s, f, &rect(x, y, w, h), b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL); }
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

