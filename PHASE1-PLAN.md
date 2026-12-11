# Walkie — Phase 1 plan (audio pipeline)

Engine: `tinyasr` as a direct Rust dependency, rev `5ee3fa3c24119d34ef9789da3b27111e1c1d40c8`.
Contract: mono f32, exactly 16 000 Hz, [-1, 1]; the library does no resampling and
no channel handling. Only final `Commit` / `finish()` text may ever be injected.

> **Current state, 2026-12-08:** Phases 0 and 1 are built, green and measured below.
> Gate 1 is **deferred by the owner** — it needs a human speaking into the
> microphone, it has already cost four sessions, and the engine is accepted as
> working. The next task is **Phase 2: push-to-talk + text insertion, no UI**.
> Read `## Handoff` below before running or planning anything.

## Status

| step | what | state |
|---|---|---|
| 0 | `cpal` + `rubato` deps, green build, `devices` subcommand | done |
| 0b | fixed-clock determinism pre-check (`walkie-phase0 --determinism`) | done, measured below |
| 1 | split `src/main.rs` into a lib (`wav`/`engine`/`text`/`sysinfo`/`report`) + the Phase 0 bin | done, output diffed |
| 2 | ring, capture-owner thread, downmix, rubato 48k→16k, 20 ms blocks, `--loopback-test` | done, runs end to end; text matched on 3 words of ambient speech (below) |
| 3 | gate 1 on 3 machines (rule below) | **deferred by the owner 2026-12-08** — it needs a human speaking into the mic; see the handoff below. Not a blocker for the app |
| 4 | Phase 2 — push-to-talk + text insertion, no UI (spec §16 Phase 2) | **built 2026-12-08** as `Walkie` (see below); its gate (50 cycles, four apps) needs a person at the keyboard and is **not run yet** |
| 5 | Phase 3 — tray, settings dialog, autostart, config (spec §16 Phase 3) | **built 2026-12-08/09**: tray + menu, config file, autostart, single instance, language switch without restart; Phase 3b live preview card + `realtime`/`release` modes; Phase 3c settings window (microphone, shortcut capture, toggles); Phase 3d recording indicator; Phase 3e the window, the downloadable language packs and automatic language detection; Phase 3f anti-aliased drawing and real type, the voice-to-text pill, the Log tab, stateful tray icons and mouse-button chords (2026-12-11) |

## Handoff — read this before running anything (2026-12-08)

**The owner's decision: gate 1 is deferred, not failed and not pending work.** It
requires a person to speak 10 s and 30 s of real speech into the real microphone in
two clock modes. The owner has run the pipeline themselves and reports that
push-to-talk dictation transcribes their speech correctly, so the audio path is
accepted for now. Do not spend another minute trying to satisfy gate 1. The app's
own Phase 2 gate (50 hold/release cycles, text landing in four real apps) exercises
the same risk and can actually be executed.

**Three approaches that failed here — do not repeat them:**

1. **Do not schedule a human's speech through a terminal prompt.** Four attempts at
   fixed capture windows that depend on a person reacting to a countdown all failed:
   the prompt was in a panel they were not reading, or the window closed first. Any
   test whose timing depends on a human hitting a prompt on cue is not a test.
2. **Do not drive the microphone with TTS playback.** This headset (Razer
   BlackShark V2 Pro) echo-cancels its own output. A rendered clip played out loud
   reaches the capture endpoint at peak 0.19 and decodes to `(nothing recognized)`
   at 1×, 3× and 8× gain, while the same engine reads `clips/clip_10s.wav` at 28
   words. There is no Stereo Mix and no virtual cable on this machine.
3. **Do not read a zero-word comparison as a pass.** `words: identical` over two
   empty transcripts is vacuous, and the harness still prints `overall: PASS`. Every
   `.scratch/gate1-*` log that says `committed no words` is such a run; ignore them.

**Where the code stands (2026-12-08):** the app is `Walkie.exe`, built with
the realtime mode on by default. A hold shows the words heard so far in a strip at
the bottom of the screen; release hides it and types the committed text. Tray →
*Live preview while speaking* switches to the `release` mode. Tray → *Settings…*
has the microphone picker, the shortcut capture and both toggles (Phase 3c
below).

**The owner's first check after this change** is one hold in Notepad: the strip
should appear within a second or two of speaking, follow the speech, and the same
words should land at the caret on release. If the strip shows nothing while the
committed text is right, the engine is not emitting `Partial` for that model/language
pair and the preview should be dropped rather than faked; if the strip shows text
that is not what gets typed, the mismatch is in `Streamed::display()` vs `text()`.

**What the live path has already shown on this machine (real, keep it):**

| fact | value |
|---|---|
| device | Microphone (Razer BlackShark V2 Pro), WASAPI shared, 48 000 Hz mono f32 |
| device open | 10–12 ms from `start()` to `stream.play()` returning; first callback 12–20 ms later, 480 frames |
| callback cadence | 480 frames every 10.0 ms, 1020 callbacks in 10.21 s, max 480, `BufferSize::Default` |
| ring | 0 samples dropped before or after resampling |
| 48k → 16k | exactly 1/3 (489 600 frames → 163 200 samples) |
| decode while live | 510 pushes of 20 ms, mean 0.4 ms, p95 5.6 ms, `finish()` 35–47 ms |
| text path | `.scratch/loopback-6s.txt`: 3 live words = 3 WAV words, `Don't even push.`, one commit, `en` |
| device-open verdict | cheap enough to open on key-down; the §6.3 pre-roll policy stays a Phase 3 decision |

