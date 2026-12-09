use crate::config::{City, Config};
use chrono::Timelike;
use serde::Deserialize;

const FORECAST_URL: &str = "https://api.open-meteo.com/v1/forecast";
const GEOCODE_URL: &str = "https://geocoding-api.open-meteo.com/v1/search";
const AIR_URL: &str = "https://air-quality-api.open-meteo.com/v1/air-quality";
const NWS_URL: &str = "https://api.weather.gov/alerts/active";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Weather {
    pub current_temp: f64,
    pub current_rain: bool,
    pub today_max: f64,
    pub today_min: f64,
    pub today_rain_prob: u32,
    pub tomorrow_max: f64,
    pub tomorrow_min: f64,
    pub tomorrow_rain_prob: u32,
    /// `HH:MM` of the first wet 15-minute slot within the next hour.
    pub rain_starts: Option<String>,
    /// Icon names for the hover card, see `sky`.
    pub current_sky: &'static str,
    pub today_sky: &'static str,
    pub tomorrow_sky: &'static str,
    /// Current wind in km/h (Open-Meteo default); converted only for display.
    pub wind_kmh: f64,
    pub humidity: Option<u32>,
    pub feels: Option<f64>,
    /// UV index of the current hour.
    pub uv: Option<f64>,
    pub is_day: bool,
    /// Up to 4 forecast points, 6 hours apart, see `stations`.
    pub stations: Vec<Station>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Station {
    /// Local hour of day, one of 0, 6, 12, 18.
    pub hour: u32,
    pub sky: &'static str,
    pub temp: f64,
    pub rain_prob: u32,
}

#[derive(Deserialize)]
struct ForecastResponse {
    // `current_weather` is the legacy block; Open-Meteo drops `current` when both are asked for.
    #[serde(alias = "current_weather")]
    current: CurrentWeather,
    daily: Daily,
    minutely_15: Option<Minutely15>,
    #[serde(default)]
    hourly: Option<Hourly>,
}

#[derive(Deserialize)]
struct CurrentWeather {
    time: String,
    #[serde(alias = "temperature")]
    temperature_2m: f64,
    #[serde(alias = "weathercode")]
    weather_code: u32,
    #[serde(default = "one")]
    is_day: u8,
    #[serde(default, alias = "windspeed")]
    wind_speed_10m: f64,
    #[serde(default)]
    relative_humidity_2m: Option<f64>,
    #[serde(default)]
    apparent_temperature: Option<f64>,
}

#[derive(Deserialize)]
struct Hourly {
    #[serde(default)]
    time: Vec<String>,
    #[serde(default)]
    temperature_2m: Vec<Option<f64>>,
    #[serde(default)]
    precipitation_probability: Vec<Option<f64>>,
    #[serde(default)]
    weather_code: Vec<Option<u32>>,
    #[serde(default)]
    uv_index: Vec<Option<f64>>,
    #[serde(default)]
    is_day: Vec<Option<u8>>,
}

fn one() -> u8 {
    1
}

#[derive(Deserialize)]
struct Minutely15 {
    time: Vec<String>,
    precipitation: Vec<Option<f64>>,
}

#[derive(Deserialize)]
struct Daily {
    temperature_2m_max: Vec<f64>,
    temperature_2m_min: Vec<f64>,
    precipitation_probability_max: Vec<Option<f64>>,
    #[serde(default)]
    weather_code: Vec<u32>,
}

#[derive(Deserialize)]
struct GeocodeResponse {
    results: Option<Vec<GeocodeResult>>,
}

#[derive(Deserialize)]
struct AirResponse {
    hourly: Option<AirHourly>,
}

#[derive(Deserialize)]
struct AirHourly {
    us_aqi: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NwsAlert {
    pub id: String,
    pub event: String,
    pub headline: Option<String>,
}

#[derive(Deserialize)]
struct NwsResponse {
    features: Vec<NwsFeature>,
}

#[derive(Deserialize)]
struct NwsFeature {
    properties: NwsProperties,
}

#[derive(Deserialize)]
struct NwsProperties {
    id: String,
    event: String,
    headline: Option<String>,
    severity: Option<String>,
}

#[derive(Deserialize)]
struct GeocodeResult {
    name: String,
    latitude: f64,
    longitude: f64,
    country: Option<String>,
    admin1: Option<String>,
}

/// Which of the 3D icons in assets/weather fits a WMO weather code. Wind only shows
/// on a dry sky, at 40 km/h or more (Open-Meteo's default wind unit).
pub fn sky(code: u32, is_day: bool, wind_kmh: f64) -> &'static str {
    match code {
        0..=3 if wind_kmh >= 40.0 => "wind",
        0 | 1 if is_day => "sun",
        0 | 1 => "moon",
        2 => "partly",
        45 | 48 => "fog",
        65 | 67 | 82 => "heavy-rain",
        51..=67 | 80..=82 => "rain",
        71..=77 | 85 | 86 => "snow",
        95..=99 => "thunder",
        _ => "cloudy",
    }
}

pub fn is_rainy_code(code: u32) -> bool {
    matches!(code, 51..=67 | 80..=82 | 95..=99)
}

fn parse_forecast(body: &str) -> Result<Weather, String> {
    let r: ForecastResponse =
        serde_json::from_str(body).map_err(|e| format!("bad forecast data: {e}"))?;
    let d = &r.daily;
    if d.temperature_2m_max.len() < 2 || d.temperature_2m_min.len() < 2 {
        return Err("forecast has fewer than 2 days".into());
    }
    let prob = |i: usize| {
        d.precipitation_probability_max
            .get(i)
            .copied()
            .flatten()
            .unwrap_or(0.0)
            .round() as u32
    };
    let cw = &r.current;
    let hourly = r.hourly.as_ref();
    Ok(Weather {
        current_temp: cw.temperature_2m,
        current_rain: is_rainy_code(cw.weather_code),
        today_max: d.temperature_2m_max[0],
        today_min: d.temperature_2m_min[0],
        today_rain_prob: prob(0),
        tomorrow_max: d.temperature_2m_max[1],
        tomorrow_min: d.temperature_2m_min[1],
        tomorrow_rain_prob: prob(1),
        rain_starts: r
            .minutely_15
            .as_ref()
            .and_then(|m| rain_start(&cw.time, m)),
        current_sky: sky(cw.weather_code, cw.is_day != 0, cw.wind_speed_10m),
        today_sky: sky(d.weather_code.first().copied().unwrap_or(3), true, 0.0),
        tomorrow_sky: sky(d.weather_code.get(1).copied().unwrap_or(3), true, 0.0),
        wind_kmh: cw.wind_speed_10m,
        humidity: cw.relative_humidity_2m.map(|v| v.round() as u32),
        feels: cw.apparent_temperature,
        uv: hourly.and_then(|h| current_uv(&cw.time, h)),
        is_day: cw.is_day != 0,
        stations: hourly.map(|h| stations(&cw.time, h)).unwrap_or_default(),
    })
}

/// UV index of the hourly slot matching the current hour, if present.
fn current_uv(now: &str, h: &Hourly) -> Option<f64> {
    const FMT: &str = "%Y-%m-%dT%H:%M";
    let now = chrono::NaiveDateTime::parse_from_str(now, FMT).ok()?;
    let hour = now.format("%Y-%m-%dT%H:00").to_string();
    let i = h.time.iter().position(|t| *t == hour)?;
    h.uv_index.get(i).copied().flatten()
}

/// Up to 4 six-hourly points, starting at the first 00/06/12/18 slot at least 2 hours ahead.
fn stations(now: &str, h: &Hourly) -> Vec<Station> {
    const FMT: &str = "%Y-%m-%dT%H:%M";
    let Ok(now) = chrono::NaiveDateTime::parse_from_str(now, FMT) else {
        return Vec::new();
    };
    let start = h.time.iter().find_map(|t| {
        let at = chrono::NaiveDateTime::parse_from_str(t, FMT).ok()?;
        let ahead = at.signed_duration_since(now).num_minutes();
        (matches!(at.hour(), 0 | 6 | 12 | 18) && ahead >= 120).then_some(at)
    });
    let Some(base) = start else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(4);
    for step in 0..4 {
        let target = base + chrono::Duration::hours(6 * step);
        let Some(i) = h.time.iter().position(|t| {
            chrono::NaiveDateTime::parse_from_str(t, FMT)
                .map(|at| at == target)
                .unwrap_or(false)
        }) else {
            break;
        };
        let Some(temp) = h.temperature_2m.get(i).copied().flatten() else {
            break;
        };
        let code = h.weather_code.get(i).copied().flatten().unwrap_or(3);
        let day = h.is_day.get(i).copied().flatten().map(|v| v != 0).unwrap_or(true);
        out.push(Station {
            hour: target.hour(),
            sky: sky(code, day, 0.0),
            temp,
            rain_prob: h
                .precipitation_probability
                .get(i)
                .copied()
                .flatten()
                .unwrap_or(0.0)
                .round() as u32,
        });
    }
    out
}

/// First 15-minute slot after `now` (and within the hour) with real precipitation.
fn rain_start(now: &str, m: &Minutely15) -> Option<String> {
    const FMT: &str = "%Y-%m-%dT%H:%M";
    let now = chrono::NaiveDateTime::parse_from_str(now, FMT).ok()?;
    m.time.iter().zip(&m.precipitation).find_map(|(t, mm)| {
        let at = chrono::NaiveDateTime::parse_from_str(t, FMT).ok()?;
        let ahead = at.signed_duration_since(now).num_minutes();
        (ahead > 0 && ahead <= 60 && mm.unwrap_or(0.0) >= 0.1)
            .then(|| at.format("%H:%M").to_string())
    })
}

/// Tomorrow's forecast crosses a safety threshold: frost or heat.
/// The values arrive already in the user's unit, so the thresholds follow it.
pub fn extreme_tomorrow(w: &Weather, celsius: bool) -> Option<&'static str> {
    let (frost, heat) = if celsius { (0.0, 40.0) } else { (32.0, 104.0) };
    if w.tomorrow_min <= frost {
        Some("Frost")
    } else if w.tomorrow_max >= heat {
        Some("Heat")
    } else {
        None
    }
}

