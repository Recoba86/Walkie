package app.walkie.android;

import java.util.Map;

/** Extra public terms and common ASR variants. Contains no recordings or history. */
final class PersonalTerms {
    private PersonalTerms() {}

    static void addTo(Map<String, String> aliases) {
        add(aliases, "subagent", "سابای جنت", "ساب ای جنت", "ساب ایجن", "سابایجنت", "ساب اجنت");
        add(aliases, "Gboard", "جیبورد", "جی بورد", "جی برد");
        add(aliases, "Google Drive", "گوگل درایو");
        add(aliases, "Google Play", "گوگل پلی");
        add(aliases, "Play Store", "پلی استور");
        add(aliases, "Play Protect", "پلی پروتکت");
        add(aliases, "Android", "اندروید", "آندروید");
        add(aliases, "Gmail", "جیمیل", "جی میل");
        add(aliases, "APK", "ای پی کی");
        add(aliases, "API", "آی پی آی", "ای پی آی", "ای پی ای");
        add(aliases, "README", "ریدمی");
        add(aliases, "audit", "آدیت");
        add(aliases, "login", "لاگین");
        add(aliases, "local", "لوکال");
        add(aliases, "server", "سرور");
        add(aliases, "Grok", "گروک");
        add(aliases, "backup", "بک آپ", "بکاپ");
        add(aliases, "render", "رندر");
        add(aliases, "caption", "کپشن");
        add(aliases, "profile", "پروفایل");
        add(aliases, "frame", "فریم");
        add(aliases, "Reels", "ریلز");
        add(aliases, "panel", "پنل");
        add(aliases, "logo", "لوگو");
        add(aliases, "background", "بک گراند");
        add(aliases, "extension", "اکستنشن");
        add(aliases, "review", "ریویو");
        add(aliases, "animation", "انیمیشن");
        add(aliases, "TinyASR", "تاینی ای اس آر");
        add(aliases, "dictation", "دیکتیشن");
        add(aliases, "feedback", "فیدبک");
        add(aliases, "notification", "نوتیفیکیشن");
        add(aliases, "dashboard", "داشبورد");
        add(aliases, "Markdown", "مارک داون", "مارکدان");
        add(aliases, "Blender", "بلندر");
        add(aliases, "screenshot", "اسکرین شات");
        add(aliases, "plugin", "پلاگین");
        add(aliases, "workflow", "ورک فلو");
        add(aliases, "timeout", "تایم اوت");
        add(aliases, "Gemini Neon", "جمنای نئون", "جمینای نئون");
        add(aliases, "Gemini 4 Neon", "جمنای چهار نئون", "جمینای چهار نئون", "جمنای ۴ نئون", "جمینای ۴ نئون");
        add(aliases, "مدل Neon", "مدل نئون");
    }

    private static void add(Map<String, String> aliases, String target, String... variants) {
        for (String variant : variants) aliases.putIfAbsent(variant, target);
    }
}
