//! The hover card: a small borderless window above the tray icon with the 3D weather
//! icons from assets/weather. It runs on its own thread with its own message loop and
//! follows the taskbar's light or dark theme. Direct2D draws the card once into a cached
//! surface; a layered window shows that surface, so hovering costs no drawing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::core::{w, Error, Result};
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
// shortcut: the new fields are read once the Direct2D card lands (layout step); drop this allow then.
#[allow(dead_code)]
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
#[allow(dead_code)]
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
    pub temps: String,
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
const DELAY: Duration = Duration::from_millis(300);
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

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

const WIDTH: f32 = 288.0;
const WM_POKE: u32 = WM_APP + 1;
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

struct Ui {
    hwnd: HWND,
    d2d: ID2D1Factory,
    wic: IWICImagingFactory,
    rt: ID2D1DCRenderTarget,
    small: IDWriteTextFormat,
    body: IDWriteTextFormat,
    big: IDWriteTextFormat,
    surface: Option<Surface>,
    /// Decoded icons by (name, pixel size), valid for the theme and DPI in `icons_for`.
    icons: HashMap<(&'static str, u32), IWICBitmap>,
    icons_for: (bool, u32),
    /// Theme and DPI the surface was last drawn for.
    baked: Option<(bool, u32)>,
    visible: bool,
    polling: bool,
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
            let font = |size: f32, weight: DWRITE_FONT_WEIGHT| -> Result<IDWriteTextFormat> {
                let f = dw.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"))?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(f)
            };
            let (small, body, big) = (font(13.0, DWRITE_FONT_WEIGHT_NORMAL)?, font(15.0, DWRITE_FONT_WEIGHT_NORMAL)?, font(32.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?);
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
            Ok(Ui { hwnd, d2d, wic, rt, small, body, big, surface: None, icons: HashMap::new(), icons_for: (false, 0), baked: None, visible: false, polling: false })
        }
    }

    fn hide(&mut self) {
        if std::mem::take(&mut self.visible) {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn poll(&mut self, on: bool) {
        if std::mem::replace(&mut self.polling, on) != on {
            unsafe {
                if on {
                    SetTimer(Some(self.hwnd), 1, 100, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), 1);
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
        if s.since.map_or(true, |t| t.elapsed() < DELAY) {
            return;
        }
        let dirty = std::mem::take(&mut s.dirty);
        let card = s.card.clone();
        drop(s);
        if let Some(card) = card.filter(|_| dirty || !self.visible) {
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
        let footer_y = if card.days.is_empty() { 82.0 } else { 156.0 };
        let (w_dip, h_dip) = (WIDTH, footer_y + 30.0);
        let size = ((w_dip * k).round() as i32, (h_dip * k).round() as i32);
        if self.surface.as_ref().map(|s| s.size) != Some(size) {
            self.surface = None;
            self.surface = Some(Surface::new(size.0, size.1)?);
        }
        // Decode before drawing so a failure never leaves BeginDraw open.
        let mut icons = vec![(self.icon(card.icon, light, (56.0 * k).round() as u32)?, 14.0, 14.0, 56.0)];
        for (i, d) in card.days.iter().take(2).enumerate() {
            icons.push((self.icon(d.icon, light, (28.0 * k).round() as u32)?, 18.0, 86.0 + 34.0 * i as f32, 28.0));
        }

        let (bg, text, dim, rim) = if light {
            (color(LIGHT_BG, 1.0), color([26; 3], 1.0), color([95; 3], 1.0), color([0; 3], 0.10))
        } else {
            (color(DARK_BG, 1.0), color([255; 3], 1.0), color([197; 3], 1.0), color([255; 3], 0.10))
        };
        let surface = self.surface.as_ref().expect("surface was just made");
        let rt = &self.rt;
        unsafe {
            rt.BindDC(surface.dc, &RECT { left: 0, top: 0, right: size.0, bottom: size.1 })?;
            rt.SetDpi(dpi as f32, dpi as f32);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.BeginDraw();
            rt.Clear(Some(&color([0; 3], 0.0)));
            let brush = |c: D2D1_COLOR_F| rt.CreateSolidColorBrush(&c, None);
            let (bg, text, dim, rim) = (brush(bg)?, brush(text)?, brush(dim)?, brush(rim)?);
            let card_rect = D2D1_ROUNDED_RECT { rect: rect(0.5, 0.5, w_dip - 1.0, h_dip - 1.0), radiusX: 8.0, radiusY: 8.0 };
            rt.FillRoundedRectangle(&card_rect, &bg);
            rt.DrawRoundedRectangle(&card_rect, &rim, 1.0, None);

            // Icons land on whole pixels so the cached bitmap is copied, never resampled.
            let snap = |v: f32| (v * k).round() / k;
            for (bmp, x, y, s) in &icons {
                let b = rt.CreateBitmapFromWicBitmap(bmp, None)?;
                let side = (s * k).round() / k;
                rt.DrawBitmap(&b, Some(&rect(snap(*x), snap(*y), side, side)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            }
            let label = |s: &str, f: &IDWriteTextFormat, b: &ID2D1SolidColorBrush, x: f32, y: f32, w: f32, h: f32| {
                let s: Vec<u16> = s.encode_utf16().collect();
                rt.DrawText(&s, f, &rect(x, y, w, h), b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
            };
            label(&card.city, &self.small, &dim, 84.0, 14.0, 190.0, 20.0);
            label(&card.temp, &self.big, &text, 84.0, 32.0, 190.0, 44.0);
            for (i, d) in card.days.iter().take(2).enumerate() {
                let y = 86.0 + 34.0 * i as f32;
                label(d.name, &self.body, &text, 56.0, y + 3.0, 84.0, 22.0);
                label(&d.temps, &self.body, &text, 140.0, y + 3.0, 68.0, 22.0);
                label(&d.rain, &self.small, &dim, 210.0, y + 5.0, 64.0, 20.0);
            }
            label(&card.footer, &self.small, &dim, 16.0, footer_y, 258.0, 20.0);
            if let Err(e) = rt.EndDraw(None, None) {
                // A lost target (rare with software rendering) gets a fresh one for the next try.
                self.rt = dc_target(&self.d2d)?;
                self.baked = None;
                return Err(e);
            }
        }
        self.baked = Some((light, dpi));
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

        // Above the icon when there is room (bottom taskbar), else below it; always inside the work area.
        let (gap, wa) = ((8.0 * dpi as f32 / 96.0).round() as i32, info.rcWork);
        let x = (center.x - w / 2).clamp(wa.left + gap, (wa.right - w - gap).max(wa.left));
        let mut y = r.1.min(wa.bottom) - h - gap;
        if y < wa.top {
            y = r.3.max(wa.top) + gap;
        }
        let y = y.clamp(wa.top, (wa.bottom - h).max(wa.top));
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        unsafe {
            UpdateLayeredWindow(self.hwnd, None, Some(&POINT { x, y }), Some(&SIZE { cx: w, cy: h }), Some(surface.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA)?;
            // Above other topmost windows (taskbar overflow) without taking focus from the user's app.
            SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW)?;
        }
        self.visible = true;
        Ok(())
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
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
