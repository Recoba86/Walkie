package app.walkie.android;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;

/**
 * Offline Persian-to-Latin technical vocabulary converter ported from desktop {@code src/polish.rs}.
 *
 * <p>Performs a single non-recursive pass over input text with:
 * <ul>
 *   <li>Complete built-in {@code VOCAB_PACKS} ({@code ai}, {@code dev}, {@code apps}, {@code loanwords})
 *       plus curated aliases added once via {@link PersonalTerms#addTo(Map)}.</li>
 *   <li>Longest-phrase-first matching across Arabic/Persian letter variants and space/ZWNJ separators.</li>
 *   <li>Safe Persian plural/enclitic suffix handling without corrupting ordinary Persian words.</li>
 *   <li>Context-aware homograph guards (e.g. {@code سانت}, {@code کش}, {@code ترمینال}, {@code گیت},
 *       {@code آیفون}, {@code کارگو}, {@code واکی}, {@code تست}).</li>
 *   <li>Protection for URLs, emails, file paths, versions/dotted identifiers, and backtick code spans.</li>
 * </ul>
 */
public final class EnglishTerms {

    private static final char ZWNJ = '\u200c';

    // Safe multi-character Persian plural suffixes allowed directly after a matched term
    // (no bare single-letter ی/م/ت/ش so ordinary Persian words like گیتی never collide with گیت).
    private static final String[] ATTACHED_PLURAL_SUFFIXES = {
        "هاشون",
        "هاتون",
        "هامون",
        "هایی",
        "های",
        "هاش",
        "هات",
        "هام",
        "ها",
    };

    // Enclitic and plural suffixes allowed only when preceded by an explicit ZWNJ (\u200c).
    private static final String[] ZWNJ_SUFFIXES = {
        "هاشون",
        "هاتون",
        "هامون",
        "هایی",
        "های",
        "هاش",
        "هات",
        "هام",
        "ها",
        "شون",
        "تون",
        "مون",
        "ام",
        "ات",
        "اش",
        "م",
        "ت",
        "ش",
        "ی",
    };

    // Plural markers joined with ZWNJ when space-separated immediately after a replaced English term
    // (matches desktop clean_persian_typography on replaced terms while leaving other Persian words alone).
    private static final String[] SPACED_PLURAL_SUFFIXES = {
        "هایی",
        "های",
        "ها",
    };

    private static final Set<String> SONNET_MODEL_CONTEXT = setOf(
        "کلود", "کلاود", "کلاد", "مدل", "claude"
    );

    // Built-in terms that are also everyday Persian words (ported from HOMOGRAPHS in src/polish.rs).
    private static final Map<String, Homograph> HOMOGRAPHS = buildHomographs();

