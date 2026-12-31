use super::{Mode, Profile, Selection, Session, Switch, TranslationConfig};
use crate::app::Ptt;
use crate::ai_polish::{self, AiPolishConfig};
use crate::app::Event;
use crate::config::{self, Config};
use crate::history::HistoryStore;
use crate::langs;
#[cfg(target_os = "macos")]
use crate::platform::macos::{inject, tray};
#[cfg(windows)]
use crate::platform::{inject, tray};
use crate::ptt::{End, Utterance};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

fn revision() -> u64 {
    super::BINDINGS.read().unwrap_or_else(|error| error.into_inner()).0
}

pub fn configure(cfg: &mut Config) -> Result<(), String> {
    match cfg.translation.bindings(&cfg.chord) {
        Ok(bindings) => {
            super::install(bindings);
            tray::set_profiles(&cfg.translation);
            Ok(())
        }
        Err(error) => {
            super::install(Vec::new());
            cfg.translation.active_id = None;
            tray::set_profiles(&TranslationConfig::default());
            Err(error)
        }
    }
}

impl TranslationConfig {
    pub fn recording(&self) -> Option<Selection> {
        let index = self.active_index()?;
        let session = Session::next();
        super::ACTIVE.store(session.0, Ordering::Release);
        Some(Selection { index, session, revision: revision() })
    }

    pub fn menu(&self) -> Vec<(String, Switch, bool)> {
        if !self.enabled || !self.profiles.iter().any(|profile| profile.enabled) { return Vec::new(); }
        let revision = revision();
        let active = self.active_index();
        let mut entries = vec![("Dictation".into(), Switch { mode: Mode::Normal, revision }, active.is_none())];
        for (index, profile) in self.profiles.iter().enumerate().filter(|(_, profile)| profile.enabled) {
            let engine = if profile.offline { " · Offline" } else { "" };
            entries.push((format!("{} → {}{engine}", profile.name, profile.target), Switch { mode: Mode::Direct(index), revision }, active == Some(index)));
        }
        entries
    }
}

pub fn switch(request: Switch, cfg: &mut Config, persisted: &mut Config) -> Result<bool, String> {
    if request.revision != revision() || !cfg.translation.enabled { return Ok(false); }
    cfg.translation.bindings(&cfg.chord)?;
    let mut next = cfg.translation.clone();
    if !next.select(request.mode) { return Ok(false); }
    if next.remember && next.active_id != persisted.translation.active_id {
        let candidate = Config { translation: next.clone(), ..persisted.clone() };
        config::save(&candidate)?;
        *persisted = candidate;
    }
    cfg.translation = next;
    tray::set_profiles(&cfg.translation);
    Ok(true)
}

pub fn relay(input: std::sync::mpsc::Receiver<Ptt>, output: Sender<Event>) {
    while let Ok(mut event) = input.recv() {
        if event == Ptt::Prefix {
            match input.recv_timeout(Duration::from_millis(190)) {
                Ok(next @ (Ptt::Switch(_) | Ptt::Cancel)) => event = next,
                Ok(next) => {
                    super::invalidate();
                    if output.send(Event::Ptt(Ptt::Down)).is_err() { break; }
                    event = next;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    super::invalidate();
                    event = Ptt::Down;
                }
                Err(_) => break,
            }
        }
        if event != Ptt::BlockedSelector && output.send(Event::Ptt(event)).is_err() { break; }
    }
}

struct Retire(Session);

impl Drop for Retire {
    fn drop(&mut self) {
        self.0.retire();
    }
}

pub fn save(
    settings: TranslationConfig,
    cfg: &mut Config,
    persisted: &mut Config,
) -> Result<(), String> {
    save_with(settings, cfg, persisted, config::save)
}

