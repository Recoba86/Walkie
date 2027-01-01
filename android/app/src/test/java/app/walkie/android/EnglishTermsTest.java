package app.walkie.android;

import java.util.LinkedHashMap;
import java.util.Map;
import org.junit.Test;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

public class EnglishTermsTest {

    @Test
    public void publicAliasesAndEverydayMeanings() {
        assertEquals("subagent‌ها و Gboard و Google Drive", EnglishTerms.apply("سابای جنت‌ها و جی‌بورد و گوگل درایو"));
        assertEquals("Gemini 4 Neon روی server", EnglishTerms.apply("جمنای چهار نئون روی سرور"));
        assertEquals("لامپ نئون و سرور گرامی", EnglishTerms.apply("لامپ نئون و سرور گرامی"));
    }

    @Test
    public void nullEmptyAndPlainTextRemainUntouched() {
        assertNull(EnglishTerms.apply(null));
        assertEquals("", EnglishTerms.apply(""));
        assertEquals("   \n\t  ", EnglishTerms.apply("   \n\t  "));
        assertEquals("Hello world, cargo test 123.", EnglishTerms.apply("Hello world, cargo test 123."));
        assertEquals("سلام دنیا، امروز هوا خیلی خوبه.", EnglishTerms.apply("سلام دنیا، امروز هوا خیلی خوبه."));
        // Unmatched Persian typography and Arabic words stay untouched.
        assertEquals("کتاب ها رو آوردم و می کنم", EnglishTerms.apply("کتاب ها رو آوردم و می کنم"));
        assertEquals("هذا كتابي على المكتب", EnglishTerms.apply("هذا كتابي على المكتب"));
    }

    @Test
    public void builtInInventoryMatchesCompleteDesktopVocabPacks() {
        // ai (83) + dev (75) + apps (36) + loanwords (12) = 206 entries in src/polish.rs
        assertEquals(206, EnglishTerms.builtInEntryCount());
        assertTrue(EnglishTerms.indexedRuleCount() >= 171);
    }

    @Test
    public void representativeTermsAcrossAllFourPacksConvert() {
        // AI pack
        assertEquals(
                "ChatGPT و OpenAI و Anthropic و Gemini و DeepSeek و Ollama",
                EnglishTerms.apply("چت جی پی تی و اوپن ای آی و آنتروپیک و جمنای و دیپ سیک و اولاما"));
        assertEquals(
                "Claude Code با Opus و Sonnet و Haiku و MCP و API و LLM و prompt و token",
                EnglishTerms.apply("کلود کد با اوپوس و سانت و هایکو و ام سی پی و ای پی آی و ال ال ام و پرامپت و توکن"));
        assertEquals(
                "Antigravity و T3 Code و Walkie و Cursor و subagent و fine-tune",
                EnglishTerms.apply("آنتی گرویتی و تی تری کد و واکی و کرسر و ساب ایجنت و فاین تیون"));

        // Dev pack
        assertEquals(
                "GitHub و GitLab و Pull Request و Docker و Kubernetes و Rust-free Python و TypeScript و Node.js و Next.js و Tailwind",
                EnglishTerms.apply("گیت هاب و گیت لب و پول ریکوئست و داکر و کوبرنتیز و Rust-free پایتون و تایپ اسکریپت و نود جی اس و نکست جی اس و تیلویند"));
        assertEquals(
                "PR و UI و UX و VPS و SSH و CI و SQL و SDK و CLI و localhost و VPN",
                EnglishTerms.apply("پی آر و یو آی و یو ایکس و وی پی اس و اس اس اچ و سی آی و اس کیو ال و اس دی کی و سی ال آی و لوکال هاست و وی پی ان"));

        // Apps pack
        assertEquals(
                "VS Code و Xcode و Telegram و WhatsApp و Instagram و YouTube و Figma و Notion و Obsidian",
                EnglishTerms.apply("وی اس کد و ایکس کد و تلگرام و واتس اپ و اینستاگرام و یوتیوب و فیگما و نوشن و ابسیدین"));
        assertEquals(
                "MacBook و iPad و AirPods و PDF و PNG و DMG و URL و Wi-Fi و Bluetooth و screenshot",
                EnglishTerms.apply("مک بوک و آیپد و ایرپاد و پی دی اف و پی ان جی و دی ام جی و یو آر ال و وای فای و بلوتوث و اسکرین شات"));

        // Loanwords pack
        assertEquals(
                "update و download و upload و folder و file و link و search و meeting و email و password و account و settings",
                EnglishTerms.apply("آپدیت و دانلود و آپلود و فولدر و فایل و لینک و سرچ و میتینگ و ایمیل و پسورد و اکانت و ستینگ"));
    }