    // BEGIN GENERATED VOCAB_PACKS (do not edit; run android/scripts/export-vocabulary.py)
    // Total entries: 206 across 4 packs from src/polish.rs VOCAB_PACKS.
    private static final String[] BUILT_IN_ENTRIES = {
        // Pack: ai — AI & LLMs (83 entries, desktop default_enabled=true)
        "چت جی پی تی", "ChatGPT",
        "چت\u200cجی\u200cپی\u200cتی", "ChatGPT",
        "جی پی تی", "GPT",
        "جی\u200cپی\u200cتی", "GPT",
        "اوپن ای آی", "OpenAI",
        "اوپن\u200cای\u200cآی", "OpenAI",
        "اپن ای آی", "OpenAI",
        "اوپن روتر", "OpenRouter",
        "اوپن\u200cروتر", "OpenRouter",
        "اپن روتر", "OpenRouter",
        "دیپ مایند", "DeepMind",
        "دیپ\u200cمایند", "DeepMind",
        "دیپ سیک", "DeepSeek",
        "دیپ\u200cسیک", "DeepSeek",
        "دیپسیک", "DeepSeek",
        "آنتروپیک", "Anthropic",
        "انتروپیک", "Anthropic",
        "کلود کد", "Claude Code",
        "کلاود کد", "Claude Code",
        "کلاد کد", "Claude Code",
        "کلود", "Claude",
        "کلاود", "Claude",
        "کلاد", "Claude",
        "اوپوس", "Opus",
        "اپوس", "Opus",
        "اپوست", "Opus",
        "اوپوست", "Opus",
        "اوپوز", "Opus",
        "اپوز", "Opus",
        "آپوس", "Opus",
        "سانت", "Sonnet",
        "سونت", "Sonnet",
        "هایکو", "Haiku",
        "جمنای", "Gemini",
        "جمینی", "Gemini",
        "جمینای", "Gemini",
        "کدکس", "Codex",
        "کودکس", "Codex",
        "کدیکس", "Codex",
        "گراک", "Grok",
        "اولاما", "Ollama",
        "الاما", "Ollama",
        "ال ال ام", "LLM",
        "ال\u200cال\u200cام", "LLM",
        "ام سی پی", "MCP",
        "ام\u200cسی\u200cپی", "MCP",
        "ای پی آی", "API",
        "ای\u200cپی\u200cآی", "API",
        "ایپی\u200cآی", "API",
        "ای آی", "AI",
        "ای\u200cآی", "AI",
        "ایفورت های", "effort high",
        "ایفورت\u200cهای", "effort high",
        "افورت های", "effort high",
        "افورت\u200cهای", "effort high",
        "ایفورت", "effort",
        "افورت", "effort",
        "ساب ایجنت", "subagent",
        "ساب\u200cایجنت", "subagent",
        "ساب اجنت", "subagent",
        "ایجنت", "agent",
        "اجنت", "agent",
        "پرامپت", "prompt",
        "پرومپت", "prompt",
        "توکن", "token",
        "اسکیل", "Skill",
        "آنتی گرویتی", "Antigravity",
        "انتی گرویتی", "Antigravity",
        "آنتی\u200cگرویتی", "Antigravity",
        "انتی\u200cگرویتی", "Antigravity",
        "تی تری کد", "T3 Code",
        "تی\u200cتری\u200cکد", "T3 Code",
        "تی سه کد", "T3 Code",
        "واکی", "Walkie",
        "ویسپر", "Whisper",
        "کرسر", "Cursor",
        "کرصر", "Cursor",
        "کورسور", "Cursor",
        "امبدینگ", "embedding",
        "فاین تیون", "fine-tune",
        "بنچمارک", "benchmark",
        "کانتکست", "context",
        "ریزننینگ", "reasoning",
        // Pack: dev — Software, Git & DevOps (75 entries, desktop default_enabled=true)
        "گیت هاب", "GitHub",
        "گیت\u200cهاب", "GitHub",
        "گیتهاب", "GitHub",
        "گیتاب", "GitHub",
        "گیتاپ", "GitHub",
        "گیت لب", "GitLab",
        "گیت\u200cلب", "GitLab",
        "گیتلب", "GitLab",
        "گیت", "Git",
        "یو آی", "UI",
        "یو\u200cآی", "UI",
        "یوآی", "UI",
        "یو ایکس", "UX",
        "یو\u200cآیکس", "UX",
        "یوایکس", "UX",
        "پی آر", "PR",
        "پی\u200cآر", "PR",
        "پول ریکوئست", "Pull Request",
        "ریپازیتوری", "repository",
        "ریپو", "repo",
        "برنچ", "branch",
        "کامیت", "commit",
        "مرج", "merge",
        "ریبیس", "rebase",
        "دیف", "diff",
        "ریلیز", "release",
        "داکر", "Docker",
        "کوبرنتیز", "Kubernetes",
        "وی پی اس", "VPS",
        "وی\u200cپی\u200cاس", "VPS",
        "اس اس اچ", "SSH",
        "اس\u200cاس\u200cاچ", "SSH",
        "سی آی", "CI",
        "لینوکس", "Linux",
        "اوبونتو", "Ubuntu",
        "مک او اس", "macOS",
        "ویندوز", "Windows",
        "کارگو", "Cargo",
        "پایتون", "Python",
        "جاوا اسکریپت", "JavaScript",
        "جاوااسکریپت", "JavaScript",
        "تایپ اسکریپت", "TypeScript",
        "تایپ\u200cاسکریپت", "TypeScript",
        "نود جی اس", "Node.js",
        "ری اکت", "React",
        "ری\u200cاکت", "React",
        "نکست جی اس", "Next.js",
        "تیلویند", "Tailwind",
        "جیسون", "JSON",
        "یامل", "YAML",
        "اس کیو ال", "SQL",
        "اس دی کی", "SDK",
        "سی ال آی", "CLI",
        "ترمینال", "Terminal",
        "اسکریپت", "script",
        "کانفیگ", "config",
        "دیباگ", "debug",
        "ریفکتور", "refactor",
        "بک اند", "backend",
        "بک\u200cاند", "backend",
        "فرانت اند", "frontend",
        "فرانت\u200cاند", "frontend",
        "دیتابیس", "database",
        "لوکال هاست", "localhost",
        "لوکال\u200cهاست", "localhost",
        "وی پی ان", "VPN",
        "وی\u200cپی\u200cان", "VPN",
        "پروکسی", "proxy",
        "فایروال", "firewall",
        "باگ", "bug",
        "فیکس", "fix",
        "بیلد", "build",
        "دیپلوی", "deploy",
        "تست", "test",
        "کش", "cache",
        // Pack: apps — Brands, Apps & Formats (36 entries, desktop default_enabled=true)
        "وی اس کد", "VS Code",
        "وی\u200cاس\u200cکد", "VS Code",
        "ایکس کد", "Xcode",
        "ایکس\u200cکد", "Xcode",
        "تلگرام", "Telegram",
        "واتساپ", "WhatsApp",
        "واتس اپ", "WhatsApp",
        "واتس\u200cاپ", "WhatsApp",
        "اینستاگرام", "Instagram",
        "یوتیوب", "YouTube",
        "اسلک", "Slack",
        "دیسکورد", "Discord",
        "گوگل", "Google",
        "اپل", "Apple",
        "مایکروسافت", "Microsoft",
        "کروم", "Chrome",
        "سافاری", "Safari",
        "فایرفاکس", "Firefox",
        "فیگما", "Figma",
        "نوشن", "Notion",
        "ابسیدین", "Obsidian",
        "آیفون", "iPhone",
        "آیپد", "iPad",
        "مک بوک", "MacBook",
        "مک\u200cبوک", "MacBook",
        "ایرپاد", "AirPods",
        "پی دی اف", "PDF",
        "پی\u200cدی\u200cاف", "PDF",
        "پی ان جی", "PNG",
        "دی ام جی", "DMG",
        "یو آر ال", "URL",
        "وای فای", "Wi-Fi",
        "وای\u200cفای", "Wi-Fi",
        "بلوتوث", "Bluetooth",
        "اسکرین شات", "screenshot",
        "اسکرین\u200cشات", "screenshot",
        // Pack: loanwords — Everyday Tech Loanwords (Opt-in) (12 entries, desktop default_enabled=false)
        "آپدیت", "update",
        "دانلود", "download",
        "آپلود", "upload",
        "فولدر", "folder",
        "فایل", "file",
        "لینک", "link",
        "سرچ", "search",
        "میتینگ", "meeting",
        "ایمیل", "email",
        "پسورد", "password",
        "اکانت", "account",
        "ستینگ", "settings",
    };
    // END GENERATED VOCAB_PACKS