fn save_with(
    mut settings: TranslationConfig,
    cfg: &mut Config,
    persisted: &mut Config,
    write: impl FnOnce(&Config) -> Result<(), String>,
) -> Result<(), String> {
    let bindings = settings.validated_bindings(&cfg.chord)?;
    if cfg.offline.enabled {
        let candidate = Config { translation: settings.clone(), ..cfg.clone() };
        crate::offline::validate(&candidate)?;
    }
    if settings.requires_ai_provider() {
        if cfg.ai_polish.model.trim().is_empty() {
            return Err("Save an AI model first".into());
        }
        ai_polish::validate_endpoint(&cfg.ai_polish)?;
    }
    settings.active_id = cfg.translation.active_id.clone();
    settings.reconcile();
    let mut candidate = Config {
        translation: settings.clone(),
        ..persisted.clone()
    };
    if !settings.remember { candidate.translation.active_id = None; }
    write(&candidate)?;
    *persisted = candidate;
    cfg.translation = settings;
    super::install(bindings);
    tray::set_profiles(&cfg.translation);
    Ok(())
}

const RETRY_WINDOW: Duration = Duration::from_secs(60);

fn retry_allowed(
    cfg: &Config,
    profile: &Profile,
    provider: &AiPolishConfig,
    elapsed: Duration,
) -> bool {
    elapsed < RETRY_WINDOW
        && (profile.offline || provider == &cfg.ai_polish)
        && cfg.translation.enabled
        && profile.enabled
        && cfg.translation.profiles.contains(profile)
}

/// Words that were spoken but could not be typed stay available in History, unless
/// they were meant for a protected field.
#[allow(clippy::too_many_arguments)]
fn keep_undelivered(
    history: &mut HistoryStore,
    cfg: &Config,
    target: &inject::Target,
    source: &str,
    text: &str,
    lang: String,
    held_ms: f64,
    reason: &str,
) {
    if text.trim().is_empty() || !target.allows_history() {
        return;
    }
    let words = text.split_whitespace().count();
    let style = cfg.styles.get(target.category);
    history.record(
        target.app_name.clone(), target.category, lang, style, source, text.to_owned(), words,
        held_ms / 1000.0, 0.0, false, reason.to_owned(),
    );
}

struct Job {
    target: inject::Target,
    utterance: Utterance,
    profile: Profile,
    provider: AiPolishConfig,
    stop: Arc<AtomicBool>,
    started: Instant,
    /// The source text is already in History from an earlier failed attempt.
    kept: bool,
}

#[derive(Default)]
pub struct Pipeline {
    generation: u64,
    pending: Option<Job>,
    retry: Option<Job>,
}

impl Pipeline {
    pub fn uses_ai(&self) -> bool {
        self.pending.as_ref().or(self.retry.as_ref()).is_some_and(|job| !job.profile.offline)
    }

