package app.walkie.android;

/**
 * Strict allowlist of target languages for manual text translation.
 *
 * <p>Only fixed enum constants may be persisted or interpolated into the translation prompt so
 * untrusted preference values can never inject instructions.
 */
public enum TranslationLanguage {
    ENGLISH("انگلیسی", "English"),
    PERSIAN("فارسی", "Persian"),
    SWEDISH("سوئدی", "Swedish"),
    ARABIC("عربی", "Arabic"),
    GERMAN("آلمانی", "German"),
    FRENCH("فرانسوی", "French"),
    SPANISH("اسپانیایی", "Spanish"),
    TURKISH("ترکی", "Turkish"),
    ITALIAN("ایتالیایی", "Italian"),
    DUTCH("هلندی", "Dutch"),
    PORTUGUESE("پرتغالی", "Portuguese"),
    RUSSIAN("روسی", "Russian"),
    CHINESE("چینی", "Chinese"),
    JAPANESE("ژاپنی", "Japanese"),
    KOREAN("کره‌ای", "Korean");

    public static final TranslationLanguage DEFAULT = ENGLISH;

    public final String label;
    public final String promptName;

    TranslationLanguage(String label, String promptName) {
        this.label = label;
        this.promptName = promptName;
    }

    /**
     * Resolves a persisted enum name strictly against the allowlist, falling back to
     * {@link #DEFAULT} ({@link #ENGLISH}) for null, unknown, or tampered values.
     */
    public static TranslationLanguage fromName(String raw) {
        if (raw == null || raw.isEmpty()) {
            return DEFAULT;
        }
        for (TranslationLanguage candidate : values()) {
            if (candidate.name().equals(raw)) {
                return candidate;
            }
        }
        return DEFAULT;
    }
}
