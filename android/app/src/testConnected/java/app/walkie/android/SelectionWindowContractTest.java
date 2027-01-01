package app.walkie.android;

import static org.junit.Assert.*;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.view.ContextThemeWrapper;
import android.view.View;
import android.view.WindowManager;
import android.widget.EditText;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class SelectionWindowContractTest {

    @Test
    public void privateActivityKeepsCallerVisibleBeforeWindowCreation() throws Exception {
        Context app = RuntimeEnvironment.getApplication();
        ActivityInfo info = app.getPackageManager().getActivityInfo(
                new ComponentName(app, TextEditorActivity.class), 0);
        assertFalse("TextEditorActivity must be private (exported=false)", info.exported);

        Context themed = new ContextThemeWrapper(app, info.getThemeResource());
        var attrs = themed.obtainStyledAttributes(new int[] {
                android.R.attr.windowIsTranslucent, android.R.attr.windowIsFloating
        });
        try {
            assertTrue(attrs.getBoolean(0, false) || attrs.getBoolean(1, false));
        } finally {
            attrs.recycle();
        }

        Intent processTextQuery = new Intent(Intent.ACTION_PROCESS_TEXT).setType("text/plain");
        var resolved = app.getPackageManager().queryIntentActivities(
                processTextQuery, PackageManager.ResolveInfoFlags.of(0));
        for (var match : resolved) {
            if (match.activityInfo != null) {
                assertNotEquals(
                        "TextEditorActivity must not register ACTION_PROCESS_TEXT",
                        TextEditorActivity.class.getName(),
                        match.activityInfo.name
                );
            }
        }
    }

    @Test
    public void invisibleResponsesCannotEraseTextAndBoundarySpacesArePreserved() {
        for (String empty : new String[] {"\u200c", "\u200b\u00a0", "\u202f\u200f", "\n\t "}) {
            assertNull(TextEditorSelection.validateResponse("hello", empty, true));
            assertEquals(
                    TextEditorSelection.InputIssue.EMPTY,
                    TextEditorSelection.validateInput(empty)
            );
        }
        assertEquals(
                "\u00a0می‌خوام\u202f",
                TextEditorSelection.validateResponse("\u00a0میخوام\u202f", " می‌خوام ", true)
        );
        assertEquals(
                "می‌خوام",
                TextEditorSelection.validateResponse("\u00a0میخوام\u202f", " می‌خوام ", false)
        );
        assertEquals(
                TextEditorSelection.InputIssue.CONTAINS_NUL,
                TextEditorSelection.validateInput("hello\0world")
        );
        assertEquals(
                TextEditorSelection.InputIssue.OVER_LIMIT,
                TextEditorSelection.validateInput("a".repeat(PolishClient.MAX_INPUT_CHARS + 1))
        );
    }

    @Test
    public void popupModeParsingAcceptsOnlyExplicitInternalModes() {
        assertEquals(
                TextEditorClient.Mode.GRAMMAR,
                TextEditorSelection.parsePopupMode(
                        new Intent().putExtra(TextEditorActivity.EXTRA_EDIT_MODE, "GRAMMAR")
                )
        );
        assertEquals(
                TextEditorClient.Mode.FORMAL,
                TextEditorSelection.parsePopupMode(
                        new Intent().putExtra(TextEditorActivity.EXTRA_EDIT_MODE, "FORMAL")
                )
        );
        assertEquals(
                TextEditorClient.Mode.TRANSLATE,
                TextEditorSelection.parsePopupMode(
                        new Intent().putExtra(TextEditorActivity.EXTRA_EDIT_MODE, "TRANSLATE")
                )
        );

        assertNull(TextEditorSelection.parsePopupMode(null));
        assertNull(TextEditorSelection.parsePopupMode(new Intent()));
        assertNull(TextEditorSelection.parsePopupMode(
                new Intent().putExtra(TextEditorActivity.EXTRA_EDIT_MODE, "UNKNOWN")
        ));
        assertNull(TextEditorSelection.parsePopupMode(
                new Intent().putExtra(TextEditorActivity.EXTRA_EDIT_MODE, 42)
        ));
        assertNull(TextEditorSelection.parsePopupMode(
                new Intent(Intent.ACTION_PROCESS_TEXT)
                        .setType("text/plain")
                        .putExtra(Intent.EXTRA_PROCESS_TEXT, "hello")
                        .putExtra(TextEditorActivity.EXTRA_EDIT_MODE, "GRAMMAR")
        ));
    }

    @Test
    public void manualPasteStillUsesPrivateFullScreenEditorWithThreeModes() {
        try (var controller = Robolectric.buildActivity(TextEditorActivity.class).setup()) {
            var window = controller.get().getWindow();
            assertFalse(window.isFloating());
            assertTrue((window.getAttributes().flags & WindowManager.LayoutParams.FLAG_SECURE) != 0);
            View decor = window.getDecorView();
            View input = decor.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            assertTrue(input instanceof EditText);
            assertFalse(input.isSaveEnabled());
            assertEquals("", ((EditText) input).getText().toString());
            assertNotNull(decor.findViewWithTag(TextEditorActivity.TAG_PASTE));
            assertNotNull(decor.findViewWithTag(TextEditorActivity.TAG_MODE_GRAMMAR));
            assertNotNull(decor.findViewWithTag(TextEditorActivity.TAG_MODE_FORMAL));
            assertNotNull(decor.findViewWithTag(TextEditorActivity.TAG_MODE_TRANSLATE));
            assertNotNull(decor.findViewWithTag(TextEditorActivity.TAG_SUBMIT));
        }
    }

    @Test
    public void bubbleFallbackPopupUsesCompactFloatingEditableDialogWithPreselectedMode()
            throws Exception {
        Context ctx = RuntimeEnvironment.getApplication();
        SmartTextPrefs.save(ctx, "https://api.example.org/v1", "sample", "", false);
        Intent intent = new Intent(ctx, TextEditorActivity.class)
                .putExtra(TextEditorActivity.EXTRA_EDIT_MODE, "TRANSLATE");

        try (var controller = Robolectric.buildActivity(TextEditorActivity.class, intent).setup()) {
            var window = controller.get().getWindow();
            assertTrue(window.isFloating());
            assertTrue((window.getAttributes().flags & WindowManager.LayoutParams.FLAG_SECURE) != 0);
            assertTrue(
                    (window.getAttributes().softInputMode
                            & WindowManager.LayoutParams.SOFT_INPUT_STATE_HIDDEN) != 0
            );
            View decor = window.getDecorView();
            View source = decor.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            assertTrue(source instanceof EditText);
            assertTrue(source.onCheckIsTextEditor());
            assertFalse(source.isSaveEnabled());
            assertEquals("", ((EditText) source).getText().toString());
            View translateBtn = decor.findViewWithTag(TextEditorActivity.TAG_MODE_TRANSLATE);
            assertNotNull(translateBtn);
            assertTrue(translateBtn.isSelected());
            assertNotNull(decor.findViewWithTag(TextEditorActivity.TAG_PASTE));
            assertNotNull(decor.findViewWithTag(TextEditorActivity.TAG_SUBMIT));
            assertNotNull(decor.findViewWithTag(TextEditorActivity.TAG_CLOSE));
        }
    }
}
