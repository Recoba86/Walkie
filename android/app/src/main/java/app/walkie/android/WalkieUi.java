package app.walkie.android;

import android.animation.ValueAnimator;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.animation.LinearInterpolator;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

/**
 * Stock-Android visual design system and custom views for Walkie's offline-first
 * Persian RTL experience (Walkie Signal light surfaces, Studio Teal #0B7C72 / #0E9488 accent, bundled Vazirmatn).
 */
final class WalkieUi {

    private WalkieUi() {
    }

    static final class Fonts {
        private static volatile Fonts cached;

        final Typeface regular;
        final Typeface medium;
        final Typeface bold;

        private Fonts(Typeface regular, Typeface medium, Typeface bold) {
            this.regular = regular;
            this.medium = medium;
            this.bold = bold;
        }

        static Fonts load(Context context) {
            Fonts existing = cached;
            if (existing != null) {
                return existing;
            }
            Context appCtx = context.getApplicationContext();
            Context resCtx = appCtx != null ? appCtx : context;
            Typeface base;
            try {
                base = resCtx.getResources().getFont(R.font.vazirmatn);
            } catch (RuntimeException ignored) {
                base = Typeface.SANS_SERIF;
            }
            if (base == null) {
                base = Typeface.SANS_SERIF;
            }
            Typeface medium = Typeface.create(base, 500, false);
            Typeface bold = Typeface.create(base, 700, false);
            Fonts loaded = new Fonts(base, medium, bold);
            cached = loaded;
            return loaded;
        }
    }

