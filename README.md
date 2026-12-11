<div align="center">

**فارسی** · [English](README.en.md)

<br />

<img src="assets/readme/hero.svg" alt="Walkie — تایپ صوتی ۱۰۰٪ آفلاین برای مک و ویندوز" width="100%" />

<br />

**[دانلود آخرین نسخه](https://github.com/Recoba86/Walkie/releases/latest)** · **[نحوه کار](#نحوه-کار)** · **[امکانات](#امکانات)** · **[نصب](#نصب)** · **[بیلد از سورس](#بیلد-از-سورس)**

</div>

<br />

**Walkie (واکی)** یک ابزار سبک و بومی برای **تایپ صوتی ۱۰۰٪ آفلاین** در **مک (Apple Silicon)** و **ویندوز (x64)** است. در هر برنامه‌ای کلید میانبر را نگه دارید، طبیعی به فارسی یا انگلیسی صحبت کنید و رها کنید — متن همان لحظه در محل مکان‌نما تایپ می‌شود، بدون نیاز به اینترنت و بدون خروج صدا از دستگاه.

<p align="center">
  <img src="assets/readme/studio-preview.png" alt="نمای محیط Walkie Signal Studio" width="100%" />
</p>

## نحوه کار

<p align="center">
  <img src="assets/readme/how-it-works.svg" alt="نحوهٔ کار Walkie در سه مرحله" width="100%" />
</p>

## امکانات

<p align="center">
  <img src="assets/readme/features.svg" alt="امکانات کلیدی Walkie" width="100%" />
</p>

## نصب

آخرین نسخهٔ آماده را از [**GitHub Releases**](https://github.com/Recoba86/Walkie/releases/latest) دریافت کنید.

### ویندوز (Windows x64)

1. فایل `Walkie-vX.Y.Z-windows-x64.zip` را استخراج کنید (پوشهٔ `models/` کنار `Walkie.exe` بماند).
2. `Walkie.exe` را اجرا کنید و میانبر دلخواه را انتخاب یا ضبط کنید (پیش‌فرض: `Ctrl+Alt+D` یا هر کلید تکی مثل `RightCtrl` / `PgDn`).
3. کلید را نگه دارید و صحبت کنید — یا دو بار سریع بزنید تا حالت **Hands-Free** قفل شود (`Esc` لغو می‌کند).

### مک (macOS 13+ · Apple Silicon)

1. فایل `Walkie-vX.Y.Z-macos-arm64.dmg` را باز کنید و `Walkie.app` را به پوشهٔ **Applications** بکشید.
2. در اولین اجرا مجوزهای **Microphone** و **Accessibility** را فعال کنید (نیازی به ری‌استارت نیست).
3. کلید میانبر را نگه دارید و صحبت کنید (پیشنهاد: کلید تکی **`Fn` / Globe**).

<details>
<summary><strong>نکات اولین اجرا در مک (Gatekeeper و تنظیم کلید Fn)</strong></summary>

- **باز کردن نسخهٔ متن‌باز بدون گواهی Apple Developer ID:** اگر macOS پیام *"cannot be opened"* یا *"damaged"* نشان داد، یک بار در Terminal اجرا کنید:
  ```bash
  xattr -cr /Applications/Walkie.app
  ```
- **استفادهٔ بی‌دردسر از کلید `Fn` (🌐):** در مسیر **System Settings → Keyboard** گزینهٔ **"Press 🌐 key to"** را روی **`Do Nothing`** بگذارید.
- **آپدیت نسخهٔ جدید در مک:** در صورت کار نکردن میانبر پس از آپدیت، یک بار Walkie را با `-` از فهرست **Accessibility** حذف و دوباره اضافه کنید.

</details>

<details>
<summary><strong>ویرایشگر اختیاری هوش مصنوعی (Custom API / Ollama)</strong></summary>

به‌صورت پیش‌فرض **کاملاً خاموش** است و موتور آفلاین `Clean` بدون اینترنت نیم‌فاصله‌ها و اصطلاحات فنی (`GitHub`، `Opus`، `PR` و…) را اصلاح می‌کند.

در صورت نیاز به بازنویسی رسمی (`Formal`)، از تب **AI Polish** می‌توانید هر **Base URL** سازگار با OpenAI (مثل OpenAI، OpenRouter، DeepSeek، Groq یا سرور محلی **Ollama / LM Studio**) را وصل کنید و با **Test Connection** تست بگیرید. کلید API هرگز در `config.json` ذخیره نمی‌شود و سقف انتظار هر درخواست ۳٫۵ ثانیه با بازگشت خودکار به خروجی آفلاین است.

</details>

<details>
<summary><strong>میانبرها، خط فرمان و مسیر تنظیمات</strong></summary>

- **میانبرهای پشتیبانی‌شده (مک و ویندوز):** هر کلید تکی کیبورد (`Fn`، `RightCtrl`، `RightOpt`، `PgUp`/`PgDn`، `F1–F24` و…)، میانبرهای ترکیبی با Modifier و دکمه‌های جانبی ماوس (`Mouse3`–`Mouse5`). `Esc` ضبط را لغو می‌کند.
- **خط فرمان:** برای مشاهدهٔ فلگ‌های اختیاری دستور `Walkie --help` را اجرا کنید.
- **مسیر تنظیمات و مدل‌ها:**
  - ویندوز: `%APPDATA%\Walkie\`
  - مک: `~/Library/Application Support/Walkie/`

</details>

## بیلد از سورس

<details>
<summary><strong>نیازمند Rust 1.89+ (نسخهٔ 2024) — نمایش دستورات مک و ویندوز</strong></summary>

**مک (Apple Silicon):**
```bash
bash tools/fetch-models.sh
MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --release --bin Walkie
cargo test --release --lib
VERSION=v0.2.3 bash tools/bundle-macos.sh
```

**ویندوز (x64):**
```powershell
pwsh -File tools/fetch_models.ps1
cargo build --release --bin Walkie
cargo test --release --lib
```

</details>

---

## تشکر و منابع

- تشکر ویژه از **[@Extellligence](https://github.com/Extellligence)** بابت ایدهٔ اولیه و همراهی در شکل‌گیری هستهٔ اصلی پروژه.
- موتور تشخیص گفتار و زبان: [`tinyasr`](https://github.com/dkaraush/tinyasr) · [`tinylid`](https://github.com/dkaraush/tinylid) · Silero VAD
- فونت فارسی رابط کاربری: [`Vazirmatn`](https://github.com/rastikerdar/vazirmatn) (`SIL OFL 1.1`)

منتشرشده تحت مجوز **GPL-3.0-or-later** — فایل [LICENSE](LICENSE) را ببینید.