**Not proven:** live-vs-WAV over a long dictated utterance (gate 1), machines 2–3,
and release-to-text latency inside a tray process. Phase 2's gate covers the last one.

**The tree right now** (no git history — the folder is not a repository, so nothing
is committed and no git command can undo a mistake):

- library `tinyptt` (`src/lib.rs`): `capture` (cpal stream on its own thread →
  `ring`), `resample` (mean downmix, rubato 48k/44.1k → 16k, 1024-frame chunks, tail
  flush), `ring` (lock-free SPSC with overrun accounting), `engine` (`load_models`,
  `run_session`, `run_transcription`, `stream`, `compare`, `run_determinism`),
  `text`, `wav`, `sysinfo`, `report`. 8/8 unit tests pass.
- binaries: `walkie-phase0` (console: decode clips, `--determinism`),
  `walkie-phase1` (`devices`, `--loopback-test` with `--seconds/--tap/--fixed-clock/`
  `--blocks-ms/--device`). Both green.
- `models/en-fa.tzf` (34.6 MB) + `models/silero_vad.onnx`, already gunzipped.
- `tools/`: clip generation, level/profile/gain diagnostics, and the gate-1
  orchestration scripts (now historical). `.scratch/` holds run logs and taps as
  evidence; it is not source.

**Commands** (Git Bash on Windows; `py -3` not `python`):

```
cargo build --release && cargo test --release
./target/release/walkie-phase1.exe devices
./target/release/walkie-phase0.exe --clips clips --seconds 10 --langs en
./target/release/walkie-phase0.exe --determinism          # ~4 min, gate precondition
```

### Next task — Phase 2 (spec §16): push-to-talk and insertion, still no UI

Add `src/bin/Walkie.rs` (keep `walkie-phase0` intact as the measurement tool)
plus `src/platform/{hotkey,inject}.rs` and `src/app.rs` for the state machine. Reuse
`tinyptt::capture` / `ring` / `resample` / `engine::Streamed` — write no new audio
code, and do not touch the audio contract.

1. **`hotkey`** — `SetWindowsHookExW(WH_KEYBOARD_LL)` installed on the thread that
   pumps messages; `KBDLLHOOKSTRUCT` → chord transitions; ignore `LLKHF_INJECTED`
   (0x10) and `LLKHF_LOWER_IL_INJECTED` (0x02); dedupe auto-repeat with a down-set;
   emit `Up` on the **first** member released, not on the trigger key; swallow
   nothing by default; 250 ms `GetAsyncKeyState` watchdog plus a max-hold cap.
2. **`inject`** — `SendInput` with `KEYEVENTF_UNICODE`, one INPUT pair per UTF-16
   code unit (surrogate pairs as two units), batches of 16–32 units with ~1 ms
   between them, never `VK_RETURN`/`VK_TAB`, re-check the foreground window before
   the first batch, and treat a short return count or `ERROR_ACCESS_DENIED` as
   blocked. Clipboard + scan-code `Ctrl+V` only as the fallback.
3. **State machine** — `IDLE → ARMING → RECORDING → FINALIZING → INJECTING →`
   `IDLE`, per spec §4.2: a press while recording is ignored, `FINALIZING`/
   `INJECTING` reject presses for ~400 ms, every error path ends in `IDLE` with no
   open stream and no open session.
4. **Injection text is `Commit`/`finish()` output only.** `Partial` events go to the
   status line, never to the keyboard.
5. Put the injector and the capture source behind traits so a test can drive
   press → WAV → release → expected text with no hardware and no model.
6. Dependencies: `windows` (current release; check the feature names with `cargo
   add windows --features ...` — `Win32_UI_WindowsAndMessaging`,
   `Win32_UI_Input_KeyboardAndMouse`, `Win32_Foundation`, `Win32_System_Threading`,
   `Win32_System_LibraryLoader` at minimum) and, if the bounded channel is wanted,
   `crossbeam-channel`. Still no async runtime, no FFI to tinyasr.

**Gate (spec §16 Phase 2), report numbers not adjectives:** 50 consecutive
hold/release cycles with zero stuck recordings and zero double injections; correct
text in Notepad, Chrome, VS Code and Word, including one mixed English/Persian
sentence; report device-open ms, `push` p95 ms, `finish()` ms and release → text
inserted p95 ms. That last number is the one gate 1 was supposed to protect and
the one the product is judged on.

### Phase 3 — built 2026-12-08 (tray, config, autostart, single instance)

**Why Persian "did not work at all":** the binary defaulted to `--langs en`, and a
single-language session can only ever commit that language — the engine runs one
pass per allowed language and picks the surest transcript among them. Persian
speech with `en` alone decodes to English-looking silence. The default is now
`en`+`fa` (auto, ~2x decode), persisted in the config; `--langs fa` forces Persian
only.