    static int dp(Context context, float value) {
        return Math.round(TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_DIP,
                value,
                context.getResources().getDisplayMetrics()
        ));
    }

    static float dpF(Context context, float value) {
        return TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_DIP,
                value,
                context.getResources().getDisplayMetrics()
        );
    }

    static int color(Context context, int resId) {
        return context.getColor(resId);
    }

    static GradientDrawable roundedBg(int fillColor, int strokeColor, int strokeWidthPx, float radiusPx) {
        GradientDrawable gd = new GradientDrawable();
        gd.setShape(GradientDrawable.RECTANGLE);
        gd.setColor(fillColor);
        gd.setCornerRadius(radiusPx);
        if (strokeWidthPx > 0 && strokeColor != Color.TRANSPARENT) {
            gd.setStroke(strokeWidthPx, strokeColor);
        }
        return gd;
    }

    static Drawable rippleBg(int fillColor, int rippleColor, int strokeColor, int strokeWidthPx, float radiusPx) {
        GradientDrawable content = roundedBg(fillColor, strokeColor, strokeWidthPx, radiusPx);
        GradientDrawable mask = roundedBg(Color.WHITE, Color.TRANSPARENT, 0, radiusPx);
        return new RippleDrawable(ColorStateList.valueOf(rippleColor), content, mask);
    }

    static LinearLayout.LayoutParams lpMatchWrap() {
        return new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        );
    }

    static LinearLayout.LayoutParams lpWrap() {
        return new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        );
    }

    static LinearLayout.LayoutParams lpWeight(float weight) {
        return new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, weight);
    }

    static void setMargins(View view, Context context, float startDp, float topDp, float endDp, float bottomDp) {
        ViewGroup.LayoutParams raw = view.getLayoutParams();
        if (!(raw instanceof ViewGroup.MarginLayoutParams)) {
            return;
        }
        ViewGroup.MarginLayoutParams lp = (ViewGroup.MarginLayoutParams) raw;
        lp.topMargin = dp(context, topDp);
        lp.bottomMargin = dp(context, bottomDp);
        lp.setMarginStart(dp(context, startDp));
        lp.setMarginEnd(dp(context, endDp));
        view.setLayoutParams(lp);
    }

    static void setPadding(View view, Context context, float startDp, float topDp, float endDp, float bottomDp) {
        view.setPaddingRelative(
                dp(context, startDp),
                dp(context, topDp),
                dp(context, endDp),
                dp(context, bottomDp)
        );
    }

    static TextView text(Context context, CharSequence value, float sizeSp, int textColor, Typeface typeface) {
        TextView tv = new TextView(context);
        tv.setText(value);
        tv.setTextSize(TypedValue.COMPLEX_UNIT_SP, sizeSp);
        tv.setTextColor(textColor);
        tv.setTypeface(typeface);
        tv.setTextDirection(View.TEXT_DIRECTION_RTL);
        tv.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        tv.setGravity(Gravity.START);
        tv.setLineSpacing(dpF(context, 3f), 1.12f);
        tv.setIncludeFontPadding(false);
        return tv;
    }

    static TextView pill(Context context, Fonts fonts, CharSequence label,
                         int bgColor, int textColor, int borderColor) {
        TextView tv = new TextView(context);
        tv.setText(label);
        tv.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f);
        tv.setTextColor(textColor);
        tv.setTypeface(fonts.medium);
        tv.setTextDirection(View.TEXT_DIRECTION_RTL);
        tv.setGravity(Gravity.CENTER);
        tv.setIncludeFontPadding(false);
        tv.setSingleLine(true);
        int strokePx = borderColor == Color.TRANSPARENT ? 0 : Math.max(1, dp(context, 1f));
        tv.setBackground(roundedBg(bgColor, borderColor, strokePx, dpF(context, 999f)));
        setPadding(tv, context, 9f, 4f, 9f, 4f);
        return tv;
    }

    static LinearLayout card(Context context, int fillColor, int strokeColor,
                             float strokeDp, float radiusDp, float padHDp, float padVDp) {
        LinearLayout box = new LinearLayout(context);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        box.setBackground(roundedBg(fillColor, strokeColor, dp(context, strokeDp), dpF(context, radiusDp)));
        setPadding(box, context, padHDp, padVDp, padHDp, padVDp);
        box.setElevation(dpF(context, 1f));
        return box;
    }

    static LinearLayout clickableCard(Context context, int fillColor, int rippleColor,
                                      int strokeColor, float strokeDp, float radiusDp,
                                      float padHDp, float padVDp) {
        LinearLayout box = new LinearLayout(context);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        box.setClickable(true);
        box.setFocusable(true);
        box.setBackground(rippleBg(fillColor, rippleColor, strokeColor, dp(context, strokeDp), dpF(context, radiusDp)));
        setPadding(box, context, padHDp, padVDp, padHDp, padVDp);
        box.setElevation(dpF(context, 1.5f));
        return box;
    }

    static FrameLayout iconWell(Context context, int drawableRes, int iconTint,
                                int bgColor, float wellDp, float iconDp) {
        FrameLayout well = new FrameLayout(context);
        int sizePx = dp(context, wellDp);
        well.setLayoutParams(new LinearLayout.LayoutParams(sizePx, sizePx));
        well.setBackground(roundedBg(bgColor, Color.TRANSPARENT, 0, dpF(context, wellDp * 0.32f)));

        ImageView iv = new ImageView(context);
        int iconPx = dp(context, iconDp);
        FrameLayout.LayoutParams iconLp = new FrameLayout.LayoutParams(iconPx, iconPx, Gravity.CENTER);
        iv.setLayoutParams(iconLp);
        iv.setImageResource(drawableRes);
        if (iconTint != Color.TRANSPARENT) {
            iv.setColorFilter(iconTint);
        }
        iv.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        well.addView(iv);
        return well;
    }

    static LinearLayout primaryButton(Context context, Fonts fonts, CharSequence label, int iconRes) {
        return actionButton(
                context,
                fonts,
                label,
                iconRes,
                color(context, R.color.walkie_teal_dark),
                color(context, R.color.walkie_ripple_light),
                Color.TRANSPARENT,
                0f,
                Color.WHITE,
                48f,
                14f
        );
    }

    static LinearLayout secondaryButton(Context context, Fonts fonts, CharSequence label, int iconRes) {
        return actionButton(
                context,
                fonts,
                label,
                iconRes,
                color(context, R.color.walkie_surface),
                color(context, R.color.walkie_ripple_neutral),
                color(context, R.color.walkie_border_strong),
                1.2f,
                color(context, R.color.walkie_ink),
                48f,
                14f
        );
    }

    static LinearLayout dangerButton(Context context, Fonts fonts, CharSequence label, int iconRes) {
        return actionButton(
                context,
                fonts,
                label,
                iconRes,
                color(context, R.color.walkie_rose_bg),
                color(context, R.color.walkie_ripple_neutral),
                color(context, R.color.walkie_rose_border),
                1.2f,
                color(context, R.color.walkie_rose),
                48f,
                14f
        );
    }

    static LinearLayout tonalTealButton(Context context, Fonts fonts, CharSequence label, int iconRes) {
        return actionButton(
                context,
                fonts,
                label,
                iconRes,
                color(context, R.color.walkie_teal_soft),
                color(context, R.color.walkie_ripple_teal),
                color(context, R.color.walkie_teal_border),
                1f,
                color(context, R.color.walkie_teal_dark),
                48f,
                12f
        );
    }

    private static LinearLayout actionButton(Context context, Fonts fonts, CharSequence label, int iconRes,
                                             int bgColor, int rippleColor, int strokeColor, float strokeDp,
                                             int fgColor, float minHeightDp, float radiusDp) {
        LinearLayout btn = new LinearLayout(context);
        btn.setOrientation(LinearLayout.HORIZONTAL);
        btn.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        btn.setGravity(Gravity.CENTER);
        btn.setClickable(true);
        btn.setFocusable(true);
        btn.setMinimumHeight(dp(context, minHeightDp));
        btn.setBackground(rippleBg(bgColor, rippleColor, strokeColor, dp(context, strokeDp), dpF(context, radiusDp)));
        setPadding(btn, context, 16f, 11f, 16f, 11f);

        if (iconRes != 0) {
            ImageView iv = new ImageView(context);
            int iconPx = dp(context, 18f);
            LinearLayout.LayoutParams iconLp = new LinearLayout.LayoutParams(iconPx, iconPx);
            iconLp.setMarginEnd(dp(context, 8f));
            iv.setLayoutParams(iconLp);
            iv.setImageResource(iconRes);
            iv.setColorFilter(fgColor);
            iv.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            btn.addView(iv);
        }

        TextView tv = new TextView(context);
        tv.setText(label);
        tv.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f);
        tv.setTextColor(fgColor);
        tv.setTypeface(fonts.bold);
        tv.setTextDirection(View.TEXT_DIRECTION_RTL);
        tv.setGravity(Gravity.CENTER);
        tv.setIncludeFontPadding(false);
        btn.addView(tv);
        return btn;
    }

    static TextView textLinkButton(Context context, Fonts fonts, CharSequence label, int textColor) {
        TextView tv = new TextView(context);
        tv.setText(label);
        tv.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f);
        tv.setTextColor(textColor);
        tv.setTypeface(fonts.medium);
        tv.setTextDirection(View.TEXT_DIRECTION_RTL);
        tv.setGravity(Gravity.CENTER);
        tv.setMinimumHeight(dp(context, 48f));
        tv.setClickable(true);
        tv.setFocusable(true);
        tv.setIncludeFontPadding(false);
        tv.setBackground(rippleBg(
                Color.TRANSPARENT,
                color(context, R.color.walkie_ripple_teal),
                Color.TRANSPARENT,
                0,
                dpF(context, 10f)
        ));
        setPadding(tv, context, 12f, 8f, 12f, 8f);
        return tv;
    }

    static View divider(Context context) {
        View line = new View(context);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                Math.max(1, dp(context, 1f))
        );
        line.setLayoutParams(lp);
        line.setBackgroundColor(color(context, R.color.walkie_divider));
        return line;
    }

    static FrameLayout selectionRadio(Context context, boolean selected) {
        FrameLayout ring = new FrameLayout(context);
        int sizePx = dp(context, 22f);
        ring.setLayoutParams(new LinearLayout.LayoutParams(sizePx, sizePx));
        if (selected) {
            ring.setBackground(roundedBg(
                    color(context, R.color.walkie_teal),
                    Color.TRANSPARENT,
                    0,
                    dpF(context, 999f)
            ));
            ImageView check = new ImageView(context);
            int iconPx = dp(context, 13f);
            check.setLayoutParams(new FrameLayout.LayoutParams(iconPx, iconPx, Gravity.CENTER));
            check.setImageResource(R.drawable.ic_walkie_check);
            check.setColorFilter(Color.WHITE);
            check.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            ring.addView(check);
        } else {
            ring.setBackground(roundedBg(
                    Color.TRANSPARENT,
                    color(context, R.color.walkie_border_strong),
                    dp(context, 1.8f),
                    dpF(context, 999f)
            ));
        }
        return ring;
    }

    static RtlWrapLayout previewFlowRow(Context context, Fonts fonts, String[] steps, boolean highlighted) {
        RtlWrapLayout wrap = new RtlWrapLayout(context, dp(context, 5f), dp(context, 5f));
        int chipBg = highlighted
                ? color(context, R.color.walkie_surface)
                : color(context, R.color.walkie_surface_warm);
        int chipBorder = highlighted
                ? color(context, R.color.walkie_teal_border)
                : color(context, R.color.walkie_border);
        int chipText = highlighted
                ? color(context, R.color.walkie_teal_dark)
                : color(context, R.color.walkie_ink_secondary);
        int arrowColor = highlighted
                ? color(context, R.color.walkie_teal)
                : color(context, R.color.walkie_ink_muted);

        for (int i = 0; i < steps.length; i++) {
            TextView stepChip = new TextView(context);
            stepChip.setText(steps[i]);
            stepChip.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f);
            stepChip.setTextColor(chipText);
            stepChip.setTypeface(fonts.medium);
            stepChip.setTextDirection(View.TEXT_DIRECTION_RTL);
            stepChip.setIncludeFontPadding(false);
            stepChip.setBackground(roundedBg(chipBg, chipBorder, Math.max(1, dp(context, 1f)), dpF(context, 8f)));
            setPadding(stepChip, context, 8f, 4f, 8f, 4f);
            wrap.addView(stepChip);

            if (i < steps.length - 1) {
                TextView arrow = new TextView(context);
                arrow.setText("←");
                arrow.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f);
                arrow.setTextColor(arrowColor);
                arrow.setTypeface(fonts.bold);
                arrow.setIncludeFontPadding(false);
                setPadding(arrow, context, 1f, 3f, 1f, 3f);
                arrow.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
                wrap.addView(arrow);
            }
        }
        return wrap;
    }

    /**
     * Compact RTL-first wrapping container so chips and flow previews never clip on 360dp
     * screens or elevated system font scales.
     */
    static final class RtlWrapLayout extends ViewGroup {
        private final int hGap;
        private final int vGap;

        RtlWrapLayout(Context context, int hGapPx, int vGapPx) {
            super(context);
            this.hGap = hGapPx;
            this.vGap = vGapPx;
            setLayoutDirection(LAYOUT_DIRECTION_RTL);
        }

        @Override
        protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
            boolean unspecifiedWidth = MeasureSpec.getMode(widthMeasureSpec) == MeasureSpec.UNSPECIFIED;
            int maxWidth = unspecifiedWidth
                    ? Integer.MAX_VALUE
                    : MeasureSpec.getSize(widthMeasureSpec) - getPaddingLeft() - getPaddingRight();

            int childSpecW = unspecifiedWidth
                    ? MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED)
                    : MeasureSpec.makeMeasureSpec(Math.max(0, maxWidth), MeasureSpec.AT_MOST);
            int childSpecH = MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED);

            int lineWidth = 0;
            int lineHeight = 0;
            int totalHeight = 0;
            int usedMaxWidth = 0;

            int count = getChildCount();
            for (int i = 0; i < count; i++) {
                View child = getChildAt(i);
                if (child.getVisibility() == GONE) {
                    continue;
                }
                child.measure(childSpecW, childSpecH);
                int cw = child.getMeasuredWidth();
                int ch = child.getMeasuredHeight();

                int nextWidth = (lineWidth == 0) ? cw : lineWidth + hGap + cw;
                if (lineWidth > 0 && nextWidth > maxWidth) {
                    totalHeight += lineHeight + vGap;
                    usedMaxWidth = Math.max(usedMaxWidth, lineWidth);
                    lineWidth = cw;
                    lineHeight = ch;
                } else {
                    lineWidth = nextWidth;
                    lineHeight = Math.max(lineHeight, ch);
                }
            }
            if (lineHeight > 0) {
                totalHeight += lineHeight;
                usedMaxWidth = Math.max(usedMaxWidth, lineWidth);
            }

            int desiredW = usedMaxWidth + getPaddingLeft() + getPaddingRight();
            int desiredH = totalHeight + getPaddingTop() + getPaddingBottom();
            setMeasuredDimension(
                    resolveSize(desiredW, widthMeasureSpec),
                    resolveSize(desiredH, heightMeasureSpec)
            );
        }

        @Override
        protected void onLayout(boolean changed, int l, int t, int r, int b) {
            int contentRight = (r - l) - getPaddingRight();
            int contentLeft = getPaddingLeft();
            int maxWidth = Math.max(0, contentRight - contentLeft);

            int y = getPaddingTop();
            int count = getChildCount();
            int lineStart = 0;

            while (lineStart < count) {
                int lineWidth = 0;
                int lineHeight = 0;
                int lineEnd = lineStart;

                while (lineEnd < count) {
                    View child = getChildAt(lineEnd);
                    if (child.getVisibility() == GONE) {
                        lineEnd++;
                        continue;
                    }
                    int cw = child.getMeasuredWidth();
                    int ch = child.getMeasuredHeight();
                    int nextWidth = (lineWidth == 0) ? cw : lineWidth + hGap + cw;
                    if (lineWidth > 0 && nextWidth > maxWidth) {
                        break;
                    }
                    lineWidth = nextWidth;
                    lineHeight = Math.max(lineHeight, ch);
                    lineEnd++;
                }

                int cursorRight = contentRight;
                for (int i = lineStart; i < lineEnd; i++) {
                    View child = getChildAt(i);
                    if (child.getVisibility() == GONE) {
                        continue;
                    }
                    int cw = child.getMeasuredWidth();
                    int ch = child.getMeasuredHeight();
                    int childTop = y + (lineHeight - ch) / 2;
                    child.layout(cursorRight - cw, childTop, cursorRight, childTop + ch);
                    cursorRight -= (cw + hGap);
                }

                y += lineHeight + vGap;
                lineStart = lineEnd;
            }
        }
    }

    /**
     * Distinctive Walkie acoustic waveform + microphone illustration.
     * Adapts smoothly between onboarding hero and compact live-status strip.
     */
    static final class HeroWaveformView extends View {
        private static final float[] BAR_WEIGHTS = {0.26f, 0.48f, 0.86f, 0.58f, 0.34f};
        private static final float TWO_PI = (float) (Math.PI * 2.0);
        private static final int EMERALD_DEEP = 0xFF0A5E33;

        private final boolean compact;
        private boolean active;
        private boolean animationAllowed = true;
        private float phase = 0f;
        private ValueAnimator animator;

        private final Paint ringPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint barPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint medallionPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF barRect = new RectF();
        private final Drawable micDrawable;

        // Cached colors and density-scaled dimensions to keep onDraw allocation- and lookup-free.
        private final int colorEmerald;
        private final int colorTeal;
        private final int colorTealDark;

        private final int desiredHeightPx;
        private final float medRadiusPx;
        private final float outerRingOffsetPx;
        private final float outerRingPulsePx;
        private final float innerRingOffsetPx;
        private final float innerRingPulsePx;
        private final float barWidthPx;
        private final float barRadiusPx;
        private final float barStepPx;
        private final float startOffsetPx;
        private final float minBarEdgePx;
        private final float minBarHeightPx;
        private final int micHalfPx;

        private final int[] barColors = new int[BAR_WEIGHTS.length];
        private int outerRingColor;
        private int innerRingColor;
        private float centerX;
        private float centerY;
        private float maxBarHeightPx;
        private int visibleBarCount;
        private LinearGradient cachedMedallionShader;

        HeroWaveformView(Context context, boolean compact) {
            super(context);
            this.compact = compact;
            Drawable rawMic = context.getDrawable(R.drawable.ic_walkie_mic);
            this.micDrawable = rawMic != null ? rawMic.mutate() : null;

            this.colorEmerald = color(context, R.color.walkie_emerald);
            this.colorTeal = color(context, R.color.walkie_teal);
            this.colorTealDark = color(context, R.color.walkie_teal_dark);

            this.desiredHeightPx = dp(context, compact ? 70f : 80f);
            this.medRadiusPx = dpF(context, compact ? 19f : 21f);
            this.outerRingOffsetPx = dpF(context, compact ? 9.5f : 11.5f);
            this.outerRingPulsePx = dpF(context, 1.8f);
            this.innerRingOffsetPx = dpF(context, compact ? 4.8f : 6f);
            this.innerRingPulsePx = dpF(context, 1.0f);
            this.barWidthPx = dpF(context, compact ? 3.8f : 4f);
            this.barRadiusPx = barWidthPx * 0.5f;
            this.barStepPx = barWidthPx + dpF(context, compact ? 6f : 7f);
            this.startOffsetPx = medRadiusPx + dpF(context, compact ? 12f : 14f);
            this.minBarEdgePx = dpF(context, 14f);
            this.minBarHeightPx = dpF(context, 10f);
            this.micHalfPx = dp(context, compact ? 19f : 21f) / 2;

            ringPaint.setStyle(Paint.Style.FILL);
            updatePalette();
            setContentDescription(context.getString(R.string.walkie_ui_cd_hero));
        }

        float getPhase() {
            return phase;
        }

        void setPhase(float phase) {
            float normalized = phase % TWO_PI;
            if (normalized < 0f) {
                normalized += TWO_PI;
            }
            if (this.phase != normalized) {
                this.phase = normalized;
                invalidate();
            }
        }

        void setActive(boolean active) {
            if (this.active != active) {
                this.active = active;
                updatePalette();
                updateMedallionShader();
                if (animator != null && animator.isRunning()) {
                    stopAnimator();
                    updateAnimatorState();
                }
                invalidate();
            }
        }

        void setAnimating(boolean animate) {
            animationAllowed = animate;
            updateAnimatorState();
        }

        private void updatePalette() {
            int accent = active ? colorEmerald : colorTeal;
            outerRingColor = withAlpha(accent, active ? 30 : 20);
            innerRingColor = withAlpha(accent, active ? 52 : 34);
            for (int i = 0; i < BAR_WEIGHTS.length; i++) {
                barColors[i] = withAlpha(accent, Math.max(65, 215 - i * 32));
            }
        }

        private void updateMedallionShader() {
            if (getWidth() <= 0 || getHeight() <= 0) {
                cachedMedallionShader = null;
                medallionPaint.setShader(null);
                return;
            }
            int accent = active ? colorEmerald : colorTeal;
            int accentDeep = active ? EMERALD_DEEP : colorTealDark;
            cachedMedallionShader = new LinearGradient(
                    centerX, centerY - medRadiusPx,
                    centerX, centerY + medRadiusPx,
                    accent,
                    accentDeep,
                    Shader.TileMode.CLAMP
            );
            medallionPaint.setShader(cachedMedallionShader);
        }

        private void updateAnimatorState() {
            boolean shouldRun = animationAllowed
                    && isAttachedToWindow()
                    && getWindowVisibility() == VISIBLE
                    && isShown()
                    && ValueAnimator.areAnimatorsEnabled();
            if (!shouldRun) {
                stopAnimator();
                return;
            }
            if (animator != null && animator.isRunning()) {
                return;
            }
            float startPhase = phase;
            animator = ValueAnimator.ofFloat(startPhase, startPhase + TWO_PI);
            animator.setDuration(active ? 1900L : 3200L);
            animator.setRepeatCount(ValueAnimator.INFINITE);
            animator.setInterpolator(new LinearInterpolator());
            animator.addUpdateListener(a -> {
                float v = (float) a.getAnimatedValue();
                phase = v >= TWO_PI ? (v % TWO_PI) : v;
                invalidate();
            });
            animator.start();
        }

        private void stopAnimator() {
            if (animator != null) {
                animator.cancel();
                animator = null;
            }
        }

        @Override
        protected void onAttachedToWindow() {
            super.onAttachedToWindow();
            updateAnimatorState();
        }

        @Override
        protected void onDetachedFromWindow() {
            stopAnimator();
            super.onDetachedFromWindow();
        }

        @Override
        protected void onVisibilityChanged(View changedView, int visibility) {
            super.onVisibilityChanged(changedView, visibility);
            updateAnimatorState();
        }

        @Override
        protected void onWindowVisibilityChanged(int visibility) {
            super.onWindowVisibilityChanged(visibility);
            updateAnimatorState();
        }

        @Override
        protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
            int width = MeasureSpec.getSize(widthMeasureSpec);
            setMeasuredDimension(width, resolveSize(desiredHeightPx, heightMeasureSpec));
        }

        @Override
        protected void onSizeChanged(int w, int h, int oldw, int oldh) {
            super.onSizeChanged(w, h, oldw, oldh);
            if (w <= 0 || h <= 0) {
                visibleBarCount = 0;
                cachedMedallionShader = null;
                medallionPaint.setShader(null);
                return;
            }
            centerX = w * 0.5f;
            centerY = h * 0.5f;
            maxBarHeightPx = h * (compact ? 0.52f : 0.56f);

            int count = 0;
            for (int i = 0; i < BAR_WEIGHTS.length; i++) {
                float dist = startOffsetPx + i * barStepPx;
                if (centerX - dist - barWidthPx < minBarEdgePx) {
                    break;
                }
                count++;
            }
            visibleBarCount = count;

            if (micDrawable != null) {
                int cxInt = Math.round(centerX);
                int cyInt = Math.round(centerY);
                micDrawable.setBounds(
                        cxInt - micHalfPx,
                        cyInt - micHalfPx,
                        cxInt + micHalfPx,
                        cyInt + micHalfPx
                );
            }
            updateMedallionShader();
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            if (getWidth() <= 0 || getHeight() <= 0) {
                return;
            }


            float pulse = (float) Math.sin(phase);

            // Soft acoustic aura rings
            ringPaint.setColor(outerRingColor);
            canvas.drawCircle(centerX, centerY, medRadiusPx + outerRingOffsetPx + pulse * outerRingPulsePx, ringPaint);
            ringPaint.setColor(innerRingColor);
            canvas.drawCircle(centerX, centerY, medRadiusPx + innerRingOffsetPx + pulse * innerRingPulsePx, ringPaint);

            // Symmetrical Walkie acoustic waveform bars
            float waveScale = active ? 0.14f : 0.08f;
            for (int i = 0; i < visibleBarCount; i++) {
                float dist = startOffsetPx + i * barStepPx;
                float wave = (float) Math.sin(phase + i * 0.85f);
                float amp = BAR_WEIGHTS[i] + wave * waveScale;
                float bh = Math.max(minBarHeightPx, maxBarHeightPx * Math.min(1f, Math.max(0.22f, amp)));
                float halfBh = bh * 0.5f;
                barPaint.setColor(barColors[i]);

                // Left side bar
                float lx = centerX - dist - barWidthPx;
                barRect.set(lx, centerY - halfBh, lx + barWidthPx, centerY + halfBh);
                canvas.drawRoundRect(barRect, barRadiusPx, barRadiusPx, barPaint);

                // Right side bar
                float rx = centerX + dist;
                barRect.set(rx, centerY - halfBh, rx + barWidthPx, centerY + halfBh);
                canvas.drawRoundRect(barRect, barRadiusPx, barRadiusPx, barPaint);
            }

            // Central microphone medallion with cached vertical depth gradient
            if (cachedMedallionShader == null) {
                updateMedallionShader();
            }
            canvas.drawCircle(centerX, centerY, medRadiusPx, medallionPaint);

            if (micDrawable != null) {
                micDrawable.draw(canvas);
            }
        }

        private static int withAlpha(int color, int alpha) {
            return (color & 0x00FFFFFF) | ((Math.max(0, Math.min(255, alpha))) << 24);
        }
    }
}
