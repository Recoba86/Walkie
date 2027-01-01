package app.walkie.android;

import android.app.Activity;
import android.app.Dialog;
import android.content.Context;
import android.os.Looper;
import android.view.View;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.TextView;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.BooleanSupplier;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.annotation.Config;
import org.robolectric.shadows.ShadowDialog;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNotSame;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;
import static org.junit.Assume.assumeTrue;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class SmartTextSettingsDialogTest {

    private static final String DEMO_URL = "https://example.invalid/v1";
    private static final String NORMALIZED_DEMO_URL = "https://example.invalid/v1/chat/completions";

    private Context app;

    @Before
    public void setUp() {
        app = RuntimeEnvironment.getApplication();
        resetOverrides();
        SmartTextPrefs.clear(app);
    }

    @After
    public void tearDown() {
        resetOverrides();
        SmartTextPrefs.clear(app);
    }

    private static void resetOverrides() {
        SmartTextSettings.testRunnerOverride = null;
        SmartTextSettings.saveWorkerOverride = null;
        SmartTextSettings.testWorkerOverride = null;
        SmartTextSettings.dialogShowerOverride = null;
    }

    private static void awaitCondition(BooleanSupplier condition) throws InterruptedException {
        long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5);
        while (!condition.getAsBoolean() && System.nanoTime() < deadline) {
            Shadows.shadowOf(Looper.getMainLooper()).idle();
            Thread.sleep(10L);
        }
        Shadows.shadowOf(Looper.getMainLooper()).idle();
    }

    private static View openApiConfigButtonInSettings(Activity activity) {
        View content = activity.findViewById(android.R.id.content);
        assertNull(content.findViewWithTag("api-config"));
        View openSettings = content.findViewWithTag("open-settings");
        assertNotNull(openSettings);
        assertTrue(openSettings.isClickable());
        openSettings.performClick();
        assertNotNull(content.findViewWithTag("settings-back"));
        View openApi = content.findViewWithTag("api-config");
        assertNotNull(openApi);
        return openApi;
    }

    @Test
    public void rapidRepeatedOpenFromFirstRunDoesNotStackDialogs() {
        assumeTrue(BuildConfig.HAS_API);
        WalkiePrefs.setOnboardingDone(app, false);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            View openApi = openApiConfigButtonInSettings(activity);

            openApi.performClick();
            openApi.performClick();
            openApi.performClick();
            SmartTextSettings.openApiDialog(activity, null, content, null);

            assertEquals(1, ShadowDialog.getShownDialogs().size());
            Dialog first = ShadowDialog.getLatestDialog();
            assertNotNull(first);
            assertTrue(first.isShowing());
            assertTrue(SmartTextSettings.hasActiveDialogForTest(activity));
            assertEquals(1, SmartTextSettings.activeLifecycleCallbackCountForTest());

            first.dismiss();
            assertFalse(SmartTextSettings.hasActiveDialogForTest(activity));
            assertEquals(0, SmartTextSettings.activeLifecycleCallbackCountForTest());

            View openApiAgain = content.findViewWithTag("api-config");
            assertNotNull(openApiAgain);
            openApiAgain.performClick();
            assertEquals(2, ShadowDialog.getShownDialogs().size());
            Dialog second = ShadowDialog.getLatestDialog();
            assertNotNull(second);
            assertNotSame(first, second);
            assertTrue(second.isShowing());
            assertEquals(1, SmartTextSettings.activeLifecycleCallbackCountForTest());
            second.dismiss();
            assertEquals(0, SmartTextSettings.activeLifecycleCallbackCountForTest());
        }
    }

    @Test
    public void showFailureCleansUpLifecycleCallbacksAnchorAndActiveGuard() {
        assumeTrue(BuildConfig.HAS_API);
        WalkiePrefs.setOnboardingDone(app, false);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            AtomicInteger listenersAdded = new AtomicInteger(0);
            AtomicInteger listenersRemoved = new AtomicInteger(0);
            View spyAnchor = new View(activity) {
                @Override
                public void addOnAttachStateChangeListener(OnAttachStateChangeListener listener) {
                    listenersAdded.incrementAndGet();
                    super.addOnAttachStateChangeListener(listener);
                }

                @Override
                public void removeOnAttachStateChangeListener(OnAttachStateChangeListener listener) {
                    listenersRemoved.incrementAndGet();
                    super.removeOnAttachStateChangeListener(listener);
                }
            };

            SmartTextSettings.dialogShowerOverride = dialog -> {
                throw new WindowManager.BadTokenException("simulated bad token");
            };

            SmartTextSettings.openApiDialog(activity, null, spyAnchor, null);

            assertEquals(0, SmartTextSettings.activeLifecycleCallbackCountForTest());
            assertFalse(SmartTextSettings.hasActiveDialogForTest(activity));
            assertEquals(1, listenersAdded.get());
            assertEquals(1, listenersRemoved.get());
            assertTrue(ShadowDialog.getShownDialogs().isEmpty());

            SmartTextSettings.dialogShowerOverride = null;
            SmartTextSettings.openApiDialog(activity, null, spyAnchor, null);

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            assertTrue(dialog.isShowing());
            assertEquals(1, SmartTextSettings.activeLifecycleCallbackCountForTest());
            assertTrue(SmartTextSettings.hasActiveDialogForTest(activity));

            dialog.dismiss();
            assertEquals(0, SmartTextSettings.activeLifecycleCallbackCountForTest());
            assertFalse(SmartTextSettings.hasActiveDialogForTest(activity));
            assertEquals(2, listenersAdded.get());
            assertEquals(2, listenersRemoved.get());
        }
    }

    @Test
    public void dismissCancelsTestFutureAndIgnoresQueuedStaleUiCallbacks() throws Exception {
        assumeTrue(BuildConfig.HAS_API);
        WalkiePrefs.setOnboardingDone(app, true);

        // Part 1: Dismiss interrupts an in-flight connection test Future.
        CountDownLatch started = new CountDownLatch(1);
        CountDownLatch finished = new CountDownLatch(1);
        AtomicBoolean interrupted = new AtomicBoolean(false);
        SmartTextSettings.testRunnerOverride = (context, url, model, newKey) -> {
            started.countDown();
            try {
                new CountDownLatch(1).await();
                return true;
            } catch (InterruptedException e) {
                interrupted.set(true);
                Thread.currentThread().interrupt();
                return false;
            } finally {
                finished.countDown();
            }
        };

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View open = openApiConfigButtonInSettings(activity);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            View decor = dialog.getWindow().getDecorView();
            ((EditText) decor.findViewWithTag("api-url")).setText(DEMO_URL);
            ((EditText) decor.findViewWithTag("api-model")).setText("demo-model");
            View testBtn = decor.findViewWithTag("api-test");
            View saveBtn = decor.findViewWithTag("api-save");
            View clearBtn = decor.findViewWithTag("api-clear");
            assertNotNull(testBtn);

            testBtn.performClick();
            assertTrue(started.await(2, TimeUnit.SECONDS));
            assertTrue(saveBtn.isEnabled());
            assertTrue(clearBtn.isEnabled());

            dialog.dismiss();
            assertTrue(finished.await(2, TimeUnit.SECONDS));
            assertTrue(interrupted.get());
        }

        // Part 2: Already-posted UI callback never applies to dialog views after close.
        ExecutorService singleTestWorker = Executors.newSingleThreadExecutor();
        SmartTextSettings.testWorkerOverride = singleTestWorker;
        SmartTextSettings.testRunnerOverride = (context, url, model, newKey) -> true;

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View open = openApiConfigButtonInSettings(activity);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            View decor = dialog.getWindow().getDecorView();
            ((EditText) decor.findViewWithTag("api-url")).setText(DEMO_URL);
            ((EditText) decor.findViewWithTag("api-model")).setText("demo-model");
            TextView banner = decor.findViewWithTag("api-banner");
            View testBtn = decor.findViewWithTag("api-test");

            testBtn.performClick();
            // Drain the single test worker so MAIN.post(...) is guaranteed queued before dismiss.
            singleTestWorker.submit(() -> {
            }).get(2, TimeUnit.SECONDS);
            String testingStatus = activity.getString(R.string.walkie_smart_status_testing);
            assertEquals(testingStatus, banner.getText().toString());

            dialog.dismiss();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(testingStatus, banner.getText().toString());
            assertNotEquals(activity.getString(R.string.walkie_smart_test_ok), banner.getText().toString());
        } finally {
            SmartTextSettings.testWorkerOverride = null;
            singleTestWorker.shutdownNow();
        }
    }

    @Test
    public void activityDestroyCancelsInFlightTestFutureAndUnregistersLifecycle() throws Exception {
        assumeTrue(BuildConfig.HAS_API);
        WalkiePrefs.setOnboardingDone(app, false);

        CountDownLatch started = new CountDownLatch(1);
        CountDownLatch finished = new CountDownLatch(1);
        AtomicBoolean interrupted = new AtomicBoolean(false);
        SmartTextSettings.testRunnerOverride = (context, url, model, newKey) -> {
            started.countDown();
            try {
                new CountDownLatch(1).await();
                return true;
            } catch (InterruptedException e) {
                interrupted.set(true);
                Thread.currentThread().interrupt();
                return false;
            } finally {
                finished.countDown();
            }
        };

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View open = openApiConfigButtonInSettings(activity);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            View decor = dialog.getWindow().getDecorView();
            ((EditText) decor.findViewWithTag("api-url")).setText(DEMO_URL);
            ((EditText) decor.findViewWithTag("api-model")).setText("demo-model");
            decor.findViewWithTag("api-test").performClick();

            assertTrue(started.await(2, TimeUnit.SECONDS));
            controller.stop().destroy();

            assertTrue(finished.await(2, TimeUnit.SECONDS));
            assertTrue(interrupted.get());
            assertFalse(dialog.isShowing());
            assertEquals(0, SmartTextSettings.activeLifecycleCallbackCountForTest());
        }
    }

    @Test
    public void saveAndClearPreemptBlockedConnectionTestWithoutStalling() throws Exception {
        assumeTrue(BuildConfig.HAS_API);
        WalkiePrefs.setOnboardingDone(app, true);

        CountDownLatch firstStarted = new CountDownLatch(1);
        CountDownLatch firstFinished = new CountDownLatch(1);
        AtomicBoolean firstInterrupted = new AtomicBoolean(false);
        SmartTextSettings.testRunnerOverride = (context, url, model, newKey) -> {
            firstStarted.countDown();
            try {
                new CountDownLatch(1).await();
                return true;
            } catch (InterruptedException e) {
                firstInterrupted.set(true);
                Thread.currentThread().interrupt();
                return false;
            } finally {
                firstFinished.countDown();
            }
        };

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View open = openApiConfigButtonInSettings(activity);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            View decor = dialog.getWindow().getDecorView();
            ((EditText) decor.findViewWithTag("api-url")).setText(DEMO_URL);
            ((EditText) decor.findViewWithTag("api-model")).setText("demo-model");
            View testBtn = decor.findViewWithTag("api-test");
            View saveBtn = decor.findViewWithTag("api-save");

            testBtn.performClick();
            assertTrue(firstStarted.await(2, TimeUnit.SECONDS));
            assertTrue(saveBtn.isEnabled());

            saveBtn.performClick();
            awaitCondition(() -> !dialog.isShowing());

            assertTrue(firstFinished.await(2, TimeUnit.SECONDS));
            assertTrue(firstInterrupted.get());
            assertEquals(NORMALIZED_DEMO_URL, SmartTextPrefs.url(app));
            assertEquals("demo-model", SmartTextPrefs.model(app));

            CountDownLatch secondStarted = new CountDownLatch(1);
            CountDownLatch secondFinished = new CountDownLatch(1);
            AtomicBoolean secondInterrupted = new AtomicBoolean(false);
            SmartTextSettings.testRunnerOverride = (context, url, model, newKey) -> {
                secondStarted.countDown();
                try {
                    new CountDownLatch(1).await();
                    return true;
                } catch (InterruptedException e) {
                    secondInterrupted.set(true);
                    Thread.currentThread().interrupt();
                    return false;
                } finally {
                    secondFinished.countDown();
                }
            };

            View openAgain = activity.findViewById(android.R.id.content).findViewWithTag("api-config");
            assertNotNull(openAgain);
            openAgain.performClick();
            Dialog secondDialog = ShadowDialog.getLatestDialog();
            assertNotNull(secondDialog);
            View secondDecor = secondDialog.getWindow().getDecorView();
            View secondTestBtn = secondDecor.findViewWithTag("api-test");
            View secondClearBtn = secondDecor.findViewWithTag("api-clear");

            secondTestBtn.performClick();
            assertTrue(secondStarted.await(2, TimeUnit.SECONDS));
            assertTrue(secondClearBtn.isEnabled());

            secondClearBtn.performClick();
            awaitCondition(() -> SmartTextPrefs.url(app).isEmpty() && secondClearBtn.isEnabled());

            assertTrue(secondFinished.await(2, TimeUnit.SECONDS));
            assertTrue(secondInterrupted.get());
            assertTrue(secondDialog.isShowing());
            assertEquals("", SmartTextPrefs.url(app));
            assertEquals("", SmartTextPrefs.model(app));
            secondDialog.dismiss();
        }
    }

    @Test
    public void invalidModelAndKeyCharsAreDistinguishedFromNetworkErrors() throws Exception {
        assumeTrue(BuildConfig.HAS_API);
        WalkiePrefs.setOnboardingDone(app, true);
        AtomicInteger networkCalls = new AtomicInteger(0);
        SmartTextSettings.testRunnerOverride = (context, url, model, newKey) -> {
            networkCalls.incrementAndGet();
            return false;
        };

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View open = openApiConfigButtonInSettings(activity);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            View decor = dialog.getWindow().getDecorView();
            EditText url = decor.findViewWithTag("api-url");
            EditText model = decor.findViewWithTag("api-model");
            EditText key = decor.findViewWithTag("api-secret");
            TextView banner = decor.findViewWithTag("api-banner");
            View testBtn = decor.findViewWithTag("api-test");
            String networkFailText = activity.getString(R.string.walkie_smart_test_fail);

            url.setText(DEMO_URL);

            model.setText("مدل-تست");
            testBtn.performClick();
            assertEquals(0, networkCalls.get());
            assertEquals(View.VISIBLE, banner.getVisibility());
            assertNotEquals(networkFailText, banner.getText().toString());
            assertTrue(banner.getText().toString().contains("نام مدل"));

            model.setText("demo\nmodel");
            testBtn.performClick();
            assertEquals(0, networkCalls.get());
            assertNotEquals(networkFailText, banner.getText().toString());
            assertTrue(banner.getText().toString().contains("نام مدل"));

            model.setText("demo-model");
            key.setText("sk-bad key");
            testBtn.performClick();
            assertEquals(0, networkCalls.get());
            assertNotEquals(networkFailText, banner.getText().toString());
            assertTrue(banner.getText().toString().contains("کلید API"));

            key.setText("sk-bad\nkey");
            testBtn.performClick();
            assertEquals(0, networkCalls.get());
            assertNotEquals(networkFailText, banner.getText().toString());
            assertTrue(banner.getText().toString().contains("کلید API"));

            key.setText("کلید");
            testBtn.performClick();
            assertEquals(0, networkCalls.get());
            assertNotEquals(networkFailText, banner.getText().toString());
            assertTrue(banner.getText().toString().contains("کلید API"));

            key.setText("sk-valid-123");
            testBtn.performClick();
            awaitCondition(() -> networkFailText.equals(banner.getText().toString()));
            assertEquals(1, networkCalls.get());
            assertEquals(networkFailText, banner.getText().toString());

            dialog.dismiss();
        }
    }

    @Test
    public void onboardingClearKeepsDialogOpenCoherentlyWhenAnchorDetaches() throws Exception {
        assumeTrue(BuildConfig.HAS_API);
        SmartTextPrefs.save(app, DEMO_URL, "demo-model", "", false);
        WalkiePrefs.setOnboardingDone(app, false);

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View open = openApiConfigButtonInSettings(activity);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            assertTrue(dialog.isShowing());
            View decor = dialog.getWindow().getDecorView();
            EditText url = decor.findViewWithTag("api-url");
            EditText model = decor.findViewWithTag("api-model");
            View clearBtn = decor.findViewWithTag("api-clear");
            View saveBtn = decor.findViewWithTag("api-save");
            TextView banner = decor.findViewWithTag("api-banner");

            assertEquals(NORMALIZED_DEMO_URL, url.getText().toString());
            assertEquals("demo-model", model.getText().toString());

            clearBtn.performClick();
            awaitCondition(() -> SmartTextPrefs.url(app).isEmpty() && url.getText().toString().isEmpty());

            assertTrue(dialog.isShowing());
            assertTrue(SmartTextSettings.hasActiveDialogForTest(activity));
            assertEquals(1, SmartTextSettings.activeLifecycleCallbackCountForTest());
            assertEquals("", url.getText().toString());
            assertEquals("", model.getText().toString());
            assertTrue(saveBtn.isEnabled());
            assertTrue(clearBtn.isEnabled());
            assertEquals(View.VISIBLE, banner.getVisibility());

            // Saving fresh credentials in the same dialog still works cleanly after clear.
            url.setText(DEMO_URL);
            model.setText("fresh-model");
            saveBtn.performClick();
            awaitCondition(() -> !dialog.isShowing());

            assertEquals(NORMALIZED_DEMO_URL, SmartTextPrefs.url(app));
            assertEquals("fresh-model", SmartTextPrefs.model(app));
            assertEquals(0, SmartTextSettings.activeLifecycleCallbackCountForTest());
        }
    }

    @Test
    public void dialogWarningAndManualHelpNoteMatchFlavorAndExcludeSelectionToolbar() {
        assumeTrue(BuildConfig.HAS_API);
        WalkiePrefs.setOnboardingDone(app, false);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View open = openApiConfigButtonInSettings(activity);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            View decor = dialog.getWindow().getDecorView();
            TextView warning = decor.findViewWithTag("api-warning");
            TextView manualHelp = decor.findViewWithTag("api-manual-help");
            assertNotNull(warning);
            assertNotNull(manualHelp);

            assertEquals(View.VISIBLE, decor.findViewWithTag("api-privacy").getVisibility());
            assertEquals(View.GONE, warning.getVisibility());
            decor.findViewWithTag("api-privacy-detail").performClick();
            assertEquals(View.VISIBLE, warning.getVisibility());
            assertEquals(View.VISIBLE, manualHelp.getVisibility());
            String warningText = warning.getText().toString();
            String helpText = manualHelp.getText().toString();
            assertTrue(warningText.contains("ارسال برای ویرایش"));
            assertTrue(warningText.contains("اصلاح گرامر"));
            assertTrue(warningText.contains("رسمی‌تر"));
            assertTrue(warningText.contains("ترجمه"));
            assertTrue(warningText.contains("منوی حباب"));
            assertFalse(warningText.contains("منوی انتخاب متن"));
            assertFalse(warningText.contains("PROCESS_TEXT"));

            assertTrue(helpText.contains("ارسال برای ویرایش"));
            assertTrue(helpText.contains("اصلاح گرامر"));
            assertTrue(helpText.contains("رسمی‌تر"));
            assertTrue(helpText.contains("ترجمه"));
            assertTrue(helpText.contains("منوی حباب"));
            assertFalse(helpText.contains("منوی انتخاب متن"));
            assertFalse(helpText.contains("PROCESS_TEXT"));

            if (BuildConfig.HAS_DIRECT_INPUT) {
                assertTrue(warningText.contains("رضایت جداگانه"));
                assertTrue(warningText.contains("پس‌زمینه"));
                assertTrue(warningText.contains("راستی‌آزمایی"));
                assertTrue(helpText.contains("رضایت جداگانه"));
                assertTrue(helpText.contains("جایگزینی فوری"));
                assertTrue(helpText.contains("راستی‌آزمایی"));
            } else {
                assertTrue(warningText.contains("Accessibility ندارد"));
                assertTrue(warningText.contains("کلیپ‌بورد را خودکار نمی‌خواند"));
                assertTrue(helpText.contains("می‌چسبانید"));
                assertFalse(helpText.contains("جایگزینی فوری"));
            }

            dialog.dismiss();
        }
    }
}
