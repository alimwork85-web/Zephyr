#![windows_subsystem = "windows"]
#![allow(unexpected_cfgs)]

mod autostart;
mod city_dialog;
mod config;
mod icon;
mod popup;
mod weather;

use chrono::{DateTime, Local, Timelike, Utc};
use config::{City, Config, SeenAlert, State};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use tokio::sync::Notify;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use weather::{NwsAlert, PrecipKind, Weather};
use winit::event::Event;
use winit::event_loop::{ControlFlow, EventLoopBuilder};

const REFRESH_EVERY: Duration = Duration::from_secs(30 * 60);
const PROJECT_URL: &str = "https://github.com/alimwork85-web/Zephyr";
const APP_ID: &str = "HoverSky.WeatherTray";
static TOAST_APP_ID: OnceLock<&str> = OnceLock::new();

/// Shared config plus monotonic generation counters so in-flight fetches from an
/// older city or unit are discarded instead of overwriting newer state.
#[derive(Clone)]
struct SharedConfig {
    cfg: Config,
    config_gen: u64,
    city_gen: u64,
}

impl SharedConfig {
    fn new(cfg: Config) -> Self {
        Self { cfg, config_gen: 0, city_gen: 0 }
    }

    fn set_city(&mut self, cfg: Config) {
        self.cfg = cfg;
        self.config_gen += 1;
        self.city_gen += 1;
    }

    fn set_unit(&mut self, cfg: Config) {
        self.cfg = cfg;
        self.config_gen += 1;
    }

    fn accept_weather(&self, gen: u64) -> bool {
        gen == self.config_gen
    }

    fn accept_city_data(&self, gen: u64) -> bool {
        gen == self.city_gen
    }
}