    private static final class Holder {
        static final RuleIndex INDEX = buildDefaultIndex();
    }

    private static final class Homograph {
        final Set<String> before;
        final String[] after;

        Homograph(Set<String> before, String[] after) {
            this.before = before;
            this.after = after;
        }
    }

    private static final class Rule {
        final String key;
        final String replacement;
        final boolean builtInPack;
        final boolean allowPersianSuffix;

        Rule(String key, String replacement, boolean builtInPack, boolean allowPersianSuffix) {
            this.key = key;
            this.replacement = replacement;
            this.builtInPack = builtInPack;
            this.allowPersianSuffix = allowPersianSuffix;
        }
    }

    static final class RuleIndex {
        final Map<Character, Rule[]> buckets;
        final boolean hasAsciiInitials;
        final int ruleCount;

        RuleIndex(Map<Character, Rule[]> buckets, boolean hasAsciiInitials, int ruleCount) {
            this.buckets = buckets;
            this.hasAsciiInitials = hasAsciiInitials;
            this.ruleCount = ruleCount;
        }
    }

    private EnglishTerms() {
    }

    /**
     * Converts recognized Persian transliterations of English technical terms into Latin form
     * while preserving URLs, code, protected tokens, punctuation, and ordinary Persian words.
     */
    public static String apply(String text) {
        return applyWithIndex(text, Holder.INDEX);
    }

    static int builtInEntryCount() {
        return BUILT_IN_ENTRIES.length / 2;
    }

    static int indexedRuleCount() {
        return Holder.INDEX.ruleCount;
    }

    static RuleIndex compileWithExtraAliases(Map<String, String> extraAliases) {
        LinkedHashMap<String, String> builtIn = createBuiltInMap();
        LinkedHashMap<String, String> aliases = new LinkedHashMap<>(builtIn);
        if (extraAliases != null) {
            aliases.putAll(extraAliases);
        }
        return indexAliases(builtIn, aliases);
    }

