<p align="center"><img src="assets/banner.svg" alt="HoverSky: the weather, one hover away" width="100%"></p>

<p align="center">
  <a href="https://github.com/alimwork85-web/Zephyr/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/alimwork85-web/Zephyr?label=release&color=FF6B4A"></a>
  <a href="https://github.com/alimwork85-web/Zephyr/releases"><img alt="Downloads" src="https://img.shields.io/github/downloads/alimwork85-web/Zephyr/total?color=4AA8FF"></a>
  <img alt="Windows 10/11" src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-stable-B7410E?logo=rust">
  <a href="https://github.com/alimwork85-web/Zephyr/actions/workflows/release.yml"><img alt="Release build" src="https://img.shields.io/github/actions/workflow/status/alimwork85-web/Zephyr/release.yml?label=build"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/github/license/alimwork85-web/Zephyr"></a>
</p>

<p align="center"><img src="assets/icon-512.png" alt="HoverSky app icon" width="128"></p>

# HoverSky

**The weather, one hover away.** HoverSky is a tiny Windows system tray app that shows the current temperature right in your tray icon and the full picture (now, the next 24 hours, today, tomorrow, rain chance) when you point at it. No browser, no window, no account.

<p align="center"><img src="assets/hover-card.gif" alt="HoverSky hover card demo: hovering over the tray icon opens the live animated card with 24-hour temperature curve, rain probability bars, insight line, and dark/light themes" width="460"></p>

HoverSky was called Zephyr up to version 0.3.2. Your settings and "Start with Windows" carry over automatically.

Built in Rust. About 2 MB, under 30 MB of RAM, and free forever (MIT).

## Features

