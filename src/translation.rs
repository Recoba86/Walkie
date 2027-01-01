#[cfg(windows)]
use crate::platform::hotkey::Chord;
#[cfg(target_os = "macos")]
use crate::platform::macos::hotkey::Chord;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub shortcut: String,
    pub target: String,
    pub instruction: String,
    /// Existing profiles use their configured AI provider until explicitly changed.
    #[serde(default)]
    pub offline: bool,
    pub enabled: bool,
    #[serde(default = "include_in_cycle")]
    pub in_cycle: bool,
}

fn include_in_cycle() -> bool { true }

#[cfg(any(windows, target_os = "macos"))]
impl Profile {
    fn offline_target(&self) -> Result<&'static str, String> {
        crate::offline::language_code(&self.target)
            .ok_or_else(|| format!("{} needs a supported offline target language or code", self.name))
    }

    fn translate_offline(
        &self,
        source: &str,
        text: &str,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<String, String> {
        if stop.load(Ordering::Acquire) {
            return Err("Translation cancelled".into());
        }
        let target = self.offline_target()?;
        let source = crate::offline::language_code(source)
            .ok_or("The speech language is unsupported for offline translation")?;
        if crate::tiny::normalize(source) == crate::tiny::normalize(target) {
            return Ok(text.to_owned());
        }
        let translated = crate::offline::translate(source, target, text, stop)?;
        if translated.trim().is_empty() || translated.contains('\0') {
            return Err("Offline translation returned no usable text".into());
        }
        Ok(translated)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode { Cycle, Normal, Direct(usize) }

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TranslationConfig {
    pub enabled: bool,
    pub timeout_secs: u64,
    pub profiles: Vec<Profile>,
    pub cycle_shortcut: String,
    pub remember: bool,
    pub active_id: Option<String>,
}

impl<'de> Deserialize<'de> for TranslationConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Saved {
            enabled: bool,
            timeout_secs: Option<u64>,
            profiles: Option<Vec<Profile>>,
            cycle_shortcut: Option<String>,
            remember: bool,
            active_id: Option<String>,
        }
        let saved = Saved::deserialize(deserializer)?;
        let mut settings = Self { enabled: saved.enabled, remember: saved.remember, ..Self::default() };
        if let Some(timeout) = saved.timeout_secs { settings.timeout_secs = timeout; }
        if let Some(profiles) = saved.profiles { settings.profiles = profiles; }
        if let Some(shortcut) = saved.cycle_shortcut {
            settings.cycle_shortcut = shortcut;
        } else {
            for profile in &mut settings.profiles {
                let old = match profile.id.as_str() {
                    "natural" => ["fn+b", "fn+n", "ctrl+alt+n"].as_slice(),
                    "professional" => &["fn+p", "ctrl+alt+p"],
                    "technical" => &["fn+t", "ctrl+alt+t"],
                    "prompt" => &["fn+i", "fn+a", "ctrl+alt+a"],
                    "short" => &["fn+s", "ctrl+alt+s"],
                    _ => &[],
                };
                if old.iter().any(|key| key.starts_with("fn") == cfg!(target_os = "macos") && key.eq_ignore_ascii_case(profile.shortcut.trim())) {
                    profile.shortcut.clear();
                }
            }
        }
        if saved.remember { settings.active_id = saved.active_id; }
        settings.reconcile();
        Ok(settings)
    }
}

impl Default for TranslationConfig {
    fn default() -> Self {
        let profiles = [
            ("natural", "Natural", "Use natural, conversational language for everyday chat."),
            ("professional", "Professional", "Use polite, professional business language. Do not invent a salutation or signature."),
            ("technical", "Technical", "Use precise developer terminology, preserving technical names and identifiers."),
            ("prompt", "AI Prompt", "Organize the speaker's request as a clear AI prompt. Include only stated requirements. Never add implementation choices, assumptions, tests or extra tasks. Do not answer the prompt."),
            ("short", "Short & Clear", "Be brief and direct. Retain all important details and constraints."),
        ].into_iter().map(|(id, name, instruction)| Profile {
            id: id.into(), name: name.into(), shortcut: String::new(), in_cycle: true,
            target: "English".into(), instruction: instruction.into(), enabled: true, offline: false,
        }).collect();
        Self {
            enabled: false,
            timeout_secs: 15,
            profiles,
            cycle_shortcut: if cfg!(target_os = "macos") { "Fn+B" } else { "Ctrl+Alt+B" }.into(),
            remember: false,
            active_id: None,
        }
    }
}

pub fn compact_badge(name: &str) -> String {
    if name.chars().count() > 14 {
        format!(
            "{}…",
            name.chars()
                .take(13)
                .collect::<String>()
                .to_ascii_uppercase()
        )
    } else {
        name.to_ascii_uppercase()
    }
}

impl TranslationConfig {
    /// Mixed profiles remain usable when the AI provider is not configured.
    /// AI requests still check the provider at dispatch.
    pub fn requires_ai_provider(&self) -> bool {
        self.enabled
            && self.profiles.iter().any(|p| p.enabled)
            && !self.profiles.iter().any(|p| p.enabled && p.offline)
    }

    pub fn switch_hint(&self, primary: &str) -> String {
        let shortcut = self.cycle_shortcut.trim();
        if !self.enabled || !self.profiles.iter().any(|profile| profile.enabled) {
            "Enable translation and at least one profile to switch modes.".into()
        } else if shortcut.is_empty() || self.cycle_indices().next().is_none() {
            format!("Select a profile from the Walkie menu, then hold {primary} to speak.")
        } else {
            format!("Press {shortcut} to cycle profiles, then hold {primary} to speak.")
        }
    }