    static String applyWithIndex(String text, RuleIndex index) {
        if (text == null || text.isEmpty() || index.buckets.isEmpty()) {
            return text;
        }
        if (!index.hasAsciiInitials && isAllAscii(text)) {
            return text;
        }

        String norm = foldString(text);
        int[] spans = findProtectedSpans(text);
        int spanCount = spans.length;
        int spanIdx = 0;

        int len = text.length();
        StringBuilder out = new StringBuilder(len);
        int i = 0;

        while (i < len) {
            int limit = spanIdx < spanCount ? spans[spanIdx] : len;
            if (i == limit) {
                int end = spans[spanIdx + 1];
                out.append(text, i, end);
                i = end;
                spanIdx += 2;
                continue;
            }

            if (i == 0 || !isWordOrZwnj(norm.charAt(i - 1))) {
                char first = norm.charAt(i);
                Rule[] bucket = index.buckets.get(first);
                if (bucket != null) {
                    int matchedNext = tryApplyBucket(text, norm, i, limit, bucket, out);
                    if (matchedNext > i) {
                        i = matchedNext;
                        continue;
                    }
                }
            }

            out.append(text.charAt(i));
            i++;
        }

        return out.toString();
    }

    private static int tryApplyBucket(
            String text,
            String norm,
            int start,
            int limit,
            Rule[] bucket,
            StringBuilder out) {
        int len = norm.length();
        for (Rule rule : bucket) {
            int after = matchRule(norm, start, limit, rule.key);
            if (after < 0) {
                continue;
            }
            if ((rule.builtInPack || ("سرور".equals(rule.key) && "server".equals(rule.replacement)))
                    && isEverydayWord(rule.key, norm, start, after)) {
                continue;
            }

            // Case 1: Clean word boundary right after the matched term.
            if (after == len || !isWordOrZwnj(norm.charAt(after))) {
                if (rule.allowPersianSuffix && canJoinSpacedPlural(rule.replacement)) {
                    int spacedEnd = matchSpacedPlural(norm, after, limit);
                    if (spacedEnd > after) {
                        out.append(rule.replacement).append(ZWNJ);
                        out.append(norm, after + 1, spacedEnd);
                        return spacedEnd;
                    }
                }
                out.append(rule.replacement);
                return after;
            }

            // Case 2: Attached Persian plural suffix or explicit ZWNJ enclitic suffix.
            if (rule.allowPersianSuffix) {
                SuffixMatch suffix = matchPersianSuffix(norm, after, limit);
                if (suffix != null) {
                    out.append(rule.replacement).append(ZWNJ).append(suffix.canonical);
                    return suffix.end;
                }
            }
        }
        return -1;
    }

    private static RuleIndex buildDefaultIndex() {
        LinkedHashMap<String, String> builtIn = createBuiltInMap();
        LinkedHashMap<String, String> aliases = new LinkedHashMap<>(builtIn);
        PersonalTerms.addTo(aliases);
        return indexAliases(builtIn, aliases);
    }

    private static LinkedHashMap<String, String> createBuiltInMap() {
        LinkedHashMap<String, String> map = new LinkedHashMap<>(BUILT_IN_ENTRIES.length);
        for (int i = 0; i < BUILT_IN_ENTRIES.length; i += 2) {
            map.put(BUILT_IN_ENTRIES[i], BUILT_IN_ENTRIES[i + 1]);
        }
        return map;
    }

    private static RuleIndex indexAliases(
            Map<String, String> builtIn,
            Map<String, String> aliases) {
        LinkedHashMap<String, Rule> dedup = new LinkedHashMap<>();

        // Pass 1: Unchanged built-in desktop entries (subject to homograph guards).
        for (Map.Entry<String, String> entry : aliases.entrySet()) {
            String rawKey = entry.getKey();
            String value = entry.getValue();
            if (rawKey == null || value == null) {
                continue;
            }
            if (!builtIn.containsKey(rawKey) || !Objects.equals(builtIn.get(rawKey), value)) {
                continue;
            }
            String key = normalizeRuleKey(rawKey);
            if (!key.isEmpty() && !dedup.containsKey(key)) {
                dedup.put(key, new Rule(key, value, true, containsPersianLetter(key)));
            }
        }

        // Pass 2: Entries added or modified by PersonalTerms (override built-in packs and
        // bypass built-in homograph suppression, matching desktop custom_vocab precedence).
        for (Map.Entry<String, String> entry : aliases.entrySet()) {
            String rawKey = entry.getKey();
            String value = entry.getValue();
            if (rawKey == null || value == null) {
                continue;
            }
            if (builtIn.containsKey(rawKey) && Objects.equals(builtIn.get(rawKey), value)) {
                continue;
            }
            String key = normalizeRuleKey(rawKey);
            if (!key.isEmpty()) {
                dedup.put(key, new Rule(key, value, false, containsPersianLetter(key)));
            }
        }

        Map<Character, List<Rule>> grouped = new HashMap<>();
        boolean hasAsciiInitials = false;
        for (Rule rule : dedup.values()) {
            char first = rule.key.charAt(0);
            if (first < 128) {
                hasAsciiInitials = true;
            }
            grouped.computeIfAbsent(first, k -> new ArrayList<>()).add(rule);
        }

        Map<Character, Rule[]> buckets = new HashMap<>(grouped.size() * 2);
        for (Map.Entry<Character, List<Rule>> entry : grouped.entrySet()) {
            List<Rule> list = entry.getValue();
            list.sort((a, b) -> {
                int lenCmp = Integer.compare(b.key.length(), a.key.length());
                if (lenCmp != 0) {
                    return lenCmp;
                }
                return Boolean.compare(a.builtInPack, b.builtInPack);
            });
            buckets.put(entry.getKey(), list.toArray(new Rule[0]));
        }

        return new RuleIndex(Collections.unmodifiableMap(buckets), hasAsciiInitials, dedup.size());
    }

