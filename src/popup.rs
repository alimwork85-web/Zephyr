//! The hover card: a small borderless window above the tray icon with the 3D weather
//! icons from assets/weather. It runs on its own thread with its own message loop, like
//! the city picker, and follows the taskbar's light or dark theme.

use native_windows_gui as nwg;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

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
static SENDER: OnceLock<nwg::NoticeSender> = OnceLock::new();
static RUNNING: AtomicBool = AtomicBool::new(false);
const DELAY: Duration = Duration::from_millis(300);
const DARK_BG: [u8; 3] = [32, 32, 32];
const LIGHT_BG: [u8; 3] = [249, 249, 249];

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

fn poke() {
    if let Some(s) = SENDER.get() {
        s.notice();
    }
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

fn bitmap(name: &str, light: bool, px: u32) -> Result<nwg::Bitmap, nwg::NwgError> {
    let decoder = nwg::ImageDecoder::new()?;
    let frame = decoder.from_stream(icon_png(name, light))?.frame(0)?;
    decoder.resize_image(&frame, [px, px])?.as_bitmap()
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

fn colorref([r, g, b]: [u8; 3]) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

mod ffi {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct Point {
        pub x: i32,
        pub y: i32,
    }
    #[repr(C)]
    pub struct MonitorInfo {
        pub size: u32,
        pub monitor: Rect,
        pub work: Rect,
        pub flags: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        pub fn GetCursorPos(p: *mut Point) -> i32;
        pub fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        pub fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        pub fn MonitorFromPoint(p: Point, flags: u32) -> isize;
        pub fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        pub fn GetClientRect(hwnd: isize, r: *mut Rect) -> i32;
        pub fn FillRect(hdc: isize, r: *const Rect, brush: isize) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        pub fn CreateSolidBrush(color: u32) -> isize;
        pub fn DeleteObject(obj: isize) -> i32;
        pub fn SetTextColor(hdc: isize, color: u32) -> u32;
        pub fn SetBkColor(hdc: isize, color: u32) -> u32;
    }
    #[link(name = "shcore")]
    extern "system" {
        pub fn GetDpiForMonitor(monitor: isize, kind: u32, x: *mut u32, y: *mut u32) -> i32;
    }
    #[link(name = "dwmapi")]
    extern "system" {
        pub fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const u32, size: u32) -> i32;
    }
}

const WIDTH: i32 = 288;

#[derive(Default)]
struct Ui {
    window: nwg::Window,
    big: nwg::ImageFrame,
    city: nwg::Label,
    temp: nwg::Label,
    day_icon: [nwg::ImageFrame; 2],
    day_name: [nwg::Label; 2],
    day_temps: [nwg::Label; 2],
    day_rain: [nwg::Label; 2],
    footer: nwg::Label,
    notice: nwg::Notice,
    timer: nwg::AnimationTimer,
    // Kept alive while shown: the controls only borrow these handles.
    bitmaps: RefCell<Vec<nwg::Bitmap>>,
    fonts: RefCell<Vec<nwg::Font>>,
    brush: Rc<Cell<isize>>,
    light: Rc<Cell<bool>>,
    visible: Cell<bool>,
    polling: Cell<bool>,
}

fn hwnd(h: &nwg::ControlHandle) -> isize {
    h.hwnd().map_or(0, |h| h as isize)
}

impl Ui {
    fn hide(&self) {
        if self.visible.replace(false) {
            unsafe { ffi::ShowWindow(hwnd(&self.window.handle), 0) };
        }
    }

    fn poll(&self, on: bool) {
        if self.polling.replace(on) != on {
            if on { self.timer.start() } else { self.timer.stop() }
        }
    }

    fn tick(&self) {
        let mut s = shared();
        let Some(r) = s.hover else {
            drop(s);
            self.poll(false);
            return self.hide();
        };
        let mut p = ffi::Point::default();
        unsafe { ffi::GetCursorPos(&mut p) };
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
        if let Some(card) = card.filter(|_| dirty || !self.visible.get()) {
            let _ = self.show(&card, r);
        }
    }

    fn show(&self, card: &Card, r: (i32, i32, i32, i32)) -> Result<(), nwg::NwgError> {
        let center = ffi::Point { x: (r.0 + r.2) / 2, y: (r.1 + r.3) / 2 };
        let mut info = ffi::MonitorInfo { size: std::mem::size_of::<ffi::MonitorInfo>() as u32, monitor: Default::default(), work: Default::default(), flags: 0 };
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        unsafe {
            let mon = ffi::MonitorFromPoint(center, 2);
            ffi::GetMonitorInfoW(mon, &mut info);
            ffi::GetDpiForMonitor(mon, 0, &mut dpi, &mut dpi_y);
        }
        let k = dpi.max(96) as f64 / 96.0;
        let s = |v: i32| (v as f64 * k).round() as i32;

        let light = taskbar_is_light();
        if self.brush.get() == 0 || self.light.get() != light {
            unsafe {
                if self.brush.get() != 0 {
                    ffi::DeleteObject(self.brush.get());
                }
                self.brush.set(ffi::CreateSolidBrush(colorref(if light { LIGHT_BG } else { DARK_BG })));
            }
            self.light.set(light);
        }

        let font = |size: i32, weight: u32| -> Result<nwg::Font, nwg::NwgError> {
            let mut f = nwg::Font::default();
            nwg::Font::builder().family("Segoe UI").size_absolute(s(size) as u32).weight(weight).build(&mut f)?;
            Ok(f)
        };
        let (small, body, big) = (font(13, 400)?, font(15, 400)?, font(32, 600)?);
        let place = |l: &nwg::Label, f: &nwg::Font, x: i32, y: i32, w: i32, h: i32, text: &str| {
            l.set_font(Some(f));
            l.set_position(s(x), s(y));
            l.set_size(s(w) as u32, s(h) as u32);
            l.set_text(text);
        };
        let mut bitmaps = vec![bitmap(card.icon, light, s(56) as u32)?];
        self.big.set_position(s(14), s(14));
        self.big.set_size(s(56) as u32, s(56) as u32);
        place(&self.city, &small, 84, 14, 190, 20, &card.city);
        place(&self.temp, &big, 84, 32, 190, 44, &card.temp);
        for i in 0..2 {
            let day = card.days.get(i);
            let y = 86 + 34 * i as i32;
            if let Some(d) = day {
                bitmaps.push(bitmap(d.icon, light, s(28) as u32)?);
                self.day_icon[i].set_position(s(18), s(y));
                self.day_icon[i].set_size(s(28) as u32, s(28) as u32);
                place(&self.day_name[i], &body, 56, y + 3, 84, 22, d.name);
                place(&self.day_temps[i], &body, 140, y + 3, 68, 22, &d.temps);
                place(&self.day_rain[i], &small, 210, y + 5, 64, 20, &d.rain);
            }
            for c in [&self.day_name[i], &self.day_temps[i], &self.day_rain[i]] {
                c.set_visible(day.is_some());
            }
            self.day_icon[i].set_visible(day.is_some());
        }
        let footer_y = if card.days.is_empty() { 82 } else { 156 };
        place(&self.footer, &small, 16, footer_y, 258, 20, &card.footer);

        self.big.set_bitmap(Some(&bitmaps[0]));
        for (i, b) in bitmaps.iter().skip(1).enumerate() {
            self.day_icon[i].set_bitmap(Some(b));
        }
        *self.bitmaps.borrow_mut() = bitmaps;
        *self.fonts.borrow_mut() = vec![small, body, big];

        // Above the icon when there is room (bottom taskbar), else below it; always inside the work area.
        let (w, h, gap, wa) = (s(WIDTH), s(footer_y + 30), s(8), info.work);
        let x = (center.x - w / 2).clamp(wa.left + gap, (wa.right - w - gap).max(wa.left));
        let mut y = r.1.min(wa.bottom) - h - gap;
        if y < wa.top {
            y = r.3.max(wa.top) + gap;
        }
        let y = y.clamp(wa.top, (wa.bottom - h).max(wa.top));
        unsafe {
            // HWND_TOPMOST, SWP_NOACTIVATE | SWP_SHOWWINDOW: never take focus from the user's app.
            ffi::SetWindowPos(hwnd(&self.window.handle), -1, x, y, w, h, 0x10 | 0x40);
        }
        self.window.invalidate();
        self.visible.set(true);
        Ok(())
    }
}

fn run(ready: &std::sync::mpsc::Sender<bool>) -> Result<(), nwg::NwgError> {
    nwg::init()?;
    let mut ui = Ui::default();
    // WS_EX_TOPMOST | WS_EX_TOOLWINDOW (no taskbar button) | WS_EX_NOACTIVATE.
    nwg::Window::builder()
        .flags(nwg::WindowFlags::POPUP)
        .ex_flags(0x8 | 0x80 | 0x0800_0000)
        .size((WIDTH, 186))
        .title("HoverSky")
        .build(&mut ui.window)?;
    let parent = &ui.window;
    nwg::ImageFrame::builder().parent(parent).build(&mut ui.big)?;
    for i in 0..2 {
        nwg::ImageFrame::builder().parent(parent).build(&mut ui.day_icon[i])?;
    }
    let mut labels: Vec<&mut nwg::Label> = vec![&mut ui.city, &mut ui.temp, &mut ui.footer];
    for (a, (b, c)) in ui.day_name.iter_mut().zip(ui.day_temps.iter_mut().zip(ui.day_rain.iter_mut())) {
        labels.extend([a, b, c]);
    }
    for l in labels {
        nwg::Label::builder().parent(parent).text("").build(l)?;
    }
    nwg::Notice::builder().parent(parent).build(&mut ui.notice)?;
    nwg::AnimationTimer::builder()
        .parent(parent)
        .interval(Duration::from_millis(100))
        .active(false)
        .build(&mut ui.timer)?;

    let win = hwnd(&ui.window.handle);
    let corner = 2u32; // DWMWCP_ROUND: Windows 11 rounds and outlines the card; ignored on Windows 10.
    unsafe { ffi::DwmSetWindowAttribute(win, 33, &corner, 4) };

    let secondary: Vec<isize> = [&ui.city, &ui.footer, &ui.day_rain[0], &ui.day_rain[1]].iter().map(|l| hwnd(&l.handle)).collect();
    let (brush, light) = (Rc::clone(&ui.brush), Rc::clone(&ui.light));
    let _raw = nwg::bind_raw_event_handler(&ui.window.handle, 0x1_0000, move |h, msg, w, l| {
        let colors = |light: bool| if light { (0x1A1A1A, 0x5F5F5F, LIGHT_BG) } else { (0xFFFFFF, 0xC5C5C5, DARK_BG) };
        let (text, dim, bg) = colors(light.get());
        match msg {
            0x0014 => {
                // WM_ERASEBKGND: paint the card color behind every control.
                let mut rc = ffi::Rect::default();
                unsafe {
                    ffi::GetClientRect(h as isize, &mut rc);
                    ffi::FillRect(w as isize, &rc, brush.get());
                }
                Some(1)
            }
            0x0138 => {
                // WM_CTLCOLORSTATIC: label text color on the card color (gray is the same both ways).
                let fg = if secondary.contains(&(l as isize)) { dim } else { text };
                unsafe {
                    ffi::SetTextColor(w as isize, fg);
                    ffi::SetBkColor(w as isize, colorref(bg));
                }
                Some(brush.get())
            }
            _ => None,
        }
    })?;

    let ui = Rc::new(ui);
    let _ = SENDER.set(ui.notice.sender());
    let handler_ui = Rc::clone(&ui);
    let handler = nwg::full_bind_event_handler(&ui.window.handle, move |evt, _data, handle| {
        let u = &handler_ui;
        match evt {
            nwg::Event::OnNotice if handle == u.notice.handle => u.tick(),
            nwg::Event::OnTimerTick if handle == u.timer.handle => u.tick(),
            _ => {}
        }
    });
    let _ = ready.send(true);
    nwg::dispatch_thread_events();
    nwg::unbind_event_handler(&handler);
    Ok(())
}
