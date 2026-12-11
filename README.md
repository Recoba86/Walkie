<div align="center" dir="rtl">

**فارسی** · [English](README.en.md)

<br />

<img src="assets/readme/hero-fa.svg" alt="واکی (Walkie) — تایپ صوتی ۱۰۰٪ آفلاین برای مک و ویندوز" width="100%" />

<br />

**[دانلود آخرین نسخه](https://github.com/Recoba86/Walkie/releases/latest)** · **[نحوه کار](#نحوه-کار)** · **[امکانات](#امکانات)** · **[نصب](#نصب)** · **[بیلد از سورس](#بیلد-از-سورس)**

</div>

<br />

<div dir="rtl">

**واکی (Walkie)** یک ابزار سبک و بومی برای **تایپ صوتی ۱۰۰٪ آفلاین** در **مک (Apple Silicon)** و **ویندوز (x64)** است. در هر برنامه‌ای کلید میانبر را نگه دارید، طبیعی به فارسی یا انگلیسی صحبت کنید و رها کنید — متن همان لحظه در محل مکان‌نما تایپ می‌شود، بدون نیاز به اینترنت و بدون خروج صدا از دستگاه.

<p align="center">
  <img src="assets/readme/studio-preview.png" alt="نمای محیط Walkie Signal Studio" width="100%" />
</p>

## نحوه کار

<p align="center">
  <img src="assets/readme/how-it-works-fa.svg" alt="نحوه کار Walkie در سه مرحله" width="100%" />
</p>

## امکانات

<p align="center">
  <img src="assets/readme/features-fa.svg" alt="امکانات کلیدی Walkie" width="100%" />
</p>

## نصب

آخرین نسخهٔ آماده را از [**GitHub Releases**](https://github.com/Recoba86/Walkie/releases/latest) دریافت کنید.

### ویندوز (Windows x64)

1. فایل <code dir="ltr">Walkie-vX.Y.Z-windows-x64.zip</code> را استخراج کنید (پوشهٔ <code dir="ltr">models/</code> کنار <code dir="ltr">Walkie.exe</code> بماند).
2. فایل <code dir="ltr">Walkie.exe</code> را اجرا کنید و میانبر دلخواه را انتخاب یا ضبط کنید (پیش‌فرض: <code dir="ltr">Ctrl+Alt+D</code> یا هر کلید تکی مثل <code dir="ltr">RightCtrl</code> یا <code dir="ltr">PgDn</code>).
3. کلید را نگه دارید و صحبت کنید — یا دو بار سریع بزنید تا حالت **Hands-Free** قفل شود (کلید <code dir="ltr">Esc</code> ضبط را لغو می‌کند).

### مک (macOS 13+ · Apple Silicon)

1. فایل <code dir="ltr">Walkie-vX.Y.Z-macos-arm64.dmg</code> را باز کنید و <code dir="ltr">Walkie.app</code> را به پوشهٔ **Applications** بکشید.
2. در اولین اجرا مجوزهای **Microphone** و **Accessibility** را فعال کنید (نیازی به ری‌استارت نیست).
3. کلید میانبر را نگه دارید و صحبت کنید (پیشنهاد: کلید تکی <code dir="ltr">Fn</code> یا همان کلید کرهٔ زمین 🌐).

<details dir="rtl">
<summary><strong>نکات اولین اجرا در مک (Gatekeeper و تنظیم کلید Fn)</strong></summary>

- **باز کردن نسخهٔ متن‌باز روی مک:** اگر macOS پیام *"cannot be opened"* یا *"damaged"* نشان داد (به‌دلیل نداشتن گواهی پولی Apple Developer ID)، یک بار در Terminal اجرا کنید:

<div dir="ltr">

```bash
xattr -cr /Applications/Walkie.app
```

</div>

- **استفادهٔ بی‌دردسر از کلید <code dir="ltr">Fn</code> (🌐):** در مسیر **System Settings → Keyboard** گزینهٔ **"Press 🌐 key to"** را روی <code dir="ltr">Do Nothing</code> بگذارید.
- **آپدیت نسخهٔ جدید در مک:** در صورت کار نکردن میانبر پس از آپدیت، یک بار Walkie را با <code dir="ltr">-</code> از فهرست **Accessibility** حذف و دوباره اضافه کنید.

</details>

<details dir="rtl">
<summary><strong>ویرایشگر اختیاری هوش مصنوعی (Custom API / Ollama)</strong></summary>

**ارتقا به نسخهٔ ۰٫۲٫۵:** اگر قبلاً کلید API ذخیره کرده‌اید، آن را یک بار دیگر برای سرویس و آدرس موردنظر وارد کنید. واکی دیگر کلید ذخیره‌شده را برای سرویس یا آدرس دیگری نمی‌فرستد.

به‌صورت پیش‌فرض **کاملاً خاموش** است و موتور آفلاین <code dir="ltr">Clean</code> بدون اینترنت نیم‌فاصله‌ها و اصطلاحات فنی (<code dir="ltr">GitHub</code>، <code dir="ltr">Opus</code>، <code dir="ltr">PR</code> و…) را اصلاح می‌کند.

در صورت نیاز به بازنویسی رسمی (<code dir="ltr">Formal</code>)، از تب **AI Polish** می‌توانید هر **Base URL** سازگار با OpenAI (مثل OpenAI، OpenRouter، DeepSeek، Groq یا سرور محلی **Ollama / LM Studio**) را وصل کنید و با **Test Connection** تست بگیرید. کلید API هرگز در <code dir="ltr">config.json</code> ذخیره نمی‌شود و سقف انتظار هر درخواست ۳٫۵ ثانیه با بازگشت خودکار به خروجی آفلاین است.

</details>

<details dir="rtl">
<summary><strong>میانبرها، خط فرمان و مسیر تنظیمات</strong></summary>

- **تاریخچه:** روشن کردن ذخیره‌سازی فقط روی دیکته‌های بعدی اثر دارد. متن‌های موقت قبلی روی دیسک نوشته نمی‌شوند.
- **متن هوشمند:** در تب **Smart Text** با **Add rule** جایگزینی واژه و با **Add snippet** میانبر صوتی بسازید.

- **میانبرهای پشتیبانی‌شده (مک و ویندوز):** هر کلید تکی کیبورد (<code dir="ltr">Fn</code>، <code dir="ltr">RightCtrl</code>، <code dir="ltr">RightOpt</code>، <code dir="ltr">PgUp/PgDn</code>، <code dir="ltr">F1–F24</code> و…)، میانبرهای ترکیبی با Modifier و دکمه‌های جانبی ماوس (<code dir="ltr">Mouse3–Mouse5</code>). کلید <code dir="ltr">Esc</code> ضبط را لغو می‌کند.
- **خط فرمان:** برای مشاهدهٔ فلگ‌های اختیاری دستور <code dir="ltr">Walkie --help</code> را اجرا کنید.
- **مسیر تنظیمات و مدل‌ها:**
  - ویندوز: <code dir="ltr">%APPDATA%\Walkie</code>
  - مک: <code dir="ltr">~/Library/Application Support/Walkie</code>

</details>

## بیلد از سورس

<details dir="rtl">
<summary><strong>نیازمند Rust 1.89+ (نسخهٔ 2024) — نمایش دستورات مک و ویندوز</strong></summary>

**مک (Apple Silicon):**

<div dir="ltr">

```bash
bash tools/fetch-models.sh
MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --release --bin Walkie
cargo test --release --lib
VERSION=v0.2.5 bash tools/bundle-macos.sh
```

</div>

**ویندوز (x64):**

<div dir="ltr">

```powershell
pwsh -File tools/fetch_models.ps1
cargo build --release --bin Walkie
cargo test --release --lib
```

</div>

</details>

---

## تشکر و منابع

- تشکر ویژه از **[@Extellligence](https://github.com/Extellligence)** بابت ایدهٔ اولیه و همراهی در شکل‌گیری هستهٔ پروژه.
- موتور تشخیص گفتار و زبان: <span dir="ltr">[`tinyasr`](https://github.com/dkaraush/tinyasr) · [`tinylid`](https://github.com/dkaraush/tinylid) · Silero VAD</span>
- فونت فارسی رابط کاربری: [`Vazirmatn`](https://github.com/rastikerdar/vazirmatn) (<code dir="ltr">SIL OFL 1.1</code>)

منتشرشده تحت مجوز **GPL-3.0-or-later** — فایل [LICENSE](LICENSE) را ببینید.

</div>