/// "6 AM" / "12 PM" / "12 AM" for Fahrenheit users, "06:00" / "18:00" for Celsius users.
pub fn hour_label(hour: u32, celsius: bool) -> String {
    if celsius {
        return format!("{hour:02}:00");
    }
    let h = match hour % 12 {
        0 => 12,
        h => h,
    };
    let suffix = if hour < 12 { "AM" } else { "PM" };
    format!("{h} {suffix}")
}

/// Wind in km/h for Celsius users, mph for Fahrenheit users, e.g. "12 km/h" / "7 mph".
pub fn wind_text(kmh: f64, celsius: bool) -> String {
    if celsius {
        format!("{kmh:.0} km/h")
    } else {
        format!("{:.0} mph", kmh * 0.621371)
    }
}

/// Third stat on the card: UV when the daytime value is worth showing, otherwise feels-like.
pub fn third_stat(w: &Weather) -> Option<String> {
    if w.is_day {
        if let Some(uv) = w.uv.filter(|v| *v >= 1.0) {
            return Some(format!("UV {uv:.0}"));
        }
    }
    w.feels.map(|t| format!("Feels {t:.0}\u{b0}"))
}

/// UV severity 0..=4: low, moderate, high, very high, extreme.
pub fn uv_level(uv: f64) -> u8 {
    match uv {
        v if v < 3.0 => 0,
        v if v < 6.0 => 1,
        v if v < 8.0 => 2,
        v if v < 11.0 => 3,
        _ => 4,
    }
}

