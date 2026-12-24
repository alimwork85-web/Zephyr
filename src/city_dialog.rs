//! A small native window for picking a city. It runs on its own thread with its
//! own message loop so it never blocks the tray, and reports the choice through
//! the callback given to `open`.

use crate::config::City;
use crate::weather;
use native_windows_gui as nwg;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

static OPEN: AtomicBool = AtomicBool::new(false);

pub fn open(
    rt: tokio::runtime::Handle,
    client: reqwest::Client,
    on_select: impl Fn(City) + Send + 'static,
) {
    if OPEN.swap(true, Ordering::SeqCst) {
        return; // already showing
    }
    std::thread::spawn(move || {
        let _ = run(rt, client, Box::new(on_select));
        OPEN.store(false, Ordering::SeqCst);
    });
}

struct App {
    window: nwg::Window,
    input: nwg::TextInput,
    search: nwg::Button,
    list: nwg::ListBox<String>,
    status: nwg::Label,
    choose: nwg::Button,
    notice: nwg::Notice,
    found: Arc<Mutex<Option<Result<Vec<City>, String>>>>,
    results: RefCell<Vec<City>>,
    rt: tokio::runtime::Handle,
    client: reqwest::Client,
    on_select: Box<dyn Fn(City)>,
}

impl App {
    fn do_search(&self) {
        let query = self.input.text();
        let query = query.trim().to_string();
        if query.chars().count() < 2 {
            self.status.set_text("Type at least 2 letters.");
            return;
        }
        self.search.set_enabled(false);
        self.status.set_text("Searching...");
        // Search off the UI thread so the window keeps responding; the notice
        // wakes the message loop when the result lands.
        let (slot, sender, client) = (
            Arc::clone(&self.found),
            self.notice.sender(),
            self.client.clone(),
        );
        self.rt.spawn(async move {
            let cities = weather::search_cities(&client, &query).await;
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(cities);
            sender.notice();
        });
    }

    fn show_found(&self) {
        let Some(found) = self.found.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        self.search.set_enabled(true);
        match found {
            Ok(cities) if cities.is_empty() => {
                self.results.borrow_mut().clear();
                self.list.set_collection(vec![]);
                self.status.set_text("No city found. Try another spelling.");
            }
            Ok(cities) => {
                self.list.set_collection(cities.iter().map(City::label).collect());
                self.list.set_selection(Some(0));
                self.status.set_text("Select a city, then press Use this city.");
                *self.results.borrow_mut() = cities;
            }
            Err(_) => self.status.set_text("Search failed. Check your internet connection."),
        }
    }

    fn do_choose(&self) {
        let picked = self
            .list
            .selection()
            .and_then(|i| self.results.borrow().get(i).cloned());
        match picked {
            Some(city) => {
                (self.on_select)(city);
                nwg::stop_thread_dispatch();
            }
            None => self.status.set_text("Search and select a city first."),
        }
    }
}

const WM_KEYDOWN_MSG: u32 = 0x0100;
const WM_CHAR_MSG: u32 = 0x0102;
const VK_RETURN_CODE: usize = 0x0D;
const VK_ESCAPE_CODE: usize = 0x1B;
const VK_DOWN_CODE: usize = 0x28;
const INPUT_RAW_HANDLER_ID: usize = 0x1_0001;

/// Raw subclass on the search box: NWG swallows Escape on single-line EDIT controls,
/// and swallowing WM_CHAR for Enter/Escape prevents the default Windows error beep.
fn bind_input_keys(
    input: &nwg::ControlHandle,
    on_enter: impl Fn() + 'static,
    on_escape: impl Fn() + 'static,
    on_down: impl Fn() + 'static,
) -> Result<nwg::RawEventHandler, nwg::NwgError> {
    nwg::bind_raw_event_handler(input, INPUT_RAW_HANDLER_ID, move |_hwnd, msg, w, _l| {
        if msg == WM_KEYDOWN_MSG {
            if w == VK_RETURN_CODE {
                on_enter();
                return Some(0);
            }
            if w == VK_ESCAPE_CODE {
                on_escape();
                return Some(0);
            }
            if w == VK_DOWN_CODE {
                on_down();
                return Some(0);
            }
        } else if msg == WM_CHAR_MSG && (w == VK_RETURN_CODE || w == VK_ESCAPE_CODE) {
            return Some(0);
        }
        None
    })
}