enum UserEvent {
    Menu(MenuId),
    TrayClick,
    ClockTick,
    Weather(u64, Result<Weather, String>),
    AirQuality(u64, u32),
    Alerts(u64, Vec<NwsAlert>),
    CityChosen(City),
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Formats footer strings (compact for tooltip, readable for card) with last update time.
fn status_footers(last_updated: Option<DateTime<Utc>>, offline: bool) -> (String, String) {
    let Some(dt) = last_updated else {
        return if offline {
            ("Offline".into(), "Offline".into())
        } else {
            (String::new(), String::new())
        };
    };
    let local = dt.with_timezone(&Local);
    let same_day = local.date_naive() == Local::now().date_naive();
    let hm = local.format("%H:%M").to_string();
    if offline {
        if same_day {
            (format!("Offline {hm}"), format!("Offline  \u{b7}  Updated {hm}"))
        } else {
            let day = local.format("%b %d").to_string();
            (format!("Offline {day}"), format!("Offline  \u{b7}  Updated {day} {hm}"))
        }
    } else if same_day {
        (format!("Upd {hm}"), format!("Updated {hm}"))
    } else {
        let day = local.format("%b %d").to_string();
        (format!("Upd {day}"), format!("Updated {day} {hm}"))
    }
}

/// Updates the tray tooltip and icon. `failed` indicates an offline / stale fetch.
fn show(
    tray: &TrayIcon,
    cfg: &Config,
    w: Option<&Weather>,
    last_updated: Option<DateTime<Utc>>,
    failed: bool,
) {
    let Some(city) = cfg.city.as_ref() else {
        let tip = "HoverSky\nNo city selected\nRight-click -> Change City".to_string();
        popup::update(card(cfg, None, last_updated, false));
        let _ = tray.set_tooltip(if popup::running() { None } else { Some(tip) });
        if let Some(icon) = icon::app_icon() {
            let _ = tray.set_icon(Some(icon));
        }
        return;
    };
    let now_utc = Utc::now();
    let local_now = Local::now().naive_local();
    let age_secs = last_updated
        .map(|t| (now_utc - t).num_seconds().max(0))
        .unwrap_or(0);
    let stale = failed || age_secs >= 60 * 60;
    let (tip_footer, _) = status_footers(last_updated, failed);
    let (tip, icon) = match w {
        Some(w) => {
            let city_now = w.city_now(now_utc, local_now);
            let days = w.display_days(city_now.date());
            let rain_soon = matches!(w.active_precip(city_now), Some((_, PrecipKind::Rain)));
            // Do not keep showing an umbrella if the weather snapshot is over an hour old.
            let rain_likely = (w.current_rain && age_secs < 60 * 60) || rain_soon;
            (
                weather::format_tooltip_with_days(city, cfg.celsius, w, &days, &tip_footer),
                icon::temperature_icon(w.current_temp, cfg.celsius, rain_likely, stale),
            )
        }
        None => {
            let line = if failed { "Weather unavailable\nRetrying soon..." } else { "Loading weather..." };
            (format!("{}\n{}", city.name.chars().take(12).collect::<String>(), line), None)
        }
    };
    popup::update(card(cfg, w, last_updated, failed));
    // The card replaces the tooltip; both at once would cover each other.
    let _ = tray.set_tooltip(if popup::running() { None } else { Some(tip) });
    if let Some(icon) = icon.or_else(icon::app_icon) {
        let _ = tray.set_icon(Some(icon));
    }
}

fn card(
    cfg: &Config,
    w: Option<&Weather>,
    last_updated: Option<DateTime<Utc>>,
    failed: bool,
) -> popup::Card {
    let Some(city) = cfg.city.as_ref() else {
        return popup::Card {
            city: "No city selected".into(),
            temp: "--".into(),
            icon: "cloudy",
            footer: "Choose a city to see the weather".into(),
            ..Default::default()
        };
    };
    let u = if cfg.celsius { "C" } else { "F" };
    let Some(w) = w else {
        let line = if failed { "Weather unavailable, retrying soon" } else { "Loading weather..." };
        return popup::Card { city: city.name.clone(), temp: "--".into(), icon: "cloudy", footer: line.into(), ..Default::default() };
    };
    let now_utc = Utc::now();
    let local_now = Local::now().naive_local();
    let city_now = w.city_now(now_utc, local_now);
    let display_days = w.display_days(city_now.date());
    let (_, mut footer) = status_footers(last_updated, failed);
    let footer_has_precip = if let Some((t, kind)) = w.active_precip(city_now) {
        let word = match kind {
            PrecipKind::Rain => "Rain",
            PrecipKind::Snow => "Snow",
        };
        footer = format!("{word} from {t}  \u{b7}  {footer}");
        true
    } else {
        false
    };
    let insight = weather::insight_line(w, city_now, cfg.celsius, footer_has_precip)
        .unwrap_or_default();
    let curve: Vec<popup::CurvePoint> = w
        .next_24h(city_now)
        .into_iter()
        .map(|p| popup::CurvePoint {
            label: weather::hour_label(p.hour, cfg.celsius),
            temp: p.temp,
            rain_prob: p.rain_prob,
        })
        .collect();
    let now_frac = (city_now.minute() as f32 / 60.0).clamp(0.0, 0.99);
    let third = weather::third_stat(w).unwrap_or_default();
    let (sunrise, sunset, daylight_progress) = match display_days.first() {
        Some((_, today)) => match (today.sunrise, today.sunset) {
            (Some(rise), Some(set)) => (
                weather::time_label(rise, cfg.celsius),
                weather::time_label(set, cfg.celsius),
                weather::daylight_progress(rise, set, city_now),
            ),
            _ => (String::new(), String::new(), None),
        },
        None => (String::new(), String::new(), None),
    };
    popup::Card {
        city: city.name.clone(),
        temp: format!("{}\u{b0}{u}", weather::fmt_temp1(w.current_temp)),
        temp_value: Some(w.current_temp),
        temp_unit: if cfg.celsius { "\u{b0}C" } else { "\u{b0}F" },
        icon: w.current_sky,
        insight,
        days: display_days
            .into_iter()
            .map(|(name, d)| popup::Day {
                name,
                icon: d.sky,
                lo: d.min,
                hi: d.max,
                rain: if d.rain_prob > 0 { format!("{}%", d.rain_prob) } else { String::new() },
            })
            .collect(),
        footer,
        wind: weather::wind_text(w.wind_kmh, cfg.celsius),
        humidity: w.humidity.map(|h| format!("{h}%")).unwrap_or_default(),
        uv_level: third.starts_with("UV").then(|| weather::uv_level(w.uv.unwrap_or(0.0))),
        third,
        curve,
        now_frac,
        // Only fall back to 6-hourly stations when the API returned no hourly series at all,
        // never when hourly data expired after 48h+ offline.
        hours: if w.hourly.is_empty() {
            w.stations
                .iter()
                .map(|s| popup::Hour {
                    time: weather::hour_label(s.hour, cfg.celsius),
                    icon: s.sky,
                    temp: format!("{}\u{b0}", weather::fmt_temp0(s.temp)),
                    rain: if s.rain_prob >= 20 { format!("{}%", s.rain_prob) } else { String::new() },
                })
                .collect()
        } else {
            Vec::new()
        },
        sunrise,
        sunset,
        daylight_progress,
    }
}

fn notify_precip(city: &City, at: &str, kind: PrecipKind) {
    let mut n = notify_rust::Notification::new();
    if let Some(id) = TOAST_APP_ID.get() {
        n.app_id(id);
    }
    let (summary, body) = match kind {
        PrecipKind::Rain => (
            format!("Rain expected around {at} in {}", city.name),
            "Within the next hour. Take an umbrella.",
        ),
        PrecipKind::Snow => (
            format!("Snow expected around {at} in {}", city.name),
            "Within the next hour.",
        ),
    };
    let _ = n.summary(&summary).body(body).show();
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
        .summary(&format!(
            "{kind} tomorrow in {}: {word} {}\u{b0}{unit}",
            city.name,
            weather::fmt_temp0(temp)
        ))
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
    seen_alert_meta: &[SeenAlert],
) {
    State {
        rain_alerted,
        air_alerted_on: air_alerted_on.clone(),
        extreme_alerted_on: extreme_alerted_on.clone(),
        seen_alerts: seen_alerts.to_vec(),
        seen_alert_meta: seen_alert_meta.to_vec(),
    }
    .save();
}

/// Windy opens at the city's coordinates; `format!` keeps the decimal point.
fn open_forecast(city: &City) {
    let url = format!("https://www.windy.com/?{:.3},{:.3},10", city.latitude, city.longitude);
    let _ = std::process::Command::new("explorer").arg(url).spawn();
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Fix the startup path BEFORE checking for a running instance so moving/updating the EXE
    // and launching it once updates the Run key even while an older instance is still open.
    autostart::migrate_legacy();
    let start_with_windows = autostart::is_enabled();
    if start_with_windows {
        let _ = autostart::set(true);
    }
    let Some(_instance) = autostart::acquire_single_instance() else {
        return Ok(());
    };

    #[allow(unexpected_cfgs)]
    #[cfg(any(debug_assertions, hoversky_isolated))]
    if let Ok(dir) = std::env::var("HOVERSKY_DUMP_VISUALS") {
        popup::dump_visual_snapshots(std::path::Path::new(&dir))?;
        return Ok(());
    }
    let rt = tokio::runtime::Runtime::new()?;
    #[allow(unexpected_cfgs)]
    #[cfg(any(debug_assertions, hoversky_isolated))]
    if let Ok(mode) = std::env::var("HOVERSKY_BENCH_MODE") {
        let temps = [
            11.2, 11.8, 12.1, 12.4, 11.9, 11.0, 10.2, 9.5, 8.9, 8.4, 8.0, 7.6, 7.2, 6.9, 6.5, 6.4,
            6.8, 7.9, 9.4, 11.0, 12.6, 13.5, 14.0, 13.8, 13.1,
        ];
        let rains = [
            15, 20, 35, 60, 75, 65, 40, 25, 10, 5, 0, 0, 0, 0, 5, 10, 15, 20, 10, 5, 0, 0, 10, 20,
            15,
        ];
        let curve = temps
            .iter()
            .zip(rains.iter())
            .enumerate()
            .map(|(i, (&temp, &rain_prob))| popup::CurvePoint {
                label: weather::hour_label((12 + i as u32) % 24, true),
                temp,
                rain_prob,
            })
            .collect();
        let sample = popup::Card {
            city: "London".into(),
            temp: "11.2\u{b0}C".into(),
            temp_value: Some(11.2),
            temp_unit: "\u{b0}C",
            icon: "rain",
            insight: "Rain at 15:00".into(),
            days: vec![
                popup::Day { name: "Today", icon: "rain", lo: 6.0, hi: 12.0, rain: "75%".into() },
                popup::Day { name: "Tomorrow", icon: "partly", lo: 6.0, hi: 14.0, rain: "20%".into() },
            ],
            footer: "Updated 12:15".into(),
            wind: "14 km/h".into(),
            humidity: "84%".into(),
            third: "UV 4".into(),
            uv_level: Some(1),
            curve,
            now_frac: 0.25,
            hours: vec![],
            sunrise: "06:42".into(),
            sunset: "17:18".into(),
            daylight_progress: Some(0.52),
        };
        if !popup::start() {
            return Err("popup::start failed".into());
        }
        popup::update(sample);
        if mode == "visible" {
            popup::force_visible_for_bench(true);
        }
        std::thread::sleep(Duration::from_secs(12));
        drop(rt);
        return Ok(());
    }
    let client = weather::http_client();
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();

    let mut cfg = Config::load();
    let shared = Arc::new(Mutex::new(SharedConfig::new(cfg.clone())));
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
        .or_else(|| icon::temperature_icon(20.0, true, false, false))
        .ok_or("could not create the tray icon")?;
    let initial_tip = match &cfg.city {
        Some(city) => format!("{}\nLoading weather...", city.name.chars().take(12).collect::<String>()),
        None => "HoverSky\nNo city selected\nRight-click -> Change City".to_string(),
    };
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(initial_tip)
        .with_icon(start_icon)
        .build()?;
    if popup::start() {
        let _ = tray.set_tooltip(None::<String>);
        popup::update(card(&cfg, None, None, false));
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
            let mut last_city_gen = u64::MAX;
            loop {
                let snap = lock(&shared).clone();
                let Some(city) = snap.cfg.city.clone() else {
                    refresh.notified().await;
                    continue;
                };
                if last_city_gen != snap.city_gen {
                    aqi_day = None;
                    failures = 0;
                    last_city_gen = snap.city_gen;
                }
                let result = weather::fetch_weather(&client, &city, snap.cfg.celsius).await;
                // Discard stale weather immediately if city or unit changed while in flight.
                if !lock(&shared).accept_weather(snap.config_gen) {
                    continue;
                }
                let ok = result.is_ok();
                let wait = if ok {
                    failures = 0;
                    REFRESH_EVERY
                } else {
                    failures += 1;
                    weather::retry_delay(failures)
                };
                if proxy.send_event(UserEvent::Weather(snap.config_gen, result)).is_err() {
                    break;
                }
                // Air quality changes slowly, so one successful fetch a day is enough.
                let today = Local::now().date_naive();
                if ok && aqi_day != Some(today) && lock(&shared).accept_city_data(snap.city_gen) {
                    if let Ok(aqi) = weather::fetch_aqi(&client, &city).await {
                        if !lock(&shared).accept_city_data(snap.city_gen) {
                            continue;
                        }
                        aqi_day = Some(today);
                        if proxy.send_event(UserEvent::AirQuality(snap.city_gen, aqi)).is_err() {
                            break;
                        }
                    }
                }
                // Official warnings change any time; ask on every successful pass.
                if ok && lock(&shared).accept_city_data(snap.city_gen) {
                    if let Ok(alerts) = weather::fetch_nws_alerts(&client, &city).await {
                        if !lock(&shared).accept_city_data(snap.city_gen) {
                            continue;
                        }
                        if proxy.send_event(UserEvent::Alerts(snap.city_gen, alerts)).is_err() {
                            break;
                        }
                    }
                }
                let deadline = Local::now() + chrono::Duration::from_std(wait).unwrap_or_default();
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = refresh.notified() => {}
                    // The monotonic sleep keeps running through a laptop suspend, so the
                    // wall clock is checked instead: wake up soon after it passes, and also
                    // refresh time-dependent display (Rain-from expiry, midnight rollover, Now dot).
                    _ = async {
                        loop {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                            if Local::now() >= deadline {
                                break;
                            }
                            let _ = proxy.send_event(UserEvent::ClockTick);
                        }
                    } => {}
                }
            }
        });
    }

    let rt_handle = rt.handle().clone();
    // True first run (no saved city yet): open the city picker immediately.
    if cfg.city.is_none() {
        let p = proxy.clone();
        city_dialog::open(rt_handle.clone(), client.clone(), move |c| {
            let _ = p.send_event(UserEvent::CityChosen(c));
        });
    }

    let mut latest: Option<Weather> = None;
    let mut last_updated: Option<DateTime<Utc>> = None;
    let mut offline = false;
    let saved = State::load();
    let mut rain_alerted = saved.rain_alerted;
    let mut air_alerted_on = saved.air_alerted_on;
    let mut extreme_alerted_on = saved.extreme_alerted_on;
    let mut seen_alerts = saved.seen_alerts;
    let mut seen_alert_meta = saved.seen_alert_meta;

    event_loop.run(move |event, elwt| {
        elwt.set_control_flow(ControlFlow::Wait);
        let Event::UserEvent(event) = event else { return };

        match event {
            UserEvent::TrayClick => match &cfg.city {
                Some(city) => open_forecast(city),
                None => {
                    let p = proxy.clone();
                    city_dialog::open(rt_handle.clone(), client.clone(), move |c| {
                        let _ = p.send_event(UserEvent::CityChosen(c));
                    });
                }
            },
            UserEvent::ClockTick => {
                if let Some(w) = &latest {
                    show(&tray, &cfg, Some(w), last_updated, offline);
                }
            }
            UserEvent::Weather(gen, Ok(w)) => {
                if !lock(&shared).accept_weather(gen) {
                    return;
                }
                let Some(city) = cfg.city.as_ref() else { return };
                last_updated = Some(Utc::now());
                offline = false;
                show(&tray, &cfg, Some(&w), last_updated, false);
                // One alert per precipitation episode; a dry forecast ends the episode.
                if let Some(at) = &w.rain_starts {
                    if cfg.rain_alerts && !rain_alerted {
                        notify_precip(city, at, w.rain_kind.unwrap_or(PrecipKind::Rain));
                        rain_alerted = true;
                        persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts, &seen_alert_meta);
                    }
                } else if !w.current_rain && w.current_sky != "snow" && rain_alerted {
                    rain_alerted = false;
                    persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts, &seen_alert_meta);
                }
                let now_local = Local::now();
                let today = today_iso();
                if cfg.extreme_alerts
                    && weather::extreme_alert_hour_ok(now_local.hour())
                    && extreme_alerted_on.as_deref() != Some(today.as_str())
                {
                    if let Some(kind) = weather::extreme_tomorrow(&w, cfg.celsius) {
                        let temp = if kind == "Frost" { w.tomorrow_min } else { w.tomorrow_max };
                        notify_extreme(city, kind, temp, cfg.celsius);
                        extreme_alerted_on = Some(today);
                        persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts, &seen_alert_meta);
                    }
                }
                latest = Some(w);
            }
            UserEvent::Weather(gen, Err(_)) => {
                if !lock(&shared).accept_weather(gen) {
                    return;
                }
                offline = true;
                match &latest {
                    Some(w) => show(&tray, &cfg, Some(w), last_updated, true),
                    None => show(&tray, &cfg, None, None, true),
                }
            }
            UserEvent::AirQuality(gen, aqi) => {
                if !lock(&shared).accept_city_data(gen) {
                    return;
                }
                let Some(city) = cfg.city.as_ref() else { return };
                let today = today_iso();
                if cfg.air_alerts && aqi >= 101 && air_alerted_on.as_deref() != Some(today.as_str()) {
                    notify_air(city, aqi);
                    air_alerted_on = Some(today);
                    persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts, &seen_alert_meta);
                }
            }
            UserEvent::Alerts(gen, alerts) => {
                if !lock(&shared).accept_city_data(gen) {
                    return;
                }
                let (to_notify, changed) = weather::filter_nws_alerts(
                    &alerts,
                    cfg.severe_alerts,
                    &mut seen_alerts,
                    &mut seen_alert_meta,
                );
                for alert in to_notify {
                    notify_alert(&alert);
                }
                if changed {
                    persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts, &seen_alert_meta);
                }
            }
            UserEvent::CityChosen(city) => {
                cfg.city = Some(city);
                latest = None;
                last_updated = None;
                offline = false;
                rain_alerted = false;
                air_alerted_on = None;
                extreme_alerted_on = None;
                seen_alerts.clear();
                seen_alert_meta.clear();
                persist(rain_alerted, &air_alerted_on, &extreme_alerted_on, &seen_alerts, &seen_alert_meta);
                show(&tray, &cfg, None, None, false);
                cfg.save();
                lock(&shared).set_city(cfg.clone());
                refresh.notify_one();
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
                    last_updated = None;
                    offline = false;
                    show(&tray, &cfg, None, None, false);
                    cfg.save();
                    lock(&shared).set_unit(cfg.clone());
                    refresh.notify_one();
                } else if id == *alerts_item.id() {
                    cfg.rain_alerts = !cfg.rain_alerts;
                    alerts_item.set_checked(cfg.rain_alerts);
                    cfg.save();
                    lock(&shared).cfg = cfg.clone();
                } else if id == *air_item.id() {
                    cfg.air_alerts = !cfg.air_alerts;
                    air_item.set_checked(cfg.air_alerts);
                    cfg.save();
                    lock(&shared).cfg = cfg.clone();
                } else if id == *severe_item.id() {
                    cfg.severe_alerts = !cfg.severe_alerts;
                    severe_item.set_checked(cfg.severe_alerts);
                    cfg.save();
                    lock(&shared).cfg = cfg.clone();
                } else if id == *extreme_item.id() {
                    cfg.extreme_alerts = !cfg.extreme_alerts;
                    extreme_item.set_checked(cfg.extreme_alerts);
                    cfg.save();
                    lock(&shared).cfg = cfg.clone();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_config_rejects_stale_fetches_after_unit_or_city_change() {
        let mut sc = SharedConfig::new(Config::default());
        let (g0, c0) = (sc.config_gen, sc.city_gen);
        assert!(sc.accept_weather(g0) && sc.accept_city_data(c0));

        // Unit toggle invalidates in-flight weather, but AQI/NWS for the same city stay valid.
        let mut cfg = sc.cfg.clone();
        cfg.celsius = !cfg.celsius;
        sc.set_unit(cfg.clone());
        assert!(!sc.accept_weather(g0));
        assert!(sc.accept_weather(sc.config_gen));
        assert!(sc.accept_city_data(c0));

        // City change invalidates weather, AQI, and NWS from the previous city.
        let g1 = sc.config_gen;
        sc.set_city(cfg);
        assert!(!sc.accept_weather(g1));
        assert!(!sc.accept_city_data(c0));
        assert!(sc.accept_weather(sc.config_gen) && sc.accept_city_data(sc.city_gen));
    }
}