/// Delay before retry number `failures` (1-based): 5s, 10s, 20s, 40s, 80s, then 120s.
/// Starting fast matters because the network is often not ready yet right after boot.
pub fn retry_delay(failures: u32) -> std::time::Duration {
    let secs = 5u64.saturating_mul(1 << failures.saturating_sub(1).min(5));
    std::time::Duration::from_secs(secs.min(120))
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        // api.weather.gov asks for a contact URL in the agent string.
        .user_agent(concat!(
            "HoverSky/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/alimwork85-web/Zephyr)"
        ))
        .build()
        .unwrap_or_default()
}

pub async fn fetch_weather(client: &reqwest::Client, cfg: &Config) -> Result<Weather, String> {
    let unit = if cfg.celsius { "celsius" } else { "fahrenheit" };
    let body = client
        .get(FORECAST_URL)
        .query(&[
            ("latitude", cfg.city.latitude.to_string()),
            ("longitude", cfg.city.longitude.to_string()),
            (
                "current",
                "temperature_2m,relative_humidity_2m,apparent_temperature,is_day,weather_code,wind_speed_10m".to_string(),
            ),
            (
                "hourly",
                "temperature_2m,precipitation_probability,weather_code,uv_index,is_day".to_string(),
            ),
            ("forecast_days", "3".to_string()),
            (
                "daily",
                "temperature_2m_max,temperature_2m_min,precipitation_probability_max,weather_code".to_string(),
            ),
            ("minutely_15", "precipitation".to_string()),
            ("forecast_minutely_15", "8".to_string()),
            ("temperature_unit", unit.to_string()),
            ("timezone", "auto".to_string()),
        ])
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    parse_forecast(&body)
}