What exists now in `Walkie`: a hidden top-level window with
`Shell_NotifyIconW` on its own thread (stock icon; tooltip carries the chord and
the language), a tray menu with *Language: Auto / English / Persian*, *Start with
Windows* and *Quit*; `%APPDATA%\Walkie\config.json` created on first run and
rewritten atomically on change; a `Local\Walkie` mutex for single instance;
autostart through the HKCU `Run` value, read back from the registry so the menu
checkmark reflects reality rather than the config file. A trip through the tray
and a hold can happen at the same time: menu commands that arrive mid-utterance
are deferred, not dropped.

The settings window (§11.2) was added later — see Phase 3c below, and the
floating recording indicator in Phase 3d. Phase 3's gate has been checked only for
what exists: icon added, config written, second launch refused, the settings
window created and closed. Launch-at-login, a settings change applied without a
restart and clean-quit residue still need a human.

### Phase 3b — live preview and the two modes (built 2026-12-08)

**What the engine already gives us.** `tinyasr::Event::Partial { open, tail }` is
the open sentence: `open` from the full-context re-decode, `tail` from the
streaming pass after it. It arrives while the audio is still being pushed, so no
new engine API and no second decode pass is needed to show text as you speak.

**Why it is a strip and not live typing.** A partial is rewritten on every
re-decode. Typing it would mean deleting text inside the user's document to keep
up — destructive in every application that is not ours. So the preview is its own
window (`src/platform/overlay.rs`): `WS_POPUP | WS_EX_TOPMOST | WS_EX_NOACTIVATE`,
no caption, bottom-centre of the work area, one line holding the newest ~72
characters. `WS_EX_NOACTIVATE` is load-bearing — without it showing the strip would
take focus and the released text would be typed into nothing. The strip is a
*display* of `Streamed::display()` (commits + the current partial); the text that
is injected is still `Streamed::text()` (commits and `finish()` only), so nothing
that is still changing can reach the target window.

**Persian.** Drawn with Uniscribe (`ScriptStringAnalyse` + `ScriptStringOut`), not
`DrawTextW`: GDI's simple path does not shape or order Arabic-script text, and a
preview showing isolated letter forms in the wrong order would be worse than no
preview. `DrawTextW` remains the fallback if Uniscribe refuses the device context.
Checked by rendering the same draw path into a DIB and looking at it: Persian comes
out joined and right-to-left, and `hello دنیا live preview` gets correct bidi.
That probe was throwaway and is not in the tree.

**The two modes** (`config.mode`, `--mode`, tray item *Live preview while
speaking*):

| mode | while the chord is held | on release |
|---|---|---|
| `realtime` (default) | the strip shows the words heard so far, updated per decoder event | strip hides, committed text is typed as usual |
| `release` | nothing on screen | committed text is typed as usual |

The words are identical in both modes; only the feedback differs. Switching from
the tray applies to the next hold, no restart, like the language switch.

**Verified:** clean release build with no warnings, 18/18 unit tests (two new:
the strip's character-wise tail cut, the mode default/round-trip, and the config's
mode normalisation), and the Persian/bidi render above. **The strip (2026-12-08, this turn):** rewritten. It is now a rounded card, up to
four lines tall and grown to fit the text it holds (auto-height from the measured
layout), in `Segoe UI` at the screen's real DPI instead of a fixed 19 px. Text is
bidi-ordered and shaped by Uniscribe word by word (`ScriptItemize` →
`ScriptLayout` → `ScriptStringAnalyse`/`ScriptStringOut`), with `DrawTextW` as the
fallback when Uniscribe refuses a run — so a Persian sentence reads right-to-left
here the way the target application will show it, and a mixed line puts its
Persian run on the correct side. The paragraph's own direction decides its
alignment (Persian paragraphs hang off the right edge, Latin ones sit on the left).
The paragraph direction (`is_rtl`) is the first strong character, with any other
letter (Latin, Greek, Cyrillic, CJK) counting as left-to-right. Long text wraps on
word boundaries; when it is taller than four lines the head is dropped — the newest
words are the ones worth reading — and a `…` marks the cut. The card goes the moment
the chord is released, before the text is typed: by then the words are in the
application, and a card left up would sit over the line they went into.

**Code review (2026-12-09).** Four defects found and fixed. (1) The head-drop in
`layout()` never dropped anything: it re-laid the whole text with a `…` on each pass
and then returned no lines at all, so an utterance longer than four lines showed a
blank card. It now drops exactly the units that did not fit, and a new test drives
the real GDI measuring path with 200 words. (2) A line Uniscribe refused fell back
to `DrawTextW` with the *whole paragraph*, painting every line on top of that one;
the fallback now draws the line's own text. (3) The 1.4 s linger was dead code —
`finish()` had no caller, and the loop hides the card before typing — so it went,
with the timer, the `HIDE_AT` state and the never-posted `WM_OVERLAY_TEXT` message.
(4) The drain after typing threw away queued events, so a tray command, or a quick
second hold, pressed right after a paste was lost; the drain is gone and `recv`
handles whatever is in the queue.