    /**
     * Normalizes a dictionary key: trims edges, folds Arabic/Persian char variants and ASCII case,
     * and collapses internal horizontal whitespace / ZWNJ runs into a single ASCII space.
     */
    private static String normalizeRuleKey(String raw) {
        int start = 0;
        int end = raw.length();
        while (start < end && (Character.isWhitespace(raw.charAt(start)) || raw.charAt(start) == ZWNJ)) {
            start++;
        }
        while (end > start && (Character.isWhitespace(raw.charAt(end - 1)) || raw.charAt(end - 1) == ZWNJ)) {
            end--;
        }
        if (start == end) {
            return "";
        }
        StringBuilder sb = new StringBuilder(end - start);
        boolean inSep = false;
        for (int i = start; i < end; i++) {
            char c = raw.charAt(i);
            if (isPhraseSeparator(c)) {
                if (!inSep) {
                    sb.append(' ');
                    inSep = true;
                }
            } else {
                sb.append(foldChar(c));
                inSep = false;
            }
        }
        return sb.toString();
    }

    private static String foldString(String text) {
        int len = text.length();
        char[] out = new char[len];
        for (int i = 0; i < len; i++) {
            out[i] = foldChar(text.charAt(i));
        }
        return new String(out);
    }

    private static char foldChar(char c) {
        switch (c) {
            case 'ي':
            case 'ى':
                return 'ی';
            case 'ك':
                return 'ک';
            case 'أ':
            case 'إ':
                return 'ا';
            default:
                if (c >= 'A' && c <= 'Z') {
                    return (char) (c + ('a' - 'A'));
                }
                return c;
        }
    }

    /**
     * Matches a normalized rule key against {@code norm} starting at {@code start} without
     * exceeding {@code limit}. Single spaces inside {@code key} match one or more horizontal
     * whitespace or ZWNJ characters (never crossing line breaks).
     */
    private static int matchRule(String norm, int start, int limit, String key) {
        int ni = start;
        int kLen = key.length();
        for (int ki = 0; ki < kLen; ki++) {
            char kc = key.charAt(ki);
            if (kc == ' ') {
                int sepStart = ni;
                while (ni < limit && isPhraseSeparator(norm.charAt(ni))) {
                    ni++;
                }
                if (ni == sepStart) {
                    return -1;
                }
            } else {
                if (ni >= limit || norm.charAt(ni) != kc) {
                    return -1;
                }
                ni++;
            }
        }
        return ni;
    }

    private static final class SuffixMatch {
        final int end;
        final String canonical;

        SuffixMatch(int end, String canonical) {
            this.end = end;
            this.canonical = canonical;
        }
    }

    /**
     * Matches an attached Persian plural suffix or explicit ZWNJ enclitic suffix starting at
     * {@code after}, bounded by {@code limit}.
     */
    private static SuffixMatch matchPersianSuffix(String norm, int after, int limit) {
        int len = norm.length();
        if (after >= limit) {
            return null;
        }
        boolean hasZwnj = norm.charAt(after) == ZWNJ;
        int candStart = hasZwnj ? after + 1 : after;
        String[] suffixes = hasZwnj ? ZWNJ_SUFFIXES : ATTACHED_PLURAL_SUFFIXES;
        for (String suffix : suffixes) {
            int end = candStart + suffix.length();
            if (end <= limit
                    && norm.regionMatches(candStart, suffix, 0, suffix.length())
                    && (end == len || !isWordOrZwnj(norm.charAt(end)))) {
                return new SuffixMatch(end, suffix);
            }
        }
        return null;
    }

