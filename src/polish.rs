// SPDX-License-Identifier: GPL-3.0-or-later
//
// Deterministic offline Persian & English smart text post-processor:
// - App classification (`Email`, `Messaging`, `Notes`, `Code`, `Terminal`, `Other`)
// - Writing styles (`AsSpoken`, `Clean`, `Formal`)
// - Single-pass precedence engine: Snippets -> Custom Vocabulary -> Built-in Packs
//   with protected spans (URLs, emails, versions, paths) and non-rewriting output
// - Safe Persian morphological suffix attachment (only multi-char plural suffixes
//   or explicit ZWNJ enclitics — never corrupts ordinary Persian words like `گیتی`)
// - Allowlisted Persian `می`/`نمی` ZWNJ verb fixer + punctuation cleanup.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

/// Returns true when the first strong directional character in `text` is RTL
/// (Persian/Arabic/Hebrew scripts). Used by both macOS and Windows UIs so
/// Persian dictation rows right-align naturally while English rows left-align.
pub fn is_rtl(text: &str) -> bool {
    for ch in text.chars() {
        let u = ch as u32;
        if ((0x0590..=0x08FF).contains(&u)
            || (0xFB50..=0xFDFF).contains(&u)
            || (0xFE70..=0xFEFF).contains(&u))
            && ch.is_alphabetic()
        {
            return true;
        }
        if ch.is_ascii_alphabetic()
            || (0x00C0..=0x024F).contains(&u)
            || (0x0400..=0x04FF).contains(&u)
        {
            return false;
        }
    }
    false
}