fn run(
    rt: tokio::runtime::Handle,
    client: reqwest::Client,
    on_select: Box<dyn Fn(City)>,
) -> Result<(), nwg::NwgError> {
    nwg::init()?;

    let mut window = nwg::Window::default();
    let mut input = nwg::TextInput::default();
    let mut search = nwg::Button::default();
    let mut list = nwg::ListBox::<String>::default();
    let mut status = nwg::Label::default();
    let mut choose = nwg::Button::default();
    let mut notice = nwg::Notice::default();

    nwg::Window::builder()
        .size((370, 310))
        .position((400, 250))
        .title("HoverSky - Change city")
        .flags(nwg::WindowFlags::WINDOW | nwg::WindowFlags::VISIBLE)
        .build(&mut window)?;
    nwg::TextInput::builder()
        .parent(&window)
        .position((10, 10))
        .size((270, 25))
        .placeholder_text(Some("City name, e.g. London"))
        .focus(true)
        .build(&mut input)?;
    nwg::Button::builder()
        .parent(&window)
        .text("Search")
        .position((290, 10))
        .size((70, 25))
        .build(&mut search)?;
    nwg::ListBox::builder()
        .parent(&window)
        .position((10, 45))
        .size((350, 170))
        .build(&mut list)?;
    nwg::Label::builder()
        .parent(&window)
        .text("Type a city name and press Search.")
        .position((10, 225))
        .size((350, 20))
        .build(&mut status)?;
    nwg::Button::builder()
        .parent(&window)
        .text("Use this city")
        .position((10, 255))
        .size((350, 32))
        .build(&mut choose)?;
    nwg::Notice::builder().parent(&window).build(&mut notice)?;

    let app = Rc::new(App {
        window,
        input,
        search,
        list,
        status,
        choose,
        notice,
        found: Arc::new(Mutex::new(None)),
        results: RefCell::new(Vec::new()),
        rt,
        client,
        on_select,
    });

    let handler_app = Rc::clone(&app);
    let handler = nwg::full_bind_event_handler(&app.window.handle, move |evt, data, handle| {
        use nwg::Event as E;
        let a = &handler_app;
        match evt {
            E::OnWindowClose if handle == a.window.handle => nwg::stop_thread_dispatch(),
            E::OnButtonClick if handle == a.search.handle => a.do_search(),
            E::OnNotice if handle == a.notice.handle => a.show_found(),
            E::OnButtonClick if handle == a.choose.handle => a.do_choose(),
            E::OnListBoxDoubleClick if handle == a.list.handle => a.do_choose(),
            E::OnKeyPress => {
                if let nwg::EventData::OnKey(k) = data {
                    if k == VK_ESCAPE_CODE as u32 {
                        nwg::stop_thread_dispatch();
                    } else if k == VK_RETURN_CODE as u32 && handle == a.list.handle {
                        a.do_choose();
                    }
                }
            }
            _ => {}
        }
    });

    let enter_app = Rc::clone(&app);
    let down_app = Rc::clone(&app);
    let raw_input = bind_input_keys(
        &app.input.handle,
        move || enter_app.do_search(),
        || nwg::stop_thread_dispatch(),
        move || {
            if !down_app.results.borrow().is_empty() {
                down_app.list.set_focus();
            }
        },
    )?;

    nwg::dispatch_thread_events();
    let _ = nwg::unbind_raw_event_handler(&raw_input);
    nwg::unbind_event_handler(&handler);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SendMessageW, GWL_STYLE, LB_GETTOPINDEX, LB_SETTOPINDEX, SB_LINEDOWN,
        WM_KEYDOWN, WM_MOUSEWHEEL, WM_VSCROLL, WS_VSCROLL,
    };

    fn send(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
        unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wp)), Some(LPARAM(lp))).0 }
    }

    fn raw_hwnd(h: &nwg::ControlHandle) -> HWND {
        HWND(h.hwnd().expect("expected hwnd") as *mut _)
    }

    #[test]
    fn dialog_keys_and_listbox_scrolling_work() {
        let _ = nwg::init();
        let mut window = nwg::Window::default();
        let mut input = nwg::TextInput::default();
        let mut list = nwg::ListBox::<String>::default();

        nwg::Window::builder()
            .size((370, 310))
            .position((-2000, -2000))
            .title("Test")
            .flags(nwg::WindowFlags::WINDOW)
            .build(&mut window)
            .unwrap();
        nwg::TextInput::builder()
            .parent(&window)
            .position((10, 10))
            .size((270, 25))
            .build(&mut input)
            .unwrap();
        nwg::ListBox::builder()
            .parent(&window)
            .position((10, 45))
            .size((350, 170))
            .build(&mut list)
            .unwrap();

        let items: Vec<String> = (0..30).map(|i| format!("City {i}")).collect();
        list.set_collection(items);
        list.set_selection(Some(0));

        let list_hwnd = raw_hwnd(&list.handle);
        let style = unsafe { GetWindowLongW(list_hwnd, GWL_STYLE) as u32 };
        assert_ne!(style & WS_VSCROLL.0, 0, "ListBox must have WS_VSCROLL");

        // Standard mouse wheel
        let wheel_down_120 = ((-120i16 as u16) as usize) << 16;
        send(list_hwnd, WM_MOUSEWHEEL, wheel_down_120, 0);
        assert!(send(list_hwnd, LB_GETTOPINDEX, 0, 0) > 0, "wheel should scroll");

        // Precision touchpad fractional wheel
        send(list_hwnd, LB_SETTOPINDEX, 0, 0);
        let wheel_down_30 = ((-30i16 as u16) as usize) << 16;
        for _ in 0..4 {
            send(list_hwnd, WM_MOUSEWHEEL, wheel_down_30, 0);
        }
        assert!(send(list_hwnd, LB_GETTOPINDEX, 0, 0) > 0, "touchpad fractional wheel should scroll");

        // Scrollbar / touch WM_VSCROLL
        send(list_hwnd, LB_SETTOPINDEX, 0, 0);
        send(list_hwnd, WM_VSCROLL, SB_LINEDOWN.0 as usize, 0);
        assert!(send(list_hwnd, LB_GETTOPINDEX, 0, 0) > 0, "WM_VSCROLL should scroll");

        // Keyboard arrows
        send(list_hwnd, LB_SETTOPINDEX, 0, 0);
        for _ in 0..20 {
            send(list_hwnd, WM_KEYDOWN, VK_DOWN_CODE, 0);
        }
        assert!(send(list_hwnd, LB_GETTOPINDEX, 0, 0) > 0, "keyboard arrows should scroll");

        // Raw input key handler intercepts Enter and Escape even though NWG swallows Escape.
        let entered = Rc::new(RefCell::new(false));
        let escaped = Rc::new(RefCell::new(false));
        let e1 = Rc::clone(&entered);
        let e2 = Rc::clone(&escaped);
        let full = nwg::full_bind_event_handler(&window.handle, |_, _, _| {});
        let raw = bind_input_keys(
            &input.handle,
            move || *e1.borrow_mut() = true,
            move || *e2.borrow_mut() = true,
            || {},
        )
        .unwrap();
        let input_hwnd = raw_hwnd(&input.handle);
        send(input_hwnd, WM_KEYDOWN, VK_RETURN_CODE, 0);
        send(input_hwnd, WM_KEYDOWN, VK_ESCAPE_CODE, 0);
        let _ = nwg::unbind_raw_event_handler(&raw);
        nwg::unbind_event_handler(&full);
        assert!(*entered.borrow(), "Enter in TextInput must trigger search");
        assert!(*escaped.borrow(), "Escape in TextInput must close dialog");
    }
}