    /**
     * Matches a single horizontal space followed by {@code ها}/{@code های}/{@code هایی} at a clean
     * boundary, bounded by {@code limit}.
     */
    private static int matchSpacedPlural(String norm, int after, int limit) {
        if (after + 3 > limit) {
            return -1;
        }
        char sep = norm.charAt(after);
        if (sep != ' ' && sep != '\u00A0') {
            return -1;
        }
        int candStart = after + 1;
        int len = norm.length();
        for (String suffix : SPACED_PLURAL_SUFFIXES) {
            int end = candStart + suffix.length();
            if (end <= limit
                    && norm.regionMatches(candStart, suffix, 0, suffix.length())
                    && (end == len || !isWordOrZwnj(norm.charAt(end)))) {
                return end;
            }
        }
        return -1;
    }

    private static boolean canJoinSpacedPlural(String replacement) {
        if (replacement.length() < 2) {
            return false;
        }
        char last = replacement.charAt(replacement.length() - 1);
        return isPersianLetter(last) || isAsciiLetter(last);
    }

    private static boolean isEverydayWord(String term, String norm, int start, int after) {
        Homograph word = HOMOGRAPHS.get(term);
        if (word == null) {
            return false;
        }

        // «کلود سه و نیم سانت» is a model name regardless of numbers preceding «سانت».
        if ("سانت".equals(term) && containsSonnetModelContext(norm, start)) {
            return false;
        }

        String previous = extractPreviousToken(norm, start);
        if (!previous.isEmpty()) {
            if (word.before.contains(previous)) {
                return true;
            }
            if ("سانت".equals(term) && Character.isDigit(previous.charAt(previous.length() - 1))) {
                return true;
            }
        }

        if (word.after.length > 0) {
            int len = norm.length();
            int pos = after;
            while (pos < len && Character.isWhitespace(norm.charAt(pos))) {
                pos++;
            }
            for (String next : word.after) {
                if (matchesAfterContext(norm, pos, next)) {
                    return true;
                }
            }
        }

        return false;
    }

    private static boolean containsSonnetModelContext(String norm, int end) {
        int i = 0;
        while (i < end) {
            while (i < end && Character.isWhitespace(norm.charAt(i))) {
                i++;
            }
            int tokStart = i;
            while (i < end && !Character.isWhitespace(norm.charAt(i))) {
                i++;
            }
            int a = tokStart;
            int b = i;
            while (a < b && isOpeningPunctuation(norm.charAt(a))) {
                a++;
            }
            while (b > a && isClosingOrSentencePunctuation(norm.charAt(b - 1))) {
                b--;
            }
            if (a < b && SONNET_MODEL_CONTEXT.contains(norm.substring(a, b))) {
                return true;
            }
        }
        return false;
    }

    private static String extractPreviousToken(String norm, int start) {
        int end = start;
        while (end > 0 && Character.isWhitespace(norm.charAt(end - 1))) {
            end--;
        }
        int tokStart = end;
        while (tokStart > 0 && !Character.isWhitespace(norm.charAt(tokStart - 1))) {
            tokStart--;
        }
        // Strip only opening wrappers like « or ( so "(خط کش)" still sees "خط", while keeping
        // sentence-ending punctuation intact so "با خط. کش رو پاک کن" does not suppress cache.
        while (tokStart < end && isOpeningPunctuation(norm.charAt(tokStart))) {
            tokStart++;
        }
        return tokStart < end ? norm.substring(tokStart, end) : "";
    }

    private static boolean matchesAfterContext(String norm, int pos, String next) {
        int len = norm.length();
        if (next.indexOf(' ') >= 0) {
            // Multi-word verb/auxiliary contexts like «رو بزن» (also matches «رو بزنید», «رو زدم»)
            // and «می کنم» match across horizontal whitespace without requiring a trailing boundary.
            int ni = pos;
            for (int ki = 0; ki < next.length(); ki++) {
                char kc = next.charAt(ki);
                if (kc == ' ') {
                    int sepStart = ni;
                    while (ni < len && isHorizontalSpace(norm.charAt(ni))) {
                        ni++;
                    }
                    if (ni == sepStart) {
                        return false;
                    }
                } else {
                    if (ni >= len || norm.charAt(ni) != kc) {
                        return false;
                    }
                    ni++;
                }
            }
            return true;
        }

        int end = pos + next.length();
        if (end > len || !norm.regionMatches(pos, next, 0, next.length())) {
            return false;
        }
        return end == len || !isWordChar(norm.charAt(end));
    }

