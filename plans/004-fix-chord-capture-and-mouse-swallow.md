# Plan 004: Fix settings chord capture on modifiers and gate mouse-button swallowing

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, verify Plans 001 and 005 are applied (or
> note their state) and confirm `src/platform/hotkey.rs:54-66,149-164,552-576`
> and `src/platform/settings.rs:535-749` match the "Current state" excerpts
> below; on any mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: M
- **Risk**: MED
- **Depends on**: `plans/001-fix-hook-drop-deadlock.md`, `plans/005-fix-settings-submit-dangling-mut-ub.md`
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Three interacting bugs make shortcut capture and mouse-button chords unsafe in production:
1. In `src/platform/settings.rs:659-685`, `capture_hook` swallows every modifier key-down (`return 1`) and then calls `GetAsyncKeyState(VK_CONTROL / VK_MENU / VK_SHIFT / VK_LWIN / VK_RWIN)`. Because `WH_KEYBOARD_LL` runs *before* Windows updates async key state and returning `1` blocks that update, swallowed modifiers read as *not held*, causing modifier+key chords (e.g., `Ctrl+Alt+D`, `Shift+F9`) and modifier+mouse chords to fail or lose their modifiers.
2. In `src/platform/settings.rs:726-747` and `src/platform/hotkey.rs:63-65,151`, bare `Mouse1` (`VK_LBUTTON`) and `Mouse2` (`VK_RBUTTON`) are accepted without modifiers — so clicking **Cancel** or `[X]` while capturing binds `Mouse1`, and swallowing all releases can leave previously held keys/buttons stuck down OS-wide.
3. In `src/platform/hotkey.rs:574-575`, `mouse_callback` swallows the mouse button whenever `current_chord(state).vk == vk`, ignoring whether required modifiers are held. Binding `ctrl+mouse5` permanently breaks unmodified Mouse5 browser-back, and binding bare `mouse1` locks out every left-click in all of Windows (including Walkie's own Settings and tray menu).

## Current state

- `src/platform/hotkey.rs` — parses `Chord`, defines `is_mouse()`, runs `WH_KEYBOARD_LL` and `WH_MOUSE_LL`.
- `src/platform/settings.rs` — installs temporary `capture_hook` and `capture_mouse_hook` while the user clicks the Shortcut capture button.

Current code (`src/platform/hotkey.rs:56-65, 149-164, 554-576`):

```rust
const VK_LBUTTON: u16 = 0x01;
const VK_RBUTTON: u16 = 0x02;
const VK_MBUTTON: u16 = 0x04;
const VK_XBUTTON1: u16 = 0x05;
const VK_XBUTTON2: u16 = 0x06;

/// Is this virtual key a mouse button?
pub fn is_mouse(vk: u16) -> bool {
    matches!(vk, VK_LBUTTON | VK_RBUTTON | VK_MBUTTON | VK_XBUTTON1 | VK_XBUTTON2)
}
...
        // A mouse button is not a typing key, so it needs no modifier beside it:
        // "mouse5" on its own is the whole chord.
        if !any_modifier && !chord.modifier_only && !is_mouse(chord.vk) {
            return Err(format!(...));
        }
...
unsafe extern "system" fn mouse_callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
...
    let Some((vk, pressed)) = mouse_button(wparam as u32, mouse.mouse_data) else {
        return chain(wparam, lparam);
    };
    transition(state, vk, pressed);
    if current_chord(state).vk == vk { 1 } else { chain(wparam, lparam) }
}
```

Current code (`src/platform/settings.rs:634-748`):

```rust
unsafe extern "system" fn capture_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
...
    let mut cap = lock_capture();
    if cap.hwnd == 0 {
        return pass(wparam, lparam);
    }
    let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
    if kb.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) != 0 {
        return pass(wparam, lparam);
    }
    let vk = (kb.vkCode & 0xff) as u16;
    let hwnd = cap.hwnd as HWND;

    match wparam as u32 {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if vk == VK_ESCAPE {
                cap.result = Some(Captured::Cancelled);
                unsafe { PostMessageW(hwnd, WM_CHORD, 0, 0) };
                return 1;
            }
            if hotkey::is_modifier(vk) {
                if is_right_modifier(vk) && !cap.busy {
                    cap.lone = vk;
                } else {
                    cap.busy = true;
                }
                return 1;
            }
            cap.busy = true;
            let held = |key: u16| (unsafe { GetAsyncKeyState(key as i32) } as u16 & 0x8000) != 0;
            let chord = Chord {
                ctrl: held(VK_CONTROL),
                alt: held(VK_MENU),
                shift: held(VK_SHIFT),
                win: held(VK_LWIN) || held(VK_RWIN),
                vk,
                modifier_only: false,
            };
            cap.result = Some(...);
            unsafe { PostMessageW(hwnd, WM_CHORD, 0, 0) };
        }
        WM_KEYUP | WM_SYSKEYUP => { ... }
        _ => {}
    }
    1
}
```

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| Unit tests | `cargo test --release --lib` | exit 0, all non-ignored tests pass |

## Scope

**In scope** (the only files you should modify):
- `src/platform/hotkey.rs`
- `src/platform/settings.rs`

**Out of scope** (do NOT touch):
- `hotkey::set_paused`, `hotkey::set_chord` locking architecture, and `key_name()` expansion — covered in Plan 012.
- `settings.rs` `submit()` / `WM_DESTROY` — covered in Plan 005.

## Steps

### Step 1: Reject bare `Mouse1`/`Mouse2` chords and gate mouse swallowing in `src/platform/hotkey.rs`

In `src/platform/hotkey.rs`:
1. Add a helper `pub fn is_standalone_mouse(vk: u16) -> bool` returning `matches!(vk, VK_MBUTTON | VK_XBUTTON1 | VK_XBUTTON2)` (middle/side buttons only — **not** `VK_LBUTTON`/`VK_RBUTTON`).
2. Update `Chord::parse()` (`src/platform/hotkey.rs:151`):
   - Replace `!is_mouse(chord.vk)` with `!is_standalone_mouse(chord.vk)`.
   - Keep `ctrl+mouse1`, `alt+mouse2`, etc. valid (because `any_modifier == true`), while rejecting bare `"mouse1"` and `"mouse2"` with an error explaining that left/right click requires a modifier (or use `mouse3`/`mouse4`/`mouse5`).
3. Add `swallowed_mouse: Mutex<Option<u16>>` (or `AtomicU16` with `0` meaning none) to `State`.
4. Update `mouse_callback()` (`src/platform/hotkey.rs:554-576`) so swallowing is strictly paired and modifier-aware:
   - On `pressed == true`: call `transition(state, vk, true)`. Swallow (`return 1`) **only** if the chord matched and is now armed on this mouse button (`chord.vk == vk && state.armed.load(Ordering::Relaxed)`), and record `swallowed_mouse = vk`. Otherwise pass to `chain(wparam, lparam)`.
   - On `pressed == false`: call `transition(state, vk, false)`. Swallow (`return 1`) **if and only if** `swallowed_mouse` equals `vk` (clearing it back to `0` atomically). Otherwise pass to `chain(wparam, lparam)`.
   - Also clear `swallowed_mouse` inside `set_paused(true)`.

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 2: Track held modifiers inside `Capture` and stop swallowing non-swallowed releases in `src/platform/settings.rs`

In `src/platform/settings.rs`:
1. Extend the `Capture` struct (check lines 90–125 of `src/platform/settings.rs`) with explicit modifier tracking and swallowed-key tracking:
   - `ctrl: bool`, `alt: bool`, `shift: bool`, `win: bool` (or a `[bool; 256]` `down` / `swallowed` array so we know both exact modifier state and which keys/buttons were swallowed on key-down).
   - In `begin_capture()`, seed `ctrl`/`alt`/`shift`/`win` once from `GetAsyncKeyState` *before* installing the hooks (and reset `swallowed` to all `false`).
2. In `capture_hook()`:
   - **Drop the `CAPTURE` mutex guard BEFORE calling `CallNextHookEx` or `PostMessageW`** on every path (never hold a non-reentrant mutex across Win32 callbacks/posts).
   - Check `if cap.hwnd == 0 || cap.result.is_some()` right after locking; if true, drop `cap` and `return pass(wparam, lparam)` (so key repeats or subsequent keys cannot overwrite `cap.result`).
   - On `WM_KEYDOWN | WM_SYSKEYDOWN`:
     - Update the tracked modifier state directly when `hotkey::is_modifier(vk)` is true (`VK_CONTROL | VK_LCONTROL | VK_RCONTROL` → `ctrl`, etc.) and mark `cap.swallowed[slot] = true` whenever returning `1`.
     - When a non-modifier key arrives, read `ctrl`/`alt`/`shift`/`win` from `cap` (NOT `GetAsyncKeyState`), build `Chord`, set `cap.result`, copy `hwnd`, drop `cap`, call `PostMessageW(hwnd, WM_CHORD, 0, 0)`, and return `1`.
   - On `WM_KEYUP | WM_SYSKEYUP`:
     - Clear the corresponding modifier bit in `cap`.
     - Check the right-side lone-modifier completion (`vk == cap.lone && !cap.busy && cap.result.is_none()`).
     - Return `1` **only if** `cap.swallowed[slot]` was `true` (clearing it to `false`); otherwise drop `cap` and `return pass(wparam, lparam)` so keys pressed before capture began are never left stuck down OS-wide!
3. In `capture_mouse_hook()`:
   - On `pressed == true`:
     - Read modifiers from `cap` (NOT `GetAsyncKeyState`).
     - If `!hotkey::is_standalone_mouse(vk)` (i.e. `Mouse1`/`Mouse2`) and no modifier is held: **do NOT capture it and do NOT swallow it** — drop `cap` and `return pass(wparam, lparam)` (or if the user clicked Cancel/Close, let the click cancel/close cleanly! If they clicked the Settings window outside the capture button, cancel capture or let the click through without binding `Mouse1`).
     - Otherwise (side/middle mouse button, or modified `Mouse1`/`Mouse2`): mark `cap.swallowed[vk as usize] = true`, store `cap.result = Some(Captured::Chord(...))`, drop `cap`, post `WM_CHORD`, and return `1`.
   - On `pressed == false`:
     - Swallow (`return 1`) **only if** `cap.swallowed[vk as usize]` was `true` (clearing it); otherwise drop `cap` and `return pass(wparam, lparam)`.

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 3: Add unit tests for mouse-chord policy and capture modifier tracking

1. In `src/platform/hotkey.rs` (`mod tests`):
   - Add `bare_left_and_right_mouse_buttons_are_rejected`: assert `Chord::parse("mouse1").is_err()`, `Chord::parse("mouse2").is_err()`, `Chord::parse("mouse3").is_ok()`, `Chord::parse("ctrl+mouse1").is_ok()`, `Chord::parse("alt+mouse2").is_ok()`.
   - Add a pure helper function for the mouse swallow decision (taking `(chord, armed, vk, pressed, &mut swallowed_vk) -> bool`) and unit-test:
     - `ctrl+mouse5` without `Ctrl` held → `pressed` NOT swallowed (`false`), `released` NOT swallowed (`false`).
     - `ctrl+mouse5` with `Ctrl` held → `pressed` swallowed (`true`), `released` swallowed (`true`), even if `Ctrl` was released first!
     - `mouse5` bare → `pressed` swallowed (`true`), `released` swallowed (`true`).
2. In `src/platform/settings.rs` (`mod tests`):
   - Extract the pure key/mouse state transition of `Capture` into a testable method (no Win32 calls inside the transition logic) and add unit tests:
     - Pressing `VK_LCONTROL` down (swallowed) then `D` down produces `Some(Captured::Chord(ctrl+d))` even without `GetAsyncKeyState`.
     - Pressing `VK_RCONTROL` down then up alone produces modifier-only `RightCtrl`.
     - Clicking bare `VK_LBUTTON` does not bind `Mouse1` and returns `swallow = false`.
     - Releasing a key that was NOT swallowed on down returns `swallow = false`.

**Verify**: `cargo test --release --lib` → exit 0, all new and existing tests pass.

## Test plan

- `hotkey::tests::bare_left_and_right_mouse_buttons_are_rejected`
- `hotkey::tests::mouse_swallow_requires_active_chord_and_pairs_up_with_down`
- `settings::tests::capture_tracks_swallowed_modifiers_without_getasynckeystate`
- `settings::tests::capture_ignores_bare_left_click_and_unswallowed_keyups`
- Verification: `cargo test --release --lib` → exit 0.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0 with all new tests passing
- [ ] `rg "GetAsyncKeyState" src/platform/settings.rs` does not appear inside `capture_hook` or `capture_mouse_hook` (only optionally in `begin_capture`)
- [ ] `Chord::parse("mouse1")` and `Chord::parse("mouse2")` return `Err`
- [ ] Only `src/platform/hotkey.rs`, `src/platform/settings.rs`, and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `Capture` fields in `src/platform/settings.rs` differ from what was checked or already use a different state layout.
- Any existing test in `hotkey::tests` explicitly expects `Chord::parse("mouse1").is_ok()` (check `mouse_buttons_are_a_chord_on_their_own` at `hotkey.rs:631-646` — it tests `mouse5`, `mouse4`, and `ctrl+mouse5`, NOT bare `mouse1`).
- Holding `CAPTURE` across `CallNextHookEx` is required for any reason (it should never be).

## Maintenance notes

- Do not swallow a `WM_KEYUP` or `WM_xBUTTONUP` for any key/button whose `DOWN` was not swallowed by the same hook; Windows tracks logical key state across hooks and dropping an unmatched `UP` leaves the key permanently stuck down globally.
- Plan 012 refactors `hotkey.rs`'s `STATE` locking; keep the `swallowed_mouse` tracking logic self-contained so Plan 012 can move it to the hook thread cleanly.