    pub fn active_index(&self) -> Option<usize> {
        let id = self.active_id.as_deref()?;
        self.profiles.iter().position(|profile| self.enabled && profile.enabled && profile.id == id)
    }

    pub fn reconcile(&mut self) {
        if self.active_index().is_none() { self.active_id = None; }
    }

    fn cycle_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.profiles.iter().enumerate().filter_map(|(index, profile)| {
            (self.enabled && profile.enabled && profile.in_cycle).then_some(index)
        })
    }

    pub fn select(&mut self, mode: Mode) -> bool {
        if !self.enabled { return false; }
        let next = match mode {
            Mode::Normal => None,
            Mode::Direct(index) => {
                if !self.profiles.get(index).is_some_and(|profile| profile.enabled) { return false; }
                Some(index)
            }
            Mode::Cycle => {
                let current = self.active_index().filter(|&index| self.profiles[index].in_cycle);
                if self.active_id.is_some() && current.is_none() { None }
                else { self.cycle_indices().find(|&index| current.is_none_or(|active| index > active)) }
            }
        };
        self.active_id = next.map(|index| self.profiles[index].id.clone());
        true
    }

    pub fn move_profile(&mut self, index: usize, delta: isize) -> usize {
        let destination = index.saturating_add_signed(delta).min(self.profiles.len() - 1);
        self.profiles.swap(index, destination);
        destination
    }

    pub fn label(&self) -> String {
        let active = self.active_index();
        let name = active.map_or("Dictation", |index| self.profiles[index].name.as_str());
        let place = match active {
            Some(index) => self.cycle_indices().position(|position| position == index).map(|pos| pos + 2),
            None => Some(1),
        };
        let name = if name.chars().count() > 16 { format!("{}…", name.chars().take(15).collect::<String>()) } else { name.into() };
        match place {
            Some(position) => format!("{name} · {position}/{}", self.cycle_indices().count() + 1),
            None => name,
        }
    }

    pub fn profile_badge(&self, index: usize) -> String {
        let Some(profile) = self.profiles.get(index) else { return "DICT".into() };
        #[cfg(any(windows, target_os = "macos"))]
        if profile.offline {
            return profile
                .offline_target()
                .ok()
                .and_then(crate::tiny::normalize)
                .unwrap_or("OFF")
                .to_ascii_uppercase();
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        if profile.offline {
            return "OFF".into();
        }
        match profile.id.as_str() {
            "natural" if profile.target.trim().eq_ignore_ascii_case("English") => "EN".into(),
            "natural" => "NAT".into(),
            "professional" => "PRO".into(),
            "technical" => "DEV".into(),
            "prompt" => "AI".into(),
            "short" => "S".into(),
            _ => format!(
                "C{}",
                1 + self.profiles[..index]
                    .iter()
                    .filter(|item| item.id.starts_with("custom-"))
                    .count()
            ),
        }
    }

    pub fn badge(&self) -> String {
        self.active_index()
            .map(|index| self.profile_badge(index))
            .unwrap_or_else(|| "DICT".into())
    }

    pub fn submit(&self, tx: &std::sync::mpsc::Sender<crate::app::Event>) -> Result<u64, String> {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        tx.send(crate::app::Event::Cmd(crate::app::Cmd::SaveTranslations(
            id,
            self.clone(),
        )))
        .map_err(|_| "Could not reach Walkie — settings not saved".to_owned())?;
        Ok(id)
    }

    pub fn reset_or_delete(&mut self, index: usize) -> usize {
        if let Some(preset) = Self::default()
            .profiles
            .into_iter()
            .find(|preset| preset.id == self.profiles[index].id)
        {
            self.profiles[index] = preset;
        } else {
            self.profiles.remove(index);
            if self.profiles.is_empty() {
                self.profiles = Self::default().profiles;
            }
        }
        self.reconcile();
        index.min(self.profiles.len() - 1)
    }

    pub fn reset_label(&self, index: usize) -> &'static str {
        if Self::default()
            .profiles
            .iter()
            .any(|profile| profile.id == self.profiles[index].id)
        {
            "Reset"
        } else {
            "Delete"
        }
    }

    pub fn add(&mut self) -> usize {
        self.profiles.push(self.add_custom());
        self.profiles.len() - 1
    }

    pub fn add_custom(&self) -> Profile {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = loop {
            let suffix = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let candidate = format!("custom-{suffix}");
            if self.active_id.as_ref() != Some(&candidate)
                && self.profiles.iter().all(|profile| profile.id != candidate)
            {
                break candidate;
            }
        };
        Profile {
            id,
            name: "New profile".into(),
            shortcut: String::new(),
            target: "English".into(),
            instruction: "Write clearly and naturally.".into(),
            offline: false,
            enabled: true,
            in_cycle: true,
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn bindings(&self, primary: &str) -> Result<Vec<(Chord, Mode)>, String> {
        self.validated_bindings(primary)
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn validated_bindings(&self, primary: &str) -> Result<Vec<(Chord, Mode)>, String> {
        if !self.enabled { return Ok(Vec::new()); }
        if self.profiles.iter().any(|p| p.enabled && !p.offline) && !(1..=60).contains(&self.timeout_secs) {
            return Err("Timeout must be 1–60 seconds".into());
        }
        let primary = Chord::parse(primary)?;
        let mut bindings = Vec::new();
        for (index, profile) in self.profiles.iter().enumerate() {
            if profile.id.is_empty()
                || self.profiles[..index]
                    .iter()
                    .any(|other| other.id == profile.id)
            {
                return Err("Duplicate or missing profile ID".into());
            }
            if !profile.enabled {
                continue;
            }
            if profile.offline {
                if profile.name.trim().is_empty() {
                    return Err(format!("Profile {} needs a name", index + 1));
                }
                profile.offline_target()?;
            } else if profile.name.trim().is_empty()
                || profile.target.trim().is_empty()
                || profile.instruction.trim().is_empty()
            {
                return Err(format!(
                    "Profile {} needs a name, target language and instructions",
                    index + 1
                ));
            }
        }
        if !self.profiles.iter().any(|profile| profile.enabled) { return Ok(bindings); }
        let direct = self.profiles.iter().enumerate().filter(|(_, profile)| profile.enabled && !profile.shortcut.trim().is_empty())
            .map(|(index, profile)| (profile.name.as_str(), profile.shortcut.as_str(), Mode::Direct(index)));
        let cycle = (!self.cycle_shortcut.trim().is_empty() && self.cycle_indices().next().is_some())
            .then_some(("Cycle", self.cycle_shortcut.as_str(), Mode::Cycle));
        for (name, shortcut, mode) in cycle.into_iter().chain(direct) {
            let chord = Chord::parse(shortcut).map_err(|error| format!("{name}: {error}"))?;
            #[cfg(windows)]
            if chord.vk == 0xFF {
                return Err("Fn is not a reliable Windows key. Choose a visible shortcut such as Ctrl+Alt+B.".into());
            }
            if chord.reserves_escape() {
                return Err("Escape is reserved for cancellation".into());
            }
            if self.enabled {
                if chord == primary || chord.blocks(primary) {
                    return Err(format!(
                        "{} conflicts with the dictation shortcut",
                        chord.describe()
                    ));
                }
                if let Some((other, _)) = bindings.iter().find(|(other, _)| {
                    chord == *other || chord.blocks(*other) || other.blocks(chord)
                }) {
                    return Err(format!(
                        "{} conflicts with {}",
                        chord.describe(),
                        other.describe()
                    ));
                }
                bindings.push((chord, mode));
            }
        }
        Ok(bindings)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub index: usize,
    revision: u64,
    pub session: Session,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session(u64);

static NEXT: AtomicU64 = AtomicU64::new(1);
static ACTIVE: AtomicU64 = AtomicU64::new(0);

impl Session {
    fn next() -> Self {
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    pub fn check(self) -> Result<(), String> {
        if ACTIVE.load(Ordering::Acquire) == self.0 {
            Ok(())
        } else {
            Err("Translation cancelled".into())
        }
    }

    pub fn retire(self) {
        self.retire_from(&ACTIVE);
    }

    fn retire_from(self, active: &AtomicU64) {
        let _ = active.compare_exchange(self.0, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

pub fn invalidate() -> bool {
    ACTIVE.swap(0, Ordering::AcqRel) != 0
}

/// `Esc` while nothing is being recorded: withdraw the translation or the polished
/// dictation that is on its way. Returns whether there was one.
#[cfg(any(windows, target_os = "macos"))]
pub fn cancel_pending() -> bool {
    let polishing = crate::dictation::cancel();
    invalidate() || polishing
}

#[cfg(any(windows, target_os = "macos"))]
static BINDINGS: std::sync::RwLock<(u64, Vec<(Chord, Mode)>)> =
    std::sync::RwLock::new((0, Vec::new()));

#[cfg(any(windows, target_os = "macos"))]
pub fn install(bindings: Vec<(Chord, Mode)>) {
    let mut current = BINDINGS.write().unwrap_or_else(|err| err.into_inner());
    *current = (current.0.wrapping_add(1), bindings);
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn matching(matches: impl Fn(&Chord) -> bool) -> Option<(Chord, Switch)> {
    let current = BINDINGS.try_read().ok()?;
    let (chord, mode) = current.1.iter().find(|(chord, _)| matches(chord))?;
    Some((*chord, Switch { mode: *mode, revision: current.0 }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Switch { mode: Mode, revision: u64 }

/// One saved output entry rendered by native translation pages (Dictation first,
/// followed by every saved profile in its original saved order).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OutputRow {
    pub index: Option<usize>,
    pub badge: String,
    pub name: String,
    pub detail: String,
    pub active: bool,
    pub request: Option<Switch>,
}

/// Extract a validated lowercase remote HTTPS hostname with no DNS, I/O, path,
/// query, fragment, or userinfo credentials.
fn safe_external_host(endpoint: &str) -> Option<String> {
    let trimmed = endpoint.trim();
    if !trimmed.get(..8)?.eq_ignore_ascii_case("https://") {
        return None;
    }
    let rest = &trimmed[8..];
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let (addr, tail) = after_open.split_once(']')?;
        if !tail.is_empty() {
            let port = tail.strip_prefix(':')?;
            if port.is_empty()
                || !port.bytes().all(|b| b.is_ascii_digit())
                || port.parse::<u16>().ok().filter(|&p| p > 0).is_none()
            {
                return None;
            }
        }
        let ipv6: std::net::Ipv6Addr = addr.parse().ok()?;
        if crate::ai_polish::is_forbidden_remote_ip(std::net::IpAddr::V6(ipv6)) {
            return None;
        }
        return Some(ipv6.to_string());
    } else if let Some((h, port)) = authority.rsplit_once(':') {
        if port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().ok().filter(|&p| p > 0).is_none()
        {
            return None;
        }
        h
    } else {
        authority
    };

    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.len() > 253 {
        return None;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if crate::ai_polish::is_forbidden_remote_ip(ip) {
            return None;
        }
        return Some(ip.to_string());
    }
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
    }
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return None;
    }
    Some(lower)
}

fn ai_route(ai: &crate::ai_polish::AiPolishConfig) -> String {
    match ai.provider {
        crate::ai_polish::AiProvider::Ollama => "Local server".into(),
        crate::ai_polish::AiProvider::OpenAiCompat => match safe_external_host(&ai.endpoint) {
            Some(host) => format!("External API ({host})"),
            None => "External API".into(),
        },
    }
}

fn dictation_detail(
    ai: &crate::ai_polish::AiPolishConfig,
    styles: &crate::polish::StyleMap,
) -> String {
    if !ai.enabled {
        return "Same language · On device".into();
    }
    if ai.model.trim().is_empty() {
        return "Same language · On device · AI Polish needs model".into();
    }
    let route = ai_route(ai);
    let mut runs_clean = false;
    let mut runs_formal = false;
    let mut any_offline = false;
    for &cat in crate::polish::AppCategory::ALL {
        let style = styles.get(cat);
        if crate::ai_polish::should_run(ai, style) {
            match style {
                crate::polish::WritingStyle::Clean => runs_clean = true,
                crate::polish::WritingStyle::Formal => runs_formal = true,
                crate::polish::WritingStyle::AsSpoken => {}
            }
        } else {
            any_offline = true;
        }
    }
    if !runs_clean && !runs_formal {
        return "Same language · On device · AI Polish inactive".into();
    }
    if ai.normal_only {
        return if any_offline {
            format!("{route} · AI Polish (Clean) · On device otherwise")
        } else {
            format!("{route} · AI Polish (Normal)")
        };
    }
    if !any_offline {
        return format!("Same language · {route} · AI Polish");
    }
    let scope = match (runs_clean, runs_formal) {
        (true, true) => "Clean & Formal",
        (true, false) => "Clean",
        (false, true) => "Formal",
        (false, false) => return "Same language · On device · AI Polish inactive".into(),
    };
    format!("Same language · On device · AI Polish ({scope}) · {route}")
}

fn profile_detail(
    translation_enabled: bool,
    ai: &crate::ai_polish::AiPolishConfig,
    profile: &Profile,
    bindings_ok: bool,
) -> String {
    let target = profile.target.trim();
    let route = if profile.offline {
        "On device".to_owned()
    } else {
        ai_route(ai)
    };
    let mut parts: Vec<&str> = Vec::with_capacity(3);
    if !target.is_empty() {
        parts.push(target);
    }
    parts.push(&route);
    if !profile.enabled {
        parts.push("Disabled");
    } else if !translation_enabled {
        parts.push("Translation off");
    } else if !bindings_ok {
        parts.push("Unavailable");
    }
    parts.join(" · ")
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn build_output_rows(cfg: &crate::config::Config, revision: u64, bindings_ok: bool) -> Vec<OutputRow> {
    let translation = &cfg.translation;
    let ai = &cfg.ai_polish;
    let active = translation.active_index();
    let can_switch = translation.enabled && bindings_ok;
    let mut rows = Vec::with_capacity(translation.profiles.len() + 1);
    rows.push(OutputRow {
        index: None,
        badge: "DICT".into(),
        name: "Dictation".into(),
        detail: dictation_detail(ai, &cfg.styles),
        active: active.is_none(),
        request: (can_switch && active.is_some())
            .then_some(Switch { mode: Mode::Normal, revision }),
    });
    for (index, profile) in translation.profiles.iter().enumerate() {
        let trimmed = profile.name.trim();
        let name = if trimmed.is_empty() {
            format!("Profile {}", index + 1)
        } else {
            trimmed.to_owned()
        };
        let is_active = active == Some(index);
        let request = (can_switch && profile.enabled && !is_active)
            .then_some(Switch { mode: Mode::Direct(index), revision });
        rows.push(OutputRow {
            index: Some(index),
            badge: translation.profile_badge(index),
            name,
            detail: profile_detail(translation.enabled, ai, profile, bindings_ok),
            active: is_active,
            request,
        });
    }
    rows
}

pub fn test_profile(
    config: &crate::ai_polish::AiPolishConfig,
    profile: &Profile,
    seconds: u64,
) -> Result<String, String> {
    if profile.offline {
        #[cfg(any(windows, target_os = "macos"))]
        {
            let started = std::time::Instant::now();
            let (source, sample) = if crate::tiny::normalize(profile.offline_target()?) == Some("en") {
                ("fa", "لطفاً قبل از ساعت چهار گزارش را برای سارا بفرست.")
            } else {
                ("en", "Please send the report to Sara before four.")
            };
            let text = profile.translate_offline(source, sample, &std::sync::atomic::AtomicBool::new(false))?;
            return Ok(format!("Offline · {} ms · {}", started.elapsed().as_millis(), text.trim()));
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        return Err("Offline translation is unavailable on this platform".into());
    }
    if profile.target.trim().is_empty() || profile.instruction.trim().is_empty() || !(1..=60).contains(&seconds) {
        return Err("Enter a target language, style instructions and a timeout of 1–60 seconds.".into());
    }
    let started = std::time::Instant::now();
    let sample = "لطفاً قبل از ساعت چهار گزارش اردیبهشت رو برای سارا بفرست. برای مشتری نفرست.";
    match crate::ai_polish::translate_session(None, sample, profile, config, seconds) {
        Ok(text) => Ok(format!("{} ms · {}", started.elapsed().as_millis(), text.trim())),
        Err(error) => Err(format!("Translation failed: {error}")),
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod runtime;
#[cfg(any(windows, target_os = "macos"))]
pub use runtime::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    #[ignore = "requires installed English source and Persian target packs"]
    fn offline_profile_translates_with_no_provider() {
        assert!(crate::tiny::installed("en").0 && crate::tiny::installed("fa").1);
        let profile = Profile {
            offline: true,
            target: "Persian".into(),
            ..Profile::default()
        };
        let provider = crate::ai_polish::AiPolishConfig {
            model: String::new(),
            endpoint: String::new(),
            ..Default::default()
        };
        let result = test_profile(&provider, &profile, 0).unwrap();
        assert!(result.chars().any(|c| ('\u{0600}'..='\u{06ff}').contains(&c)));
        assert!(crate::ai_polish::translate_session(None, "Private", &profile, &provider, 5)
            .unwrap_err().contains("Offline"));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn mixed_cycle_keeps_legacy_profiles_and_validates_local_targets_only() {
        let legacy: Profile = serde_json::from_str(r#"{"id":"natural","target":"English"}"#).unwrap();
        assert!(!legacy.offline);
        let mut settings = TranslationConfig { enabled: true, ..Default::default() };
        settings.profiles.truncate(2);
        assert!(settings.requires_ai_provider());
        settings.profiles[0].offline = true;
        assert!(!settings.requires_ai_provider());
        settings.profiles[0].target = "Persian".into();
        settings.profiles[0].instruction.clear();
        let mut settings: TranslationConfig = serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        assert!(settings.bindings("F9").is_ok());
        assert!(settings.select(Mode::Cycle));
        assert_eq!(settings.badge(), "FA");
        assert!(settings.select(Mode::Cycle));
        assert_eq!(settings.badge(), "PRO");
        let local = &mut settings.profiles[0];
        let stop = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(local.translate_offline("fa", "سلام", &stop).unwrap(), "سلام");
        stop.store(true, Ordering::Release);
        assert!(local.translate_offline("en", "Hello", &stop).is_err());
        local.target = "invalid language".into();
        assert!(test_profile(&Default::default(), local, 0).unwrap_err().contains("offline target"));
        assert!(settings.bindings("F9").is_err());
    }

    #[test]
    fn invalid_sample_is_an_error_without_contacting_a_provider() {
        let profile = &TranslationConfig::default().profiles[0];
        assert!(test_profile(&Default::default(), profile, 0).is_err());
    }

    #[test]
    fn cycle_guide_only_advertises_available_shortcuts() {
        let mut cfg = TranslationConfig { cycle_shortcut: "F8".into(), ..Default::default() };
        assert!(!cfg.switch_hint("F9").contains("F8"));
        cfg.enabled = true;
        assert!(cfg.switch_hint("F9").contains("F8"));
        cfg.profiles.iter_mut().for_each(|profile| profile.in_cycle = false);
        assert!(!cfg.switch_hint("F9").contains("F8"));
        cfg.profiles[0].in_cycle = true;
        cfg.cycle_shortcut.clear();
        assert!(cfg.switch_hint("F9").contains("menu"));
    }

    #[test]
    fn cycle_skips_excluded_and_disabled_and_tracks_stable_ids() {
        let mut config = TranslationConfig { enabled: true, ..Default::default() };
        config.profiles.truncate(3);
        config.profiles[0].enabled = false;
        config.profiles[1].in_cycle = false;
        let custom = config.add();
        assert!(config.select(Mode::Cycle));
        assert_eq!(config.active_id.as_deref(), Some("technical"));
        config.profiles.swap(0, 2);
        assert_eq!(config.active_index(), Some(0));
        assert!(config.select(Mode::Cycle));
        assert_eq!(config.active_index(), Some(custom));
        assert!(config.select(Mode::Cycle));
        assert_eq!(config.active_index(), None);
        assert!(config.select(Mode::Direct(1)));
        assert!(!config.select(Mode::Direct(2)));
        assert_eq!(config.active_index(), Some(1));
        config.profiles.remove(1);
        config.reconcile();
        assert!(config.active_id.is_none());
        config.profiles.clear();
        assert!(config.select(Mode::Cycle));
        assert_eq!(config.active_index(), None);
    }

    #[test]
    fn replacing_a_custom_profile_does_not_redirect_the_current_mode() {
        let mut settings = TranslationConfig { enabled: true, ..Default::default() };
        let index = settings.add();
        settings.select(Mode::Direct(index));
        settings.reset_or_delete(index);
        settings.add();
        settings.reconcile();
        assert_eq!(settings.active_index(), None);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn empty_cycle_does_not_reserve_a_shortcut_or_block_direct_selection() {
        let mut cfg = TranslationConfig { enabled: true, cycle_shortcut: "F8".into(), ..Default::default() };
        for profile in &mut cfg.profiles { profile.in_cycle = false; }
        assert!(cfg.bindings("F9").unwrap().is_empty());
        cfg.profiles[0].shortcut = "F8".into();
        let bindings = cfg.bindings("F9").unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].1, Mode::Direct(0));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn no_enabled_profiles_reserve_no_keys() {
        let mut settings = TranslationConfig { enabled: true, ..Default::default() };
        for profile in &mut settings.profiles { profile.enabled = false; }
        assert!(settings.bindings("RightCtrl").unwrap().is_empty());
        settings.active_id = Some("natural".into());
        assert!(settings.menu().is_empty());
        assert_eq!(settings.badge(), "DICT");
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn tray_only_selection_and_disabling_broken_shortcuts_are_allowed() {
        let mut settings = TranslationConfig { enabled: true, ..Default::default() };
        settings.cycle_shortcut.clear();
        assert!(settings.bindings("F8").unwrap().is_empty());
        assert_eq!(settings.menu().len(), 6);
        settings.profiles[0].shortcut = "F9".into();
        assert_eq!(settings.bindings("F8").unwrap().len(), 1);
        settings.enabled = false;
        settings.profiles[0].name.clear();
        settings.cycle_shortcut = "invalid".into();
        assert!(settings.validated_bindings("F8").unwrap().is_empty());
    }

    #[test]
    fn legacy_shortcuts_migrate_once_and_remember_is_opt_in() {
        let mut config = TranslationConfig { enabled: true, ..Default::default() };
        let legacy = if cfg!(target_os = "macos") { "fn+b" } else { "ctrl+alt+n" };
        config.profiles[0].shortcut = legacy.into();
        config.profiles[1].shortcut = "F9".into();
        let mut json = serde_json::to_value(&config).unwrap();
        json.as_object_mut().unwrap().remove("cycle_shortcut");
        let mut loaded: TranslationConfig = serde_json::from_value(json).unwrap();
        assert!(loaded.profiles[0].shortcut.is_empty());
        assert_eq!(loaded.profiles[1].shortcut, "F9");
        loaded.select(Mode::Cycle);
        let restart = |settings: &TranslationConfig| serde_json::from_value::<TranslationConfig>(serde_json::to_value(settings).unwrap()).unwrap();
        assert_eq!(restart(&loaded).active_index(), None);
        loaded.remember = true;
        loaded.cycle_shortcut = "F10".into();
        loaded.profiles[0].shortcut = legacy.into();
        let restored = restart(&loaded);
        assert_eq!(restored.active_index(), Some(0));
        assert_eq!(restored.profiles[0].shortcut, legacy);
    }

    #[test]
    fn badge_preserves_presets_and_shortens_custom_names_safely() {
        for profile in TranslationConfig::default().profiles {
            assert_eq!(
                compact_badge(&profile.name),
                profile.name.to_ascii_uppercase()
            );
        }
        assert_eq!(
            compact_badge("متن فارسی برای ترجمه به انگلیسی")
                .chars()
                .count(),
            14
        );
    }

    #[test]
    fn incomplete_profile_does_not_reset_other_settings() {
        let config: crate::config::Config = serde_json::from_str(
            r#"{"chord":"F8","translation":{"profiles":[{"id":"custom-1"}]}}"#,
        )
        .unwrap();
        assert_eq!(config.chord, "F8");
        assert!(!config.translation.profiles[0].enabled);
    }

    #[test]
    fn save_request_retains_draft_and_identifies_the_snapshot() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut settings = TranslationConfig::default();
        let id = settings.submit(&sender).unwrap();
        settings.add();
        let crate::app::Event::Cmd(crate::app::Cmd::SaveTranslations(received, snapshot)) =
            receiver.recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(id, received);
        assert_ne!(settings, snapshot);
        drop(receiver);
        assert!(settings.submit(&sender).is_err());
        assert_eq!(settings.profiles.len(), 6);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn profile_prefixes_conflict_in_both_orders_but_primary_can_promote() {
        let mut settings = TranslationConfig {
            enabled: true,
            ..Default::default()
        };
        settings.profiles.truncate(2);
        settings.profiles[0].shortcut = "RightCtrl".into();
        settings.profiles[1].shortcut = "Ctrl+N".into();
        for _ in 0..2 {
            assert!(settings.bindings("F8").is_err());
            settings.profiles.reverse();
        }
        settings.profiles[0].enabled = false;
        assert!(settings.bindings("RightCtrl").is_ok());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn inactive_translation_cannot_block_primary_settings() {
        let mut settings = TranslationConfig::default();
        settings.profiles[0].shortcut = "unknown".into();
        settings.profiles[0].name.clear();
        assert!(settings.bindings("F8").unwrap().is_empty());
        settings.enabled = true;
        settings.profiles[0].enabled = false;
        assert!(settings.bindings("F8").is_ok());
    }

    #[test]
    fn editor_restores_presets_and_removes_custom_profiles() {
        let mut settings = TranslationConfig::default();
        settings.profiles[2].target = "French".into();
        assert_eq!(settings.reset_or_delete(2), 2);
        let custom = settings.add();
        assert_eq!(settings.reset_label(custom), "Delete");
        assert_eq!(settings.reset_or_delete(custom), 4);
        assert_eq!(settings, TranslationConfig::default());
    }

    #[test]
    fn old_settings_are_opt_in_and_custom_profiles_round_trip() {
        let mut config: crate::config::Config = serde_json::from_str(r#"{"chord":"fn"}"#).unwrap();
        let settings = &mut config.translation;
        assert!(!settings.enabled);
        assert_eq!(settings.timeout_secs, 15);
        let existing: TranslationConfig = serde_json::from_str(r#"{"timeout_secs":5}"#).unwrap();
        assert_eq!(existing.timeout_secs, 5);
        assert_eq!(settings.profiles.len(), 5);
        assert!(settings.profiles.iter().all(|profile| profile.shortcut.is_empty() && profile.in_cycle));
        assert_eq!(settings.cycle_shortcut, if cfg!(target_os = "macos") { "Fn+B" } else { "Ctrl+Alt+B" });
        let mut custom = settings.add_custom();
        custom.target = "German".into();
        settings.profiles.push(custom);
        let json = serde_json::to_string(settings).unwrap();
        assert!(!json.contains("api_key"));
        assert_eq!(
            serde_json::from_str::<TranslationConfig>(&json).unwrap(),
            *settings
        );
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn blank_shortcuts_are_inactive_and_invalid_profiles_are_reported() {
        let mut settings = TranslationConfig {
            enabled: true,
            ..Default::default()
        };
        let index = settings.add();
        assert_eq!(settings.bindings("RightCtrl").unwrap().len(), 1);
        settings.profiles[index].shortcut = "Shift+F9".into();
        assert_eq!(settings.bindings("RightCtrl").unwrap().len(), 2);
        settings.profiles[index].target = "  ".into();
        assert!(settings.bindings("RightCtrl").is_err());
        settings.profiles[index].target = "Spanish".into();
        settings.profiles[index].instruction.clear();
        assert!(settings.bindings("RightCtrl").is_err());
        settings.reset_or_delete(index);
        for seconds in [0, 61, u64::MAX] {
            settings.timeout_secs = seconds;
            assert!(settings.bindings("RightCtrl").is_err());
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn duplicate_and_unsafe_shortcuts_cannot_arm() {
        let mut settings = TranslationConfig {
            enabled: true,
            ..Default::default()
        };
        assert!(settings.bindings("RightCtrl").is_ok());
        let first = settings.cycle_shortcut.to_lowercase();
        assert!(settings.bindings(&first).is_err());
        settings.profiles[1].shortcut = first;
        assert!(settings.bindings("RightCtrl").is_err());
        settings.profiles[1].enabled = false;
        assert_eq!(settings.bindings("RightCtrl").unwrap().len(), 1);
        for invalid in ["Mouse1", "Escape", "Esc", "Ctrl+"] {
            settings.profiles[0].shortcut = invalid.into();
            assert!(settings.bindings("RightCtrl").is_err());
        }
    }

    #[test]
    fn output_rows_map_dictation_first_preserve_original_indices_and_dynamic_badges() {
        let mut cfg = crate::config::Config::default();
        cfg.translation.enabled = true;
        cfg.translation.profiles.truncate(3);
        cfg.translation.profiles[0].target = "French".into();
        cfg.translation.profiles[1].enabled = false;
        cfg.translation.profiles[2].offline = true;
        cfg.translation.profiles[2].target = "Persian".into();
        let custom1 = cfg.translation.add();
        let custom2 = cfg.translation.add();
        cfg.translation.profiles[custom2].enabled = false;
        cfg.translation.profiles[custom2].offline = true;
        cfg.translation.profiles[custom2].target = "unknown-lang".into();

        let rows = build_output_rows(&cfg, 7, true);
        assert_eq!(rows.len(), cfg.translation.profiles.len() + 1);
        assert_eq!(rows[0].index, None);
        assert_eq!(rows[0].badge, "DICT");
        assert_eq!(rows[0].name, "Dictation");
        assert_eq!(rows[0].detail, "Same language · On device");
        assert!(rows[0].active);
        assert_eq!(rows[0].request, None);

        assert_eq!(rows[1].index, Some(0));
        assert_eq!(rows[1].badge, "NAT");
        assert_eq!(rows[1].request, Some(Switch { mode: Mode::Direct(0), revision: 7 }));

        assert_eq!(rows[2].index, Some(1));
        assert_eq!(rows[2].badge, "PRO");
        assert!(!rows[2].active);
        assert_eq!(rows[2].request, None);
        assert!(rows[2].detail.contains("Disabled"));

        assert_eq!(rows[3].index, Some(2));
        let expected_offline = if cfg!(any(windows, target_os = "macos")) { "FA" } else { "OFF" };
        assert_eq!(rows[3].badge, expected_offline);
        assert_eq!(rows[3].detail, "Persian · On device");
        assert_eq!(rows[3].request, Some(Switch { mode: Mode::Direct(2), revision: 7 }));

        assert_eq!(rows[4].index, Some(custom1));
        assert_eq!(rows[4].badge, "C1");
        assert_eq!(rows[5].index, Some(custom2));
        assert_eq!(rows[5].badge, "OFF");
        assert_eq!(rows[5].request, None);
        assert!(rows[5].detail.contains("On device") && rows[5].detail.contains("Disabled"));

        assert!(cfg.translation.select(Mode::Direct(2)));
        let active_rows = build_output_rows(&cfg, 7, true);
        assert!(!active_rows[0].active);
        assert_eq!(active_rows[0].request, Some(Switch { mode: Mode::Normal, revision: 7 }));
        assert!(active_rows[3].active);
        assert_eq!(active_rows[3].request, None);
        assert_eq!(active_rows[1].request, Some(Switch { mode: Mode::Direct(0), revision: 7 }));
    }

    #[test]
    fn output_rows_format_routes_safely_and_track_conditional_ai_polish() {
        let mut cfg = crate::config::Config::default();
        cfg.translation.enabled = true;
        cfg.translation.profiles.truncate(2);
        cfg.translation.profiles[1].offline = true;
        cfg.translation.profiles[1].target = "Persian".into();

        // Default Ollama local server, AI Polish off
        let rows = build_output_rows(&cfg, 1, true);
        assert_eq!(rows[0].detail, "Same language · On device");
        assert_eq!(rows[1].detail, "English · Local server");
        assert_eq!(rows[2].detail, "Persian · On device");

        // External API strips path, port, query secrets and lowercases host
        cfg.ai_polish.provider = crate::ai_polish::AiProvider::OpenAiCompat;
        cfg.ai_polish.endpoint = "https://API.OpenAI.com:443/v1/chat/completions?api_key=sk-secret".into();
        let rows = build_output_rows(&cfg, 1, true);
        assert_eq!(rows[1].detail, "English · External API (api.openai.com)");
        assert!(!rows[1].detail.contains("sk-secret"));

        // Userinfo credentials or disallowed remote targets never leak
        for unsafe_url in [
            "https://user:supersecret@api.openai.com/v1",
            "http://api.openai.com/v1",
            "https://127.0.0.1/v1",
            "https://localhost/v1",
            "not-a-url",
        ] {
            cfg.ai_polish.endpoint = unsafe_url.into();
            let rows = build_output_rows(&cfg, 1, true);
            assert_eq!(rows[1].detail, "English · External API", "url={unsafe_url}");
            assert!(!rows[1].detail.contains("supersecret"));
        }

        // Conditional AI Polish statuses on Dictation row
        cfg.ai_polish.endpoint = "https://openrouter.ai/api/v1".into();
        cfg.ai_polish.enabled = true;
        cfg.ai_polish.model = "   ".into();
        assert_eq!(
            build_output_rows(&cfg, 1, true)[0].detail,
            "Same language · On device · AI Polish needs model"
        );

        cfg.ai_polish.model = "gpt-4o-mini".into();
        cfg.ai_polish.enhance_clean = false;
        assert_eq!(
            build_output_rows(&cfg, 1, true)[0].detail,
            "Same language · On device · AI Polish inactive"
        );
        cfg.styles.email = crate::polish::WritingStyle::Formal;
        assert_eq!(
            build_output_rows(&cfg, 1, true)[0].detail,
            "Same language · On device · AI Polish (Formal) · External API (openrouter.ai)"
        );

        cfg.ai_polish.enhance_clean = true;
        cfg.styles.terminal = crate::polish::WritingStyle::AsSpoken;
        assert_eq!(
            build_output_rows(&cfg, 1, true)[0].detail,
            "Same language · On device · AI Polish (Clean & Formal) · External API (openrouter.ai)"
        );

        cfg.styles.email = crate::polish::WritingStyle::Clean;
        cfg.ai_polish.provider = crate::ai_polish::AiProvider::Ollama;
        assert_eq!(
            build_output_rows(&cfg, 1, true)[0].detail,
            "Same language · On device · AI Polish (Clean) · Local server"
        );

        cfg.styles.terminal = crate::polish::WritingStyle::Clean;
        assert_eq!(
            build_output_rows(&cfg, 1, true)[0].detail,
            "Same language · Local server · AI Polish"
        );
    }

    #[test]
    fn output_rows_handle_names_availability_and_cycle_order() {
        let mut cfg = crate::config::Config::default();
        cfg.translation.profiles.truncate(3);
        cfg.translation.profiles[0].name = "  Work Mail  ".into();
        cfg.translation.profiles[1].name = "   ".into();
        cfg.translation.profiles[1].target = "   ".into();
        cfg.translation.profiles[1].enabled = false;
        cfg.translation.profiles[2].in_cycle = false;

        // Master translation switch off: Dictation active, no profile can be requested
        let off_rows = build_output_rows(&cfg, 4, true);
        assert!(off_rows[0].active && off_rows[0].request.is_none());
        assert_eq!(off_rows[1].name, "Work Mail");
        assert!(off_rows[1].request.is_none() && off_rows[1].detail.contains("Translation off"));
        assert_eq!(off_rows[2].name, "Profile 2");
        assert_eq!(off_rows[2].detail, "Local server · Disabled");
        assert!(off_rows[2].request.is_none());
        assert!(off_rows[3].request.is_none() && off_rows[3].detail.contains("Translation off"));

        // Invalid bindings make all switches unavailable
        cfg.translation.enabled = true;
        let bad_rows = build_output_rows(&cfg, 4, false);
        assert!(bad_rows.iter().all(|row| row.request.is_none()));
        assert!(bad_rows[1].detail.contains("Unavailable"));
        assert!(bad_rows[2].detail.contains("Disabled"));

        // Valid bindings: non-cycle enabled profile is still directly requestable, while Cycle skips it
        let rows = build_output_rows(&cfg, 4, true);
        assert_eq!(rows[1].request, Some(Switch { mode: Mode::Direct(0), revision: 4 }));
        assert_eq!(rows[2].request, None);
        assert_eq!(rows[3].request, Some(Switch { mode: Mode::Direct(2), revision: 4 }));

        assert!(cfg.translation.select(Mode::Cycle));
        assert_eq!(cfg.translation.active_index(), Some(0));
        let step1 = build_output_rows(&cfg, 4, true);
        assert!(step1[1].active && step1[1].request.is_none());
        assert_eq!(step1[0].request, Some(Switch { mode: Mode::Normal, revision: 4 }));

        assert!(cfg.translation.select(Mode::Cycle));
        assert_eq!(cfg.translation.active_index(), None);
        let step2 = build_output_rows(&cfg, 4, true);
        assert!(step2[0].active && step2[0].request.is_none());
    }
}