    /**
     * Returns sorted, disjoint protected {@code [start, end)} pairs flattened into an {@code int[]}:
     * fenced/inline backtick code spans, URLs, emails, file paths, and versions/dotted identifiers.
     */
    private static int[] findProtectedSpans(String text) {
        int len = text.length();
        int[] buf = new int[16];
        int count = 0;
        int i = 0;

        while (i < len) {
            char c = text.charAt(i);
            if (c == '`') {
                int codeEnd = findBacktickSpanEnd(text, i);
                if (codeEnd > i) {
                    buf = appendSpan(buf, count, i, codeEnd);
                    count += 2;
                    i = codeEnd;
                    continue;
                }
                i++;
                continue;
            }
            if (Character.isWhitespace(c)) {
                i++;
                continue;
            }

            int tokStart = i;
            while (i < len && !Character.isWhitespace(text.charAt(i)) && text.charAt(i) != '`') {
                i++;
            }
            int tokEnd = i;

            int trimStart = tokStart;
            while (trimStart < tokEnd && isOpeningPunctuation(text.charAt(trimStart))) {
                trimStart++;
            }
            int trimEnd = tokEnd;
            while (trimEnd > trimStart && isProtectedTrailingPunctuation(text.charAt(trimEnd - 1))) {
                trimEnd--;
            }

            if (trimStart < trimEnd && isProtectedToken(text, trimStart, trimEnd)) {
                buf = appendSpan(buf, count, trimStart, trimEnd);
                count += 2;
            }
        }

        return count == 0 ? new int[0] : Arrays.copyOf(buf, count);
    }

    private static int findBacktickSpanEnd(String text, int start) {
        int len = text.length();
        int ticks = 0;
        while (start + ticks < len && text.charAt(start + ticks) == '`') {
            ticks++;
        }
        int search = start + ticks;
        while (search < len) {
            if (text.charAt(search) == '`') {
                int run = 0;
                while (search + run < len && text.charAt(search + run) == '`') {
                    run++;
                }
                if (run == ticks) {
                    return search + run;
                }
                search += run;
            } else {
                search++;
            }
        }
        return -1;
    }

    private static boolean isProtectedToken(String text, int start, int end) {
        if (startsWithAsciiIgnoreCase(text, start, end, "http://")
                || startsWithAsciiIgnoreCase(text, start, end, "https://")
                || startsWithAsciiIgnoreCase(text, start, end, "www.")
                || startsWithAsciiIgnoreCase(text, start, end, "ftp://")
                || startsWithAsciiIgnoreCase(text, start, end, "mailto:")) {
            return true;
        }

        boolean hasAt = false;
        boolean hasDot = false;
        boolean hasSlash = false;
        boolean hasAlnum = false;
        boolean hasAsciiAlnum = false;

        for (int i = start; i < end; i++) {
            char c = text.charAt(i);
            if (c == '@') {
                hasAt = true;
            } else if (c == '.') {
                hasDot = true;
            } else if (c == '/' || c == '\\') {
                hasSlash = true;
            } else if (isAsciiAlphanumeric(c)) {
                hasAsciiAlnum = true;
                hasAlnum = true;
            } else if (Character.isLetterOrDigit(c)) {
                hasAlnum = true;
            }
        }

        boolean isEmail = hasAt && hasDot && text.charAt(start) != '@' && text.charAt(end - 1) != '@';
        boolean isPath = hasSlash && hasAlnum;
        boolean isVersionOrDottedId = hasDot && text.charAt(start) != '.' && hasAsciiAlnum;
        return isEmail || isPath || isVersionOrDottedId;
    }

    private static int[] appendSpan(int[] buf, int count, int start, int end) {
        if (count + 2 > buf.length) {
            buf = Arrays.copyOf(buf, buf.length * 2);
        }
        buf[count] = start;
        buf[count + 1] = end;
        return buf;
    }

    private static boolean startsWithAsciiIgnoreCase(String text, int start, int end, String prefix) {
        int pLen = prefix.length();
        if (end - start < pLen) {
            return false;
        }
        for (int i = 0; i < pLen; i++) {
            char tc = text.charAt(start + i);
            if (tc >= 'A' && tc <= 'Z') {
                tc = (char) (tc + ('a' - 'A'));
            }
            if (tc != prefix.charAt(i)) {
                return false;
            }
        }
        return true;
    }

    private static boolean isAllAscii(String text) {
        for (int i = 0; i < text.length(); i++) {
            if (text.charAt(i) >= 128) {
                return false;
            }
        }
        return true;
    }

    private static boolean containsPersianLetter(String text) {
        for (int i = 0; i < text.length(); i++) {
            if (isPersianLetter(text.charAt(i))) {
                return true;
            }
        }
        return false;
    }

    private static boolean isWordChar(char c) {
        return Character.isLetterOrDigit(c) || c == '_';
    }

    private static boolean isWordOrZwnj(char c) {
        return isWordChar(c) || c == ZWNJ;
    }