    @Test
    public void longestPhraseWinsOverShorterPrefix() {
        assertEquals("ChatGPT نه GPT", EnglishTerms.apply("چت جی پی تی نه جی پی تی"));
        assertEquals("Claude Code نه Claude", EnglishTerms.apply("کلود کد نه کلود"));
        assertEquals("GitHub نه Git", EnglishTerms.apply("گیت هاب نه گیت"));
        assertEquals("effort high نه effort", EnglishTerms.apply("ایفورت های نه ایفورت"));
        assertEquals("effort high با نیم‌فاصله", EnglishTerms.apply("ایفورت\u200cهای با نیم‌فاصله"));
        assertEquals("subagent و agent", EnglishTerms.apply("ساب ایجنت و ایجنت"));
        assertEquals("OpenAI و AI", EnglishTerms.apply("اوپن ای آی و ای آی"));
    }

    @Test
    public void arabicAndPersianVariantsMatchWhileUnmatchedTextStaysIntact() {
        assertEquals("GitHub و Claude", EnglishTerms.apply("گيت هاب و كلود"));
        assertEquals("GitHub و API", EnglishTerms.apply("گيت\u200cهاب و إی پی آی"));
        assertEquals("bug\u200cهای جدید", EnglishTerms.apply("باگهاي جدید"));
        assertEquals("GitHub و كتاب عربي", EnglishTerms.apply("گيت هاب و كتاب عربي"));
    }

    @Test
    public void whitespaceAndZwnjHandlingMatchesPhrasesWithoutSplittingCompounds() {
        assertEquals("Claude Code", EnglishTerms.apply("کلود\u200cکد"));
        assertEquals("Claude Code", EnglishTerms.apply("کلود  کد"));
        assertEquals("GitHub و ChatGPT", EnglishTerms.apply("گیت  هاب و چت\u200cجی پی\u200cتی"));
        assertEquals("GitHub", EnglishTerms.apply("گیت\u00A0هاب"));
        // Phrases never merge across line breaks.
        assertEquals("Git\nهاب", EnglishTerms.apply("گیت\nهاب"));
        // ZWNJ compound words must not be split.
        assertEquals("گیت\u200cفروش و گیت\u200cهایپر", EnglishTerms.apply("گیت\u200cفروش و گیت\u200cهایپر"));
    }

    @Test
    public void persianSuffixesAttachSafelyWithoutCorruptingOrdinaryWords() {
        // Attached multi-character plural suffixes
        assertEquals(
                "این bug\u200cها و repo\u200cها و prompt\u200cهای جدید رو fix کن",
                EnglishTerms.apply("این باگها و ریپوها و پرامپتهای جدید رو فیکس کن"));
        assertEquals(
                "file\u200cهام و token\u200cهاشون و PR\u200cهات",
                EnglishTerms.apply("فایلهام و توکنهاشون و پی آرهات"));

        // Explicit ZWNJ enclitics and plurals
        assertEquals(
                "Git\u200cها و Git\u200cش و repo\u200cام و link\u200cتون و bug\u200cی",
                EnglishTerms.apply("گیت\u200cها و گیت\u200cش و ریپو\u200cام و لینک\u200cتون و باگ\u200cی"));

        // Space-separated plural markers immediately after a replaced English term
        assertEquals(
                "Skill\u200cها رو چک کن و bug\u200cهای جدید و repo\u200cهایی که دیدی",
                EnglishTerms.apply("اسکیل ها رو چک کن و باگ های جدید و ریپو هایی که دیدی"));
        assertEquals("Skill\u200cها،", EnglishTerms.apply("اسکیل ها،"));

        // Bare single-letter attached suffixes must NOT match ordinary Persian words
        assertEquals("گیتی امروز آمد", EnglishTerms.apply("گیتی امروز آمد"));
        assertEquals("گیتم و گیتش و کشی و تستی", EnglishTerms.apply("گیتم و گیتش و کشی و تستی"));
        assertEquals("گیت\u200cفروش و نسخه v0.2.0.", EnglishTerms.apply("گیت\u200cفروش و نسخه v0.2.0."));
    }

