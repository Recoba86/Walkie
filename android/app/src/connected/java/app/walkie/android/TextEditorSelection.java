package app.walkie.android;

import android.content.Intent;
import android.net.Uri;

/**
 * Pure validation and parsing helpers for Connected {@link TextEditorActivity} launches, manual
 * inputs, and provider outputs.
 */
final class TextEditorSelection {

    static final String EXTRA_EDIT_MODE = "walkie.edit_mode";

    enum InputIssue {
        NONE,
        EMPTY,
        OVER_LIMIT,
        CONTAINS_NUL
    }

    private TextEditorSelection() {}

    /**
     * Parses the explicit private popup launch extra ({@code "walkie.edit_mode"}) for bubble
     * fallback launches. Returns {@code null} when absent, malformed, or unrecognized so the
     * editor falls back to full-screen manual mode.
     */
    static TextEditorClient.Mode parsePopupMode(Intent intent) {
        if (intent == null || Intent.ACTION_PROCESS_TEXT.equals(intent.getAction())) {
            return null;
        }
        try {
            return parseModeName(intent.getStringExtra(EXTRA_EDIT_MODE));
        } catch (RuntimeException malformed) {
            return null;
        }
    }

    static TextEditorClient.Mode parseModeName(String raw) {
        if (raw == null) {
            return null;
        }
        return switch (raw) {
            case "GRAMMAR" -> TextEditorClient.Mode.GRAMMAR;
            case "FORMAL" -> TextEditorClient.Mode.FORMAL;
            case "TRANSLATE" -> TextEditorClient.Mode.TRANSLATE;
            default -> null;
        };
    }

    static InputIssue validateInput(String rawInput) {
        if (rawInput == null) {
            return InputIssue.EMPTY;
        }
        if (rawInput.indexOf('\0') >= 0) {
            return InputIssue.CONTAINS_NUL;
        }
        if (!hasVisibleText(rawInput)) {
            return InputIssue.EMPTY;
        }
        if (rawInput.length() > PolishClient.MAX_INPUT_CHARS) {
            return InputIssue.OVER_LIMIT;
        }
        return InputIssue.NONE;
    }

    /**
     * Validates a provider response and optionally preserves original outer whitespace.
     * Returns {@code null} if the response is null, contains NUL, has no visible text, or exceeds
     * {@link PolishClient#MAX_OUTPUT_CHARS}.
     */
    static String validateResponse(String source, String rawEdited, boolean preserveWhitespace) {
        if (rawEdited == null || rawEdited.indexOf('\0') >= 0) {
            return null;
        }
        int start = 0;
        int end = rawEdited.length();
        while (start < end && isBoundarySpace(rawEdited.charAt(start))) start++;
        while (end > start && isBoundarySpace(rawEdited.charAt(end - 1))) end--;
        String clean = rawEdited.substring(start, end);
        if (!hasVisibleText(clean)) {
            return null;
        }
        String result = preserveWhitespace ? preserveOuterWhitespace(source, clean) : clean;
        if (result.isEmpty() || result.length() > PolishClient.MAX_OUTPUT_CHARS) {
            return null;
        }
        return result;
    }

    // A provider returning only joiners or non-breaking spaces must not erase text.
    static boolean hasVisibleText(String text) {
        if (text == null || text.isEmpty()) {
            return false;
        }
        return text.codePoints().anyMatch(c -> !Character.isWhitespace(c)
                && !Character.isSpaceChar(c) && !Character.isISOControl(c)
                && Character.getType(c) != Character.FORMAT);
    }

    private static boolean isBoundarySpace(char c) {
        return Character.isWhitespace(c) || Character.isSpaceChar(c);
    }

    static String preserveOuterWhitespace(String source, String trimmedEdited) {
        if (source == null || source.isEmpty()) {
            return trimmedEdited;
        }
        int len = source.length();
        int start = 0;
        while (start < len && isBoundarySpace(source.charAt(start))) {
            start++;
        }
        if (start == len) {
            return trimmedEdited;
        }
        int end = len;
        while (end > start && isBoundarySpace(source.charAt(end - 1))) {
            end--;
        }
        if (start == 0 && end == len) {
            return trimmedEdited;
        }
        return source.substring(0, start) + trimmedEdited + source.substring(end);
    }

    static String extractSafeDestinationHost(String rawUrl) {
        String trimmed = safeTrim(rawUrl);
        if (trimmed.isEmpty()) {
            return "";
        }
        String candidate;
        try {
            candidate = PolishClient.endpoint(trimmed);
        } catch (IllegalArgumentException invalid) {
            candidate = trimmed;
        }
        Uri uri = Uri.parse(candidate);
        String host = uri.getHost();
        if (host == null || host.isEmpty()) {
            return "";
        }
        int port = uri.getPort();
        if (port > 0 && port != 443) {
            return host + ":" + port;
        }
        return host;
    }

    static String safeTrim(String value) {
        return value == null ? "" : value.trim();
    }
}
