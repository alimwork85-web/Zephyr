# Changelog

## 0.8.0

### Added
- **Sunrise and sunset in the hover card.** Shows today's sunrise and sunset times with crisp rising/setting sun icons and a daylight progress bar with a glowing sun indicator during daytime (adapts to 24-hour format for Celsius and 12-hour format for Fahrenheit, and rolls over cleanly at midnight in the city's timezone).

## 0.7.0

### Added
- **24-hour temperature curve & rain bars.** Replaces the four 6-hourly slots on the hover card with a smooth continuous 24-hour temperature line, hourly rain probability bars, peak labels, and a glowing "Now" marker.
- **Live hover card entrance & animated weather icons.** Opening the card animates the temperature count-up, sweeps the 24-hour curve and bars in sequence, and extends Today's and Tomorrow's range bars. While visible, the 3D hero weather icon comes alive (breathing sun glow, falling rain/snow, drifting fog, calm periodic thunder flash). Zero timers and 0% CPU while hidden.
- **Actionable insight line.** One concise sentence shown only when relevant (such as *Freezing until 9 AM*, *Rain at 18:00*, or *High UV until 16:00*), never duplicating the footer.
- **DPI-sharp tray icon with contrasting frame.** Drawn at the taskbar's exact pixel size (16/24/32 px) with crisp Western digits and a thin frame that separates the tile from a matching-color taskbar.
- **Single-instance guard.** Prevents running two copies at once while still updating the startup path when launching a moved or updated EXE.

### Fixed
- **Arabic city search.** Queries containing Arabic letters now pass `language=ar` to Open-Meteo geocoding while English queries keep `language=en`.
- **Stale/offline clarity & timezone rollover.** Offline state shows the last successful update time, dims the tray icon with a corner badge, rolls Today/Tomorrow across midnight in the city's timezone (never showing yesterday as Today), and expires passed *Rain from* times.
- **First-run experience.** New installs follow Windows' measurement unit, open the city picker immediately, and display *No city selected* instead of defaulting to Sanger, California. Existing `config.toml` files stay unchanged.
- **Alert accuracy & deduplication.** Prevented mid-fetch city/unit race conditions; deduplicated NWS `Update` alerts via `references` while preserving escalations and avoiding marking alerts seen when disabled; suppressed rain alerts while already raining/snowing and distinguished snow from rain; scheduled frost/heat alerts during daytime hours (08:00–21:59 local); reset AQI and daily alert flags on city change; eliminated `-0°`/`-0.0°` everywhere.
- **City picker keyboard support.** `Enter` triggers search (and selects in the list) and `Esc` closes the window even from the text box.

## 0.6.0

### Added
- **Next 24 hours on the hover card.** Four points 6 hours apart (aligned to 00:00, 06:00, 12:00 and 18:00, starting at least 2 hours ahead), each with its time, icon, temperature and rain chance when it is 20% or more. Times use 12h (6 AM) with Fahrenheit and 24h (06:00) with Celsius.
- **Wind, humidity and UV or feels-like** under the temperature. By day with a UV index of 1 or more the card shows UV in its severity color; otherwise it shows the feels-like temperature. Wind is in mph with Fahrenheit and km/h with Celsius.
- **Temperature range bars** for today and tomorrow, so the two days compare at a glance.

### Changed
- **Redrawn hover card.** It is now drawn with Direct2D once per data, theme or DPI change, and shown as a layered window with a soft shadow and a rim tinted by the weather. The icons are scaled with high quality filtering for each display's DPI.
- **Smoother and quicker.** The card opens after 180 ms with a short fade and rise, closes with a quick fade, and comes straight back if the pointer returns while it fades. Motion follows Windows' animation setting.

## 0.5.0

### Added
- **Hover card with 3D weather icons.** Pointing at the tray icon now opens a small card instead of the plain tooltip: the current temperature with a 3D icon (sun, moon, partly cloudy, cloudy, rain, heavy rain, thunderstorm, snow, fog, wind), then today and tomorrow with their own icons, high/low and rain chance. It follows the taskbar's light or dark theme, never takes focus, and hides when the pointer leaves or on a click. The icons are rendered in Blender (`assets/blender/weather_icons.py`). If the card can't be created, the old tooltip is used.

### Changed
- **3D app icon at large sizes** (256 px), the same degree ring rendered in Blender; the 16 to 128 px icons and the tray temperature are unchanged.

## 0.4.1

