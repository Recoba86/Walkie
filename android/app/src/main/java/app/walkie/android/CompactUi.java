package app.walkie.android;

import android.content.Context;
import android.content.res.ColorStateList;
import android.view.Gravity;
import android.view.View;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.Switch;
import android.widget.TextView;
import java.util.function.Consumer;
import static app.walkie.android.WalkieUi.*;

/** Shared, start-aligned rows. Keep touch targets full size even for visually small controls. */
final class CompactUi {
    private final Context c;
    private final Fonts fonts;

    CompactUi(Context context, Fonts fonts) {
        this.c = context;
        this.fonts = fonts;
    }

    LinearLayout stack() {
        LinearLayout l = new LinearLayout(c);
        l.setOrientation(LinearLayout.VERTICAL);
        l.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        l.setLayoutParams(lpMatchWrap());
        return l;
    }

    LinearLayout line() {
        LinearLayout l = stack();
        l.setOrientation(LinearLayout.HORIZONTAL);
        l.setGravity(Gravity.CENTER_VERTICAL);
        l.setMinimumHeight(dp(c, 48));
        return l;
    }

    TextView label(String name, float size, int colorId, boolean bold) {
        TextView v = text(c, name, size, color(c, colorId), bold ? fonts.bold : fonts.regular);
        v.setLineSpacing(0, 1.06f);
        v.setLayoutParams(lpMatchWrap());
        return v;
    }

    ImageView icon(int iconId, int size) {
        ImageView i = new ImageView(c);
        i.setImageResource(iconId);
        i.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        i.setLayoutParams(new LinearLayout.LayoutParams(dp(c, size), dp(c, size)));
        setMargins(i, c, 0, 0, 10, 0);
        return i;
    }

    LinearLayout group(LinearLayout host, String title) {
        TextView heading = label(title, 12, R.color.walkie_teal_dark, true);
        heading.setAccessibilityHeading(true);
        setMargins(heading, c, 8, 15, 8, 5);
        host.addView(heading);
        LinearLayout g = stack();
        g.setBackground(roundedBg(color(c, R.color.walkie_surface), 0, 0, dpF(c, 16)));
        setPadding(g, c, 4, 2, 4, 2);
        host.addView(g);
        return g;
    }

    void add(LinearLayout group, View item) {
        if (group.getChildCount() != 0) {
            View rule = divider(c);
            setMargins(rule, c, 12, 0, 12, 0);
            group.addView(rule);
        }
        group.addView(item);
    }

    private LinearLayout row(String title, String subtitle) {
        LinearLayout r = line();
        r.setBackground(rippleBg(0, color(c, R.color.walkie_ripple_teal), 0, 0, dpF(c, 12)));
        setPadding(r, c, 12, 0, 12, 0);
        LinearLayout copy = stack();
        copy.setLayoutParams(lpWeight(1f));
        setPadding(copy, c, 0, 8, 0, 8);
        TextView name = label(title, 14, R.color.walkie_ink, true);
        copy.addView(name);
        if (subtitle != null && !subtitle.isBlank()) {
            TextView hint = label(subtitle, 12, R.color.walkie_ink_secondary, false);
            setMargins(hint, c, 0, 2, 0, 0);
            copy.addView(hint);
        }
        r.addView(copy);
        return r;
    }

    LinearLayout action(String tag, String title, String hint, String value, Runnable onOpen) {
        LinearLayout r = row(title, hint);
        r.setTag(tag);
        r.setFocusable(true);
        if (value != null) {
            TextView v = label(value, 13, R.color.walkie_teal_dark, false);
            v.setLayoutParams(lpWrap());
            v.setMaxWidth(dp(c, 112));
            setMargins(v, c, 8, 0, 6, 0);
            r.addView(v);
        }
        ImageView arrow = icon(R.drawable.ic_walkie_chevron, 16);
        arrow.setColorFilter(color(c, R.color.walkie_ink_muted));
        setMargins(arrow, c, 4, 0, 0, 0);
        r.addView(arrow);
        r.setOnClickListener(v -> onOpen.run());
        return r;
    }

    LinearLayout toggle(String tag, String title, String hint, boolean checked,
                        boolean enabled, Consumer<Boolean> change) {
        LinearLayout r = row(title, hint);
        Switch s = new Switch(c);
        s.setTag(tag);
        s.setContentDescription(hint == null ? title : title + "، " + hint);
        s.setShowText(false);
        s.setMinimumHeight(dp(c, 48));
        s.setMinimumWidth(dp(c, 48));
        s.setChecked(checked);
        s.setEnabled(enabled);
        int[][] states = {{android.R.attr.state_checked}, {}};
        s.setThumbTintList(new ColorStateList(states, new int[]{
                color(c, R.color.walkie_teal_dark), color(c, R.color.walkie_surface)}));
        s.setTrackTintList(new ColorStateList(states, new int[]{
                color(c, R.color.walkie_teal_border), color(c, R.color.walkie_border_strong)}));
        s.setOnClickListener(v -> change.accept(s.isChecked()));
        r.addView(s);
        r.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        r.setOnClickListener(v -> { if (s.isEnabled()) s.performClick(); });
        r.setFocusable(false);
        return r;
    }
}