/// Worst US AQI for today: the air API answers hourly, with nulls for gaps.
pub async fn fetch_aqi(client: &reqwest::Client, city: &City) -> Result<u32, String> {
    let body = client
        .get(AIR_URL)
        .query(&[
            ("latitude", city.latitude.to_string()),
            ("longitude", city.longitude.to_string()),
            ("hourly", "us_aqi".to_string()),
            ("forecast_days", "1".to_string()),
            ("timezone", "auto".to_string()),
        ])
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    parse_aqi(&body)
}

fn parse_aqi(body: &str) -> Result<u32, String> {
    let r: AirResponse = serde_json::from_str(body).map_err(|e| format!("bad air data: {e}"))?;
    let top = r
        .hourly
        .iter()
        .flat_map(|h| &h.us_aqi)
        .filter_map(|v| *v)
        .fold(f64::NAN, f64::max);
    if top.is_nan() {
        return Err("air quality data has no values".into());
    }
    Ok(top.round() as u32)
}

pub fn aqi_category(aqi: u32) -> &'static str {
    match aqi {
        0..=50 => "Good",
        51..=100 => "Moderate",
        101..=150 => "Unhealthy for Sensitive Groups",
        151..=200 => "Unhealthy",
        201..=300 => "Very Unhealthy",
        _ => "Hazardous",
    }
}

/// Active NWS warnings for the point, narrowed to the ones worth a notification.
pub async fn fetch_nws_alerts(
    client: &reqwest::Client,
    city: &City,
) -> Result<Vec<NwsAlert>, String> {
    let body = client
        .get(NWS_URL)
        .query(&[(
            "point",
            format!("{:.4},{:.4}", city.latitude, city.longitude),
        )])
        .header("Accept", "application/geo+json")
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    parse_nws(&body)
}

fn parse_nws(body: &str) -> Result<Vec<NwsAlert>, String> {
    let r: NwsResponse = serde_json::from_str(body).map_err(|e| format!("bad alert data: {e}"))?;
    Ok(r.features
        .into_iter()
        .map(|f| f.properties)
        .filter(|p| matches!(p.severity.as_deref(), Some("Severe") | Some("Extreme")))
        .map(|p| NwsAlert {
            id: p.id,
            event: p.event,
            headline: p.headline,
        })
        .collect())
}

pub async fn search_cities(client: &reqwest::Client, query: &str) -> Result<Vec<City>, String> {
    let r: GeocodeResponse = client
        .get(GEOCODE_URL)
        .query(&[("name", query), ("count", "8"), ("language", "en"), ("format", "json")])
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(r.results
        .unwrap_or_default()
        .into_iter()
        .map(|g| City {
            name: g.name,
            region: g.admin1.unwrap_or_default(),
            country: g.country.unwrap_or_default(),
            latitude: g.latitude,
            longitude: g.longitude,
        })
        .collect())
}