/// Returns `true` when `text` contains any Persian or Arabic character so UI
/// surfaces render Persian & mixed Persian-English text in the bundled Vazirmatn font.
pub fn has_persian(text: &str) -> bool {
    text.chars().any(|ch| {
        let u = ch as u32;
        (0x0600..=0x06FF).contains(&u)
            || (0x0750..=0x077F).contains(&u)
            || (0xFB50..=0xFDFF).contains(&u)
            || (0xFE70..=0xFEFF).contains(&u)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AppCategory {
    Email,
    Messaging,
    Notes,
    Code,
    Terminal,
    #[default]
    Other,
}

impl AppCategory {
    pub const ALL: &'static [AppCategory] = &[
        AppCategory::Email,
        AppCategory::Messaging,
        AppCategory::Notes,
        AppCategory::Code,
        AppCategory::Terminal,
        AppCategory::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AppCategory::Email => "Email",
            AppCategory::Messaging => "Messaging",
            AppCategory::Notes => "Documents & Notes",
            AppCategory::Code => "Code & IDEs",
            AppCategory::Terminal => "Terminals",
            AppCategory::Other => "Everything else",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            AppCategory::Email => "Email",
            AppCategory::Messaging => "Messaging",
            AppCategory::Notes => "Notes",
            AppCategory::Code => "Code",
            AppCategory::Terminal => "Terminal",
            AppCategory::Other => "Other",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            AppCategory::Email => "Mail, Outlook, Thunderbird, Spark",
            AppCategory::Messaging => "Messages, Telegram, WhatsApp, Slack",
            AppCategory::Notes => "Notes, Notion, Pages, Word, TextEdit",
            AppCategory::Code => "T3 Code, Cursor, VS Code, Xcode",
            AppCategory::Terminal => "Terminal, iTerm2, Warp, PowerShell",
            AppCategory::Other => "Browsers and any other app",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            AppCategory::Email => "email",
            AppCategory::Messaging => "messaging",
            AppCategory::Notes => "notes",
            AppCategory::Code => "code",
            AppCategory::Terminal => "terminal",
            AppCategory::Other => "other",
        }
    }

    pub fn from_key(k: &str) -> Option<AppCategory> {
        match k.to_ascii_lowercase().as_str() {
            "email" => Some(AppCategory::Email),
            "messaging" => Some(AppCategory::Messaging),
            "notes" => Some(AppCategory::Notes),
            "code" => Some(AppCategory::Code),
            "terminal" => Some(AppCategory::Terminal),
            "other" => Some(AppCategory::Other),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WritingStyle {
    /// Exact ASR output after basic whitespace cleanup (`ptt::cleanup`).
    AsSpoken,
    /// Offline Persian typography, punctuation cleanup, snippets, and enabled
    /// Latinization vocabulary packs.
    #[default]
    Clean,
    /// Formal Persian / polished phrasing (uses optional AI Polish when enabled;
    /// gracefully falls back to offline `Clean` when AI Polish is off).
    Formal,
}

impl WritingStyle {
    pub fn label(self) -> &'static str {
        match self {
            WritingStyle::AsSpoken => "As spoken",
            WritingStyle::Clean => "Clean",
            WritingStyle::Formal => "Formal",
        }
    }

    pub fn from_index(i: usize) -> WritingStyle {
        match i {
            0 => WritingStyle::AsSpoken,
            1 => WritingStyle::Clean,
            _ => WritingStyle::Formal,
        }
    }

    pub fn to_index(self) -> usize {
        match self {
            WritingStyle::AsSpoken => 0,
            WritingStyle::Clean => 1,
            WritingStyle::Formal => 2,
        }
    }
}

/// Classify a target application from its native bundle identifier (macOS)
/// and/or display / executable name (macOS & Windows).
pub fn classify_app(app_name: &str, bundle_id: Option<&str>) -> AppCategory {
    let bid = bundle_id.unwrap_or("").to_ascii_lowercase();
    let name = app_name.trim().to_ascii_lowercase();
    let base = name.strip_suffix(".exe").unwrap_or(&name);

    // Terminal hosts (separate from Code so only terminals strip lone trailing `.`).
    if matches!(
        bid.as_str(),
        "com.apple.terminal"
            | "com.googlecode.iterm2"
            | "dev.warp.warp-stable"
            | "com.mitchellh.ghostty"
            | "org.alacritty"
            | "net.kovidgoyal.kitty"
            | "com.github.wez.wezterm"
    ) || matches!(
        base,
        "terminal"
            | "iterm2"
            | "iterm"
            | "warp"
            | "ghostty"
            | "alacritty"
            | "kitty"
            | "wezterm"
            | "windowsterminal"
            | "wt"
            | "powershell"
            | "pwsh"
            | "cmd"
            | "mintty"
    ) {
        return AppCategory::Terminal;
    }

    // Code editors & IDEs
    if bid.contains("vscode")
        || bid.contains("cursor")
        || bid.contains("xcode")
        || bid.contains("jetbrains")
        || bid.contains("zed")
        || bid.contains("sublimetext")
        || bid.contains("t3code")
        || base.contains("t3 code")
        || base.contains("t3code")
        || base.contains("vs code")
        || matches!(
            base,
            "code" | "cursor" | "xcode" | "zed" | "idea64" | "pycharm64" | "clion64"
                | "rustrover" | "webstorm" | "devenv" | "sublime_text" | "antigravity"
        )
    {
        return AppCategory::Code;
    }

    // Email clients (native apps only; browser tabs are intentionally `Other`).
    if matches!(
        bid.as_str(),
        "com.apple.mail"
            | "com.microsoft.outlook"
            | "org.mozilla.thunderbird"
            | "com.readdle.smartemail-macos"
            | "com.mimestream.mimestream"
            | "com.superhuman.electron"
    ) || matches!(
        base,
        "mail" | "outlook" | "olk" | "thunderbird" | "spark" | "mimestream" | "superhuman"
    ) {
        return AppCategory::Email;
    }

    // Messaging apps
    if bid.contains("telegram")
        || bid.contains("whatsapp")
        || bid.contains("slack")
        || bid.contains("discord")
        || bid == "com.apple.mobilesms"
        || bid.contains("signal")
        || bid.contains("teams")
        || matches!(
            base,
            "telegram"
                | "whatsapp"
                | "slack"
                | "discord"
                | "messages"
                | "signal"
                | "ms-teams"
                | "teams"
                | "bale"
                | "eitaa"
        )
    {
        return AppCategory::Messaging;
    }

    // Documents & Notes
    if matches!(
        bid.as_str(),
        "com.apple.notes"
            | "com.apple.iwork.pages"
            | "com.apple.textedit"
            | "com.microsoft.word"
            | "notion.id"
            | "md.obsidian"
            | "net.shinyfrog.bear"
            | "com.lukilabs.lukiapp"
    ) || matches!(
        base,
        "notes"
            | "pages"
            | "textedit"
            | "winword"
            | "word"
            | "notion"
            | "obsidian"
            | "bear"
            | "craft"
            | "typora"
            | "notepad"
            | "notepad++"
            | "wordpad"
    ) {
        return AppCategory::Notes;
    }

    AppCategory::Other
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabRule {
    pub from: String,
    pub to: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetRule {
    pub trigger: String,
    pub expansion: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct StyleMap {
    pub email: WritingStyle,
    pub messaging: WritingStyle,
    pub notes: WritingStyle,
    pub code: WritingStyle,
    pub terminal: WritingStyle,
    pub other: WritingStyle,
}

impl Default for StyleMap {
    fn default() -> Self {
        Self {
            email: WritingStyle::Clean,
            messaging: WritingStyle::Clean,
            notes: WritingStyle::Clean,
            code: WritingStyle::Clean,
            terminal: WritingStyle::Clean,
            other: WritingStyle::Clean,
        }
    }
}

impl StyleMap {
    pub fn get(&self, cat: AppCategory) -> WritingStyle {
        match cat {
            AppCategory::Email => self.email,
            AppCategory::Messaging => self.messaging,
            AppCategory::Notes => self.notes,
            AppCategory::Code => self.code,
            AppCategory::Terminal => self.terminal,
            AppCategory::Other => self.other,
        }
    }

    pub fn set(&mut self, cat: AppCategory, style: WritingStyle) {
        match cat {
            AppCategory::Email => self.email = style,
            AppCategory::Messaging => self.messaging = style,
            AppCategory::Notes => self.notes = style,
            AppCategory::Code => self.code = style,
            AppCategory::Terminal => self.terminal = style,
            AppCategory::Other => self.other = style,
        }
    }
}

// ---------------------------------------------------------------------------
// Curated, Toggleable Built-in Vocabulary Packs
// ---------------------------------------------------------------------------

pub struct VocabPack {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub default_enabled: bool,
    pub entries: &'static [(&'static str, &'static str)],
}

pub const VOCAB_PACKS: &[VocabPack] = &[
    VocabPack {
        id: "ai",
        name: "AI & LLMs",
        description: "GPT, Claude, Opus, Gemini, Codex, Prompt, Agent, MCP, Skill, Ollama…",
        default_enabled: true,
        entries: &[
            ("چت جی پی تی", "ChatGPT"),
            ("چت‌جی‌پی‌تی", "ChatGPT"),
            ("جی پی تی", "GPT"),
            ("جی‌پی‌تی", "GPT"),
            ("اوپن ای آی", "OpenAI"),
            ("اوپن‌ای‌آی", "OpenAI"),
            ("اپن ای آی", "OpenAI"),
            ("اوپن روتر", "OpenRouter"),
            ("اوپن‌روتر", "OpenRouter"),
            ("اپن روتر", "OpenRouter"),
            ("دیپ مایند", "DeepMind"),
            ("دیپ‌مایند", "DeepMind"),
            ("دیپ سیک", "DeepSeek"),
            ("دیپ‌سیک", "DeepSeek"),
            ("دیپسیک", "DeepSeek"),
            ("آنتروپیک", "Anthropic"),
            ("انتروپیک", "Anthropic"),
            ("کلود کد", "Claude Code"),
            ("کلاود کد", "Claude Code"),
            ("کلاد کد", "Claude Code"),
            ("کلود", "Claude"),
            ("کلاود", "Claude"),
            ("کلاد", "Claude"),
            ("اوپوس", "Opus"),
            ("اپوس", "Opus"),
            ("اپوست", "Opus"),
            ("اوپوست", "Opus"),
            ("اوپوز", "Opus"),
            ("اپوز", "Opus"),
            ("آپوس", "Opus"),
            ("سانت", "Sonnet"),
            ("سونت", "Sonnet"),
            ("هایکو", "Haiku"),
            ("جمنای", "Gemini"),
            ("جمینی", "Gemini"),
            ("جمینای", "Gemini"),
            ("کدکس", "Codex"),
            ("کودکس", "Codex"),
            ("کدیکس", "Codex"),
            ("گراک", "Grok"),
            ("اولاما", "Ollama"),
            ("الاما", "Ollama"),
            ("ال ال ام", "LLM"),
            ("ال‌ال‌ام", "LLM"),
            ("ام سی پی", "MCP"),
            ("ام‌سی‌پی", "MCP"),
            ("ای پی آی", "API"),
            ("ای‌پی‌آی", "API"),
            ("ایپی‌آی", "API"),
            ("ای آی", "AI"),
            ("ای‌آی", "AI"),
            ("ایفورت های", "effort high"),
            ("ایفورت‌های", "effort high"),
            ("افورت های", "effort high"),
            ("افورت‌های", "effort high"),
            ("ایفورت", "effort"),
            ("افورت", "effort"),
            ("ساب ایجنت", "subagent"),
            ("ساب‌ایجنت", "subagent"),
            ("ساب اجنت", "subagent"),
            ("ایجنت", "agent"),
            ("اجنت", "agent"),
            ("پرامپت", "prompt"),
            ("پرومپت", "prompt"),
            ("توکن", "token"),
            ("اسکیل", "Skill"),
            ("آنتی گرویتی", "Antigravity"),
            ("انتی گرویتی", "Antigravity"),
            ("آنتی‌گرویتی", "Antigravity"),
            ("انتی‌گرویتی", "Antigravity"),
            ("تی تری کد", "T3 Code"),
            ("تی‌تری‌کد", "T3 Code"),
            ("تی سه کد", "T3 Code"),
            ("واکی", "Walkie"),
            ("ویسپر", "Whisper"),
            ("کرسر", "Cursor"),
            ("کرصر", "Cursor"),
            ("کورسور", "Cursor"),
            ("امبدینگ", "embedding"),
            ("فاین تیون", "fine-tune"),
            ("بنچمارک", "benchmark"),
            ("کانتکست", "context"),
            ("ریزننینگ", "reasoning"),
        ],
    },
    VocabPack {
        id: "dev",
        name: "Software, Git & DevOps",
        description: "GitHub, Git, Repo, Commit, PR, Docker, Rust, Python, React, API, CLI…",
        default_enabled: true,
        entries: &[
            ("گیت هاب", "GitHub"),
            ("گیت‌هاب", "GitHub"),
            ("گیتهاب", "GitHub"),
            ("گیتاب", "GitHub"),
            ("گیتاپ", "GitHub"),
            ("گیت لب", "GitLab"),
            ("گیت‌لب", "GitLab"),
            ("گیتلب", "GitLab"),
            ("گیت", "Git"),
            ("یو آی", "UI"),
            ("یو‌آی", "UI"),
            ("یوآی", "UI"),
            ("یو ایکس", "UX"),
            ("یو‌آیکس", "UX"),
            ("یوایکس", "UX"),
            ("پی آر", "PR"),
            ("پی‌آر", "PR"),
            ("پول ریکوئست", "Pull Request"),
            ("ریپازیتوری", "repository"),
            ("ریپو", "repo"),
            ("برنچ", "branch"),
            ("کامیت", "commit"),
            ("مرج", "merge"),
            ("ریبیس", "rebase"),
            ("دیف", "diff"),
            ("ریلیز", "release"),
            ("داکر", "Docker"),
            ("کوبرنتیز", "Kubernetes"),
            ("وی پی اس", "VPS"),
            ("وی‌پی‌اس", "VPS"),
            ("اس اس اچ", "SSH"),
            ("اس‌اس‌اچ", "SSH"),
            ("سی آی", "CI"),
            ("لینوکس", "Linux"),
            ("اوبونتو", "Ubuntu"),
            ("مک او اس", "macOS"),
            ("ویندوز", "Windows"),
            ("کارگو", "Cargo"),
            ("پایتون", "Python"),
            ("جاوا اسکریپت", "JavaScript"),
            ("جاوااسکریپت", "JavaScript"),
            ("تایپ اسکریپت", "TypeScript"),
            ("تایپ‌اسکریپت", "TypeScript"),
            ("نود جی اس", "Node.js"),
            ("ری اکت", "React"),
            ("ری‌اکت", "React"),
            ("نکست جی اس", "Next.js"),
            ("تیلویند", "Tailwind"),
            ("جیسون", "JSON"),
            ("یامل", "YAML"),
            ("اس کیو ال", "SQL"),
            ("اس دی کی", "SDK"),
            ("سی ال آی", "CLI"),
            ("ترمینال", "Terminal"),
            ("اسکریپت", "script"),
            ("کانفیگ", "config"),
            ("دیباگ", "debug"),
            ("ریفکتور", "refactor"),
            ("بک اند", "backend"),
            ("بک‌اند", "backend"),
            ("فرانت اند", "frontend"),
            ("فرانت‌اند", "frontend"),
            ("دیتابیس", "database"),
            ("لوکال هاست", "localhost"),
            ("لوکال‌هاست", "localhost"),
            ("وی پی ان", "VPN"),
            ("وی‌پی‌ان", "VPN"),
            ("پروکسی", "proxy"),
            ("فایروال", "firewall"),
            ("باگ", "bug"),
            ("فیکس", "fix"),
            ("بیلد", "build"),
            ("دیپلوی", "deploy"),
            ("تست", "test"),
            ("کش", "cache"),
        ],
    },
    VocabPack {
        id: "apps",
        name: "Brands, Apps & Formats",
        description: "Telegram, WhatsApp, Slack, Google, Apple, VS Code, Xcode, MacBook, PDF…",
        default_enabled: true,
        entries: &[
            ("وی اس کد", "VS Code"),
            ("وی‌اس‌کد", "VS Code"),
            ("ایکس کد", "Xcode"),
            ("ایکس‌کد", "Xcode"),
            ("تلگرام", "Telegram"),
            ("واتساپ", "WhatsApp"),
            ("واتس اپ", "WhatsApp"),
            ("واتس‌اپ", "WhatsApp"),
            ("اینستاگرام", "Instagram"),
            ("یوتیوب", "YouTube"),
            ("اسلک", "Slack"),
            ("دیسکورد", "Discord"),
            ("گوگل", "Google"),
            ("اپل", "Apple"),
            ("مایکروسافت", "Microsoft"),
            ("کروم", "Chrome"),
            ("سافاری", "Safari"),
            ("فایرفاکس", "Firefox"),
            ("فیگما", "Figma"),
            ("نوشن", "Notion"),
            ("ابسیدین", "Obsidian"),
            ("آیفون", "iPhone"),
            ("آیپد", "iPad"),
            ("مک بوک", "MacBook"),
            ("مک‌بوک", "MacBook"),
            ("ایرپاد", "AirPods"),
            ("پی دی اف", "PDF"),
            ("پی‌دی‌اف", "PDF"),
            ("پی ان جی", "PNG"),
            ("دی ام جی", "DMG"),
            ("یو آر ال", "URL"),
            ("وای فای", "Wi-Fi"),
            ("وای‌فای", "Wi-Fi"),
            ("بلوتوث", "Bluetooth"),
            ("اسکرین شات", "screenshot"),
            ("اسکرین‌شات", "screenshot"),
        ],
    },
    VocabPack {
        id: "loanwords",
        name: "Everyday Tech Loanwords (Opt-in)",
        description: "update, download, upload, file, folder, link, search, meeting…",
        default_enabled: false,
        entries: &[
            ("آپدیت", "update"),
            ("دانلود", "download"),
            ("آپلود", "upload"),
            ("فولدر", "folder"),
            ("فایل", "file"),
            ("لینک", "link"),
            ("سرچ", "search"),
            ("میتینگ", "meeting"),
            ("ایمیل", "email"),
            ("پسورد", "password"),
            ("اکانت", "account"),
            ("ستینگ", "settings"),
        ],
    },
];

pub fn default_vocab_packs() -> Vec<String> {
    VOCAB_PACKS
        .iter()
        .filter(|p| p.default_enabled)
        .map(|p| p.id.to_owned())
        .collect()
}

// ---------------------------------------------------------------------------
// Single-Pass Replacement & Offline Persian Clean Engine
// ---------------------------------------------------------------------------

/// Safe multi-character Persian plural suffixes allowed directly after a
/// matched Persian transliteration (NO bare single-letter `ی`/`م`/`ت`/`ش` so
/// ordinary words like `گیتی` never collide with `گیت`).
const ATTACHED_PLURAL_SUFFIXES: &[&str] = &[
    "هاشون",
    "هاتون",
    "هامون",
    "هایی",
    "های",
    "هاش",
    "هات",
    "هام",
    "ها",
];

/// Enclitic suffixes allowed ONLY when preceded by an explicit ZWNJ (`\u{200c}`).
const ZWNJ_SUFFIXES: &[&str] = &[
    "هاشون",
    "هاتون",
    "هامون",
    "هایی",
    "های",
    "هاش",
    "هات",
    "هام",
    "ها",
    "شون",
    "تون",
    "مون",
    "ام",
    "ات",
    "اش",
    "م",
    "ت",
    "ش",
    "ی",
];

/// Complete allowlisted colloquial & standard Persian `می` / `نمی` verb forms
/// where a space should become ZWNJ (`\u{200c}`).
const MI_VERB_FORMS: &[&str] = &[
    "تونم", "تونی", "تونه", "تونیم", "تونید", "تونن", "تونند",
    "توانم", "توانی", "تواند", "توانیم", "توانید", "توانند",
    "دونم", "دونی", "دونه", "دونیم", "دونید", "دونن", "دونند",
    "دانم", "دانی", "داند", "دانیم", "دانید", "دانند",
    "خوام", "خوای", "خواد", "خوایم", "خواید", "خوان",
    "خواهم", "خواهی", "خواهد", "خواهیم", "خواهید", "خواهند",
    "شه", "شم", "شی", "شیم", "شید", "شن", "شود", "شوم", "شوی", "شویم", "شوید", "شوند",
    "کنم", "کنی", "کنه", "کند", "کنیم", "کنید", "کنن", "کنند",
    "رم", "ری", "ره", "ریم", "رید", "رن", "روم", "روی", "رود", "رویم", "روید", "روند",
    "گم", "گی", "گه", "گیم", "گید", "گن", "گویم", "گویی", "گوید", "گوییم", "گویید", "گویند",
    "بینم", "بینی", "بینه", "بیند", "بینیم", "بینید", "بینن", "بینند",
    "فرستم", "فرستی", "فرسته", "فرستد", "فرستیم", "فرستید", "فرستن", "فرستند",
    "سازم", "سازی", "سازه", "سازد", "سازیم", "سازید", "سازن", "سازند",
    "ذارم", "ذاری", "ذاره", "ذاریم", "ذارید", "ذارن",
    "گذارم", "گذاری", "گذارد", "گذاریم", "گذارید", "گذارند",
    "گیرم", "گیری", "گیره", "گیرد", "گیریم", "گیرید", "گیرن", "گیرند",
    "دم", "دی", "ده", "دیم", "دید", "دن", "دهم", "دهی", "دهد", "دهیم", "دهید", "دهند",
    "زنم", "زنی", "زنه", "زند", "زنیم", "زنید", "زنن", "زنند",
    "آرم", "آری", "آره", "آریم", "آرید", "آرن", "آورم", "آورد", "آوریم",
    "نویسم", "نویسی", "نویسه", "نویسد", "نویسیم", "نویسید", "نویسن", "نویسند",
    "خونم", "خونی", "خونه", "خونیم", "خونید", "خونن",
    "خوانم", "خوانی", "خواند", "خوانیم", "خوانید", "خوانند",
    "فهمم", "فهمی", "فهمه", "فهمد", "فهمیم", "فهمید", "فهمن", "فهمند",
    "شناسم", "شناسی", "شناسه", "شناسد", "شناسیم", "شناسید", "شناسن", "شناسند",
    "مونه", "مونم", "مونی", "مونیم", "مونید", "مونن", "ماند", "مانم", "مانیم",
    "یاد", "یام", "یای", "یایم", "یاید", "یان", "آید", "آیم", "آییم", "آیند",
];

pub struct PolishOptions<'a> {
    pub style: WritingStyle,
    pub category: AppCategory,
    /// The language the words were spoken in. Arabic shares the script but not the
    /// letters, prefixes and loanwords the Persian rules are about.
    pub lang: &'a str,
    pub latinize_english_terms: bool,
    pub enabled_vocab_packs: &'a [String],
    pub custom_vocab: &'a [VocabRule],
    pub snippets: &'a [SnippetRule],
}

/// Result of offline polishing, including metadata from the replacement pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfflinePolish {
    pub text: String,
    /// True when at least one enabled snippet actually matched during the
    /// replacement pass.
    pub snippet_matched: bool,
}

/// Apply offline polishing to already-whitespace-cleaned ASR text, returning
/// both the polished text and actual replacement-pass metadata.
pub fn apply_offline_detailed(raw: &str, opts: &PolishOptions<'_>) -> OfflinePolish {
    if raw.is_empty() || opts.style == WritingStyle::AsSpoken {
        return OfflinePolish { text: raw.to_owned(), snippet_matched: false };
    }

    let arabic = opts.lang.split('-').next().is_some_and(|code| code.eq_ignore_ascii_case("ar"));
    // Snippets bypass typography and terminal cleanup so the user's spacing,
    // punctuation and line breaks arrive exactly as written.
    let mut held = Vec::new();
    let mut snippet_matched = false;
    let replaced = apply_single_pass_replacements(raw, opts, !arabic, &mut held, &mut snippet_matched);
    let mut cleaned = clean_persian_typography(&replaced, !arabic);
    if opts.category == AppCategory::Terminal {
        strip_terminal_trailing_period(&mut cleaned);
    }
    OfflinePolish { text: release_held(cleaned, &held), snippet_matched }
}

/// Apply offline polishing to already-whitespace-cleaned ASR text.
pub fn apply_offline(raw: &str, opts: &PolishOptions<'_>) -> String {
    apply_offline_detailed(raw, opts).text
}

// One marker per occurrence, in order. A literal marker in the input, a path or
// a vocabulary replacement occupies its own slot and restores to itself.
const HELD_MARK: char = '\u{e000}';
const LITERAL_MARK: &str = "\u{e000}";

fn append_literal(out: &mut String, text: &str, held: &mut Vec<&str>) {
    held.extend(text.matches(HELD_MARK).map(|_| LITERAL_MARK));
    out.push_str(text);
}

fn release_held(text: String, held: &[&str]) -> String {
    if held.is_empty() {
        return text;
    }
    let mut out = String::with_capacity(text.len() + held.iter().map(|s| s.len()).sum::<usize>());
    let mut parts = text.split(HELD_MARK);
    out.push_str(parts.next().unwrap_or_default());
    for (expansion, rest) in held.iter().zip(parts) {
        out.push_str(expansion);
        out.push_str(rest);
    }
    out
}

/// Built-in terms that are also everyday Persian words. The pack rule steps aside
/// when the neighbouring words show the everyday meaning: `before` lists the word
/// in front of the term, `after` what follows it.
struct Homograph {
    term: &'static str,
    before: &'static [&'static str],
    after: &'static [&'static str],
}

const HOMOGRAPHS: &[Homograph] = &[
    Homograph {
        term: "سانت",
        before: &[
            "یک", "یه", "دو", "سه", "چهار", "پنج", "شش", "شیش", "هفت", "هشت", "نه", "ده", "یازده",
            "دوازده", "پانزده", "پونزده", "بیست", "سی", "چهل", "پنجاه", "شصت", "هفتاد", "هشتاد",
            "نود", "صد", "دویست", "نیم", "چند", "چندین", "هر",
        ],
        after: &[],
    },
    Homograph { term: "کش", before: &["خط", "آدم", "نفت", "زحمت"], after: &["مو", "شلوار", "تنبان", "تنبون", "لقمه", "اومد", "میاد", "می‌یاد", "دار"] },
    Homograph { term: "ترمینال", before: &[], after: &["جنوب", "شرق", "غرب", "بیهقی", "آزادی", "اتوبوس", "مسافربری", "فرودگاه"] },
    Homograph { term: "گیت", before: &[], after: &["فرودگاه", "پرواز", "مترو", "امنیتی", "بازرسی", "سوار"] },
    Homograph { term: "آیفون", before: &[], after: &["تصویری", "خونه", "خانه", "رو بزن", "رو زد", "را بزن", "را زد", "زنگ"] },
    Homograph { term: "کارگو", before: &["شلوار", "هواپیمای", "شرکت", "باربری"], after: &[] },
    Homograph { term: "واکی", before: &[], after: &["تاکی"] },
    // A Persian compound verb, as opposed to an English command or test name.
    Homograph {
        term: "تست",
        before: &[],
        after: &[
            "کن", "کنم", "کنی", "کنه", "کند", "کنیم", "کنین", "کنید", "کنن", "کنند",
            "کرد", "کردم", "کردی", "کردیم", "کردین", "کردید", "کردن", "کردند", "کرده",
            "بکن", "بکنم", "بکنی", "بکنه", "بکنیم", "بکنید", "بکنن",
            "می‌کنم", "می‌کنی", "می‌کنه", "می‌کند", "می‌کنیم", "می‌کنید", "می‌کنن", "می‌کنند",
            "می کنم", "می کنی", "می کنه", "می کند", "می کنیم", "می کنید", "می کنن", "می کنند",
        ],
    },
];

fn is_everyday_word(term: &str, before: &str, after: &str) -> bool {
    let Some(word) = HOMOGRAPHS.iter().find(|word| word.term == term) else { return false };
    let previous = before.split_whitespace().next_back().unwrap_or("");
    // «کلود سه و نیم سانت» is a model, however many numbers stand before it.
    if term == "سانت" && before.split_whitespace().any(|w| ["کلود", "کلاود", "کلاد", "مدل", "claude"].contains(&w)) {
        return false;
    }
    let after = after.trim_start();
    word.before.contains(&previous)
        || (term == "سانت" && previous.chars().next_back().is_some_and(char::is_numeric))
        || word.after.iter().any(|next| {
            after.strip_prefix(next).is_some_and(|rest| !rest.starts_with(is_word_char))
                // Verbs take endings: «رو بزن», «رو بزنید», «رو زدم».
                || (next.contains(' ') && after.starts_with(next))
        })
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Treat ZWNJ (`\u{200c}`) as word-internal for Persian compound boundaries so
/// `گیت‌فروش` is NOT split at `گیت` while `گیت‌هاب` and `گیت‌ها` still match cleanly.
fn is_word_or_zwnj(c: char) -> bool {
    is_word_char(c) || c == '\u{200c}'
}

fn is_persian_letter(c: char) -> bool {
    matches!(c as u32, 0x0621..=0x063A | 0x0641..=0x064A | 0x067E | 0x0686 | 0x0698 | 0x06A9 | 0x06AF | 0x06CC)
}

fn persian_letter(c: char) -> char {
    match c {
        'ي' | 'ى' => 'ی',
        'ك' => 'ک',
        other => other,
    }
}

/// These folds preserve UTF-8 byte widths, so protected ranges and matched
/// offsets refer to the same bytes in the original and in the search string.
fn search_key(text: &str) -> String {
    let mut key = String::with_capacity(text.len());
    key.extend(text.chars().map(|c| persian_letter(c).to_ascii_lowercase()));
    debug_assert_eq!(key.len(), text.len());
    key
}

/// Return the protected byte count of a single whitespace-delimited token.
/// Trailing sentence punctuation remains available for normal cleanup.
fn protected_len(token: &str) -> usize {
    let trimmed = token.trim_end_matches(['.', ',', ';', '!', '?', ')', ']', '،', '؛', '؟']);
    let is_url = trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("www.");
    let is_email = trimmed.contains('@') && trimmed.contains('.') && !trimmed.starts_with('@');
    let is_path = (trimmed.contains('/') || trimmed.contains('\\'))
        && trimmed.chars().any(char::is_alphanumeric);
    let is_version_or_dotted_id = trimmed.contains('.')
        && !trimmed.starts_with('.')
        && trimmed.chars().any(|c| c.is_ascii_alphanumeric());
    if is_url || is_email || is_path || is_version_or_dotted_id {
        trimmed.len()
    } else {
        0
    }
}

/// Sorted, disjoint byte ranges. During replacement only the next protected
/// token can overlap a candidate, even if the candidate spans multiple words.
fn protected_spans(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut offset = 0;
    text.split_inclusive(char::is_whitespace).filter_map(move |token| {
        let start = offset;
        offset += token.len();
        let len = protected_len(token.trim_end());
        (len != 0).then_some((start, start + len))
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Snippet,
    Custom,
    Pack(&'static str),
}

struct CompiledRule<'a> {
    source: Source,
    key: String,
    replacement: &'a str,
    allow_persian_suffix: bool,
}

type RuleIndex<'a> = HashMap<char, Vec<CompiledRule<'a>>>;

fn index_rules<'a>(entries: impl Iterator<Item = (Source, &'a str, &'a str)>) -> RuleIndex<'a> {
    let mut rules = RuleIndex::new();
    for (source, from, replacement) in entries {
        let key = search_key(from.trim());
        if let Some(first) = key.chars().next() {
            let allow_persian_suffix = source != Source::Snippet && key.chars().any(is_persian_letter);
            rules.entry(first).or_default().push(CompiledRule {
                source,
                key,
                replacement,
                allow_persian_suffix,
            });
        }
    }
    // Stable ties keep the first configured rule. When two keys both match,
    // the longer one is a strict extension, so byte length orders them too.
    for bucket in rules.values_mut() {
        bucket.sort_by_key(|rule| (rule.source != Source::Snippet, Reverse(rule.key.len())));
    }
    rules
}

// Only immutable built-ins live beyond the dictation. Pack selection is read
// for every call, and no user vocabulary or snippet text is cached.
static BUILT_INS: LazyLock<RuleIndex<'static>> = LazyLock::new(|| {
    index_rules(VOCAB_PACKS.iter().flat_map(|pack| {
        pack.entries.iter().map(move |&(from, to)| (Source::Pack(pack.id), from, to))
    }))
});

fn apply_single_pass_replacements<'a>(
    text: &str,
    opts: &PolishOptions<'a>,
    persian: bool,
    held: &mut Vec<&'a str>,
    snippet_matched: &mut bool,
) -> String {
    let snippets = opts.snippets.iter().filter(|s| s.enabled)
        .map(|s| (Source::Snippet, s.trigger.as_str(), s.expansion.as_str()));
    let custom = opts.custom_vocab.iter().filter(|v| v.enabled)
        .map(|v| (Source::Custom, v.from.as_str(), v.to.as_str()));
    let user_rules = index_rules(snippets.chain(custom));
    let packs = persian && opts.latinize_english_terms && !opts.enabled_vocab_packs.is_empty();
    // Ordinary English dictation cannot match packs with non-ASCII initials.
    if user_rules.is_empty()
        && (!persian || (text.is_ascii() && (!packs || BUILT_INS.keys().all(|c| !c.is_ascii()))))
    {
        return text.to_owned();
    }
    let norm = search_key(text);
    let mut protected = protected_spans(text).peekable();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;

    'input: while i < text.len() {
        let limit = protected.peek().map_or(text.len(), |&(start, _)| start);
        if i == limit {
            let (_, end) = protected.next().unwrap();
            append_literal(&mut out, &text[i..end], held);
            i = end;
            continue;
        }

        let ch = text[i..].chars().next().unwrap();
        if !text[..i].ends_with(is_word_or_zwnj) {
            let first = norm[i..].chars().next().unwrap();
            let user = user_rules.get(&first).into_iter().flatten();
            let built_in = if packs { BUILT_INS.get(&first) } else { None };
            for rule in user.chain(built_in.into_iter().flatten()) {
                if !norm[i..limit].starts_with(&rule.key) {
                    continue;
                }
                let after = i + rule.key.len();
                if let Source::Pack(id) = rule.source
                    && (!opts.enabled_vocab_packs.iter().any(|p| p == id)
                        || is_everyday_word(&rule.key, &norm[..i], &norm[after..]))
                {
                    continue;
                }
                if !norm[after..].starts_with(is_word_or_zwnj) {
                    if rule.source == Source::Snippet {
                        *snippet_matched = true;
                        held.push(rule.replacement);
                        out.push(HELD_MARK);
                    } else {
                        append_literal(&mut out, rule.replacement, held);
                    }
                    i = after;
                    continue 'input;
                }
                if rule.allow_persian_suffix
                    && let Some((len, suffix)) = match_persian_suffix(&norm[after..])
                    && after + len <= limit
                {
                    append_literal(&mut out, rule.replacement, held);
                    out.push('\u{200c}');
                    out.push_str(suffix);
                    i = after + len;
                    continue 'input;
                }
            }
        }
        if ch == HELD_MARK {
            held.push(LITERAL_MARK);
        }
        out.push(if persian { persian_letter(ch) } else { ch });
        i += ch.len_utf8();
    }
    out
}

/// A bare suffix must be a plural. An explicit ZWNJ also allows enclitics.
fn match_persian_suffix(rest: &str) -> Option<(usize, &'static str)> {
    let (candidate, suffixes) = match rest.strip_prefix('\u{200c}') {
        Some(word) => (word, ZWNJ_SUFFIXES),
        None => (rest, ATTACHED_PLURAL_SUFFIXES),
    };
    for &suffix in suffixes {
        if let Some(after) = candidate.strip_prefix(suffix)
            && !after.starts_with(is_word_or_zwnj)
        {
            return Some((rest.len() - after.len(), suffix));
        }
    }
    None
}

/// `ها` closing a sentence after a verb is emphasis («یادت نره ها»), not a plural.
fn is_emphatic_ha(previous: &str, ha: &str, last: bool) -> bool {
    let verb = previous
        .strip_prefix("نمی\u{200c}")
        .or_else(|| previous.strip_prefix("می\u{200c}"))
        .or_else(|| previous.strip_prefix('ن'));
    ha.starts_with("ها")
        && !ha.starts_with("های")
        && (last || ha != "ها")
        && verb.is_some_and(|stem| MI_VERB_FORMS.contains(&stem))
}

/// «می ده روز» is the month of May and a number, not the verb «می‌ده».
fn is_may_and_number(verb: &str, next: Option<&str>) -> bool {
    verb == "ده" && next.is_some_and(|word| ["روز", "نفر", "هزار", "میلیون", "درصد"].iter().any(|unit| word.starts_with(unit)))
}

fn should_join(tok: &str, next: &str, after_next: Option<&str>) -> bool {
    let trimmed = next.trim_end_matches(['،', '؛', '؟', '.', '!', ',']);
    if matches!(tok, "می" | "نمی") && MI_VERB_FORMS.contains(&trimmed) {
        return !is_may_and_number(next, after_next);
    }
    matches!(trimmed, "ها" | "های" | "هایی")
        && tok.ends_with(|c: char| is_persian_letter(c) || c.is_ascii_alphabetic())
        && tok.chars().nth(1).is_some()
        && !is_emphatic_ha(tok, next, after_next.is_none())
}

/// Normalize spacing after Persian punctuation inside an unprotected token.
fn append_token(out: &mut String, token: &str) {
    let mut start = 0;
    for (i, mark) in token.match_indices(['،', '؛', '؟']) {
        let after = i + mark.len();
        if token[after..].starts_with(is_word_char) {
            out.push_str(&token[start..after]);
            out.push(' ');
            start = after;
        }
    }
    out.push_str(&token[start..]);
}

fn clean_persian_typography(text: &str, persian: bool) -> String {
    let tokens: Vec<_> = text.split_whitespace().map(|tok| (tok, protected_len(tok) > 0)).collect();
    let mut out = String::with_capacity(text.len() + 16);
    let mut t = 0;
    while t < tokens.len() {
        let (tok, protected) = tokens[t];
        t += 1;
        if !out.is_empty() && (protected || !tok.starts_with(['،', '؛', '؟', '!', ',', ';', '?'])) {
            out.push(' ');
        }
        if protected {
            out.push_str(tok);
            continue;
        }
        append_token(&mut out, tok);
        if persian
            && let Some(&(next, false)) = tokens.get(t)
            && should_join(tok, next, tokens.get(t + 1).map(|&(word, _)| word))
        {
            out.push('\u{200c}');
            append_token(&mut out, next);
            t += 1;
        }
    }
    out
}

pub(crate) fn strip_terminal_trailing_period(text: &mut String) {
    if text.ends_with('.') && !text.ends_with("..") {
        let last = text.split_whitespace().next_back().unwrap_or_default();
        if last != "." && !last.contains(['/', '\\']) {
            text.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_opts<'a>(
        packs: &'a [String],
        custom: &'a [VocabRule],
        snippets: &'a [SnippetRule],
    ) -> PolishOptions<'a> {
        PolishOptions {
            style: WritingStyle::Clean,
            category: AppCategory::Messaging,
            lang: "fa",
            latinize_english_terms: true,
            enabled_vocab_packs: packs,
            custom_vocab: custom,
            snippets,
        }
    }

    #[test]
    fn as_spoken_leaves_text_untouched() {
        let packs = default_vocab_packs();
        let opts = PolishOptions {
            style: WritingStyle::AsSpoken,
            category: AppCategory::Terminal,
            lang: "fa",
            latinize_english_terms: true,
            enabled_vocab_packs: &packs,
            custom_vocab: &[],
            snippets: &[],
        };
        assert_eq!(apply_offline("ببرش به گیت هاب.", &opts), "ببرش به گیت هاب.");
    }

    #[test]
    fn built_in_packs_latinize_tech_terms_and_preserve_plurals_without_corrupting_persian() {
        let packs = default_vocab_packs();
        let opts = default_opts(&packs, &[], &[]);
        // Multi-word and plural forms
        assert_eq!(
            apply_offline("ببرش به گیت هاب و با جی پی تی و اپوس اسکیل ها رو چک کن", &opts),
            "ببرش به GitHub و با GPT و Opus Skill‌ها رو چک کن"
        );
        // Directly attached plural suffix works
        assert_eq!(apply_offline("این باگها و ریپوها رو فیکس کن", &opts), "این bug‌ها و repo‌ها رو fix کن");
        // Crucial false-positive guards: `گیتی` and ZWNJ compounds like `گیت‌فروش` must stay Persian!
        assert_eq!(apply_offline("گیتی امروز آمد", &opts), "گیتی امروز آمد");
        assert_eq!(apply_offline("گیت‌فروش و نسخه v0.2.0.", &opts), "گیت‌فروش و نسخه v0.2.0.");
        // Arabic Yeh/Kaf normalized cleanly
        assert_eq!(apply_offline("گيت هاب و كلود", &opts), "GitHub و Claude");
    }

    #[test]
    fn precedence_is_snippets_then_custom_vocab_then_packs_without_re_rewriting() {
        let packs = default_vocab_packs();
        let custom = vec![VocabRule {
            from: String::from("کلود"),
            to: String::from("Claude Opus 5.5"),
            enabled: true,
        }];
        let snippets = vec![SnippetRule {
            trigger: String::from("ایمیل من"),
            expansion: String::from("amin@example.com"),
            enabled: true,
        }];
        let opts = default_opts(&packs, &custom, &snippets);
        assert_eq!(
            apply_offline("ایمیل من رو بده به کلود", &opts),
            "amin@example.com رو بده به Claude Opus 5.5"
        );
    }

    #[test]
    fn persian_mi_nemi_zwnj_and_punctuation_preserve_urls_and_versions() {
        let packs = default_vocab_packs();
        let opts = default_opts(&packs, &[], &[]);
        assert_eq!(
            apply_offline("من نمی دونم می تونیم نسخه v0.2.0 رو روی https://github.com/a/b.git بذاریم ؟", &opts),
            "من نمی‌دونم می‌تونیم نسخه v0.2.0 رو روی https://github.com/a/b.git بذاریم؟"
        );
    }

    #[test]
    fn terminal_strips_only_lone_trailing_period_while_code_keeps_it() {
        let packs = default_vocab_packs();
        let term_opts = PolishOptions {
            style: WritingStyle::Clean,
            category: AppCategory::Terminal,
            lang: "fa",
            latinize_english_terms: true,
            enabled_vocab_packs: &packs,
            custom_vocab: &[],
            snippets: &[],
        };
        assert_eq!(apply_offline("cargo test.", &term_opts), "cargo test");
        assert_eq!(apply_offline("cd .", &term_opts), "cd .");
        assert_eq!(apply_offline("wait...", &term_opts), "wait...");

        let code_opts = PolishOptions { category: AppCategory::Code, ..term_opts };
        assert_eq!(apply_offline("Done.", &code_opts), "Done.");
    }

    #[test]
    fn app_classification_separates_terminal_from_code_and_keeps_browsers_other() {
        assert_eq!(classify_app("Terminal", Some("com.apple.Terminal")), AppCategory::Terminal);
        assert_eq!(classify_app("WindowsTerminal.exe", None), AppCategory::Terminal);
        assert_eq!(classify_app("T3 Code (Nightly)", None), AppCategory::Code);
        assert_eq!(classify_app("Telegram", Some("ru.keepcoder.Telegram")), AppCategory::Messaging);
        assert_eq!(classify_app("Mail", Some("com.apple.mail")), AppCategory::Email);
        assert_eq!(classify_app("Google Chrome", Some("com.google.Chrome")), AppCategory::Other);
    }

    #[test]
    fn multi_word_rule_cannot_overlap_protected_version_span() {
        let custom = vec![VocabRule {
            from: String::from("نسخه v0.2.0"),
            to: String::from("REPLACED"),
            enabled: true,
        }];
        let opts = PolishOptions {
            style: WritingStyle::Clean,
            category: AppCategory::Code,
            lang: "fa",
            latinize_english_terms: true,
            enabled_vocab_packs: &[],
            custom_vocab: &custom,
            snippets: &[],
        };
        let out = apply_offline("نسخه v0.2.0 آماده شد", &opts);
        assert!(out.contains("v0.2.0"), "version span was rewritten: {out}");
        assert!(!out.contains("REPLACED"), "rule overlapped protected span: {out}");
    }

    #[test]
    fn persian_asr_phonetic_variants_convert_cleanly() {
        let packs = default_vocab_packs();
        let opts = default_opts(&packs, &[], &[]);
        assert_eq!(
            apply_offline("ببین بابا، مدل اپوست پنج و نیم با ایفورت های", &opts),
            "ببین بابا، مدل Opus پنج و نیم با effort high"
        );
        assert_eq!(
            apply_offline("مدل اوپوز روی یوآی و گیتاب عالی کار می‌کنه", &opts),
            "مدل Opus روی UI و GitHub عالی کار می‌کنه"
        );
    }

    #[test]
    fn everyday_words_are_not_turned_into_product_names() {
        let packs = default_vocab_packs();
        let opts = default_opts(&packs, &[], &[]);
        for same in [
            "قدش ده سانت بلندتر شد",
            "قدش 12 سانت بلندتر شد",
            "خط کش رو بده",
            "رفتم ترمینال جنوب",
            "از گیت فرودگاه رد شدیم",
            "آیفون رو بزن",
            "آیفون رو بزنید لطفا",
            "شلوار کارگو خریدم",
            "واکی تاکی خریدیم",
        ] {
            assert_eq!(apply_offline(same, &opts), same);
        }
        for (said, written) in [
            ("مدل سانت رو انتخاب کن", "مدل Sonnet رو انتخاب کن"),
            ("کلود سه و نیم سانت", "Claude سه و نیم Sonnet"),
            ("کش رو پاک کن", "cache رو پاک کن"),
            ("ترمینال رو باز کن", "Terminal رو باز کن"),
            ("با گیت پوش کن", "با Git پوش کن"),
            ("آیفون جدید خریدم", "iPhone جدید خریدم"),
            ("واکی رو باز کن", "Walkie رو باز کن"),
        ] {
            assert_eq!(apply_offline(said, &opts), written);
        }
    }

    #[test]
    fn persian_test_verbs_and_english_commands_respect_user_overrides() {
        let packs = default_vocab_packs();
        let opts = default_opts(&packs, &[], &[]);
        for same in ["لطفاً تست کن", "تست کنی؟", "این رو تست کردیم", "دوباره تست می‌کنم", "cargo test"] {
            assert_eq!(apply_offline(same, &opts), same);
        }
        assert_eq!(apply_offline("تست می کنم", &opts), "تست می‌کنم");
        assert_eq!(apply_offline("cargo تست", &opts), "cargo test");
        assert_eq!(apply_offline("تست کنیستر", &opts), "test کنیستر");
        let custom = [VocabRule { from: "تست".into(), to: "TEST".into(), enabled: true }];
        assert_eq!(apply_offline("تست کن", &default_opts(&packs, &custom, &[])), "TEST کن");
    }

    #[test]
    fn arabic_keeps_its_letters_and_words() {
        let packs = default_vocab_packs();
        let opts = PolishOptions { lang: "ar", ..default_opts(&packs, &[], &[]) };
        for same in ["هذا كتابي على المكتب", "انظر ها هو"] {
            assert_eq!(apply_offline(same, &opts), same);
        }
        assert_eq!(apply_offline("ما هذا ؟", &opts), "ما هذا؟");
    }

    #[test]
    fn snippets_are_typed_exactly_as_written() {
        let expansion = "با احترام\nAmin  Test\n\nمی کنم ؟";
        let snippets = [SnippetRule { trigger: "امضا".into(), expansion: expansion.into(), enabled: true }];
        let opts = default_opts(&[], &[], &snippets);
        assert_eq!(apply_offline("امضا", &opts), expansion);
        assert_eq!(apply_offline("سلام  می کنم امضا", &opts), format!("سلام می‌کنم {expansion}"));
        let terminal = PolishOptions { category: AppCategory::Terminal, ..opts };
        assert_eq!(apply_offline("امضا.", &terminal), expansion);
    }

    #[test]
    fn snippets_do_not_overwrite_literal_private_use_characters() {
        let snippets = [SnippetRule { trigger: "sig".into(), expansion: "A\n  B".into(), enabled: true }];
        let custom = [VocabRule { from: "icon".into(), to: "\u{e000}".into(), enabled: true }];
        let opts = default_opts(&[], &custom, &snippets);
        let detailed = apply_offline_detailed("\u{e000} SIG icon https://example.org/\u{e000} sig", &opts);
        assert!(detailed.snippet_matched);
        assert_eq!(
            detailed.text,
            "\u{e000} A\n  B \u{e000} https://example.org/\u{e000} A\n  B"
        );
    }

    #[test]
    fn detailed_metadata_tracks_actual_snippet_matches_not_heuristics() {
        let packs = default_vocab_packs();
        let exact = "  با احترام،\n  Amin  Test.\n\nمی کنم ؟  ";
        let snippets = [
            SnippetRule { trigger: "امضا".into(), expansion: exact.into(), enabled: true },
            SnippetRule { trigger: "خاموش".into(), expansion: "disabled".into(), enabled: false },
            SnippetRule { trigger: "تکرار".into(), expansion: "تکرار".into(), enabled: true },
        ];
        let custom = [VocabRule { from: "icon".into(), to: "\u{e000}".into(), enabled: true }];
        let opts = default_opts(&packs, &custom, &snippets);

        // Exact match preserves leading/trailing whitespace, newlines, and punctuation verbatim.
        let res = apply_offline_detailed("امضا", &opts);
        assert!(res.snippet_matched);
        assert_eq!(res.text, exact);

        // Mixed text applies normal rules around the snippet while keeping the expansion exact.
        let mixed = apply_offline_detailed("سلام می کنم امضا و گیت هاب ؟", &opts);
        assert!(mixed.snippet_matched);
        assert_eq!(mixed.text, format!("سلام می‌کنم {exact} و GitHub؟"));

        // Identity expansion (output == input) still reports an actual snippet match.
        let identity = apply_offline_detailed("تکرار", &opts);
        assert!(identity.snippet_matched);
        assert_eq!(identity.text, "تکرار");

        // Disabled snippet, unmatched trigger, and protected span do not report a snippet match.
        let disabled = apply_offline_detailed("خاموش و گیت هاب", &opts);
        assert!(!disabled.snippet_matched);
        assert_eq!(disabled.text, "خاموش و GitHub");

        let unmatched = apply_offline_detailed("امضام روی https://example.com/امضا", &opts);
        assert!(!unmatched.snippet_matched);
        assert_eq!(unmatched.text, "امضام روی https://example.com/امضا");

        // Literal private-use markers in input, protected spans, or custom vocab must not
        // falsely count as snippet matches.
        let private_marker = apply_offline_detailed("\u{e000} icon https://example.org/\u{e000}", &opts);
        assert!(!private_marker.snippet_matched);
        assert_eq!(private_marker.text, "\u{e000} \u{e000} https://example.org/\u{e000}");

        // AsSpoken skips snippet expansion and leaves snippet_matched false.
        let as_spoken = apply_offline_detailed("امضا", &PolishOptions { style: WritingStyle::AsSpoken, ..opts });
        assert!(!as_spoken.snippet_matched);
        assert_eq!(as_spoken.text, "امضا");
    }

    #[test]
    fn unicode_paths_keep_their_original_spelling_and_punctuation() {
        let packs = default_vocab_packs();
        let opts = default_opts(&packs, &[], &[]);
        assert_eq!(
            apply_offline("گيت /موسيقي/گيت و كدكس\\گيت ،گيت هاب", &opts),
            "Git /موسيقي/گيت و كدكس\\گيت، GitHub"
        );
    }

    #[test]
    fn pack_toggles_and_user_rules_apply_per_dictation() {
        let packs = default_vocab_packs();
        let ai = ["ai".to_owned()];
        let custom = [
            VocabRule { from: "گیت".into(), to: "short".into(), enabled: true },
            VocabRule { from: "گيت هاب".into(), to: "first".into(), enabled: true },
            VocabRule { from: "گیت هاب".into(), to: "second".into(), enabled: true },
        ];
        let snippets = [SnippetRule { trigger: "گیت".into(), expansion: "sig".into(), enabled: true }];
        let input = "گیت هاب و کلود کد";
        assert_eq!(apply_offline(input, &default_opts(&ai, &[], &[])), "گیت هاب و Claude Code");
        assert_eq!(apply_offline(input, &default_opts(&packs, &custom, &[])), "first و Claude Code");
        assert_eq!(apply_offline(input, &default_opts(&packs, &custom, &snippets)), "sig هاب و Claude Code");
        assert_eq!(apply_offline(input, &default_opts(&packs, &[], &[])), "GitHub و Claude Code");
        assert_eq!(apply_offline(input, &default_opts(&[], &[], &[])), input);
    }

    #[test]
    fn paragraph_direction_ignores_leading_numbers_and_punctuation() {
        assert!(!is_rtl("۱۲۳، Walkie"));
        assert!(is_rtl("۱۲۳، واکی"));
        assert!(!is_rtl("؟ 2026"));
    }

    #[test]
    fn emphatic_ha_and_the_month_of_may_stay_separate_words() {
        let opts = default_opts(&[], &[], &[]);
        for same in ["یادت نره ها", "یادت نره ها!", "تا اول می ده روز مونده"] {
            assert_eq!(apply_offline(same, &opts), same);
        }
        assert_eq!(apply_offline("کتاب ها رو آوردم", &opts), "کتاب‌ها رو آوردم");
        assert_eq!(apply_offline("این خونه ها", &opts), "این خونه‌ها");
        assert_eq!(apply_offline("اون می ده به من", &opts), "اون می‌ده به من");
    }

    /// Run with `cargo test --release --lib polish::tests::benchmark_offline -- --ignored --nocapture`.
    #[test]
    #[ignore = "manual timing on synthetic dictation, no CI threshold"]
    fn benchmark_offline() {
        use std::hint::black_box;
        use std::time::Instant;

        let packs = default_vocab_packs();
        let custom = [VocabRule { from: "پروژه ما".into(), to: "Project X".into(), enabled: true }];
        let snippets = [SnippetRule { trigger: "امضا".into(), expansion: "Thanks,\nTest".into(), enabled: true }];
        let long = "نسخه v0.2.0 پروژه ما رو در https://example.org/a بررسی می کنم ، باگها رو توی گیت هاب ببین. ".repeat(30) + "امضا";
        for (name, input, iterations, opts) in [
            ("fa", "لطفا گیت هاب رو باز کن و این باگها رو با کلود کد بررسی می کنیم ؟", 5_000, default_opts(&packs, &[], &[])),
            ("en", "Please check the pull request and let me know when it is ready.", 5_000, PolishOptions { lang: "en", ..default_opts(&packs, &[], &[]) }),
            ("mixed", long.as_str(), 100, default_opts(&packs, &custom, &snippets)),
        ] {
            black_box(apply_offline(input, &opts));
            let mut samples = [0.0; 7];
            for sample in &mut samples {
                let start = Instant::now();
                for _ in 0..iterations {
                    black_box(apply_offline(black_box(input), black_box(&opts)));
                }
                *sample = start.elapsed().as_secs_f64() * 1e6 / f64::from(iterations);
            }
            samples.sort_by(f64::total_cmp);
            eprintln!("{name} ({} words): median {:.2} us/call", input.split_whitespace().count(), samples[3]);
        }
    }
}