    @Test
    public void adjacentPunctuationDoesNotBlockMatchingAndIsPreserved() {
        assertEquals(
                "(GitHub)، «Claude Code»! Opus، Sonnet و Haiku. bug\u200cها؟",
                EnglishTerms.apply("(گیت هاب)، «کلود کد»! اپوس، سانت و هایکو. باگها؟"));
        assertEquals("bug.fix", EnglishTerms.apply("باگ.فیکس"));
    }

    @Test
    public void desktopParityExamplesFromPolishRs() {
        assertEquals(
                "ببرش به GitHub و با GPT و Opus Skill\u200cها رو چک کن",
                EnglishTerms.apply("ببرش به گیت هاب و با جی پی تی و اپوس اسکیل ها رو چک کن"));
        assertEquals(
                "این bug\u200cها و repo\u200cها رو fix کن",
                EnglishTerms.apply("این باگها و ریپوها رو فیکس کن"));
        assertEquals(
                "ببین بابا، مدل Opus پنج و نیم با effort high",
                EnglishTerms.apply("ببین بابا، مدل اپوست پنج و نیم با ایفورت های"));
        assertEquals(
                "مدل Opus روی UI و GitHub عالی کار می\u200cکنه",
                EnglishTerms.apply("مدل اوپوز روی یوآی و گیتاب عالی کار می\u200cکنه"));
        assertEquals(
                "Git /موسيقي/گيت و كدكس\\گيت ،GitHub",
                EnglishTerms.apply("گيت /موسيقي/گيت و كدكس\\گيت ،گيت هاب"));
    }

    @Test
    public void everydayPersianHomographsStayPersianWhileTechContextConverts() {
        String[] keepPersian = {
            "قدش ده سانت بلندتر شد",
            "قدش 12 سانت بلندتر شد",
            "قدش ۱۲ سانت بلندتر شد",
            "قدش 3.5 سانت بلندتر شد",
            "خط کش رو بده",
            "(خط کش) روی میزه",
            "کش مو و کش شلوار و کش اومد و کش میاد و کش می\u200cیاد",
            "رفتم ترمینال جنوب",
            "ترمینال فرودگاه شلوغه",
            "از گیت فرودگاه رد شدیم",
            "گیت مترو باز نشد",
            "آیفون رو بزن",
            "آیفون رو بزنید لطفا",
            "آیفون رو زدم",
            "آیفون تصویری خونه",
            "شلوار کارگو خریدم",
            "هواپیمای کارگو",
            "واکی تاکی خریدیم",
            "لطفاً تست کن",
            "تست کنی؟",
            "این رو تست کردیم",
            "دوباره تست می\u200cکنم",
            "تست می کنم",
            "تست بکن",
        };
        for (String sentence : keepPersian) {
            assertEquals("Expected everyday Persian to stay unchanged: " + sentence,
                    sentence, EnglishTerms.apply(sentence));
        }

        String[][] convertToLatin = {
            {"مدل سانت رو انتخاب کن", "مدل Sonnet رو انتخاب کن"},
            {"کلود سه و نیم سانت", "Claude سه و نیم Sonnet"},
            {"کلود 3.5 سانت", "Claude 3.5 Sonnet"},
            {"Claude 4.5 سانت", "Claude 4.5 Sonnet"},
            {"کش رو پاک کن", "cache رو پاک کن"},
            {"با خط. کش رو پاک کن", "با خط. cache رو پاک کن"},
            {"ترمینال رو باز کن", "Terminal رو باز کن"},
            {"با گیت پوش کن", "با Git پوش کن"},
            {"آیفون جدید خریدم", "iPhone جدید خریدم"},
            {"کارگو رو بیلد کن", "Cargo رو build کن"},
            {"واکی رو باز کن", "Walkie رو باز کن"},
            {"cargo تست", "cargo test"},
            {"تست کنیستر", "test کنیستر"},
            {"تست\u200cها رو اجرا کن", "test\u200cها رو اجرا کن"},
            {"تست ها رو اجرا کن", "test\u200cها رو اجرا کن"},
        };
        for (String[] pair : convertToLatin) {
            assertEquals(pair[1], EnglishTerms.apply(pair[0]));
        }
    }