- **Temperature in the icon.** The tray icon itself shows the current temperature, colored from cold blue to hot red, and turns into a white umbrella while it rains.
- **Hover for details.** A small card with 3D weather icons: now with wind, humidity and UV (feels-like at night), the next 24 hours in four 6-hour steps, and today's and tomorrow's high/low on a range bar with their rain chance. It opens with a short fade, follows the taskbar's light or dark theme and each display's DPI.
- **Click for the forecast.** A left click on the icon opens [Windy](https://www.windy.com/) at your city.
- **Any city in the world.** Right-click, choose *Change City...*, type a name and pick from the results. Your choice is remembered.
- **Celsius or Fahrenheit.** One click in the menu.
- **Rain alerts.** One Windows notification when rain starts within the next hour, with the time it begins. Turn it off from the menu.
- **Air quality alerts.** One notification a day when the air is unhealthy (AQI 101 or worse), with the category. Turn it off from the menu.
- **Severe weather alerts.** Official US National Weather Service warnings (severe or extreme) for your city, each one notified once. United States only; elsewhere this is skipped silently.
- **Frost / heat alerts.** One notification a day when tomorrow's low reaches 0 °C (32 °F) or its high reaches 40 °C (104 °F). Off by default; switch it on from the menu.
- **Alerts that stay told.** Nothing is repeated after a restart: each notification is remembered together with the day it was sent.
- **Start with Windows.** Optional, from the menu. No admin rights needed.
- **Always fresh.** Updates every 30 minutes, retries quickly (5 seconds, then longer) if the connection is not ready or drops, and says so in the hover card instead of showing wrong numbers. After the laptop wakes from sleep, the number is refreshed within about a minute.
- **Private.** No accounts, no tracking, no analytics. The only network calls are to the free [Open-Meteo](https://open-meteo.com/) forecast and air-quality APIs and to [api.weather.gov](https://api.weather.gov/) for US warnings.

## Download

1. Open the [latest release](https://github.com/alimwork85-web/Zephyr/releases/latest).
2. Download the `-windows-x64.exe` file and run it. There is no installer.
3. Look for the new icon in the notification area (click the `^` arrow if Windows hides it, and drag the icon out to keep it visible).

> **SmartScreen note:** the EXE is not code-signed yet, so Windows may show "Windows protected your PC". Click *More info*, then *Run anyway*. You can compare the file against the SHA256 checksum published in the release, or build it yourself from source (below).

Every release EXE is built from the tagged source by [GitHub Actions](https://github.com/alimwork85-web/Zephyr/actions/workflows/release.yml), not on a personal machine, and its .sha256 is attached next to it.

Requires Windows 10 or 11 (64-bit) and an internet connection.

Tip: keep the EXE in a permanent folder (for example `%LOCALAPPDATA%\HoverSky`) before enabling *Start with Windows*. If you later move or update the file, just run it once and the startup entry fixes itself.

## Usage

| Action | How |
| --- | --- |
| See the forecast | Hover over the tray icon |
| Open the full forecast map | Left-click the tray icon |
| Refresh now | Right-click, *Refresh Now* |
| Change city | Right-click, *Change City...*, search, select, *Use this city* |
| Switch units | Right-click, *Use Celsius* |
| Rain notifications | Right-click, *Rain alerts* (rain starting within the hour) |
| Air quality notifications | Right-click, *Air quality alerts* |
| Severe weather notifications | Right-click, *Severe weather alerts* (US only) |
| Frost / heat notifications | Right-click, *Frost / heat alerts* (off by default) |
| Launch at sign-in | Right-click, *Start with Windows* |
| Quit | Right-click, *Exit* |

Settings are stored in `%APPDATA%\HoverSky\config.toml`; the alert memory is in `state.toml` next to it.

## Build from source

You need the [Rust toolchain](https://rustup.rs/) on Windows (MSVC).

```bash
git clone https://github.com/alimwork85-web/Zephyr.git
cd Zephyr
cargo test
cargo build --release
```

The binary is `target/release/hoversky.exe`.

## How it works

Rust, [tokio](https://tokio.rs/) and [reqwest](https://github.com/seanmonstar/reqwest) for networking, [tray-icon](https://github.com/tauri-apps/tray-icon) and [winit](https://github.com/rust-windowing/winit) for the tray, Direct2D, DirectWrite and WIC through [windows-rs](https://github.com/microsoft/windows-rs) for the hover card, [native-windows-gui](https://github.com/gabdube/native-windows-gui) for the city picker, and [Open-Meteo](https://open-meteo.com/) for data. The temperature icon is drawn pixel by pixel in code, so there is no font or image dependency.

## Contributing

Issues and pull requests are welcome. Ideas: more languages, hourly view, wind and humidity, code signing.

## License

[MIT](LICENSE). Developed by Ali Alhumedi.

Weather data by [Open-Meteo.com](https://open-meteo.com/) (CC BY 4.0).

---

<div dir="rtl">

# HoverSky — الطقس في صينية النظام

**الطقس على بعد تمريرة واحدة.** HoverSky تطبيق صغير في صينية نظام ويندوز: درجة الحرارة الحالية داخل الأيقونة، وتفاصيل الساعات القادمة واليوم وغدًا واحتمال المطر عند تمرير المؤشر. بلا نافذة، بلا حساب، بلا متصفح.

<p align="center"><img src="assets/hover-card.gif" alt="عرض متحرك لبطاقة HoverSky عند تمرير المؤشر على أيقونة الصينية" width="460"></p>

كان اسم HoverSky سابقًا Zephyr (حتى الإصدار 0.3.2). إعداداتك وخيار "Start with Windows" تنتقل تلقائيًا.

مكتوب بلغة Rust، حجمه نحو 2 ميغابايت، ويستهلك أقل من 30 ميغابايت من الذاكرة، ومجاني بترخيص MIT.

## الميزات

- **درجة الحرارة داخل الأيقونة.** بلون من الأزرق (بارد) إلى الأحمر (حار)، وتتحوّل إلى مظلة بيضاء أثناء هطول المطر.
- **تمرير المؤشر للتفاصيل.** بطاقة صغيرة بأيقونات طقس ثلاثية الأبعاد: الآن مع الرياح والرطوبة ومؤشر UV (والحرارة المحسوسة ليلًا)، والـ 24 ساعة القادمة على أربع محطات كل 6 ساعات، والعظمى والصغرى لليوم وللغد على شريط نطاق مع نسبة المطر. تظهر بتلاشٍ قصير، وتتبع الثيم الفاتح أو الداكن لشريط المهام ودقة كل شاشة.
- **نقرة للتوقعات.** الضغط بزر الفأرة الأيسر على الأيقونة يفتح [Windy](https://www.windy.com/) على مدينتك.
- **أي مدينة في العالم.** زر الفأرة الأيمن، *Change City...*، اكتب الاسم واختر من النتائج. يُحفظ اختيارك.
- **مئوية أو فهرنهايت.** نقرة واحدة في القائمة.
- **تنبيه المطر.** إشعار واحد عندما يبدأ المطر خلال الساعة القادمة، مع وقت بدايته. يُطفأ من القائمة.
- **تنبيه جودة الهواء.** إشعار واحد يوميًا عندما يبلغ مؤشر AQI الحد 101 أو أكثر، مع تصنيفه. يُطفأ من القائمة.
- **تحذيرات الطقس الخطيرة.** تحذيرات هيئة الأرصاد الأمريكية (NWS) من مستوى Severe أو Extreme لمدينتك، وكل تحذير يُنبَّه به مرة واحدة. للولايات المتحدة فقط، ويُتجاهل بصمت في غيرها.
- **تنبيه الصقيع والحرارة.** إشعار واحد يوميًا عندما تبلغ الصغرى للغد 0 °م (32 °ف) أو تبلغ العظمى 40 °م (104 °ف). مُطفأ افتراضيًا، ويُشغَّل من القائمة.
- **تنبيهات لا تتكرر.** لا شيء يتكرر بعد إعادة التشغيل: كل إشعار يُحفظ مع يوم إرساله.
- **التشغيل مع ويندوز.** اختياري من القائمة، بلا صلاحيات إدارية.
- **تحديث دائم.** كل 30 دقيقة، وإعادة محاولة سريعة (5 ثوانٍ ثم أطول) إذا لم تجهز الشبكة أو انقطعت، مع كلمة «Offline» في البطاقة بدل أرقام خاطئة. وبعد استيقاظ الحاسوب من السكون يتحدّث الرقم خلال دقيقة تقريبًا.
- **خصوصية.** لا حسابات ولا تتبّع ولا إحصاءات. الاتصالات الوحيدة إلى Open-Meteo للطقس وجودة الهواء، وإلى api.weather.gov لتحذيرات أمريكا.

## التنزيل

1. افتح [أحدث إصدار](https://github.com/alimwork85-web/Zephyr/releases/latest).
2. نزّل ملف `-windows-x64.exe` وشغّله. لا يوجد مُثبِّت.
3. ابحث عن الأيقونة في منطقة الإشعارات (اضغط السهم `^` إن أخفاها ويندوز، واسحب الأيقونة لإبقائها ظاهرة).

> **ملاحظة SmartScreen:** الملف غير موقّع رقميًا بعد، وقد يعرض ويندوز «Windows protected your PC». اضغط *More info* ثم *Run anyway*. يمكنك مقارنة بصمة SHA256 المنشورة في الإصدار، أو بناء الملف بنفسك من المصدر.

كل ملف EXE في الإصدارات يُبنى من الكود المصدري للإصدار عبر [GitHub Actions](https://github.com/alimwork85-web/Zephyr/actions/workflows/release.yml) لا على جهاز شخصي، ومعه ملف .sha256.

يتطلب ويندوز 10 أو 11 (64 بت) واتصالًا بالإنترنت.

نصيحة: ضع الملف في مجلد ثابت (مثل `%LOCALAPPDATA%\HoverSky`) قبل تفعيل *Start with Windows*. وإن نقلت الملف أو حدّثته، شغّله مرة واحدة ليصحّح مسار الإقلاع نفسه.

## الاستخدام

| الإجراء | الطريقة |
| --- | --- |
| رؤية التوقعات | مرّر المؤشر على أيقونة الصينية |
| فتح خريطة التوقعات | الضغط بزر الفأرة الأيسر على الأيقونة |
| تحديث فوري | زر الفأرة الأيمن، *Refresh Now* |
| تغيير المدينة | *Change City...* ثم ابحث واختر *Use this city* |
| تبديل الوحدة | *Use Celsius* |
| تنبيه المطر | *Rain alerts* (المطر خلال ساعة) |
| تنبيه جودة الهواء | *Air quality alerts* |
| تحذيرات الطقس الخطيرة | *Severe weather alerts* (أمريكا فقط) |
| تنبيه الصقيع والحرارة | *Frost / heat alerts* (مُطفأ افتراضيًا) |
| التشغيل عند تسجيل الدخول | *Start with Windows* |
| الإغلاق | *Exit* |

الإعدادات في `%APPDATA%\HoverSky\config.toml`، وذاكرة التنبيهات في `state.toml` بجانبه.

## البناء من المصدر

تحتاج [Rust](https://rustup.rs/) على ويندوز (MSVC).

```bash
git clone https://github.com/alimwork85-web/Zephyr.git
cd Zephyr
cargo test
cargo build --release
```

الملف الناتج: `target/release/hoversky.exe`.

## المطوّر والترخيص

طُوِّر بواسطة **Ali Alhumedi**. الترخيص [MIT](LICENSE)، حقوق النشر (c) 2025-2026 Ali Alhumedi.

بيانات الطقس من [Open-Meteo.com](https://open-meteo.com/) (CC BY 4.0)، والتحذيرات الرسمية من [api.weather.gov](https://api.weather.gov/).

</div>

