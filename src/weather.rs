use crate::config::{City, SeenAlert};
use chrono::Timelike;
use serde::Deserialize;

const FORECAST_URL: &str = "https://api.open-meteo.com/v1/forecast";
const GEOCODE_URL: &str = "https://geocoding-api.open-meteo.com/v1/search";
const AIR_URL: &str = "https://air-quality-api.open-meteo.com/v1/air-quality";
const NWS_URL: &str = "https://api.weather.gov/alerts/active";

/// Formats a temperature rounded to whole degrees without ever producing "-0".
pub fn fmt_temp0(t: f64) -> String {
    let r = t.round();
    let v = if r == 0.0 { 0.0 } else { r };
    format!("{v:.0}")
}

/// Formats a temperature to one decimal place without ever producing "-0.0".
pub fn fmt_temp1(t: f64) -> String {
    let r = (t * 10.0).round() / 10.0;
    let v = if r == 0.0 { 0.0 } else { r };
    format!("{v:.1}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrecipKind {
    Rain,
    Snow,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DailyForecast {
    pub date: Option<chrono::NaiveDate>,
    pub max: f64,
    pub min: f64,
    pub rain_prob: u32,
    pub sky: &'static str,
    pub sunrise: Option<chrono::NaiveDateTime>,
    pub sunset: Option<chrono::NaiveDateTime>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HourlyPoint {
    /// City-local timestamp of this hourly slot.
    pub time: chrono::NaiveDateTime,
    pub hour: u32,
    pub temp: f64,
    pub rain_prob: u32,
    pub weather_code: u32,
    pub uv: Option<f64>,
    pub is_day: bool,
}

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
    /// Whether the upcoming wet slot is rain or snow.
    pub rain_kind: Option<PrecipKind>,
    /// City-local timestamp of `rain_starts`, so stale predictions expire once passed.
    pub rain_starts_at: Option<chrono::NaiveDateTime>,
    /// City's UTC offset in seconds as reported by Open-Meteo.
    pub utc_offset_seconds: Option<i32>,
    /// City-local date corresponding to `days[0]` ("Today" at fetch time).
    pub today_date: Option<chrono::NaiveDate>,
    /// Up to 3 daily entries so offline rollover past midnight can promote day 1 to Today.
    pub days: Vec<DailyForecast>,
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
    /// Hourly forecast points (up to 48 hours from current hour) for the 24h curve and insight line.
    pub hourly: Vec<HourlyPoint>,
}

impl Weather {
    /// Current wall-clock date/time in the city's timezone (falls back to PC local time).
    pub fn city_now(
        &self,
        now_utc: chrono::DateTime<chrono::Utc>,
        local_now: chrono::NaiveDateTime,
    ) -> chrono::NaiveDateTime {
        match self.utc_offset_seconds {
            Some(off) => (now_utc + chrono::Duration::seconds(off as i64)).naive_utc(),
            None => local_now,
        }
    }

    /// Returns `rain_starts` and its kind only while the predicted wet slot is still in the future.
    pub fn active_precip(&self, city_now: chrono::NaiveDateTime) -> Option<(&str, PrecipKind)> {
        let label = self.rain_starts.as_deref()?;
        if let Some(at) = self.rain_starts_at {
            if city_now >= at {
                return None;
            }
        }
        Some((label, self.rain_kind.unwrap_or(PrecipKind::Rain)))
    }

    /// Returns `rain_starts` only while the predicted wet slot is still in the future.
    #[cfg(test)]
    pub fn active_rain_starts(&self, city_now: chrono::NaiveDateTime) -> Option<&str> {
        self.active_precip(city_now).map(|(s, _)| s)
    }

    /// Up to 25 consecutive hourly points (Now .. +24h) anchored at `city_now`'s hour.
    pub fn next_24h(&self, city_now: chrono::NaiveDateTime) -> Vec<HourlyPoint> {
        if self.hourly.is_empty() {
            return Vec::new();
        }
        let hour_floor = city_now
            .date()
            .and_hms_opt(city_now.hour(), 0, 0)
            .unwrap_or(city_now);
        let start = self
            .hourly
            .iter()
            .position(|p| p.time >= hour_floor)
            .unwrap_or(self.hourly.len());
        self.hourly.iter().skip(start).take(25).cloned().collect()
    }

    /// Resolves Today / Tomorrow rows for `city_today` so yesterday is never labeled "Today".
    pub fn display_days(&self, city_today: chrono::NaiveDate) -> Vec<(&'static str, DailyForecast)> {
        let list: Vec<DailyForecast> = if !self.days.is_empty() {
            self.days.clone()
        } else {
            vec![
                DailyForecast {
                    date: self.today_date,
                    max: self.today_max,
                    min: self.today_min,
                    rain_prob: self.today_rain_prob,
                    sky: self.today_sky,
                    sunrise: None,
                    sunset: None,
                },
                DailyForecast {
                    date: self.today_date.and_then(|d| d.succ_opt()),
                    max: self.tomorrow_max,
                    min: self.tomorrow_min,
                    rain_prob: self.tomorrow_rain_prob,
                    sky: self.tomorrow_sky,
                    sunrise: None,
                    sunset: None,
                },
            ]
        };
        let shift = match self.today_date {
            Some(base) => (city_today - base).num_days(),
            None => 0,
        };
        if !(0..=1).contains(&shift) {
            return Vec::new();
        }
        let start = shift as usize;
        let labels = ["Today", "Tomorrow"];
        labels
            .iter()
            .enumerate()
            .filter_map(|(i, &name)| list.get(start + i).cloned().map(|d| (name, d)))
            .collect()
    }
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
    #[serde(default)]
    utc_offset_seconds: Option<i32>,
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
    #[serde(default)]
    snowfall: Vec<Option<f64>>,
}

#[derive(Deserialize)]
struct Daily {
    #[serde(default)]
    time: Vec<String>,
    temperature_2m_max: Vec<f64>,
    temperature_2m_min: Vec<f64>,
    precipitation_probability_max: Vec<Option<f64>>,
    #[serde(default)]
    weather_code: Vec<u32>,
    #[serde(default)]
    sunrise: Vec<Option<String>>,
    #[serde(default)]
    sunset: Vec<Option<String>>,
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
    pub severity: String,
    pub message_type: Option<String>,
    pub references: Vec<String>,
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
struct NwsReference {
    #[serde(default)]
    identifier: Option<String>,
}

#[derive(Deserialize)]
struct NwsProperties {
    id: String,
    event: String,
    headline: Option<String>,
    severity: Option<String>,
    #[serde(default, rename = "messageType")]
    message_type: Option<String>,
    #[serde(default)]
    references: Vec<NwsReference>,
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

pub fn is_snowy_code(code: u32) -> bool {
    matches!(code, 71..=77 | 85 | 86)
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
    let parse_date = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
    let parse_dt = |s: &str| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").ok();
    let current_date = cw.time.get(..10).and_then(parse_date);
    let today_date = d.time.first().and_then(|s| parse_date(s)).or(current_date);
    let day_count = d.temperature_2m_max.len().min(d.temperature_2m_min.len()).min(3);
    let mut days = Vec::with_capacity(day_count);
    for i in 0..day_count {
        days.push(DailyForecast {
            date: d.time.get(i).and_then(|s| parse_date(s)).or_else(|| {
                today_date.and_then(|base| base.checked_add_days(chrono::Days::new(i as u64)))
            }),
            max: d.temperature_2m_max[i],
            min: d.temperature_2m_min[i],
            rain_prob: prob(i),
            sky: sky(d.weather_code.get(i).copied().unwrap_or(3), true, 0.0),
            sunrise: d.sunrise.get(i).and_then(|o| o.as_deref()).and_then(parse_dt),
            sunset: d.sunset.get(i).and_then(|o| o.as_deref()).and_then(parse_dt),
        });
    }
    let current_rain = is_rainy_code(cw.weather_code);
    let already_wet = current_rain || is_snowy_code(cw.weather_code);
    // Do not alert "rain/snow starting soon" when precipitation is already falling.
    let rain_slot = if already_wet {
        None
    } else {
        r.minutely_15.as_ref().and_then(|m| rain_start(&cw.time, m))
    };
    Ok(Weather {
        current_temp: cw.temperature_2m,
        current_rain,
        today_max: d.temperature_2m_max[0],
        today_min: d.temperature_2m_min[0],
        today_rain_prob: prob(0),
        tomorrow_max: d.temperature_2m_max[1],
        tomorrow_min: d.temperature_2m_min[1],
        tomorrow_rain_prob: prob(1),
        rain_starts: rain_slot.as_ref().map(|(s, _, _)| s.clone()),
        rain_kind: rain_slot.as_ref().map(|(_, _, k)| *k),
        rain_starts_at: rain_slot.map(|(_, at, _)| at),
        utc_offset_seconds: r.utc_offset_seconds,
        today_date,
        days,
        current_sky: sky(cw.weather_code, cw.is_day != 0, cw.wind_speed_10m),
        today_sky: sky(d.weather_code.first().copied().unwrap_or(3), true, 0.0),
        tomorrow_sky: sky(d.weather_code.get(1).copied().unwrap_or(3), true, 0.0),
        wind_kmh: cw.wind_speed_10m,
        humidity: cw.relative_humidity_2m.map(|v| v.round() as u32),
        feels: cw.apparent_temperature,
        uv: hourly.and_then(|h| current_uv(&cw.time, h)),
        is_day: cw.is_day != 0,
        stations: hourly.map(|h| stations(&cw.time, h)).unwrap_or_default(),
        hourly: hourly.map(|h| parse_hourly(&cw.time, h)).unwrap_or_default(),
    })
}

/// Extracts up to 48 hourly slots starting at the current hour for the 24h curve and insights.
fn parse_hourly(now: &str, h: &Hourly) -> Vec<HourlyPoint> {
    const FMT: &str = "%Y-%m-%dT%H:%M";
    let Ok(now) = chrono::NaiveDateTime::parse_from_str(now, FMT) else {
        return Vec::new();
    };
    let floor = now.date().and_hms_opt(now.hour(), 0, 0).unwrap_or(now);
    let mut out = Vec::with_capacity(48);
    for (i, t) in h.time.iter().enumerate() {
        let Ok(at) = chrono::NaiveDateTime::parse_from_str(t, FMT) else {
            continue;
        };
        if at < floor {
            continue;
        }
        let Some(temp) = h.temperature_2m.get(i).copied().flatten() else {
            continue;
        };
        let rain_prob = h
            .precipitation_probability
            .get(i)
            .copied()
            .flatten()
            .unwrap_or(0.0)
            .round() as u32;
        let weather_code = h.weather_code.get(i).copied().flatten().unwrap_or(3);
        let uv = h.uv_index.get(i).copied().flatten();
        let is_day = h.is_day.get(i).copied().flatten().map(|v| v != 0).unwrap_or(true);
        out.push(HourlyPoint {
            time: at,
            hour: at.hour(),
            temp,
            rain_prob,
            weather_code,
            uv,
            is_day,
        });
        if out.len() >= 48 {
            break;
        }
    }
    out
}

/// One concise, actionable line only when something noteworthy is happening or approaching.
/// Never repeats upcoming precipitation already shown in the card footer.
pub fn insight_line(
    w: &Weather,
    city_now: chrono::NaiveDateTime,
    celsius: bool,
    footer_has_precip: bool,
) -> Option<String> {
    let freeze = if celsius { 0.0 } else { 32.0 };
    let heat = if celsius { 38.0 } else { 100.0 };
    let pts = w.next_24h(city_now);
    let future: Vec<&HourlyPoint> = pts.iter().filter(|p| p.time > city_now).collect();

    // 1. Currently at or below freezing.
    if w.current_temp <= freeze {
        if let Some(thaw) = future.iter().take(18).find(|p| p.temp > freeze) {
            return Some(format!("Freezing until {}", hour_label(thaw.hour, celsius)));
        }
        return Some("Freezing all day".into());
    }

    // 2. Currently raining (when it eases) or upcoming rain/snow not already in the footer.
    if w.current_rain {
        if let Some(dry) = future
            .iter()
            .take(12)
            .find(|p| !is_rainy_code(p.weather_code) && p.rain_prob < 35)
        {
            return Some(format!("Rain eases around {}", hour_label(dry.hour, celsius)));
        }
    } else if !footer_has_precip {
        if let Some(wet) = future.iter().take(12).find(|p| {
            is_rainy_code(p.weather_code) || is_snowy_code(p.weather_code) || p.rain_prob >= 50
        }) {
            let kind = if is_snowy_code(wet.weather_code) { "Snow" } else { "Rain" };
            return Some(format!("{kind} at {}", hour_label(wet.hour, celsius)));
        }
    }

    // 3. High daytime UV right now.
    if w.is_day && w.uv.unwrap_or(0.0) >= 6.0 {
        if let Some(safe) = future.iter().take(10).find(|p| p.uv.unwrap_or(0.0) < 6.0) {
            return Some(format!("High UV until {}", hour_label(safe.hour, celsius)));
        }
        return Some("High UV right now".into());
    }

    // 4. Strong wind right now.
    if w.wind_kmh >= 40.0 {
        return Some(format!("Windy, {}", wind_text(w.wind_kmh, celsius)));
    }

    // 5. Drops to freezing within the next 12 hours, or extreme daytime heat peak.
    if let Some(drop_at) = future.iter().take(12).find(|p| p.temp <= freeze) {
        return Some(format!("Freezing from {}", hour_label(drop_at.hour, celsius)));
    }
    if let Some(peak) = future
        .iter()
        .take(12)
        .copied()
        .filter(|p| p.temp >= heat)
        .max_by(|a, b| a.temp.total_cmp(&b.temp))
    {
        return Some(format!(
            "Peak heat {}\u{b0} at {}",
            fmt_temp0(peak.temp),
            hour_label(peak.hour, celsius)
        ));
    }

    None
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

/// First 15-minute slot after `now` (and within the hour) with real precipitation,
/// tagged as snow when snowfall accompanies the slot.
fn rain_start(now: &str, m: &Minutely15) -> Option<(String, chrono::NaiveDateTime, PrecipKind)> {
    const FMT: &str = "%Y-%m-%dT%H:%M";
    let now = chrono::NaiveDateTime::parse_from_str(now, FMT).ok()?;
    m.time.iter().enumerate().find_map(|(i, t)| {
        let mm = m.precipitation.get(i).copied().flatten().unwrap_or(0.0);
        let at = chrono::NaiveDateTime::parse_from_str(t, FMT).ok()?;
        let ahead = at.signed_duration_since(now).num_minutes();
        if ahead > 0 && ahead <= 60 && mm >= 0.1 {
            let snow_cm = m.snowfall.get(i).copied().flatten().unwrap_or(0.0);
            let kind = if snow_cm >= 0.05 { PrecipKind::Snow } else { PrecipKind::Rain };
            Some((at.format("%H:%M").to_string(), at, kind))
        } else {
            None
        }
    })
}

/// Daytime window (08:00–21:59 local) for tomorrow's frost/heat alert so it never fires right after midnight.
pub fn extreme_alert_hour_ok(hour: u32) -> bool {
    (8..22).contains(&hour)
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

/// "6:42 AM" / "5:18 PM" for Fahrenheit users, "06:42" / "17:18" for Celsius users.
pub fn time_label(dt: chrono::NaiveDateTime, celsius: bool) -> String {
    let hour = dt.hour();
    let min = dt.minute();
    if celsius {
        return format!("{hour:02}:{min:02}");
    }
    let h = match hour % 12 {
        0 => 12,
        h => h,
    };
    let suffix = if hour < 12 { "AM" } else { "PM" };
    format!("{h}:{min:02} {suffix}")
}

/// Fractional progress (0.0..=1.0) between sunrise and sunset at `city_now`, or None at night.
pub fn daylight_progress(
    sunrise: chrono::NaiveDateTime,
    sunset: chrono::NaiveDateTime,
    city_now: chrono::NaiveDateTime,
) -> Option<f32> {
    let total = sunset.signed_duration_since(sunrise).num_seconds();
    if total <= 0 {
        return None;
    }
    let elapsed = city_now.signed_duration_since(sunrise).num_seconds();
    if elapsed < 0 || elapsed > total {
        return None;
    }
    Some((elapsed as f64 / total as f64).clamp(0.0, 1.0) as f32)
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
    w.feels.map(|t| format!("Feels {}\u{b0}", fmt_temp0(t)))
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

pub async fn fetch_weather(client: &reqwest::Client, city: &City, celsius: bool) -> Result<Weather, String> {
    let unit = if celsius { "celsius" } else { "fahrenheit" };
    let body = client
        .get(FORECAST_URL)
        .query(&[
            ("latitude", city.latitude.to_string()),
            ("longitude", city.longitude.to_string()),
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
                "temperature_2m_max,temperature_2m_min,precipitation_probability_max,weather_code,sunrise,sunset".to_string(),
            ),
            ("minutely_15", "precipitation,snowfall".to_string()),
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

fn severity_rank(s: &str) -> u8 {
    match s {
        "Extreme" => 2,
        "Severe" => 1,
        _ => 0,
    }
}

/// Filters NWS alerts for notification: skips when disabled (without marking seen),
/// suppresses routine Updates referencing a seen alert, and still notifies on escalations.
pub fn filter_nws_alerts(
    alerts: &[NwsAlert],
    enabled: bool,
    seen_ids: &mut Vec<String>,
    seen_meta: &mut Vec<SeenAlert>,
) -> (Vec<NwsAlert>, bool) {
    if !enabled {
        return (Vec::new(), false);
    }
    let mut notify = Vec::new();
    let mut changed = false;
    for alert in alerts {
        if seen_ids.contains(&alert.id) || seen_meta.iter().any(|m| m.id == alert.id) {
            continue;
        }
        let matched_meta: Vec<&SeenAlert> = alert
            .references
            .iter()
            .filter_map(|r| seen_meta.iter().find(|m| m.id == *r))
            .collect();
        let should_notify = if !matched_meta.is_empty() {
            // Suppress if ANY referenced seen alert already covered this event at >= severity.
            !matched_meta.iter().any(|prev| {
                prev.event == alert.event
                    && severity_rank(&prev.severity) >= severity_rank(&alert.severity)
            })
        } else if alert.references.iter().any(|r| seen_ids.contains(r)) {
            // Legacy state without stored metadata: notify only on Extreme escalation.
            severity_rank(&alert.severity) >= 2
        } else {
            true
        };
        seen_ids.push(alert.id.clone());
        seen_meta.push(SeenAlert {
            id: alert.id.clone(),
            event: alert.event.clone(),
            severity: alert.severity.clone(),
        });
        changed = true;
        if should_notify {
            notify.push(alert.clone());
        }
    }
    (notify, changed)
}

fn parse_nws(body: &str) -> Result<Vec<NwsAlert>, String> {
    let r: NwsResponse = serde_json::from_str(body).map_err(|e| format!("bad alert data: {e}"))?;
    Ok(r.features
        .into_iter()
        .map(|f| f.properties)
        .filter(|p| p.message_type.as_deref() != Some("Cancel"))
        .filter(|p| matches!(p.severity.as_deref(), Some("Severe") | Some("Extreme")))
        .map(|p| NwsAlert {
            id: p.id,
            event: p.event,
            headline: p.headline,
            severity: p.severity.unwrap_or_default(),
            message_type: p.message_type,
            references: p.references.into_iter().filter_map(|r| r.identifier).collect(),
        })
        .collect())
}

/// Picks Open-Meteo's geocoding language: Arabic queries need `ar`, English stays `en`.
pub fn search_language(query: &str) -> &'static str {
    let has_arabic = query.chars().any(|c| {
        matches!(
            c,
            '\u{0600}'..='\u{06FF}'
                | '\u{0750}'..='\u{077F}'
                | '\u{08A0}'..='\u{08FF}'
                | '\u{FB50}'..='\u{FDFF}'
                | '\u{FE70}'..='\u{FEFF}'
        )
    });
    if has_arabic { "ar" } else { "en" }
}

pub async fn search_cities(client: &reqwest::Client, query: &str) -> Result<Vec<City>, String> {
    let lang = search_language(query);
    let r: GeocodeResponse = client
        .get(GEOCODE_URL)
        .query(&[("name", query), ("count", "8"), ("language", lang), ("format", "json")])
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

#[cfg(test)]
pub fn format_tooltip(city: &City, celsius: bool, w: &Weather, footer: &str) -> String {
    let days = if let Some(d) = w.today_date {
        w.display_days(d)
    } else {
        w.display_days(chrono::NaiveDate::from_ymd_opt(2000, 1, 1).unwrap())
    };
    format_tooltip_with_days(city, celsius, w, &days, footer)
}

pub fn format_tooltip_with_days(
    city: &City,
    celsius: bool,
    w: &Weather,
    days: &[(&'static str, DailyForecast)],
    footer: &str,
) -> String {
    let u = if celsius { "C" } else { "F" };
    let umbrella = |p: u32| if p >= 30 { format!("\u{2602}{p}%") } else { String::new() };
    let name: String = city.name.chars().take(12).collect();
    let rain = if w.current_rain { "\u{2602}" } else { "" };
    let mut lines = vec![format!("{} {}\u{b0}{}{}", name, fmt_temp1(w.current_temp), u, rain)];
    for (label, d) in days.iter().take(2) {
        lines.push(format!(
            "{} {}\u{b0}/{}\u{b0}{}",
            label,
            fmt_temp0(d.max),
            fmt_temp0(d.min),
            umbrella(d.rain_prob)
        ));
    }
    lines.push(footer.to_string());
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

    fn test_city() -> City {
        City {
            name: "Sanger".into(),
            region: "California".into(),
            country: "United States".into(),
            latitude: 36.7080,
            longitude: -119.5559,
        }
    }

    #[test]
    fn tooltip_typical_case_keeps_every_line() {
        let w = parse_forecast(SAMPLE).unwrap();
        let t = format_tooltip(&test_city(), false, &w, "Upd 14:05");
        assert!(t.starts_with("Sanger 71.6\u{b0}F\u{2602}"));
        assert!(t.contains("\u{2602}45%"));
        assert!(t.contains("Tomorrow 88\u{b0}/59\u{b0}"));
        assert!(t.ends_with("Upd 14:05"));
        assert!(t.encode_utf16().count() <= TOOLTIP_MAX);
    }

    #[test]
    fn tooltip_keeps_footer_with_rain_on_both_days() {
        let mut w = parse_forecast(SAMPLE).unwrap();
        w.days[1].rain_prob = 40;
        let t = format_tooltip(&test_city(), false, &w, "Upd 22:52");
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

    #[test]
    fn search_language_uses_ar_for_arabic_and_en_for_latin() {
        assert_eq!(search_language("London"), "en");
        assert_eq!(search_language("New York"), "en");
        assert_eq!(search_language("الرياض"), "ar");
        assert_eq!(search_language("الدمام"), "ar");
        assert_eq!(search_language("مكة"), "ar");
    }

    #[test]
    fn temp_formatters_never_emit_negative_zero() {
        assert_eq!(fmt_temp0(-0.4), "0");
        assert_eq!(fmt_temp0(-0.0), "0");
        assert_eq!(fmt_temp0(-0.6), "-1");
        assert_eq!(fmt_temp1(-0.04), "0.0");
        assert_eq!(fmt_temp1(-0.0), "0.0");
        assert_eq!(fmt_temp1(-0.06), "-0.1");
        let w = Weather {
            current_temp: -0.04,
            today_max: -0.4,
            today_min: -0.3,
            tomorrow_max: -0.2,
            tomorrow_min: -0.4,
            feels: Some(-0.4),
            ..Default::default()
        };
        assert_eq!(third_stat(&w).as_deref(), Some("Feels 0\u{b0}"));
        let tip = format_tooltip(&test_city(), true, &w, "Upd 12:00");
        assert!(!tip.contains("-0"), "negative zero leaked into tooltip: {tip}");
    }

    #[test]
    fn display_days_rolls_over_midnight_in_city_timezone() {
        let body = r#"{
            "utc_offset_seconds": 32400,
            "current": {"time": "2026-10-28T23:30", "temperature_2m": 15.0, "weather_code": 0, "is_day": 0, "wind_speed_10m": 5.0},
            "daily": {
                "time": ["2026-10-28", "2026-10-29", "2026-10-30"],
                "temperature_2m_max": [20.0, 22.0, 24.0],
                "temperature_2m_min": [10.0, 11.0, 12.0],
                "precipitation_probability_max": [10, 20, 30],
                "weather_code": [0, 2, 61]
            }
        }"#;
        let w = parse_forecast(body).unwrap();
        // 2026-10-28 15:30 UTC is already 2026-10-29 00:30 in Tokyo (UTC+9), even if PC is in UTC-8.
        let utc_past_tokyo_midnight = chrono::DateTime::parse_from_rfc3339("2026-10-28T15:30:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let pc_local = chrono::NaiveDateTime::parse_from_str("2026-10-28T07:30", "%Y-%m-%dT%H:%M").unwrap();
        let city_now = w.city_now(utc_past_tokyo_midnight, pc_local);
        assert_eq!(city_now.date(), chrono::NaiveDate::from_ymd_opt(2026, 10, 29).unwrap());
        let days = w.display_days(city_now.date());
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].0, "Today");
        assert_eq!(days[0].1.max, 22.0);
        assert_eq!(days[1].0, "Tomorrow");
        assert_eq!(days[1].1.max, 24.0);
        // Two days later: yesterday/older is never shown as Today.
        let two_days_later = chrono::NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        assert!(w.display_days(two_days_later).is_empty());
    }

    #[test]
    fn active_rain_starts_expires_once_time_passes() {
        let w = parse_forecast(RAIN_SOON).unwrap();
        let before = chrono::NaiveDateTime::parse_from_str("2026-10-28T14:15", "%Y-%m-%dT%H:%M").unwrap();
        let at = chrono::NaiveDateTime::parse_from_str("2026-10-28T14:30", "%Y-%m-%dT%H:%M").unwrap();
        let after = chrono::NaiveDateTime::parse_from_str("2026-10-28T15:00", "%Y-%m-%dT%H:%M").unwrap();
        assert_eq!(w.active_rain_starts(before), Some("14:30"));
        assert_eq!(w.active_rain_starts(at), None);
        assert_eq!(w.active_rain_starts(after), None);
    }

    #[test]
    fn repro_t_rain_alert_while_already_raining() {
        let already_wet = r#"{
            "current": {"time": "2026-10-28T14:00", "temperature_2m": 12.0, "weather_code": 61, "is_day": 1, "wind_speed_10m": 5.0},
            "daily": {
                "temperature_2m_max": [15.0, 16.0],
                "temperature_2m_min": [8.0, 9.0],
                "precipitation_probability_max": [80, 20]
            },
            "minutely_15": {
                "time": ["2026-10-28T14:00", "2026-10-28T14:15", "2026-10-28T14:30"],
                "precipitation": [0.5, 0.8, 0.4]
            }
        }"#;
        let w = parse_forecast(already_wet).unwrap();
        assert!(w.current_rain);
        assert_eq!(w.rain_starts, None, "should not alert rain_starts while already raining");
    }

    #[test]
    fn snow_minutely_is_classified_as_snow_not_umbrella_rain() {
        let snow_soon = r#"{
            "current": {"time": "2026-10-28T14:00", "temperature_2m": -2.0, "weather_code": 3, "is_day": 1, "wind_speed_10m": 5.0},
            "daily": {
                "temperature_2m_max": [0.0, 1.0],
                "temperature_2m_min": [-5.0, -4.0],
                "precipitation_probability_max": [60, 20]
            },
            "minutely_15": {
                "time": ["2026-10-28T14:00", "2026-10-28T14:30"],
                "precipitation": [0.0, 0.6],
                "snowfall": [0.0, 0.4]
            }
        }"#;
        let w = parse_forecast(snow_soon).unwrap();
        assert_eq!(w.rain_starts.as_deref(), Some("14:30"));
        assert_eq!(w.rain_kind, Some(PrecipKind::Snow));
        // Already snowing suppresses upcoming alert too.
        let snowing_now = snow_soon.replace("\"weather_code\": 3", "\"weather_code\": 73");
        assert_eq!(parse_forecast(&snowing_now).unwrap().rain_starts, None);
    }

    #[test]
    fn nws_dedupes_routine_updates_notifies_escalations_and_respects_disabled() {
        let initial = parse_nws(r#"{"features": [{
            "properties": {
                "id": "urn:1", "event": "Severe Thunderstorm Warning",
                "headline": "Storm approaching", "severity": "Severe",
                "messageType": "Alert", "references": []
            }
        }]}"#).unwrap();
        let update_same = parse_nws(r#"{"features": [{
            "properties": {
                "id": "urn:2", "event": "Severe Thunderstorm Warning",
                "headline": "Storm continues", "severity": "Severe",
                "messageType": "Update", "references": [{"identifier": "urn:1"}]
            }
        }]}"#).unwrap();
        let update_chained = parse_nws(r#"{"features": [{
            "properties": {
                "id": "urn:3", "event": "Severe Thunderstorm Warning",
                "headline": "Still going", "severity": "Severe",
                "messageType": "Update", "references": [{"identifier": "urn:2"}]
            }
        }]}"#).unwrap();
        let escalate_severity = parse_nws(r#"{"features": [{
            "properties": {
                "id": "urn:4", "event": "Severe Thunderstorm Warning",
                "headline": "Destructive winds", "severity": "Extreme",
                "messageType": "Update", "references": [{"identifier": "urn:3"}]
            }
        }]}"#).unwrap();
        let escalate_event = parse_nws(r#"{"features": [{
            "properties": {
                "id": "urn:5", "event": "Tornado Warning",
                "headline": "Tornado spotted", "severity": "Severe",
                "messageType": "Update", "references": [{"identifier": "urn:2"}]
            }
        }]}"#).unwrap();

        let mut ids = Vec::new();
        let mut meta = Vec::new();
        // Disabled: must NOT notify and must NOT record as seen.
        let (out, changed) = filter_nws_alerts(&initial, false, &mut ids, &mut meta);
        assert!(out.is_empty() && !changed && ids.is_empty());

        // Enabled now: initial alert notifies.
        let (out, changed) = filter_nws_alerts(&initial, true, &mut ids, &mut meta);
        assert_eq!(out.len(), 1);
        assert!(changed);

        // Routine Update referencing urn:1 is suppressed, but urn:2 is recorded.
        let (out, changed) = filter_nws_alerts(&update_same, true, &mut ids, &mut meta);
        assert!(out.is_empty() && changed);

        // Chained Update referencing urn:2 is also suppressed.
        let (out, _) = filter_nws_alerts(&update_chained, true, &mut ids, &mut meta);
        assert!(out.is_empty());

        // Escalation Severe -> Extreme notifies!
        let (out, _) = filter_nws_alerts(&escalate_severity, true, &mut ids, &mut meta);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "urn:4");

        // Follow-up Extreme Update carrying cumulative references [urn:1 (Severe), urn:4 (Extreme)]
        // must NOT re-notify just because urn:1 is listed first.
        let update_after_escalation = parse_nws(r#"{"features": [{
            "properties": {
                "id": "urn:4b", "event": "Severe Thunderstorm Warning",
                "headline": "Extreme storm continues", "severity": "Extreme",
                "messageType": "Update", "references": [{"identifier": "urn:1"}, {"identifier": "urn:4"}]
            }
        }]}"#).unwrap();
        let (out, _) = filter_nws_alerts(&update_after_escalation, true, &mut ids, &mut meta);
        assert!(out.is_empty(), "cumulative references after escalation must not re-notify");

        // Escalation to a different event type notifies!
        let (out, _) = filter_nws_alerts(&escalate_event, true, &mut ids, &mut meta);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].event, "Tornado Warning");
    }

    #[test]
    fn extreme_alert_only_fires_during_daytime_window() {
        assert!(!extreme_alert_hour_ok(0));
        assert!(!extreme_alert_hour_ok(5));
        assert!(!extreme_alert_hour_ok(7));
        assert!(extreme_alert_hour_ok(8));
        assert!(extreme_alert_hour_ok(14));
        assert!(extreme_alert_hour_ok(21));
        assert!(!extreme_alert_hour_ok(22));
        assert!(!extreme_alert_hour_ok(23));
    }

    #[test]
    fn next_24h_and_insight_line_cover_key_scenarios() {
        let base = chrono::NaiveDate::from_ymd_opt(2026, 10, 28)
            .unwrap()
            .and_hms_opt(6, 15, 0)
            .unwrap();
        let make_pt = |h_off: i64, temp: f64, rain_prob: u32, code: u32, uv: f64| {
            let time = base.date().and_hms_opt(6, 0, 0).unwrap() + chrono::Duration::hours(h_off);
            HourlyPoint {
                time,
                hour: time.hour(),
                temp,
                rain_prob,
                weather_code: code,
                uv: Some(uv),
                is_day: time.hour() >= 6 && time.hour() < 18,
            }
        };

        // 1. Freezing until 9 AM (Fahrenheit)
        let mut w = Weather {
            current_temp: 28.0,
            hourly: vec![
                make_pt(0, 28.0, 0, 0, 0.0),
                make_pt(1, 29.0, 0, 0, 0.0),
                make_pt(2, 31.0, 0, 0, 1.0),
                make_pt(3, 35.0, 0, 0, 2.0), // 09:00
            ],
            ..Default::default()
        };
        assert_eq!(insight_line(&w, base, false, false).as_deref(), Some("Freezing until 9 AM"));

        // 2. Rain at 18:00 when footer does not already mention rain, suppressed if footer does.
        let noon = base.date().and_hms_opt(12, 0, 0).unwrap();
        w.current_temp = 18.0;
        w.hourly = (0..12)
            .map(|i| {
                let time = noon + chrono::Duration::hours(i);
                let wet = time.hour() == 18;
                HourlyPoint {
                    time,
                    hour: time.hour(),
                    temp: 18.0 - i as f64 * 0.5,
                    rain_prob: if wet { 70 } else { 10 },
                    weather_code: if wet { 61 } else { 2 },
                    uv: Some(3.0),
                    is_day: time.hour() < 18,
                }
            })
            .collect();
        assert_eq!(w.next_24h(noon).len(), 12);
        assert_eq!(insight_line(&w, noon, true, false).as_deref(), Some("Rain at 18:00"));
        assert_eq!(insight_line(&w, noon, true, true), None, "must not duplicate footer rain");

        // 3. Calm mild dry day gives None.
        w.hourly.iter_mut().for_each(|p| {
            p.rain_prob = 5;
            p.weather_code = 1;
            p.uv = Some(3.0);
        });
        assert_eq!(insight_line(&w, noon, true, false), None);

        // 4. Currently raining -> tells when rain eases.
        w.current_rain = true;
        w.hourly[1].weather_code = 61;
        w.hourly[1].rain_prob = 80;
        w.hourly[2].weather_code = 2;
        w.hourly[2].rain_prob = 15;
        assert_eq!(insight_line(&w, noon, true, false).as_deref(), Some("Rain eases around 14:00"));
    }

    #[test]
    fn parses_sunrise_sunset_and_formats_daylight_progress() {
        let body = r#"{
            "current": {"time": "2026-10-28T12:00", "temperature_2m": 20.0, "weather_code": 0, "is_day": 1, "wind_speed_10m": 5.0},
            "daily": {
                "time": ["2026-10-28", "2026-10-29"],
                "temperature_2m_max": [22.0, 23.0],
                "temperature_2m_min": [12.0, 13.0],
                "precipitation_probability_max": [0, 10],
                "weather_code": [0, 2],
                "sunrise": ["2026-10-28T06:42", "2026-10-29T06:43"],
                "sunset": ["2026-10-28T17:18", "2026-10-29T17:16"]
            }
        }"#;
        let w = parse_forecast(body).unwrap();
        let rise = w.days[0].sunrise.unwrap();
        let set = w.days[0].sunset.unwrap();
        assert_eq!(time_label(rise, true), "06:42");
        assert_eq!(time_label(set, true), "17:18");
        assert_eq!(time_label(rise, false), "6:42 AM");
        assert_eq!(time_label(set, false), "5:18 PM");

        let midday = chrono::NaiveDateTime::parse_from_str("2026-10-28T12:00", "%Y-%m-%dT%H:%M").unwrap();
        let prog = daylight_progress(rise, set, midday).unwrap();
        assert!((prog - 0.5).abs() < 0.01, "expected ~0.5 at midday, got {prog}");

        let before = chrono::NaiveDateTime::parse_from_str("2026-10-28T05:00", "%Y-%m-%dT%H:%M").unwrap();
        let after = chrono::NaiveDateTime::parse_from_str("2026-10-28T19:00", "%Y-%m-%dT%H:%M").unwrap();
        assert_eq!(daylight_progress(rise, set, before), None);
        assert_eq!(daylight_progress(rise, set, after), None);

        // Midnight rollover promotes day 1's sunrise/sunset to Today.
        let next_day = chrono::NaiveDate::from_ymd_opt(2026, 10, 29).unwrap();
        let days = w.display_days(next_day);
        assert_eq!(time_label(days[0].1.sunrise.unwrap(), true), "06:43");
        assert_eq!(time_label(days[0].1.sunset.unwrap(), true), "17:16");
    }
}