    @Test
    public void urlsEmailsPathsVersionsAndCodeAreProtected() {
        assertEquals(
                "https://github.com/a/b.git و http://localhost:3000/گیت و www.example.com/گیت",
                EnglishTerms.apply("https://github.com/a/b.git و http://localhost:3000/گیت و www.example.com/گیت"));
        assertEquals(
                "(https://example.com/گیت) و amin@example.com و src/polish.rs و v0.2.0.",
                EnglishTerms.apply("(https://example.com/گیت) و amin@example.com و src/polish.rs و v0.2.0."));
        assertEquals(
                "دستور `گیت هاب و کلود کد` رو بزن بعد گیت هاب رو چک کن".replace("بعد گیت هاب", "بعد GitHub"),
                EnglishTerms.apply("دستور `گیت هاب و کلود کد` رو بزن بعد گیت هاب رو چک کن"));
        assertEquals(
                "```bash\nگیت هاب و کلود\n```\nGitHub و Claude",
                EnglishTerms.apply("```bash\nگیت هاب و کلود\n```\nگیت هاب و کلود"));
        // Unclosed backtick must not swallow the rest of the text.
        assertEquals("یک ` و GitHub", EnglishTerms.apply("یک ` و گیت هاب"));
        // Snake-case identifiers stay intact.
        assertEquals("my_گیت و گیت_id", EnglishTerms.apply("my_گیت و گیت_id"));
    }

    @Test
    public void extraAliasesSupportOverridesNonRecursiveReplacementAndProtectedSpanGuards() {
        Map<String, String> extra = new LinkedHashMap<>();
        extra.put("نسخه v0.2.0", "REPLACED");
        extra.put("تست", "TEST");
        extra.put("گیت هاب", "GitHub Enterprise");
        extra.put("الف", "ب");
        extra.put("ب", "ج");
        extra.put("کلود", "کلود کد");
        extra.put("k8s", "Kubernetes");
        EnglishTerms.RuleIndex index = EnglishTerms.compileWithExtraAliases(extra);

        // Multi-word rule cannot overlap protected version span.
        assertEquals("نسخه v0.2.0 آماده شد",
                EnglishTerms.applyWithIndex("نسخه v0.2.0 آماده شد", index));

        // Explicit alias override bypasses built-in homograph guard (desktop custom_vocab parity).
        assertEquals("TEST کن", EnglishTerms.applyWithIndex("تست کن", index));

        // Overriding space form also overrides ZWNJ form of the same phrase.
        assertEquals("GitHub Enterprise و GitHub Enterprise",
                EnglishTerms.applyWithIndex("گیت هاب و گیت\u200cهاب", index));

        // Non-recursive single-pass replacement: neither chains nor self-expands.
        assertEquals("ب و ج", EnglishTerms.applyWithIndex("الف و ب", index));
        assertEquals("کلود کد", EnglishTerms.applyWithIndex("کلود", index));

        // ASCII extra alias works even on ASCII-only text.
        assertEquals("deploy to Kubernetes now",
                EnglishTerms.applyWithIndex("deploy to k8s now", index));
    }
}