    private static boolean isHorizontalSpace(char c) {
        return c == ' ' || c == '\t' || c == '\u00A0';
    }

    private static boolean isPhraseSeparator(char c) {
        return isHorizontalSpace(c) || c == ZWNJ;
    }

    private static boolean isAsciiLetter(char c) {
        return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
    }

    private static boolean isAsciiAlphanumeric(char c) {
        return isAsciiLetter(c) || (c >= '0' && c <= '9');
    }

    private static boolean isPersianLetter(char c) {
        return (c >= 0x0621 && c <= 0x063A)
                || (c >= 0x0641 && c <= 0x064A)
                || c == 0x067E
                || c == 0x0686
                || c == 0x0698
                || c == 0x06A9
                || c == 0x06AF
                || c == 0x06CC;
    }

    private static boolean isOpeningPunctuation(char c) {
        switch (c) {
            case '(':
            case '[':
            case '{':
            case '«':
            case '"':
            case '\'':
            case '“':
            case '‘':
            case '<':
                return true;
            default:
                return false;
        }
    }

    private static boolean isProtectedTrailingPunctuation(char c) {
        switch (c) {
            case '.':
            case ',':
            case ';':
            case ':':
            case '!':
            case '?':
            case ')':
            case ']':
            case '}':
            case '»':
            case '"':
            case '\'':
            case '”':
            case '’':
            case '>':
            case '،':
            case '؛':
            case '؟':
                return true;
            default:
                return false;
        }
    }

    private static boolean isClosingOrSentencePunctuation(char c) {
        return isProtectedTrailingPunctuation(c);
    }

    private static Set<String> setOf(String... items) {
        return Collections.unmodifiableSet(new HashSet<>(Arrays.asList(items)));
    }

    private static Map<String, Homograph> buildHomographs() {
        Map<String, Homograph> map = new HashMap<>();
        map.put("سرور", new Homograph(
            setOf("شادی", "جناب", "شور"),
            new String[]{"گرامی", "بزرگوار", "من،", "و سالار", "و شادی"}
        ));
        map.put("سانت", new Homograph(
            setOf(
                "یک", "یه", "دو", "سه", "چهار", "پنج", "شش", "شیش", "هفت", "هشت", "نه", "ده",
                "یازده", "دوازده", "پانزده", "پونزده", "بیست", "سی", "چهل", "پنجاه", "شصت",
                "هفتاد", "هشتاد", "نود", "صد", "دویست", "نیم", "چند", "چندین", "هر"
            ),
            new String[0]
        ));
        map.put("کش", new Homograph(
            setOf("خط", "آدم", "نفت", "زحمت"),
            new String[]{
                "مو", "شلوار", "تنبان", "تنبون", "لقمه", "اومد", "میاد", "می\u200cیاد", "می یاد", "دار"
            }
        ));
        map.put("ترمینال", new Homograph(
            Collections.emptySet(),
            new String[]{
                "جنوب", "شرق", "غرب", "بیهقی", "آزادی", "اتوبوس", "مسافربری", "فرودگاه"
            }
        ));
        map.put("گیت", new Homograph(
            Collections.emptySet(),
            new String[]{
                "فرودگاه", "پرواز", "مترو", "امنیتی", "بازرسی", "سوار"
            }
        ));
        map.put("آیفون", new Homograph(
            Collections.emptySet(),
            new String[]{
                "تصویری", "خونه", "خانه", "رو بزن", "رو زد", "را بزن", "را زد", "زنگ"
            }
        ));
        map.put("کارگو", new Homograph(
            setOf("شلوار", "هواپیمای", "شرکت", "باربری"),
            new String[0]
        ));
        map.put("واکی", new Homograph(
            Collections.emptySet(),
            new String[]{"تاکی"}
        ));
        map.put("تست", new Homograph(
            Collections.emptySet(),
            new String[]{
                "کن", "کنم", "کنی", "کنه", "کند", "کنیم", "کنین", "کنید", "کنن", "کنند",
                "کرد", "کردم", "کردی", "کردیم", "کردین", "کردید", "کردن", "کردند", "کرده",
                "بکن", "بکنم", "بکنی", "بکنه", "بکنیم", "بکنید", "بکنن",
                "می\u200cکنم", "می\u200cکنی", "می\u200cکنه", "می\u200cکند", "می\u200cکنیم",
                "می\u200cکنید", "می\u200cکنن", "می\u200cکنند",
                "می کنم", "می کنی", "می کنه", "می کند", "می کنیم", "می کنید", "می کنن", "می کنند"
            }
        ));
        return Collections.unmodifiableMap(map);
    }
}
