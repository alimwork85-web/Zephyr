#![windows_subsystem = "windows"]

mod autostart;
mod city_dialog;
mod config;
mod icon;
mod popup;
mod weather;

use chrono::Local;
use config::{City, Config, State};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tokio::sync::Notify;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use weather::{NwsAlert, Weather};
use winit::event::Event;
use winit::event_loop::{ControlFlow, EventLoopBuilder};

const REFRESH_EVERY: Duration = Duration::from_secs(30 * 60);
const PROJECT_URL: &str = "https://github.com/alimwork85-web/Zephyr";
const APP_ID: &str = "HoverSky.WeatherTray";
static TOAST_APP_ID: OnceLock<&str> = OnceLock::new();

enum UserEvent {
    Menu(MenuId),
    TrayClick,
    Weather(Result<Weather, String>),
    AirQuality(u32),
    Alerts(Vec<NwsAlert>),
    CityChosen(City),
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Updates the tray tooltip and icon. `failed` only matters when there is no
/// weather to show yet.
fn show(tray: &TrayIcon, cfg: &Config, w: Option<&Weather>, footer: &str, failed: bool) {
    let (tip, icon) = match w {
        Some(w) => (
            weather::format_tooltip(&cfg.city, cfg.celsius, w, footer),
            icon::temperature_icon(w.current_temp, cfg.celsius, w.current_rain || w.rain_starts.is_some()),
        ),
        None => {
            let line = if failed { "Weather unavailable\nRetrying soon..." } else { "Loading weather..." };
            (format!("{}\n{}", cfg.city.name.chars().take(12).collect::<String>(), line), None)
        }
    };
    popup::update(card(cfg, w, footer, failed));
    // The card replaces the tooltip; both at once would cover each other.
    let _ = tray.set_tooltip(if popup::running() { None } else { Some(tip) });
    if let Some(icon) = icon.or_else(icon::app_icon) {
        let _ = tray.set_icon(Some(icon));
    }
}

fn card(cfg: &Config, w: Option<&Weather>, footer: &str, failed: bool) -> popup::Card {
    let u = if cfg.celsius { "C" } else { "F" };
    let Some(w) = w else {
        let line = if failed { "Weather unavailable, retrying soon" } else { "Loading weather..." };
        return popup::Card { city: cfg.city.name.clone(), temp: "--".into(), icon: "cloudy", footer: line.into(), ..Default::default() };
    };
    let day = |name, icon, max: f64, min: f64, rain: u32| popup::Day {
        name,
        icon,
        temps: format!("{max:.0}\u{b0} / {min:.0}\u{b0}"),
        rain: if rain > 0 { format!("{rain}% rain") } else { String::new() },
    };
    let mut footer = footer.replacen("Upd ", "Updated ", 1);
    if let Some(t) = &w.rain_starts {
        footer = format!("Rain from {t}  \u{b7}  {footer}");
    }
    let third = weather::third_stat(w).unwrap_or_default();
    popup::Card {
        city: cfg.city.name.clone(),
        temp: format!("{:.1}\u{b0}{u}", w.current_temp),
        icon: w.current_sky,
        days: vec![
            day("Today", w.today_sky, w.today_max, w.today_min, w.today_rain_prob),
            day("Tomorrow", w.tomorrow_sky, w.tomorrow_max, w.tomorrow_min, w.tomorrow_rain_prob),
        ],
        footer,
        wind: weather::wind_text(w.wind_kmh, cfg.celsius),
        humidity: w.humidity.map(|h| format!("{h}%")).unwrap_or_default(),
        uv_level: third.starts_with("UV").then(|| weather::uv_level(w.uv.unwrap_or(0.0))),
        third,
        hours: w
            .stations
            .iter()
            .map(|s| popup::Hour {
                time: weather::hour_label(s.hour, cfg.celsius),
                icon: s.sky,
                temp: format!("{:.0}\u{b0}", s.temp),
                rain: if s.rain_prob >= 20 { format!("{}%", s.rain_prob) } else { String::new() },
            })
            .collect(),
    }
}

fn notify_rain(city: &City, at: &str) {
    let mut n = notify_rust::Notification::new();
    if let Some(id) = TOAST_APP_ID.get() {
        n.app_id(id);
    }
    let _ = n
        .summary(&format!("Rain expected around {at} in {}", city.name))
        .body("Within the next hour. Take an umbrella.")
        .show();
}

fn notify_air(city: &City, aqi: u32) {
    let mut n = notify_rust::Notification::new();
    if let Some(id) = TOAST_APP_ID.get() {
        n.app_id(id);
    }
    let _ = n
        .summary(&format!(
            "Air quality in {}: {} (AQI {aqi})",
            city.name,
            weather::aqi_category(aqi)
        ))
        .show();
}

fn notify_alert(a: &NwsAlert) {
    let mut n = notify_rust::Notification::new();
    if let Some(id) = TOAST_APP_ID.get() {
        n.app_id(id);
    }
    n.summary(&a.event);
    if let Some(headline) = &a.headline {
        n.body(headline);
    }
    let _ = n.show();
}

fn notify_extreme(city: &City, kind: &str, temp: f64, celsius: bool) {
    let mut n = notify_rust::Notification::new();
    if let Some(id) = TOAST_APP_ID.get() {
        n.app_id(id);
    }
    let unit = if celsius { "C" } else { "F" };
    let word = if kind == "Frost" { "low" } else { "high" };
    let _ = n
        .summary(&format!("{kind} tomorrow in {}: {word} {temp:.0}\u{b0}{unit}", city.name))
        .show();
}

/// ISO date used for the "already alerted today" checks.
fn today_iso() -> String {
    Local::now().date_naive().to_string()
}

/// Saves the alert memory; called only where one of these values changes.
fn persist(
    rain_alerted: bool,
    air_alerted_on: &Option<String>,
    extreme_alerted_on: &Option<String>,
    seen_alerts: &[String],
) {
    State {
        rain_alerted,
        air_alerted_on: air_alerted_on.clone(),
        extreme_alerted_on: extreme_alerted_on.clone(),
        seen_alerts: seen_alerts.to_vec(),
    }
    .save();
}

/// Windy opens at the city's coordinates; `format!` keeps the decimal point.
fn open_forecast(city: &City) {
    let url = format!("https://www.windy.com/?{:.3},{:.3},10", city.latitude, city.longitude);
    let _ = std::process::Command::new("explorer").arg(url).spawn();
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Runtime::new()?;
    let client = weather::http_client();
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();

    let mut cfg = Config::load();
    let shared = Arc::new(Mutex::new(cfg.clone()));
    let refresh = Arc::new(Notify::new());

    // Names the notification sender; without it Windows shows "Windows PowerShell".
    if autostart::register_app_id(APP_ID) {
        let _ = TOAST_APP_ID.set(APP_ID);
    }

    let refresh_item = MenuItem::new("Refresh Now", true, None);
    let city_item = MenuItem::new("Change City...", true, None);
    let celsius_item = CheckMenuItem::new("Use Celsius (\u{b0}C)", true, cfg.celsius, None);
    let alerts_item = CheckMenuItem::new("Rain alerts", true, cfg.rain_alerts, None);
    let air_item = CheckMenuItem::new("Air quality alerts", true, cfg.air_alerts, None);
    let severe_item = CheckMenuItem::new("Severe weather alerts", true, cfg.severe_alerts, None);
    let extreme_item = CheckMenuItem::new("Frost / heat alerts", true, cfg.extreme_alerts, None);
    // If "Start with Windows" is on, re-register this EXE's current path so the
    // entry never points at an old, moved or deleted file.
    autostart::migrate_legacy();
    let start_with_windows = autostart::is_enabled();
    if start_with_windows {
        let _ = autostart::set(true);
    }
    let startup_item = CheckMenuItem::new("Start with Windows", true, start_with_windows, None);
    let about_item = MenuItem::new(format!("HoverSky v{} - project page", env!("CARGO_PKG_VERSION")), true, None);
    let exit_item = MenuItem::new("Exit", true, None);

    let menu = Menu::new();
    menu.append_items(&[
        &refresh_item,
        &city_item,
        &PredefinedMenuItem::separator(),
        &celsius_item,
        &alerts_item,
        &air_item,
        &severe_item,
        &extreme_item,
        &startup_item,
        &PredefinedMenuItem::separator(),
        &about_item,
        &exit_item,
    ])?;

    let start_icon = icon::app_icon()
        .or_else(|| icon::temperature_icon(20.0, true, false))
        .ok_or("could not create the tray icon")?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(format!("{}\nLoading weather...", cfg.city.name.chars().take(12).collect::<String>()))
        .with_icon(start_icon)
        .build()?;
    if popup::start() {
        let _ = tray.set_tooltip(None::<String>);
        popup::update(card(&cfg, None, "", false));
    }

    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let _ = menu_proxy.send_event(UserEvent::Menu(e.id));
    }));

    // Windows opens the menu on right-button down itself, so a left click is free.
    let tray_proxy = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        match &e {
            TrayIconEvent::Enter { rect, .. } | TrayIconEvent::Move { rect, .. } => popup::hover(rect),
            TrayIconEvent::Click { .. } => popup::dismiss(),
            _ => {}
        }
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = e
        {
            let _ = tray_proxy.send_event(UserEvent::TrayClick);
        }
    }));

    // Background fetcher: fetches now, then every 30 minutes (after a failure it retries
    // quickly, 5s then doubling up to 2 minutes, since the network may not be up yet at boot),
    // or immediately whenever `refresh` is notified.
    {
        let (client, shared, refresh, proxy) = (client.clone(), shared.clone(), refresh.clone(), proxy.clone());
        rt.spawn(async move {
            let mut failures = 0u32;
            let mut aqi_day: Option<chrono::NaiveDate> = None;
            loop {
                let current = lock(&shared).clone();
                let result = weather::fetch_weather(&client, &current).await;
                let ok = result.is_ok();
                let wait = if ok {
                    failures = 0;
                    REFRESH_EVERY
                } else {
                    failures += 1;
                    weather::retry_delay(failures)
                };
                if proxy.send_event(UserEvent::Weather(result)).is_err() {
                    break;
                }
                // Air quality changes slowly, so one successful fetch a day is enough.
                let today = Local::now().date_naive();
                if ok && aqi_day != Some(today) {
                    if let Ok(aqi) = weather::fetch_aqi(&client, &current.city).await {
                        aqi_day = Some(today);
                        if proxy.send_event(UserEvent::AirQuality(aqi)).is_err() {
                            break;
                        }
                    }
                }
                // Official warnings change any time; ask on every successful pass.
                if ok {
                    if let Ok(alerts) = weather::fetch_nws_alerts(&client, &current.city).await {
                        if proxy.send_event(UserEvent::Alerts(alerts)).is_err() {
                            break;
                        }
                    }
                }
                let deadline = Local::now() + chrono::Duration::from_std(wait).unwrap_or_default();
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = refresh.notified() => {}
                    // The monotonic sleep keeps running through a laptop suspend, so the
                    // wall clock is checked instead: wake up soon after it passes.
                    _ = async {
                        loop {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                            if Local::now() >= deadline {
                                break;
                            }
                        }
                    } => {}
                }
            }
        });
    }

    let rt_handle = rt.handle().clone();
    let mut latest: Option<Weather> = None;
    let saved = State::load();
    let mut rain_alerted = saved.rain_alerted;
    let mut air_alerted_on = saved.air_alerted_on;
    let mut extreme_alerted_on = saved.extreme_alerted_on;
    let mut seen_alerts = saved.seen_alerts;

    event_loop.run(move |event, elwt| {
        elwt.set_control_flow(ControlFlow::Wait);
        let Event::UserEvent(event) = event else { return };

        // Saves settings and makes the next fetch use them.
        let apply = |cfg: &Config| {
            cfg.save();
            *lock(&shared) = cfg.clone();
            refresh.notify_one();
        };

        match event {
            UserEvent::TrayClick => open_forecast(&cfg.city),
            UserEvent::Weather(Ok(w)) => {
                let updated = Local::now().format("%H:%M").to_string();
                show(&tray, &cfg, Some(&w), &format!("Upd {updated}"), false);
                // One alert per rain episode; a dry forecast ends the episode.
                if let Some(at) = &w.rain_starts {
                    if cfg.rain_alerts && !rain_alerted {
                        notify_rain(&cfg.city, at);
                        rain_alerted = true;
                        persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts);
                    }
                } else if rain_alerted {
                    rain_alerted = false;
                    persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts);
                }
                let today = today_iso();
                if cfg.extreme_alerts && extreme_alerted_on.as_deref() != Some(today.as_str()) {
                    if let Some(kind) = weather::extreme_tomorrow(&w, cfg.celsius) {
                        let temp = if kind == "Frost" { w.tomorrow_min } else { w.tomorrow_max };
                        notify_extreme(&cfg.city, kind, temp, cfg.celsius);
                        extreme_alerted_on = Some(today);
                        persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts);
                    }
                }
                latest = Some(w);
            }
            UserEvent::Weather(Err(_)) => match &latest {
                Some(w) => show(&tray, &cfg, Some(w), "Offline", true),
                None => show(&tray, &cfg, None, "", true),
            },
            UserEvent::AirQuality(aqi) => {
                let today = today_iso();
                if cfg.air_alerts && aqi >= 101 && air_alerted_on.as_deref() != Some(today.as_str()) {
                    notify_air(&cfg.city, aqi);
                    air_alerted_on = Some(today);
                    persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts);
                }
            }
            UserEvent::Alerts(alerts) => {
                for alert in alerts {
                    if seen_alerts.contains(&alert.id) {
                        continue;
                    }
                    seen_alerts.push(alert.id.clone());
                    if cfg.severe_alerts {
                        notify_alert(&alert);
                    }
                    persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts);
                }
            }
            UserEvent::CityChosen(city) => {
                cfg.city = city;
                latest = None;
                rain_alerted = false;
                seen_alerts.clear();
                persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts);
                show(&tray, &cfg, None, "", false);
                apply(&cfg);
            }
            UserEvent::Menu(id) => {
                if id == *refresh_item.id() {
                    refresh.notify_one();
                } else if id == *city_item.id() {
                    let p = proxy.clone();
                    city_dialog::open(rt_handle.clone(), client.clone(), move |c| {
                        let _ = p.send_event(UserEvent::CityChosen(c));
                    });
                } else if id == *celsius_item.id() {
                    cfg.celsius = !cfg.celsius;
                    celsius_item.set_checked(cfg.celsius);
                    latest = None;
                    show(&tray, &cfg, None, "", false);
                    apply(&cfg);
                } else if id == *alerts_item.id() {
                    cfg.rain_alerts = !cfg.rain_alerts;
                    alerts_item.set_checked(cfg.rain_alerts);
                    cfg.save();
                    *lock(&shared) = cfg.clone();
                } else if id == *air_item.id() {
                    cfg.air_alerts = !cfg.air_alerts;
                    air_item.set_checked(cfg.air_alerts);
                    cfg.save();
                    *lock(&shared) = cfg.clone();
                } else if id == *severe_item.id() {
                    cfg.severe_alerts = !cfg.severe_alerts;
                    severe_item.set_checked(cfg.severe_alerts);
                    cfg.save();
                    *lock(&shared) = cfg.clone();
                } else if id == *extreme_item.id() {
                    cfg.extreme_alerts = !cfg.extreme_alerts;
                    extreme_item.set_checked(cfg.extreme_alerts);
                    cfg.save();
                    *lock(&shared) = cfg.clone();
                } else if id == *startup_item.id() {
                    let _ = autostart::set(!autostart::is_enabled());
                    startup_item.set_checked(autostart::is_enabled());
                } else if id == *about_item.id() {
                    let _ = std::process::Command::new("explorer").arg(PROJECT_URL).spawn();
                } else if id == *exit_item.id() {
                    elwt.exit();
                }
            }
        }
    })?;

    Ok(())
}