/// Windows cuts tray tooltips at 63 UTF-16 units, so the text is built compactly
/// and whole lines are dropped from the bottom before anything is cut mid-line.
pub const TOOLTIP_MAX: usize = 63;

pub fn format_tooltip(city: &City, celsius: bool, w: &Weather, footer: &str) -> String {
    let u = if celsius { "C" } else { "F" };
    let umbrella = |p: u32| if p >= 30 { format!("\u{2602}{p}%") } else { String::new() };
    let name: String = city.name.chars().take(12).collect();
    let rain = if w.current_rain { "\u{2602}" } else { "" };
    let mut lines = vec![
        format!("{} {:.1}\u{b0}{}{}", name, w.current_temp, u, rain),
        format!("Today {:.0}\u{b0}/{:.0}\u{b0}{}", w.today_max, w.today_min, umbrella(w.today_rain_prob)),
        format!("Tomorrow {:.0}\u{b0}/{:.0}\u{b0}{}", w.tomorrow_max, w.tomorrow_min, umbrella(w.tomorrow_rain_prob)),
        footer.to_string(),
    ];
    let units = |s: &str| s.encode_utf16().count();
    while lines.len() > 1 && units(&lines.join("\n")) > TOOLTIP_MAX {
        lines.pop();
    }
    let mut text = lines.join("\n");
    while units(&text) > TOOLTIP_MAX {
        text.pop();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "current_weather": {"time": "2026-10-28T14:00", "temperature": 71.6, "weathercode": 61},
        "daily": {
            "temperature_2m_max": [90.1, 88.0],
            "temperature_2m_min": [60.4, 58.9],
            "precipitation_probability_max": [45, null]
        }
    }"#;

    /// Wet slot 30 minutes after `current_weather.time`, dry slots on either side.
    const RAIN_SOON: &str = r#"{
        "current_weather": {"time": "2026-10-28T14:00", "temperature": 60.0, "weathercode": 3},
        "daily": {
            "temperature_2m_max": [70.0, 71.0],
            "temperature_2m_min": [50.0, 51.0],
            "precipitation_probability_max": [10, 20]
        },
        "minutely_15": {
            "time": ["2026-10-28T14:00", "2026-10-28T14:15", "2026-10-28T14:30", "2026-10-28T14:45"],
            "precipitation": [0.0, 0.0, 0.4, 1.2]
        }
    }"#;

    /// First wet slot is 90 minutes ahead, outside the alert window.
    const RAIN_LATER: &str = r#"{
        "current_weather": {"time": "2026-10-28T14:00", "temperature": 60.0, "weathercode": 3},
        "daily": {
            "temperature_2m_max": [70.0, 71.0],
            "temperature_2m_min": [50.0, 51.0],
            "precipitation_probability_max": [10, 20]
        },
        "minutely_15": {
            "time": ["2026-10-28T14:45", "2026-10-28T15:30"],
            "precipitation": [0.0, 0.5]
        }
    }"#;

    #[test]
    fn retry_delay_backs_off_and_caps() {
        let secs: Vec<u64> = (1..=8).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(secs, vec![5, 10, 20, 40, 80, 120, 120, 120]);
    }

    #[test]
    fn sky_icons_follow_codes_night_and_wind() {
        assert_eq!(sky(0, true, 5.0), "sun");
        assert_eq!(sky(0, false, 5.0), "moon");
        assert_eq!(sky(2, true, 5.0), "partly");
        assert_eq!(sky(3, true, 5.0), "cloudy");
        assert_eq!(sky(3, true, 45.0), "wind");
        assert_eq!(sky(61, true, 45.0), "rain");
        assert_eq!(sky(82, true, 0.0), "heavy-rain");
        assert_eq!(sky(95, true, 0.0), "thunder");
        assert_eq!(sky(73, true, 0.0), "snow");
        assert_eq!(sky(45, true, 0.0), "fog");
    }

    #[test]
    fn parses_daily_codes_and_day_flag() {
        let body = r#"{
            "current_weather": {"time": "2026-10-28T22:00", "temperature": 10.0, "weathercode": 0, "is_day": 0, "windspeed": 8.0},
            "daily": {"temperature_2m_max": [20.0, 21.0], "temperature_2m_min": [9.0, 8.0],
                      "precipitation_probability_max": [0, 70], "weather_code": [2, 63]}
        }"#;
        let w = parse_forecast(body).unwrap();
        assert_eq!((w.current_sky, w.today_sky, w.tomorrow_sky), ("moon", "partly", "rain"));
        assert_eq!(parse_forecast(SAMPLE).unwrap().today_sky, "cloudy");
    }

    #[test]
    fn rain_codes() {
        assert!(is_rainy_code(61));
        assert!(is_rainy_code(95));
        assert!(!is_rainy_code(0));
        assert!(!is_rainy_code(3));
    }

    #[test]
    fn parses_sample_and_tolerates_null_probability() {
        let w = parse_forecast(SAMPLE).unwrap();
        assert_eq!(w.today_rain_prob, 45);
        assert_eq!(w.tomorrow_rain_prob, 0);
        assert!(w.current_rain);
    }

    #[test]
    fn rejects_garbage_and_short_forecasts() {
        assert!(parse_forecast("{}").is_err());
        let short = r#"{"current_weather":{"temperature":1.0,"weathercode":0},
            "daily":{"temperature_2m_max":[1.0],"temperature_2m_min":[0.0],"precipitation_probability_max":[0]}}"#;
        assert!(parse_forecast(short).is_err());
    }

    #[test]
    fn tooltip_typical_case_keeps_every_line() {
        let w = parse_forecast(SAMPLE).unwrap();
        let t = format_tooltip(&City::default(), false, &w, "Upd 14:05");
        assert!(t.starts_with("Sanger 71.6\u{b0}F\u{2602}"));
        assert!(t.contains("\u{2602}45%"));
        assert!(t.contains("Tomorrow 88\u{b0}/59\u{b0}"));
        assert!(t.ends_with("Upd 14:05"));
        assert!(t.encode_utf16().count() <= TOOLTIP_MAX);
    }

    #[test]
    fn tooltip_keeps_footer_with_rain_on_both_days() {
        let mut w = parse_forecast(SAMPLE).unwrap();
        w.tomorrow_rain_prob = 40;
        let t = format_tooltip(&City::default(), false, &w, "Upd 22:52");
        assert!(t.ends_with("Upd 22:52"), "footer was dropped: {t}");
    }

    #[test]
    fn rain_within_the_hour_sets_time() {
        let w = parse_forecast(RAIN_SOON).unwrap();
        assert_eq!(w.rain_starts.as_deref(), Some("14:30"));
    }

    #[test]
    fn rain_beyond_the_hour_is_ignored() {
        let w = parse_forecast(RAIN_LATER).unwrap();
        assert_eq!(w.rain_starts, None);
    }

    #[test]
    fn missing_minutely_data_means_no_rain_alert() {
        let w = parse_forecast(SAMPLE).unwrap();
        assert_eq!(w.rain_starts, None);
    }

    #[test]
    fn aqi_takes_daily_max_and_skips_nulls() {
        let body = r#"{"hourly": {"time": ["2026-10-28T00:00", "2026-10-28T01:00", "2026-10-28T02:00"],
                                 "us_aqi": [42, null, 118]}}"#;
        assert_eq!(parse_aqi(body).unwrap(), 118);
        let all_null = r#"{"hourly": {"time": ["2026-10-28T00:00"], "us_aqi": [null]}}"#;
        assert!(parse_aqi(all_null).is_err());
        assert!(parse_aqi("{}").is_err());
    }

    #[test]
    fn aqi_categories_match_epa_boundaries() {
        assert_eq!(aqi_category(100), "Moderate");
        assert_eq!(aqi_category(101), "Unhealthy for Sensitive Groups");
        assert_eq!(aqi_category(150), "Unhealthy for Sensitive Groups");
        assert_eq!(aqi_category(151), "Unhealthy");
        assert_eq!(aqi_category(300), "Very Unhealthy");
        assert_eq!(aqi_category(301), "Hazardous");
    }

    #[test]
    fn nws_keeps_only_severe_and_extreme() {
        let body = r#"{"features": [
            {"properties": {"id": "urn:a", "event": "Tornado Warning",
                            "headline": "Tornado observed near Sanger", "severity": "Severe"}},
            {"properties": {"id": "urn:b", "event": "Heat Advisory",
                            "headline": "Hot and dry", "severity": "Moderate"}}
        ]}"#;
        let alerts = parse_nws(body).unwrap();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].id, "urn:a");
        assert_eq!(alerts[0].event, "Tornado Warning");
        assert_eq!(alerts[0].headline.as_deref(), Some("Tornado observed near Sanger"));
    }

    #[test]
    fn nws_empty_collection_and_garbage() {
        assert!(parse_nws(r#"{"features": []}"#).unwrap().is_empty());
        assert!(parse_nws("not json").is_err());
        assert!(parse_nws("{}").is_err());
    }

    #[test]
    fn extreme_alert_fires_on_frost_and_heat_edges() {
        let mut w = parse_forecast(SAMPLE).unwrap();
        assert_eq!(extreme_tomorrow(&w, false), None);
        w.tomorrow_min = 32.0;
        assert_eq!(extreme_tomorrow(&w, false), Some("Frost"));
        w.tomorrow_min = 32.1;
        w.tomorrow_max = 104.0;
        assert_eq!(extreme_tomorrow(&w, false), Some("Heat"));
        w.tomorrow_max = 103.9;
        assert_eq!(extreme_tomorrow(&w, false), None);
    }

    #[test]
    fn extreme_alert_uses_celsius_edges_too() {
        let mut w = parse_forecast(SAMPLE).unwrap();
        w.tomorrow_max = 88.0;
        w.tomorrow_min = 0.0;
        assert_eq!(extreme_tomorrow(&w, true), Some("Frost"));
        w.tomorrow_min = 0.1;
        w.tomorrow_max = 40.0;
        assert_eq!(extreme_tomorrow(&w, true), Some("Heat"));
        w.tomorrow_max = 39.9;
        assert_eq!(extreme_tomorrow(&w, true), None);
    }

    #[test]
    fn tooltip_never_exceeds_limit() {
        let w = Weather {
            current_temp: -123.4,
            current_rain: true,
            today_max: -100.0,
            today_min: -120.0,
            today_rain_prob: 100,
            tomorrow_max: 120.0,
            tomorrow_min: -110.0,
            tomorrow_rain_prob: 100,
            rain_starts: Some("14:30".into()),
            ..Default::default()
        };
        let mut city = City::default();
        city.name = "Llanfairpwllgwyngyll".into();
        let t = format_tooltip(&city, true, &w, "Upd 14:05");
        assert!(t.encode_utf16().count() <= TOOLTIP_MAX);
        assert!(t.contains("Today"));
    }

    /// The `current` block (not the legacy one) with hourly slots around a 6-hour grid.
    const HOURLY: &str = r#"{
        "current": {"time": "2026-10-28T14:00", "temperature_2m": 20.0, "relative_humidity_2m": 41.6,
                    "apparent_temperature": 18.6, "is_day": 1, "weather_code": 3, "wind_speed_10m": 45.0},
        "daily": {"temperature_2m_max": [22.0, 21.0], "temperature_2m_min": [12.0, 11.0],
                  "precipitation_probability_max": [10, 60]},
        "hourly": {
            "time": ["2026-10-28T14:00", "2026-10-28T15:00", "2026-10-28T18:00", "2026-10-29T00:00",
                     "2026-10-29T06:00", "2026-10-29T12:00", "2026-10-29T18:00"],
            "temperature_2m": [20.0, 19.5, 17.0, 13.0, 11.0, 19.0, 16.0],
            "precipitation_probability": [0, 5, 10, null, 35, 60, 0],
            "weather_code": [3, 3, 2, 0, 61, null, 3],
            "uv_index": [4.6, 3.0, 0.0, 0.0, 0.0, 5.0, 0.0],
            "is_day": [1, 1, 0, 0, 0, 1, 0]
        }
    }"#;

    fn hourly_at(now: &str) -> Weather {
        parse_forecast(&HOURLY.replace("\"time\": \"2026-10-28T14:00\", \"temperature_2m\"", &format!("\"time\": \"{now}\", \"temperature_2m\""))).unwrap()
    }

    #[test]
    fn parses_current_block_and_keeps_wind_in_kmh() {
        let w = parse_forecast(HOURLY).unwrap();
        assert_eq!((w.humidity, w.feels, w.uv, w.is_day), (Some(42), Some(18.6), Some(4.6), true));
        assert_eq!(w.wind_kmh, 45.0);
        assert_eq!(w.current_sky, "wind");
    }

    #[test]
    fn stations_align_to_six_hour_marks_at_least_two_hours_ahead() {
        let w = hourly_at("2026-10-28T14:00");
        let hours: Vec<u32> = w.stations.iter().map(|s| s.hour).collect();
        assert_eq!(hours, vec![18, 0, 6, 12]);
        let s = &w.stations;
        assert_eq!((s[0].sky, s[0].temp, s[0].rain_prob), ("partly", 17.0, 10));
        assert_eq!((s[1].sky, s[1].rain_prob), ("moon", 0));
        assert_eq!((s[2].sky, s[2].rain_prob), ("rain", 35));
        assert_eq!(s[3].sky, "cloudy");
        // 18:00 is only 105 minutes away, so the card starts at midnight.
        let late: Vec<u32> = hourly_at("2026-10-28T16:15").stations.iter().map(|s| s.hour).collect();
        assert_eq!(late, vec![0, 6, 12, 18]);
    }

    #[test]
    fn stations_stop_at_gaps_and_tolerate_missing_hourly() {
        let gap = HOURLY.replace("[20.0, 19.5, 17.0, 13.0,", "[20.0, 19.5, 17.0, null,");
        assert_eq!(parse_forecast(&gap).unwrap().stations.len(), 1);
        let w = parse_forecast(SAMPLE).unwrap();
        assert!(w.stations.is_empty());
        assert_eq!((w.uv, w.humidity, w.feels), (None, None, None));
        let empty = SAMPLE.replace("\"daily\"", "\"hourly\": {}, \"daily\"");
        let w = parse_forecast(&empty).unwrap();
        assert!(w.stations.is_empty() && w.uv.is_none());
    }

    #[test]
    fn hour_labels_follow_the_unit() {
        let f: Vec<String> = [0, 6, 12, 18].iter().map(|h| hour_label(*h, false)).collect();
        assert_eq!(f, vec!["12 AM", "6 AM", "12 PM", "6 PM"]);
        assert_eq!(hour_label(6, true), "06:00");
        assert_eq!(hour_label(18, true), "18:00");
    }

    #[test]
    fn wind_shows_mph_for_fahrenheit_and_kmh_for_celsius() {
        assert_eq!(wind_text(16.0934, false), "10 mph");
        assert_eq!(wind_text(12.4, true), "12 km/h");
    }

    #[test]
    fn third_stat_is_uv_by_day_and_feels_otherwise() {
        let mut w = Weather { is_day: true, uv: Some(5.4), feels: Some(18.6), ..Default::default() };
        assert_eq!(third_stat(&w).as_deref(), Some("UV 5"));
        w.uv = Some(0.4);
        assert_eq!(third_stat(&w).as_deref(), Some("Feels 19\u{b0}"));
        w.uv = Some(3.0);
        w.is_day = false;
        assert_eq!(third_stat(&w).as_deref(), Some("Feels 19\u{b0}"));
        w.feels = None;
        assert_eq!(third_stat(&w), None);
    }

    #[test]
    fn uv_levels_match_who_bands() {
        let levels: Vec<u8> = [0.0, 2.9, 3.0, 5.9, 6.0, 8.0, 10.9, 11.0].iter().map(|u| uv_level(*u)).collect();
        assert_eq!(levels, vec![0, 0, 1, 1, 2, 3, 3, 4]);
    }
}