### Changed
- **3D app icon at large sizes.** The 256 px icon (Explorer's large views, Start menu tiles) is now a 3D render of the same degree ring, made in Blender (`assets/blender/`). The 16 to 128 px icons are unchanged, and so is the temperature in the tray.
- **New social preview** image (`assets/social-preview.png`) and the app icon at the top of the README.

## 0.4.0

### Added
- **Frost / heat alerts.** One notification a day when tomorrow's low reaches 0 °C (32 °F) or its high reaches 40 °C (104 °F), e.g. "Frost tomorrow in Riyadh: low -2°C". Off by default; turn it on from the menu.
- **Left click opens the forecast.** Clicking the tray icon opens [Windy](https://www.windy.com/) at your city. Right click still opens the menu.

### Changed
- **New name: HoverSky** (was Zephyr). Settings in `%APPDATA%\Zephyr\config.toml` are copied once to `%APPDATA%\HoverSky\config.toml` (the old file is kept), and an old "Start with Windows" entry is moved to the new name so the app never starts twice.
- **New app icon:** a degree ring, cold blue on the left and hot red on the right.
- **Alerts are remembered.** Rain, air quality and severe weather notifications are not repeated after a restart; the memory lives in `%APPDATA%\HoverSky\state.toml`.

### Fixed
- **A fresh number after sleep.** The 30-minute wait used a monotonic timer, so after the laptop woke from sleep the tooltip could show an old temperature for hours. The wall clock is now checked every minute.

## 0.3.2

### Changed
- **Umbrella icon.** While it is raining (now, or rain starting within the hour) the tray icon is a white umbrella instead of the temperature; the temperature stays one hover away in the tooltip. When it is dry the icon shows the temperature as before.
- The blue rain strip at the bottom of the icon is gone: the umbrella replaces it.

## 0.3.1

### Changed
- The README is now bilingual: English first, then Arabic the same content.
- No code change; the EXE is identical to 0.3.0.

## 0.3.0

### Added
- **Rain in the next hour.** A notification when rain starts within the next 60 minutes, with the time it begins. Data refreshes every 30 minutes, so the warning comes at least about half an hour ahead.
- **Air quality alerts.** One notification a day when the US AQI reaches 101 (unhealthy for sensitive groups) or worse, with the EPA category.
- **Official US warnings.** Active severe or extreme National Weather Service warnings for your city, each one notified once. US only.
- Menu switches for the air quality and severe weather alerts.

### Changed
- Notifications show "Zephyr" as the sender instead of "Windows PowerShell".
- Publisher, author and copyright are Ali Alhumedi in the EXE, the Cargo package and the license.
- The HTTP user agent now carries the project URL, as api.weather.gov asks for.

### Fixed
- The *Change City* window froze for up to 15 seconds while searching. The search now runs in the background: the window can be moved and closed, and the Search button stays disabled until the results arrive.

## 0.2.3

### Fixed
- Right after Windows starts the network is often not ready, and Zephyr waited 2 minutes before trying again. It now retries after 5, 10, 20 and 40 seconds (then every 2 minutes at most), so the weather appears within seconds of the connection coming up.
- The tooltip said "Tmrw"; it now spells out "Tomorrow".

## 0.2.2

### Fixed
- "Start with Windows" stopped working if the EXE was moved, renamed or replaced by a newer version. Zephyr now refreshes the startup entry to its own location every time it runs.

## 0.2.1

### Fixed
- The tooltip was cut off after about 63 characters by Windows, so the "Updated" line and the rain details were lost. It is now compact (city name first, then Today, Tmrw and the update time) and always fits.
- While offline the tooltip shows "Offline" next to the last known weather.

## 0.2.0

### Added
- Change city from the tray menu (search any city worldwide).
- Celsius / Fahrenheit switch.
- Temperature drawn into the tray icon, colored by how warm it is.
- Daily rain notification (50% or more), can be turned off.
- "Start with Windows" option.
- "Updated HH:MM" line in the tooltip.
- Settings saved in `%APPDATA%\Zephyr\config.toml`.

### Fixed
- The tooltip never refreshed on its own; it now updates every 30 minutes.
- "Refresh Now" could freeze the app; it now runs in the background with a 15 second timeout.
- A failed request showed a fake 0.0 F reading; it now says the weather is unavailable and retries.
- The build only worked on the author's machine because of an absolute icon path.
- Exit now removes the tray icon cleanly.

### Changed
- Typed JSON parsing, unit tests, smaller dependency set (no `image` crate).
- `Cargo.lock` is now tracked.

## 0.1.0
- First version: Sanger, CA weather in the tray tooltip.