**The loop (2026-12-08, revised 2026-12-09):** the 250 ms sleep after typing has
been removed. The loop goes straight back to `recv()`, so a `Down` pressed during the
paste is handled at once and a quick second hold feels instant. Nothing is drained,
so a tray command queued behind that `Down` is not thrown away. The target is still
re-checked before text goes in, and a hold that starts before the last keystroke is
completely processed is still declined. The only explicit pause that remains is in
`inject::insert` itself, where the small batches of `SendInput` need it to be
accepted by slow pumps.

**Verified (2026-12-08):** `cargo build --release` clean (no warnings, the card's
unused `width` field is annotated), 19/19 unit tests pass (two new: the direction
test and the spacing test above; the strip's `tail` test kept). Not verified: a real
hold with the card on screen (needs the owner's voice and the chord), the tray toggle
by hand, and whether the card ever covers something the owner wants to click — it
sits above the work area by `BOTTOM_GAP` on the primary monitor and grows only as
high as the text it holds.

### Phase 3c — settings window (built 2026-12-09)

Tray → *Settings…* opens `src/platform/settings.rs`: a plain `CreateWindowExW`
window with stock controls (no `.rc` step), on its own thread with its own pump,
like the tray. It holds four things:

| control | what it writes |
|---|---|
| Microphone (drop-down) | `config.device`, or `None` for *System default*. The list comes from `capture::devices()`, which only enumerates — the device is opened by the next hold |
| Shortcut button | `config.chord`. A click arms capture: a `WH_KEYBOARD_LL` hook reads the held modifiers and the first non-modifier key, and a right-side modifier released alone gives a modifier-only chord. **Esc** cancels |
| Show the words while I speak | `config.mode` (`realtime`/`release`), the same value the tray item toggles |
| Start with Windows | the HKCU `Run` value; read back from the registry, so the tick matches reality |

**OK** sends one `Cmd::ApplySettings` down the same channel the tray uses, and
the main loop applies it and saves the file. Nothing in the window touches the
config, the hook or the microphone directly. The new shortcut reaches the running
hook through `hotkey::set_chord` (the chord now sits behind a `Mutex`), so no
restart is needed; the new microphone is used by the next hold.

**While the window is open the chord is paused** (`hotkey::set_paused`). Typing in
the device list, or pressing the chord into the capture, must not start a
recording; pausing also clears the key state and ends a hold that was already
armed, so a release cannot be missed. The pause is lifted when the window is
destroyed, never only when OK is pressed.

Why a hook for the capture and not the window's key messages: keys go to the
focused control and a button does not forward them. The hook is installed on the
settings thread, which has the pump, and posts one message back to the window.

**Verified:** `cargo build --release` clean with no warnings; `cargo test --release
--lib` 21 passed (one new: the shortcut button's label); the ignored test
`the_window_and_its_controls_can_be_created` run once with `--ignored`, which
creates the real window, its controls and its font and closes it again. **Not
verified:** the window looked at by a person, a click on each control, the
device list contents on this machine, and a captured shortcut actually reaching
the hook.

**Known cosmetic limit:** the tray tooltip is written once at start-up, so after a
shortcut, microphone or language change it still shows the old text until the app
restarts. Nothing else depends on it.

### Phase 3d — recording indicator (built 2026-12-09)

`src/platform/indicator.rs`: a small always-on-top pill at the bottom centre of
the work area, a red dot and the word *Listening…*, shown on key-down and hidden
when the recording ends, before the text is typed. It is the last piece Phase 3
was missing.

Why it is needed next to the preview card: the card appears only when the engine
has heard something, which can take a second or two, and in the `release` mode it
never appears at all. Without the pill a hold that did not register and a hold
that is recording look the same.

It is built like the card: `WS_POPUP | WS_EX_TOPMOST | WS_EX_NOACTIVATE |
WS_EX_TOOLWINDOW`, its own thread with a pump, a rounded window region, `Segoe UI`
at the screen's real DPI, and a `ShowWindow(SW_SHOWNOACTIVATE)` so it never takes
focus from the window the text goes into. It sits at `BOTTOM_GAP` 40 px, below
the card's 96 px, so the two never overlap. A failed creation is printed as
`indicator : unavailable — …` and the app runs without it.

**Verified:** `cargo build --release` clean with no warnings; `cargo test
--release --lib` 22 passed (one new: the pill is wide enough for its label at the
screen's DPI). **Not verified:** the pill seen on screen during a real hold — that
needs the owner's chord and voice.

### Phase 3e — the window, language packs, automatic language (built 2026-12-11)

The app no longer opens a console. `src/bin/walkie.rs` carries
`#![windows_subsystem = "windows"]`, so a double-click shows a window and nothing
else; start-up failures and `--help` go to a message box, because there is no
console to print to.

`src/platform/home.rs` is that window: 468 × 478 device-independent pixels, drawn
with GDI into a memory bitmap and blitted once per paint (no flicker), rounded and
shadowed by DWM on Windows 11, in the logo's palette (near-black, warm white, one
orange `#FF7A2F`), `Segoe UI`, every coordinate scaled by the screen DPI. Two pages
in one window:

- **Home** — the state (*Ready* / *Listening…*), the shortcut, the language in use,
  the live-preview and start-with-Windows switches, a language summary with *Add…*,
  *Settings…* and *Quit*. The header drags the window; a button in the header wins
  over the drag, so the close box is not swallowed.
- **Languages** — the eleven model packs with a *Download* button each, the
  download's progress inside the button, and *Installed* marked with a tick.
  Scrolls with the wheel; only the viewport is drawn.

Everything the window shows is one `View` written by the main loop
(`home::update`), and every click is one `Cmd` on the existing channel: the window
never reads the config and never touches the microphone.

`src/langs.rs` is the model shelf:

- `PACKS` — the catalogue: file, name, languages and download size of all eleven
  tinyasr packs (`en-fa`, `zh`, `en-ru-uk`, `en-es-it-pt`, `fr-de`, `ar`, `id-ms`,
  `hi-mr-ur`, `tr-az`, `en-km`, `uz`) — about twenty languages plus dialects.
- Downloads over WinHTTP (`WinHttpOpen` … `WinHttpReadData`, HTTPS only) with
  progress, gunzipped by flate2, written to `%APPDATA%\Walkie\models` as `.part`
  and renamed only when complete, so a half file never looks installed.
- `Pools` — the installed packs (the user's folder first, then the files beside the
  exe) and a two-model cache, because a model costs ~46 MB loaded.
- `Detector` — tinylid, pinned at `64739ce` for its Rust API and run in `Fast`
  mode on the speech only (30 ms frames above the recording's noise floor +12 dB,
  200 ms of margin each side, the recipe the tinylid guide gives).

**Automatic language.** A tinyasr model file can only write the one or two
languages it was trained on, so "any language" is "which pack, and which of its
languages". `pack_for` maps tinylid's code to a pack by base subtag (`zh` → the
`zh.tzf` pack, which declares `zh-Hans`/`zh-Hant`). The session starts in the model
that wrote the *last* sentence (`config.start_pack`), so the common case costs
nothing extra; the detector is then asked about the whole hold, and if it names a
language another model writes, the hold is decoded again from the same audio with
that model before `finish()` decides the text. The keyboard layout is never
consulted, which is what makes Persian come out in Persian with the layout in
English. Persian and English stay in one session (`fa` + `en`), so an English word
inside a Persian sentence still lands in English.

**Verified (2026-12-11):** `cargo build --release` clean, no warnings; `cargo test
--release --lib` 29 passed; both pages captured with `PrintWindow` and looked at
the logo, the text and the buttons are correct; tinylid on `clips/clip_3s.wav`
returns `en 97 %`, and that maps to the installed `en-fa.tzf`.

**Not verified:** a real Persian or Chinese hold (no microphone voice here, and
the machine has no Persian or Chinese clip), a pack download end to end, the
language list's scroll, and a click on any button — the agent cannot press keys or
click.

### Phase 3f — soft edges, real type, the log, the tray state, mouse chords (built 2026-12-11)

The owner's review of 3e named six things. All six are built here.

1. **No more ragged corners.** GDI's `RoundRect` steps along a curve, so every card
   edge was a staircase. `src/platform/surface.rs` is now the drawing surface for
   every window: GDI+ paths with smoothing on, a soft shadow made of stacked
   rounded copies, and one premultiplied BGRA bitmap handed to Windows through
   `UpdateLayeredWindow`. So the *window's own* corners are smooth over the desktop,
   not only the panels inside it, and the shadow is part of the picture instead of
   a frame the system draws.
2. **The right type.** `surface::Families` asks for *Segoe UI Variable Display* for
   headings and *Segoe UI Variable Text* for the rest — the Windows 11 faces — and
   falls back to Segoe UI, then Tahoma, so a missing font can never change the
   layout. Text is drawn by GDI+ as part of the same bitmap: antialiased, correct
   weight, no clipped descenders.
3. **A visual effect that shows the change from voice to text.** The recording pill
   (`src/platform/indicator.rs`) is five bars driven by the microphone's real peak
   (`ptt::record` reports it per block). The moment the engine has words, the bars
   drop to a quiet height and turn orange, the label counts them (*Listening… ·
   4 words*), a second line says *turning it into text*, and an orange line grows
   under it. That is the whole idea of the app in one small picture. Candidates for
   later, if the owner wants more: a per-word caret that walks as each word is
   committed, and a short "snap" of the bars into the text's baseline when the
   hold ends.
4. **A log tab a person can read.** `home.rs` has three tabs now — Home, Log,
   Languages. The Log page says, in words and not in jargon: *3 phrases · 27 words ·
   1.4 s average*, and one row per phrase with the language, how many words, *you
   spoke for 3.2 s*, and *1.4 s to write* (or *Not typed — the window refused the
   text*). Newest first, the last 40 kept. The home page repeats the newest row as
   *Last phrase*, so the answer is visible without opening a tab.
5. **Tray icons that carry state.** `TrayIdle.png` while Walkie waits,
   `TrayActive.png` while it listens or writes. Both are compiled in
   (`include_bytes!`), decoded by `src/platform/png.rs` (chunk walk, five row
   filters, box downscale with alpha weighting — flate2 was already a dependency),
   and turned into a Windows icon at the size the notification area asks for. The
   main loop calls `tray::set_active`; the swap is one `NIM_MODIFY`.
6. **The shortcut can be a mouse button.** `Chord` accepts `mouse1` … `mouse5`
   (`xbutton1`/`xbutton2`, `m4`/`m5`), a side button needs no modifier beside it,
   and `WH_MOUSE_LL` is installed next to the keyboard hook. The button the chord
   uses is swallowed, so holding Mouse5 to dictate does not also go *back* in the
   browser. The settings window captures mouse buttons too, so *Click to change* →
   press the side button → *Mouse5* → OK is the whole path.

The window is 560 × 640 device-independent pixels of card (plus room for the
shadow), three tabs, one button style: an orange *Primary* for the one action on a
page, a *Quiet* box for a normal button, and a *Ghost* that only shows a box under
the pointer.

**Verified:** `cargo build --release` clean, no warnings; `cargo test --release
--lib` 32 passed and the 4 ignored checks (window creation, settings window, the
canvas's own pixels, both tray icons) pass with `--ignored`; the three pages were
captured from the running app and looked at, and the pill was captured in both of
its states — bars while listening, bars orange with the word count and the
"turning it into text" line once words exist. The corners in those pictures are
smooth, the shadow is soft, and the type is Segoe UI Variable.
**Not verified:** the pill with a real microphone level during a real hold, the
tray icon swap in a real notification area, and a real Mouse5 press — all three
need the owner at the keyboard. A window that starts behind a maximised browser
stays behind it until the tray icon or the taskbar button brings it forward;
whether start-up should always raise it is the owner's call.

**Rules that do not change:** mono f32 at exactly 16 000 Hz in [-1, 1]; only final
text may be injected; Rust stable ≥ 1.87, edition 2024, no async runtime, no C
API/FFI; GPL-3.0-or-later SPDX header on every file; `panic = "abort"` in release.

Machine A (where 0b was measured): Ryzen 7 7800X3D, 8 physical / 16 logical cores,
one WASAPI endpoint (Razer headset, 48 kHz mono f32), no Stereo Mix, no native
16 kHz. cpal reports `SupportedBufferSize::Range { min: 0, max: u32::MAX }` on
WASAPI, which is unusable — capture uses `BufferSize::Default` and takes the first
callback's frame count and cadence from measurement.

## Why the pre-check exists

Gate 1 compares live speech against the same audio decoded from a WAV. That
comparison can only mean something if the engine answers the same buffer the same
way twice. It does not, quite, and the reason is by design in the engine:

- `Options::clock` is the only time input. It spaces re-decodes by how long the
  last one took (`gap = mult x decode time`, `mult` = 2.0 normally, 1.5 when
  streaming was dropped, 3.0 in `low_cpu`) and it flips `skip_stream` when a
  re-decode runs over 0.45 RTF or streaming over 0.55 of real time.
- `clock: None` is **not** a fixed clock: `Session::now()` falls back to
  `Instant::now()` internally. A constant clock has to be supplied explicitly.
- Committing is history-dependent: "a re-decode never takes words away" keeps the
  earlier words when a shorter re-decode would drop them, and `end_sentence`
  appends stream words the re-decode did not produce. So *how often* the engine
  re-decodes is part of its output, not just an implementation detail.

Consequence: identical audio under a different schedule can commit different words.

## Measured (step 0b)

`./target/release/walkie-phase0.exe --determinism` — every pair is two decodes of
the identical in-memory buffer, compared word by word (text, join flag, commit
boundaries, language per commit). Full run: 3 clips x 2 language sets x
{fixed/20 ms, fixed/40 ms, real/20 ms} at 1 thread, plus {fixed/20 ms, real/20 ms}
at 6 threads = 30 pairs.

| configuration (one full run) | pairs | pairs whose two decodes differed |
|---|---|---|
| constant clock, 20 ms, 1 thread | 6 | 0 |
| constant clock, 40 ms, 1 thread | 6 | 0 |
| constant clock, 20 ms, 6 threads | 6 | 0 |
| measured clock, 20 ms, 1 thread, 3 s and 10 s | 4 | 0 |
| measured clock, 20 ms, 1 thread, 30 s | 2 | 0 |
| measured clock, 20 ms, 6 threads, 3 s and 10 s | 4 | 0 |
| measured clock, 20 ms, 6 threads, 30 s | 2 | 0 |

Of 30 pairs in that run, none disagreed. The 30 s measured-clock cell was then
sampled in further processes, because a single clean run proves nothing about a
flake: at 1 thread **4 of 13** pairs disagreed, always on the last word, and the
word count alternated 84/85 between processes. At 6 threads **0 of 5** pairs
disagreed within a run, but the process answer still alternated 84/85.

Findings:

1. **Arithmetic is reproducible.** A constant clock, which removes every re-decode
   spacing decision, gave the same words in all 18 fixed-clock pairs, at 1 and at
   6 threads, at 20 and 40 ms.
2. **Thread count does not enter the result.** The constant-clock 1-thread and
   6-thread decodes agreed on words, commit boundaries and language for all six
   clip/language cells (9, 28 and 84 words respectively). `par.rs` claims this;
   it now holds on this machine.
3. **Push size does not enter the result.** 20 ms and 40 ms pushes agree in every
   cell. `push_here` accumulates into 640-sample (40 ms) frames and the re-decode
   check runs once per frame, so the frame sequence is identical by construction.
4. **The wall clock does.** On the 30 s clip the measured clock alternates between
   84 and 85 words for the same file: `…because it can.` vs `…because it can be.`
   In the first sampling at 6 threads the pair never disagreed within a run (0/5)
   while the process answer still alternated 84/85; a later 30 s `en+fa` run
   disagreed within the pair at both thread counts at once (2 measured-clock pairs,
   1 and 6 threads, `…because it can be.` vs `…because it can.`). So the thread
   count changes the odds, not the outcome.
   Mechanism: at 1 thread a re-decode takes enough that `gap` exceeds the 0.32 s
   refresh interval, so jitter moves which frames get re-decoded; at 6 threads
   the refresh interval dominates and the schedule is steadier.
5. **The exit status is constant-clock only.** `--determinism` exits nonzero when a
   constant-clock pair disagrees, which is what G1-d asks of a machine; a
   measured-clock difference is printed as a note and does not fail the run. These
   are two different questions: the constant clock asks whether the engine is
   reproducible at all, the measured clock says how much the schedule (which the
   gate holds fixed on both sides) is worth to the text.
6. **Language picks flicker.** One 30 s `en,fa` pair matched on words but emitted
   a spurious `Event::Language("en")` — a re-decode briefly chose `fa` between two
   commits and switched back. Harmless on English audio; on genuinely bilingual
   audio it is how a text difference would appear.

## Step 1 (lib split) — output diff

`src/main.rs` is now just the Phase 0 command line and report; the code it used lives
in the `tinyptt` library (`wav`, `engine`, `text`, `sysinfo`, `report`), which Phase 1
then reuses instead of copying. Same machine, same clips, baseline binary against the
split binary:

| | before the split | after |
|---|---|---|
| full-pass RTF (10 s, 1 thread) | 0.041 | 0.043 |
| live session RTF (same run) | 0.380 | 0.378 |
| `finish()` | 273 ms | 275 ms |
| words, session / full pass | 28 / 27 | 28 / 27 |
| determinism: fixed-clock pairs that disagreed | 0 of 18 | 0 of 18 |
| determinism: measured-clock pairs that disagreed | 0 of 12 | 0 of 12 |
| determinism cells (30) and transcripts | — | identical, except one 6-thread 30 s `en+fa` measured-clock cell where the two processes read 84 and 85 words (finding 4; within each pair the decodes matched) |

Across today's two binaries and the earlier session the same command has measured
0.041-0.045 RTF and 273-298 ms `finish()`, so the split moved nothing outside that
run-to-run spread, and the Phase 0 gate still passes.

## Step 2 (capture pipeline)

Built: `tinyptt::ring` (SPSC ring, overrun counted, no locks and no `unsafe`),
`tinyptt::resample` (mean downmix, rubato `SincFixedIn` to 16 kHz in 1024-frame
chunks, tail flush), `tinyptt::capture` (cpal stream built, played and dropped on
its own thread because `Stream` is `!Send`; `BufferSize::Default`; the raw ring
consumer, downmix and resampler all on that thread, nothing but a copy in the
callback) and `--loopback-test` in the Phase 1 binary.

The loopback test taps the ring's output, i.e. the exact samples handed to
`Session`, writes them as a 32-bit float WAV (bit-exact; 16-bit PCM would have
made the comparison test the quantiser too) and decodes that WAV through
`tinyptt::engine` with the same block size, beam, languages and clock. `--fixed-clock`
selects G1-a, otherwise the run is G1-b. Exit status is 0 only if the applicable
rule and G1-c pass.

### Measured (Machine A, `--loopback-test`)

| | |
|---|---|
| device | Microphone (Razer BlackShark V2 Pro), WASAPI, 48 000 Hz mono f32 |
| device open | 10–12 ms from `start()` to `stream.play()` returning |
| first callback | 12–20 ms after start, 480 frames |
| callback cadence | 480 frames every 10.0 ms; 600 callbacks in 6.01 s; max 480 |
| ring overruns | 0 of 288 000 device frames, 0 of the 16 kHz samples |
| 16 kHz output | 288 000 → 96 000 samples (6 s run) and 192 000 → 64 000 (4 s run): exactly 1/3 |
| decode | 300 pushes of 20 ms, mean 1.0 ms, p95 5.9 ms, max 29.2 ms, `finish()` 39 ms |
| words | 3 live, 3 from the WAV: `Don't even push.` — one commit, language `en`, identical |
| tap level | peak 0.169, RMS 0.011 over 6 s (someone spoke near the headset) |

So the whole path runs: device open → callbacks → downmix → resample → ring →
20 ms blocks → `Session`, with the tap written as the session is fed, and both
clocks exercised (a 4 s G1-a run and a 6 s G1-b run, both exit 0). On the 6 s run
the microphone caught three words of ambient speech and live and WAV committed the
same three words, in one commit, in the same language — the text path works. It is
not gate 1: three words of room audio is not a 3/10/30 s dictated clip, and one
machine is not three. Evidence: `.scratch/loopback-6s.txt`, `.scratch/loopback-4s-fixed.txt`,
`.scratch/loopback-tap.wav`.

Findings:

1. **rubato's `output_delay()` is not an offset to subtract here.** At 48k→16k it
   reports 21 output frames, and skipping them moved the audio 1.3 ms early and
   threw away the first 1.3 ms of speech — a step at input 24000 landed at output
   7979 instead of 8000. Emitting the stream as it comes out is sample-aligned
   (the same step lands on 7999, pre-ringing from 7989); `the_output_rate…` and
   `a_step_stays_aligned…` pin this. What still has to exist is the tail flush,
   and `a_step_stays_aligned…` asserts it: the last sample is 1.0000093, not
   missing and not faded.
2. **Flush by holding the last sample, not by padding zeros.** With zeros the
   filter's look-ahead fades the end out (the last output sample measured
   `-0.000000`); holding the last real sample keeps the level to the final sample,
   and the emitted length stays exactly `round(input/3)`.
3. **Sample accounting is a real check, and it caught a bug.** The first live run
   reported 98 731 samples for 288 000 device frames (1.027× instead of 1/3): the
   drain after stopping the stream was feeding the whole 8192-sample scratch buffer
   instead of the count read, so stale zeros were resampled. The report now prints
   frames in and samples out per run, and a unit test holds the rate at 341 ± 2 per
   1024-frame chunk with no drift.
4. **`BufferSize::Default` behaves as §6.2 hoped**: WASAPI's `Range { 0 ..=
   u32::MAX }` is unusable, but the default gave a steady 480-frame (10 ms)
   callback, so the device buffer adds one block, not one period of pathology.
5. **Device open is cheap: 10–20 ms to first audio.** §6.3's choice between
   "open on key-down", a warm stream and a pre-roll ring assumed a much larger
   open cost; at this number opening on key-down is affordable, and the pre-roll
   decision in §6.3 stays a Phase 3 call.
6. **Unit tests for the parts that can lie** (§ `resample`, `ring`): ring
   round-trip/overrun/close accounting; step alignment and tail flush; exact 1/3
   output rate per chunk; a 12 kHz tone rejected by more than 34 dB after
   decimation; native 16 kHz passthrough; downmix averaging plus the [-1, 1] and
   NaN contract.

## Gate 1 rule

Run on 3 machines, real microphone, `--langs en` (one language only), 20 ms blocks,
6 threads (min(physical cores - 1, 6)). For each clip, the capture path writes the
exact samples it fed to `Session` to a WAV at the same time it decodes them;
"live" and "WAV" then differ only in how the audio reached the decoder.

**G1-a — pipeline fidelity (strict, must pass).**
Both sides run with a constant clock (`Options { clock: Some(|_| 0.0), .. }`), so
the engine's own scheduling is removed from the comparison.
*Pass:* the live and WAV decodes commit **identical** words with identical commit
boundaries and identical final language, on all three clips (3 s, 10 s, 30 s).
*Measured basis:* 18/18 constant-clock pairs identical here.

**G1-b — shipping configuration (one-word tail tolerance, must pass).**
Both sides run as they ship: measured clock, 6 threads.
*Pass:* word sequences are identical, **or** differ by exactly one word which is
the last committed word (the engine adds or drops a single trailing word — observed
as `can be.` vs `can.`). Anything else fails.
*Measured basis:* the 30 s clip's tolerance is not a guess — 4 of 13 one-thread
pairs and 0 of 5 six-thread pairs disagreed there, always on that one word.
*Stricter on short clips:* the 3 s and 10 s clips must be identical word for word;
0 of 16 measured pairs ever differed there at either thread count. Only the 30 s
clip gets the tolerance, because that is the only length where the flake appeared.

**G1-c — language (must pass).** Final language equals the language asked for on
every clip. Any `Event::Language` other than the start value fails the run; the
gate is not run multi-language.

**G1-d — determinism precondition (must pass).** Re-run
`walkie-phase0 --determinism` on the machine before trusting a mismatch: 0 pairs
may differ under the constant clock. If it fails, the machine is broken or the
engine changed, and a live-vs-WAV difference says nothing about the pipeline. The
command's exit status is exactly this condition — measured-clock pairs are
reported as notes, never as failures.

Reported alongside, not gating: device-open latency (chooses the §6.3 policy) and
end-to-end word latency from key release to injected text.

## Notes for implementation

- Do not compare live text to a WAV that was resampled separately: tap the ring
  after resampling, at the exact point the Session is fed, or the comparison tests
  two resamplers rather than the pipeline.
- The constant clock costs re-decodes (gap 0 means every eligible frame re-decodes;
  a 30 s clip takes ~18 s at 1 thread, ~9 s at 6). That is fine for a gate run and
  is not the shipping configuration.
- `finish()` must flush the rubato tail and compensate `output_delay()`, or the
  first syllable and last word are lost — which the tail-word tolerance would then
  hide. Check the tail case explicitly with G1-a.