    pub fn reset(&mut self) {
        if let Some(job) = self.pending.take() {
            job.stop.store(true, Ordering::Release);
            Session(self.generation).retire();
            tray::set_active(false);
        }
        if self.retry.take().is_some() {
            tray::set_retry(false);
        }
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn expire(&mut self, generation: u64) {
        if generation == self.generation && self.retry.take().is_some() {
            tray::set_retry(false);
        }
    }

    pub fn start(
        &mut self,
        selection: super::Selection,
        utterance: Utterance,
        target: inject::Target,
        cfg: &Config,
        history: &mut HistoryStore,
        tx: &Sender<Event>,
        dry: bool,
    ) -> Result<(), String> {
        if dry {
            return Err("Dry run — translation not sent".into());
        }
        let spoken = |history: &mut HistoryStore, utterance: &Utterance, target: &inject::Target, error: &str| {
            // After `Esc` nothing is kept, exactly like a cancelled dictation.
            if selection.session.check().is_ok() {
                let lang = langs::label(&utterance.lang).to_owned();
                keep_undelivered(history, cfg, target, &utterance.text, &utterance.text, lang, utterance.held_ms, error);
            }
        };
        let profile = match Self::admit(selection, &utterance, cfg) {
            Ok(profile) => profile,
            Err(error) => {
                spoken(history, &utterance, &target, &error);
                return Err(error);
            }
        };
        let job = Job {
            target,
            utterance,
            profile,
            provider: cfg.ai_polish.clone(),
            stop: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
            kept: false,
        };
        if let Err(error) = Self::dispatch(selection.session, &job, cfg, tx) {
            spoken(history, &job.utterance, &job.target, &error);
            return Err(error);
        }
        self.generation = selection.session.0;
        self.pending = Some(job);
        tray::set_active(true);
        Ok(())
    }

    /// The profile to translate with, if this recording may be translated at all.
    fn admit(selection: super::Selection, utterance: &Utterance, cfg: &Config) -> Result<Profile, String> {
        if utterance.end != End::Released || utterance.text.trim().is_empty() {
            return Err("No complete dictation to translate".into());
        }
        if selection.revision != revision() {
            return Err("Translation shortcuts changed — try again".into());
        }
        cfg.translation
            .profiles
            .get(selection.index)
            .filter(|profile| cfg.translation.enabled && profile.enabled)
            .cloned()
            .ok_or_else(|| "Translation profile is no longer enabled".into())
    }

    pub fn retry(&mut self, cfg: &Config, tx: &Sender<Event>) -> Result<(), String> {
        let mut job = self.retry.take().ok_or("No recent failed translation")?;
        if !retry_allowed(cfg, &job.profile, &job.provider, job.started.elapsed()) {
            tray::set_retry(false);
            return Err("Translation expired or settings changed".into());
        }
        let session = Session::next();
        if super::ACTIVE
            .compare_exchange(0, session.0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.retry = Some(job);
            return Err("Another translation is active".into());
        }
        #[cfg(windows)]
        inject::restore_retry_target(&job.target);
        if let Err(error) = Self::dispatch(session, &job, cfg, tx) {
            session.retire();
            self.retry = Some(job);
            return Err(error);
        }
        tray::set_retry(false);
        job.started = Instant::now();
        self.generation = session.0;
        self.pending = Some(job);
        tray::set_active(true);
        Ok(())
    }

    fn dispatch(
        session: Session,
        job: &Job,
        cfg: &Config,
        tx: &Sender<Event>,
    ) -> Result<(), String> {
        session.check()?;
        inject::validate_for_send(&job.target, 0)?;
        session.check()?;
        let generation = session.0;
        let sender = tx.clone();
        let profile = job.profile.clone();
        let text = job.utterance.text.clone();
        let provider = job.provider.clone();
        let source = job.utterance.lang.clone();
        let stop = job.stop.clone();
        let seconds = cfg.translation.timeout_secs;
        let worker = std::thread::Builder::new().name("walkie-translate".into());
        let worker = if profile.offline { worker.stack_size(8 * 1024 * 1024) } else { worker };
        worker
            .spawn(move || {
                let result = if profile.offline {
                    session.check().and_then(|_| profile.translate_offline(&source, &text, &stop))
                } else {
                    ai_polish::translate_session(Some(session), &text, &profile, &provider, seconds)
                };
                let _ = sender.send(Event::Translated(generation, result));
            })
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn finish(
        &mut self,
        generation: u64,
        result: Result<String, String>,
        cfg: &Config,
        history: &mut HistoryStore,
        tx: &Sender<Event>,
    ) -> Option<Result<String, String>> {
        if generation != self.generation {
            return None;
        }
        let mut job = self.pending.take()?;
        tray::set_active(false);
        let session = Session(generation);
        let _retire = Retire(session);
        if let Err(error) = session.check() {
            return Some(Err(error));
        }
        if (!job.profile.offline && job.provider != cfg.ai_polish)
            || !cfg.translation.enabled
            || !cfg.translation.profiles.contains(&job.profile)
        {
            return Some(Err("Settings changed — translation discarded".into()));
        }
        let text = match result {
            Ok(text) => text,
            Err(error) => {
                let source = &job.utterance;
                if !job.kept {
                    keep_undelivered(
                        history, cfg, &job.target, &source.text, &source.text,
                        langs::label(&source.lang).into(), source.held_ms, &format!("Not translated: {error}"),
                    );
                    job.kept = true;
                }
                let sender = tx.clone();
                job.started = Instant::now();
                self.retry = Some(job);
                tray::set_retry(true);
                std::thread::spawn(move || {
                    std::thread::sleep(RETRY_WINDOW);
                    let _ = sender.send(Event::ExpireTranslation(generation));
                });
                return Some(Err(format!(
                    "{error} · Retry Translation from the tray within 60 seconds"
                )));
            }
        };
        if let Err(error) = inject::validate_for_send(&job.target, 0).and_then(|_| session.check())
        {
            if session.check().is_err() {
                return Some(Err(error));
            }
            keep_undelivered(
                history, cfg, &job.target, &job.utterance.text, &text,
                job.profile.target, job.utterance.held_ms, &error,
            );
            return Some(Err(error));
        }
        job.target.translation = Some(session);
        let mut output = text.clone();
        if cfg.trailing_space {
            output.push(' ');
        }
        let delivery = inject::deliver(&output, &job.target, cfg.delivery_mode);
        if delivery.is_err() {
            if let Err(error) = session
                .check()
                .and_then(|_| inject::validate_for_send(&job.target, 0))
            {
                return Some(Err(error));
            }
        }
        if !job.target.allows_history() {
            return Some(delivery.map(|_| "Translation delivered without saving to History".into()));
        }
        let elapsed = job.started.elapsed().as_millis();
        let utterance = job.utterance;
        let name = job.profile.name;
        let words = text.split_whitespace().count();
        let wrote_ms = utterance.release_to_text_ms + elapsed as f64;
        history.record(
            job.target.app_name,
            job.target.category,
            job.profile.target,
            cfg.styles.get(job.target.category),
            &utterance.text,
            text,
            words,
            utterance.held_ms / 1000.0,
            wrote_ms,
            delivery.is_ok(),
            format!("Translation · {name}"),
        );
        Some(
            delivery
                .map(|_| format!("{name} · translated in {elapsed} ms"))
                .map_err(|error| format!("{error} · Translation available in History for Copy")),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routed(events: &[Ptt]) -> Vec<Ptt> {
        let (input, source) = std::sync::mpsc::channel();
        let (output, sink) = std::sync::mpsc::channel();
        for event in events { input.send(*event).unwrap(); }
        drop(input);
        relay(source, output);
        sink.into_iter().map(|event| match event {
            Event::Ptt(event) => event,
            _ => panic!("unexpected event"),
        }).collect()
    }

    #[test]
    fn selector_taps_never_start_a_recording_or_swallow_the_next_hold() {
        let switch = Ptt::Switch(Switch { mode: Mode::Cycle, revision: revision() });
        let up = Ptt::Up(Instant::now());
        assert_eq!(routed(&[Ptt::Prefix, switch, switch, Ptt::Prefix, up]),
                   [switch, switch, Ptt::Down, up]);
        let gap = Ptt::PendingGap(Instant::now());
        assert_eq!(routed(&[Ptt::Prefix, gap, Ptt::HandsFree, Ptt::BlockedSelector, up]),
                   [Ptt::Down, gap, Ptt::HandsFree, up]);
    }

    #[test]
    fn menu_tracks_enabled_profiles_and_rejects_stale_commands() {
        let mut cfg = Config::default();
        assert!(cfg.translation.menu().is_empty());
        cfg.translation.enabled = true;
        cfg.translation.profiles[0].enabled = false;
        cfg.translation.select(Mode::Cycle);
        let menu = cfg.translation.menu();
        assert_eq!(menu.iter().filter(|entry| entry.2).count(), 1);
        assert!(menu[1].2);
        assert_eq!(menu[1].1.mode, Mode::Direct(1));
        let mut stale = menu[0].1;
        stale.revision = stale.revision.wrapping_sub(1);
        let mut persisted = cfg.clone();
        assert!(!switch(stale, &mut cfg, &mut persisted).unwrap());
        assert_eq!(cfg.translation.active_index(), Some(1));
    }

    #[test]
    fn stale_editor_preserves_only_the_current_enabled_mode_when_remembering() {
        let mut cfg = Config::default();
        cfg.translation.enabled = true;
        let mut persisted = cfg.clone();
        let mut editor = cfg.translation.clone();
        cfg.translation.select(Mode::Direct(2));
        editor.select(Mode::Direct(0));
        editor.profiles.reverse();
        for (remember, enabled, expected) in [
            (false, true, None), (true, true, Some("technical")), (true, false, None),
        ] {
            editor.remember = remember;
            editor.profiles.iter_mut().find(|profile| profile.id == "technical").unwrap().enabled = enabled;
            let result = save_with(editor.clone(), &mut cfg, &mut persisted, |candidate| {
                assert_eq!(candidate.translation.active_id.as_deref(), expected);
                Err("stop before applying".into())
            });
            assert_eq!(result, Err("stop before applying".into()));
            assert_eq!(cfg.translation.active_id.as_deref(), Some("technical"));
        }
    }

    #[test]
    fn failed_profile_save_keeps_runtime_and_persisted_settings() {
        let mut config = Config::default();
        let mut persisted = config.clone();
        persisted.device = Some("persisted microphone".to_owned());
        let mut draft = config.translation.clone();
        draft.timeout_secs = 18;
        let result = save_with(draft, &mut config, &mut persisted, |candidate| {
            assert_eq!(candidate.translation.timeout_secs, 18);
            assert_eq!(candidate.device.as_deref(), Some("persisted microphone"));
            Err("disk full".to_owned())
        });
        assert_eq!(result, Err("disk full".to_owned()));
        assert_eq!(config.translation, TranslationConfig::default());
        assert_eq!(persisted.translation, config.translation);
    }

    #[test]
    fn profile_save_rejects_a_collision_with_the_selection_shortcut() {
        let mut cfg = Config { chord: "F9".into(), ..Config::default() };
        cfg.offline.enabled = true;
        cfg.offline.shortcut = "F8".into();
        let mut persisted = cfg.clone();
        let mut draft = TranslationConfig { enabled: true, ..Default::default() };
        draft.profiles[0].offline = true;
        draft.profiles[0].shortcut = "F8".into();
        let result = save_with(draft, &mut cfg, &mut persisted, |_| panic!("unexpected write"));
        assert!(result.unwrap_err().contains("conflict"));
        assert!(!cfg.translation.enabled && !persisted.translation.enabled);
    }

    #[test]
    fn offline_profile_can_be_saved_and_retried_without_an_ai_provider() {
        let mut cfg = Config::default();
        cfg.ai_polish.enabled = true;
        cfg.ai_polish.model.clear();
        cfg.ai_polish.endpoint.clear();
        let mut persisted = cfg.clone();
        let mut draft = TranslationConfig { enabled: true, ..Default::default() };
        draft.profiles[0].offline = true;
        draft.profiles[0].instruction.clear();
        for count in [2, 1] {
            draft.profiles.truncate(count);
            let result = save_with(draft.clone(), &mut cfg, &mut persisted, |candidate| {
                assert!(candidate.translation.profiles[0].offline);
                Err("stop before applying".into())
            });
            assert_eq!(result, Err("stop before applying".into()));
        }
        cfg.translation = draft;
        let provider = cfg.ai_polish.clone();
        cfg.ai_polish.model.push_str("changed");
        let profile = cfg.translation.profiles[0].clone();
        assert!(retry_allowed(&cfg, &profile, &provider, Duration::ZERO));
        cfg.translation.profiles[0].offline = false;
        assert!(!retry_allowed(&cfg, &profile, &provider, Duration::ZERO));
    }

    #[test]
    fn retry_requires_same_enabled_profile_provider_and_unexpired_deadline() {
        let mut config = Config::default();
        config.translation.enabled = true;
        let profile = config.translation.profiles[0].clone();
        let provider = config.ai_polish.clone();
        let eligible = |config: &Config, seconds| {
            retry_allowed(config, &profile, &provider, Duration::from_secs(seconds))
        };
        assert!(eligible(&config, 59));
        assert!(!eligible(&config, 60));
        config.translation.enabled = false;
        assert!(!eligible(&config, 0));
        config.translation.enabled = true;
        config.translation.profiles[0].target = "German".into();
        assert!(!eligible(&config, 0));
        config.translation.profiles[0] = profile.clone();
        config.ai_polish.model.push_str("-changed");
        assert!(!eligible(&config, 0));
    }

    #[test]
    fn old_completion_cannot_cancel_newer_translation() {
        let first = Session::next();
        let next = Session::next();
        let active = std::sync::atomic::AtomicU64::new(next.0);
        first.retire_from(&active);
        assert_eq!(active.load(Ordering::Acquire), next.0);
        next.retire_from(&active);
        assert_eq!(active.load(Ordering::Acquire), 0);
    }
}
