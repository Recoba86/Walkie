<div align="center" dir="rtl">

**فارسی** · [English](README.en.md)

<br />

<img src="assets/readme/hero-fa.svg" alt="واکی (Walkie) — تایپ صوتی ۱۰۰٪ آفلاین برای مک و ویندوز" width="100%" />

<br />

**[دانلود آخرین نسخه](https://github.com/Recoba86/Walkie/releases/latest)** · **[نحوه کار](#نحوه-کار)** · **[امکانات](#امکانات)** · **[ترجمهٔ آفلاین](#ترجمه-آفلاین)** · **[تاریخچه و فعالیت](#تاریخچه-و-فعالیت)** · **[نصب](#نصب)** · **[بیلد از سورس](#بیلد-از-سورس)**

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

## ترجمهٔ آفلاین

**ترجمه هنگام دیکته** — در **AI & Translate → Translation** جابه‌جایی بین پروفایل‌ها را فعال کنید. در پروفایل دلخواه موتور **Offline** و زبان مقصد (مثلاً Persian یا `fa`) را انتخاب کنید. پروفایل را به چرخه اضافه و ذخیره کنید. با **Ctrl+Alt+B** در ویندوز یا **Fn+B** در مک به آن بروید و مثل همیشه دیکته کنید. فقط ترجمه تایپ می‌شود. پروفایل آفلاین به مدل یا کلید هوش مصنوعی نیاز ندارد و در کنار پروفایل‌های هوش مصنوعی کار می‌کند.

**ترجمهٔ متن انتخاب‌شده** — در **Settings → Offline Translation** میان‌بر دلخواه را فعال و ذخیره کنید. متن را انتخاب کنید و در ویندوز **Ctrl+Alt+T** یا در مک **Ctrl+Option+T** را بزنید. برای انتخاب زبان دیگر، کلید آخر را در ۳۵۰ میلی‌ثانیه دو بار بزنید. با **Enter** انتخاب و با **Esc** لغو کنید. برای اصلاح زبان مبدأ، **Change source** را جست‌وجو کنید.

اگر انتخاب قابل ویرایش و تأیید باشد، ترجمه جایگزین آن می‌شود. اگر متن فقط خواندنی باشد یا انتخاب تغییر کند، نتیجه و دکمهٔ **Copy translation** تا ۳۰ ثانیه نمایش داده می‌شوند. کلیپ‌بورد فقط با انتخاب این دکمه تغییر می‌کند. برنامهٔ مقصد باید متن انتخاب‌شده را از طریق امکانات دسترس‌پذیری سیستم در اختیار واکی بگذارد.

موتور [tinytranslate](https://github.com/dkaraush/tinytranslate) از ۸۲ زبان و ۶٬۶۴۲ جهت ترجمه پشتیبانی می‌کند. زبان مبدأ هنگام دیکته به بسته‌های تشخیص گفتار نصب‌شده بستگی دارد و برای متن انتخاب‌شده به‌صورت آفلاین تشخیص داده می‌شود. برای ترجمه هیچ صدا یا متنی ارسال نمی‌شود و کلید API نیاز نیست. بار اول فقط فایل‌های لازم از گیت‌هاب دانلود می‌شوند. پیش از قطع اینترنت، مبدأ و مقصد را در تنظیمات انتخاب کنید و برای هر جهت **Download** (ویندوز) یا **Download pair** (مک) را بزنید. **Set default** زبان پیش‌فرض را تعیین می‌کند و **Remove** فایل‌های آن زبان را برای هر دو جهت حذف می‌کند.

برای جزئیات بیشتر [راهنمای ترجمهٔ آفلاین](docs/offline-translation.md) را ببینید.

## تاریخچه و فعالیت

در ویندوز با **Ctrl+Tab** بین صفحه‌ها و با **Tab** بین کنترل‌ها جابه‌جا شوید. برای حرکت معکوس **Shift** را نگه دارید. حتی وقتی ذخیره‌سازی خاموش است و فهرست خالی به نظر می‌رسد، **Clear history** در دسترس است. برای تأیید دوباره همان دکمه را بزنید یا با **Esc** لغو کنید.

در **History** با روشن‌کردن **Save history locally**، متن دیکته‌های بعدی روی دستگاه ذخیره می‌شود. واکی برای تعداد یا حجم متن‌ها سقفی ندارد. تاریخ و ساعت هر دیکته، تعداد ردیف‌ها و وضعیت حذف خودکار را همین‌جا می‌بینید. گزینه‌های **Delete** و **Clear History** (با تأییدیه و در دسترس حتی وقتی فهرست خالی یا ذخیره‌سازی خاموش باشد) برای حذف دستی فراهم‌اند. دیکته‌هایی که هنگام توقف ذخیره‌سازی انجام داده‌اید، با روشن‌کردن دوبارهٔ آن ذخیره نمی‌شوند.

**پس از به‌روزرسانی**، تنظیم قبلی شما حفظ می‌شود. اگر در **History** عبارت **30-day retention** را می‌بینید و می‌خواهید همهٔ متن‌ها بمانند، از واکی کاملاً خارج شوید. در فایل تنظیمات، مقدار `history_retention_days` را به `0` تغییر دهید و برنامه را دوباره باز کنید. عبارت **No automatic deletion** یعنی متن‌ها تا حذف دستی باقی می‌مانند. این حالت برای نصب تازه پیش‌فرض است و فایل تاریخچه با استفادهٔ بیشتر بزرگ‌تر می‌شود.

- مسیر تنظیمات در مک `~/Library/Application Support/Walkie/config.json` است.
- مسیر تنظیمات در ویندوز `%APPDATA%\Walkie\config.json` است.

در **Studio**، نمودار **7-Day Activity** آمار امروز را نشان می‌دهد. نشانگر را روی ستون یا نام هر روز ببرید تا تاریخ، تعداد کلمه‌ها، تعداد دیکته‌ها و سرعت گفتار آن روز را ببینید. بازهٔ هفت‌روزه فقط به نمودار مربوط است. برچسب **Partial** یعنی اطلاعات آن روز ناقص است. متن‌های حذف‌شده در نسخه‌های قدیمی از روی آمار قابل بازیابی نیستند.

## نصب

بستهٔ مناسب دستگاه، فهرست تغییرات و فایل `SHA256SUMS.txt` را در [**آخرین نسخهٔ منتشرشده**](https://github.com/Recoba86/Walkie/releases/latest) پیدا می‌کنید.

### ویندوز (Windows x64)

1. فایل <code dir="ltr">Walkie-vX.Y.Z-windows-x64.zip</code> را استخراج کنید (پوشهٔ <code dir="ltr">models/</code> کنار <code dir="ltr">Walkie.exe</code> بماند).
2. فایل <code dir="ltr">Walkie.exe</code> را اجرا کنید و میانبر دلخواه را انتخاب یا ضبط کنید (پیش‌فرض: <code dir="ltr">Ctrl+Alt+D</code> یا هر کلید تکی مثل <code dir="ltr">RightCtrl</code> یا <code dir="ltr">PgDn</code>).
3. کلید را نگه دارید و صحبت کنید — یا دو بار سریع بزنید تا حالت **Hands-Free** قفل شود (کلید <code dir="ltr">Esc</code> ضبط را لغو می‌کند).
4. **پیمایش کامل با کیبورد در نسخهٔ ویندوز:** با <code dir="ltr">Ctrl+Tab</code> بین صفحات جابه‌جا شوید، با <code dir="ltr">Tab</code> / <code dir="ltr">Shift+Tab</code> روی کنترل‌ها حرکت کنید، با <code dir="ltr">Enter</code> یا <code dir="ltr">Space</code> اجرا کنید و با <code dir="ltr">Esc</code> تأییدیه‌ها را لغو کنید.

### مک (macOS 13+ · Apple Silicon)

1. فایل <code dir="ltr">Walkie-vX.Y.Z-macos-arm64.dmg</code> را باز کنید و <code dir="ltr">Walkie.app</code> را به پوشهٔ **Applications** بکشید.
2. در اولین اجرا مجوزهای **Microphone** و **Accessibility** را فعال کنید. پس از به‌روزرسانی، مک ممکن است دوباره این مجوزها را بخواهد.
3. کلید میانبر را نگه دارید و صحبت کنید (پیشنهاد: کلید تکی <code dir="ltr">Fn</code> یا همان کلید کرهٔ زمین 🌐).

<details dir="rtl">
<summary><strong>نکات اولین اجرا در مک (Gatekeeper و تنظیم کلید Fn)</strong></summary>

- از نسخهٔ `0.3.7`، بسته‌های رسمی مک با گواهی **Developer ID** امضا می‌شوند و تأییدیهٔ **Apple Notarization** دارند. هنگام نصب، برنامه را از پوشهٔ **Applications** باز کنید. اگر مک دربارهٔ سلامت فایل هشدار داد، نصب را متوقف کنید و مقدار SHA-256 فایل دانلودشده را با مقدار ثبت‌شده در `SHA256SUMS.txt` همان نسخه مقایسه کنید.
- **استفادهٔ بی‌دردسر از کلید <code dir="ltr">Fn</code> (🌐):** در مسیر **System Settings → Keyboard** گزینهٔ **"Press 🌐 key to"** را روی <code dir="ltr">Do Nothing</code> بگذارید.
- **آپدیت نسخهٔ جدید در مک:** اگر میانبر پس از به‌روزرسانی کار نکرد، دسترسی‌های واکی را بررسی کنید و در **Settings** روی **Recheck Permissions** بزنید. در صورت نیاز، واکی را از فهرست **Accessibility** حذف و دوباره اضافه کنید.

</details>

<details dir="rtl">
<summary><strong>ویرایش و ترجمهٔ زنده با هوش مصنوعی (اختیاری · Custom API / Ollama)</strong></summary>

به‌صورت پیش‌فرض **کاملاً خاموش** است و موتور آفلاین <code dir="ltr">Clean</code> بدون اینترنت نیم‌فاصله‌ها و اصطلاحات فنی (<code dir="ltr">GitHub</code>، <code dir="ltr">Opus</code>، <code dir="ltr">PR</code> و…) را اصلاح می‌کند.

- **اتصال و بازنویسی (<code dir="ltr">AI & Translate → Provider & Polish</code>):** آدرس سرویس (OpenAI-compatible یا Ollama)، مدل و مهلت زمانی دلخواه (<code dir="ltr">Timeout: 1–60 s</code>) را تنظیم و با **Test Connection** بررسی کنید. کلید API به‌صورت جداگانه برای هر سرویس و آدرس خارج از <code dir="ltr">config.json</code> (در مک فایل امن <code dir="ltr">0600</code> و در ویندوز <code dir="ltr">Credential Manager</code>) ذخیره می‌شود. وقتی AI Polish روشن است، مدل مستقیماً اصطلاحات فنی انگلیسی را لاتین می‌کند و پک‌های ثابت فقط برای حالت آفلاین یا پشتیبان (خطا یا Timeout) به کار می‌روند.
- **گزارش سرعت و وضعیت (<code dir="ltr">AI & Translate → Activity</code>):** نمایش میانگین زمان پاسخ، نرخ موفقیت، تعداد Timeout/خطا، پیشنهاد هوشمند Timeout و فهرست ۱۰۰ درخواست اخیر (فقط متادیتا — بدون ذخیرهٔ متن گفتاری یا کلید API).
- **ترجمهٔ زنده (<code dir="ltr">AI & Translate → Translation</code>):** مستقل از بازنویسی عادی است. پس از فعال‌سازی و **Save Profiles**، در مک <code dir="ltr">Fn+B</code> و در ویندوز <code dir="ltr">Ctrl+Alt+B</code> بزنید تا بین <code dir="ltr">DICT</code> (دیکتهٔ عادی) و پروفایل‌های <code dir="ltr">EN</code>، <code dir="ltr">PRO</code>، <code dir="ltr">DEV</code>، <code dir="ltr">AI</code>، <code dir="ltr">S</code> یا پروفایل‌های سفارشی (<code dir="ltr">C1</code>) جابه‌جا شوید. سپس مثل همیشه کلید دیکته (<code dir="ltr">Fn</code>) را نگه دارید؛ در پروفایل هوش مصنوعی فقط متن ارسال می‌شود. در پروفایل آفلاین ترجمه روی دستگاه انجام می‌شود. در هر دو حالت فقط نتیجهٔ نهایی تایپ می‌شود.
- **ایمنی و بازیابی:** با <code dir="ltr">Esc</code> درج متن لغو می‌شود، حتی وقتی پاسخ AI هنوز در راه است؛ در فیلدهای رمز/محافظت‌شده متنی ارسال یا در تاریخچه ذخیره نمی‌شود. در ویندوز فقط فیلدهای رمز استاندارد Win32 تشخیص داده می‌شوند، نه فیلد رمز داخل مرورگرها و برنامه‌های Electron. در صورت خطای سرویس، تا ۶۰ ثانیه می‌توانید از منوی برنامه **Retry Translation** را بزنید یا نتیجه را از **History** کپی کنید.

</details>

<details dir="rtl">
<summary><strong>میانبرها، خط فرمان و مسیر تنظیمات</strong></summary>

- **متن هوشمند:** در تب **Smart Text** جایگزینی واژه (**Add rule**) و میانبر صوتی (**Add snippet**) بسازید. متن میانبر دقیقاً همان‌طور که نوشته‌اید، با خط‌های جدید، تایپ می‌شود.
- **به‌روزرسانی مدل‌های گفتار (<code dir="ltr">Settings → Check Model Updates</code>):** بررسی و آپدیت یک‌کلیکی مدل‌های <code dir="ltr">tinyasr</code> از GitHub همراه با راستی‌آزمایی هش و لود فوری بدون ری‌استارت، و مدل جدید فارسی نسخهٔ ۲ (<code dir="ltr">fa.tzf</code>).

- **میانبرهای پشتیبانی‌شده (مک و ویندوز):** هر کلید تکی کیبورد (<code dir="ltr">Fn</code>، <code dir="ltr">RightCtrl</code>، <code dir="ltr">RightOpt</code>، <code dir="ltr">PgUp/PgDn</code>، <code dir="ltr">F1–F20</code> در مک و <code dir="ltr">F1–F24</code> در ویندوز و…)، میانبرهای ترکیبی با Modifier و دکمه‌های جانبی ماوس (<code dir="ltr">Mouse3–Mouse5</code>). کلید <code dir="ltr">Esc</code> ضبط را لغو می‌کند.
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
bash tools/bundle-macos.sh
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

- تشکر ویژه از **[@Extellligence](https://github.com/Extellligence)** بابت ایدهٔ اولیه، همراهی در هستهٔ پروژه، افزودن ترجمهٔ آفلاین و بازطراحی رابط کاربری ویندوز.
- موتورهای تشخیص گفتار و ترجمه: <span dir="ltr">[`tinyasr`](https://github.com/dkaraush/tinyasr) · [`tinylid`](https://github.com/dkaraush/tinylid) · [`tinytranslate`](https://github.com/dkaraush/tinytranslate) (`Apache-2.0`) · Silero VAD</span>
- فونت فارسی رابط کاربری: [`Vazirmatn`](https://github.com/rastikerdar/vazirmatn) (<code dir="ltr">SIL OFL 1.1</code>)

منتشرشده تحت مجوز **GPL-3.0-or-later** — فایل [LICENSE](LICENSE) را ببینید.

</div>
