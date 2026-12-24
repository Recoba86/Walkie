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

use serde::{Deserialize, Serialize};

/// Returns true when the first strong directional character in `text` is RTL
/// (Persian/Arabic/Hebrew scripts). Used by both macOS and Windows UIs so
/// Persian dictation rows right-align naturally while English rows left-align.
pub fn is_rtl(text: &str) -> bool {
    for ch in text.chars() {
        let u = ch as u32;
        if (0x0590..=0x08FF).contains(&u)
            || (0xFB50..=0xFDFF).contains(&u)
            || (0xFE70..=0xFEFF).contains(&u)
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
            AppCategory::Email => "Mail, Outlook, Thunderbird, Spark, Mimestream",
            AppCategory::Messaging => "Telegram, WhatsApp, Slack, Discord, Messages",
            AppCategory::Notes => "Notes, Notion, Obsidian, Pages, Word, TextEdit",
            AppCategory::Code => "T3 Code, Cursor, VS Code, Xcode, JetBrains IDEs",
            AppCategory::Terminal => "Terminal, iTerm2, Warp, Ghostty, PowerShell",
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

/// Apply offline polishing to already-whitespace-cleaned ASR text.
pub fn apply_offline(raw: &str, opts: &PolishOptions<'_>) -> String {
    if raw.is_empty() || opts.style == WritingStyle::AsSpoken {
        return raw.to_owned();
    }

    // 1. Normalize Arabic Yeh/Kaf -> Persian Yeh/Kaf outside protected spans.
    let arabic = opts.lang.split('-').next().is_some_and(|code| code.eq_ignore_ascii_case("ar"));
    let normalized = if arabic {
        raw.to_owned()
    } else {
        normalize_arabic_letters(raw, &find_protected_spans(raw))
    };

    // 2. Single-pass deterministic replacements: Snippets -> Custom Vocab -> Enabled Packs.
    //    A snippet's text is the user's own: it is held back until the cleanup is done,
    //    so its line breaks, spacing and punctuation arrive exactly as written.
    let mut held = Vec::new();
    let replaced = apply_single_pass_replacements(&normalized, opts, !arabic, &mut held);

    // 3. Offline Persian typography & punctuation cleanup (skipping protected spans).
    let cleaned = clean_persian_typography(&replaced, !arabic);

    // 4. Terminal-only: strip a lone trailing sentence period `.` (not `...` or paths).
    let finished = if opts.category == AppCategory::Terminal {
        strip_terminal_trailing_period(&cleaned)
    } else {
        cleaned
    };
    release_held(&finished, &held)
}

/// First of the private-use characters that stand in for held snippet texts.
const HELD_BASE: u32 = 0xE000;
const HELD_MAX: usize = 0x1900;

fn hold(text: &str, held: &mut Vec<String>) -> Option<char> {
    if held.len() >= HELD_MAX {
        return None;
    }
    let mark = char::from_u32(HELD_BASE + held.len() as u32)?;
    held.push(text.to_owned());
    Some(mark)
}

fn release_held(text: &str, held: &[String]) -> String {
    if held.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match (ch as u32).checked_sub(HELD_BASE).and_then(|index| held.get(index as usize)) {
            Some(expansion) => out.push_str(expansion),
            None => out.push(ch),
        }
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
];

fn is_everyday_word(term: &[char], before: &[char], after: &[char]) -> bool {
    let term: String = term.iter().collect();
    let Some(word) = HOMOGRAPHS.iter().find(|word| word.term == term) else { return false };
    let before: String = before.iter().collect();
    let previous = before.split_whitespace().next_back().unwrap_or("");
    // «کلود سه و نیم سانت» is a model, however many numbers stand before it.
    if term == "سانت" && before.split_whitespace().any(|w| ["کلود", "کلاود", "کلاد", "مدل", "claude"].contains(&w)) {
        return false;
    }
    let after: String = after.iter().take(40).collect();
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

fn normalize_char(c: char) -> char {
    match c {
        'ي' | 'ى' => 'ی',
        'ك' => 'ک',
        other => other.to_ascii_lowercase(),
    }
}

/// Identify protected byte ranges `(start, end)` for URLs, email addresses,
/// semantic versions (`v0.2.0`, `6.2`), and file paths (`/a/b`, `src/foo.rs`).
fn find_protected_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut i = 0;
    while i < text.len() {
        // Skip whitespace
        if let Some(ch) = text[i..].chars().next()
            && ch.is_whitespace()
        {
            i += ch.len_utf8();
            continue;
        }
        let start = i;
        while i < text.len() {
            let ch = text[i..].chars().next().unwrap();
            if ch.is_whitespace() {
                break;
            }
            i += ch.len_utf8();
        }
        let tok = &text[start..i];
        // Strip trailing sentence punctuation (e.g. `v0.2.0.` or `(https://x.com/a),`)
        // so punctuation does not strip protection from versions or URLs.
        let trimmed = tok.trim_end_matches(['.', ',', ';', '!', '?', ')', ']', '،', '؛', '؟']);
        let trimmed_end = start + trimmed.len();
        if trimmed.is_empty() {
            continue;
        }
        let is_url = trimmed.starts_with("http://")
            || trimmed.starts_with("https://")
            || trimmed.starts_with("www.");
        let is_email = trimmed.contains('@') && trimmed.contains('.') && !trimmed.starts_with('@');
        let is_path = (trimmed.contains('/') || trimmed.contains('\\'))
            && trimmed.chars().any(|c| c.is_ascii_alphanumeric());
        let is_version_or_dotted_id = trimmed.contains('.')
            && trimmed.chars().any(|c| c.is_ascii_alphanumeric())
            && !trimmed.ends_with('.')
            && !trimmed.starts_with('.');
        if is_url || is_email || is_path || is_version_or_dotted_id {
            spans.push((start, trimmed_end));
        }
    }
    spans
}

fn in_spans(pos: usize, spans: &[(usize, usize)]) -> bool {
    spans.iter().any(|&(s, e)| pos >= s && pos < e)
}

fn normalize_arabic_letters(text: &str, protected: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(text.len());
    for (idx, ch) in text.char_indices() {
        if in_spans(idx, protected) {
            out.push(ch);
        } else {
            match ch {
                'ي' | 'ى' => out.push('ی'),
                'ك' => out.push('ک'),
                _ => out.push(ch),
            }
        }
    }
    out
}

struct CompiledRule {
    tier: u8, // 0 = snippet, 1 = custom vocab, 2 = built-in pack
    norm_key: Vec<char>,
    replacement: String,
    allow_persian_suffix: bool,
}

fn compile_key(s: &str) -> Vec<char> {
    s.trim().chars().map(normalize_char).collect()
}

fn build_rules(opts: &PolishOptions<'_>, packs: bool) -> Vec<CompiledRule> {
    let mut rules = Vec::new();
    for s in opts.snippets {
        if !s.enabled {
            continue;
        }
        let key = compile_key(&s.trigger);
        if !key.is_empty() {
            rules.push(CompiledRule {
                tier: 0,
                norm_key: key,
                replacement: s.expansion.clone(),
                allow_persian_suffix: false,
            });
        }
    }
    for v in opts.custom_vocab {
        if !v.enabled {
            continue;
        }
        let key = compile_key(&v.from);
        if !key.is_empty() {
            let persian = key.iter().any(|&c| is_persian_letter(c));
            rules.push(CompiledRule {
                tier: 1,
                norm_key: key,
                replacement: v.to.clone(),
                allow_persian_suffix: persian,
            });
        }
    }
    if packs && opts.latinize_english_terms {
        for pack in VOCAB_PACKS {
            if !opts.enabled_vocab_packs.iter().any(|id| id == pack.id) {
                continue;
            }
            for &(from, to) in pack.entries {
                let key = compile_key(from);
                if !key.is_empty() {
                    let persian = key.iter().any(|&c| is_persian_letter(c));
                    rules.push(CompiledRule {
                        tier: 2,
                        norm_key: key,
                        replacement: to.to_owned(),
                        allow_persian_suffix: persian,
                    });
                }
            }
        }
    }
    // Sort by tier ascending (Snippets -> Custom -> Packs), then longest key descending.
    rules.sort_by(|a, b| a.tier.cmp(&b.tier).then_with(|| b.norm_key.len().cmp(&a.norm_key.len())));
    rules
}

fn overlaps_spans(start: usize, end: usize, spans: &[(usize, usize)]) -> bool {
    spans.iter().any(|&(s, e)| start < e && s < end)
}

fn apply_single_pass_replacements(
    text: &str,
    opts: &PolishOptions<'_>,
    packs: bool,
    held: &mut Vec<String>,
) -> String {
    let rules = build_rules(opts, packs);
    if rules.is_empty() {
        return text.to_owned();
    }
    let protected = find_protected_spans(text);
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let norm: Vec<char> = chars.iter().map(|&(_, c)| normalize_char(c)).collect();

    let mut out = String::with_capacity(text.len() + 32);
    let mut i = 0usize;

    while i < chars.len() {
        let byte_pos = chars[i].0;
        if in_spans(byte_pos, &protected) {
            out.push(chars[i].1);
            i += 1;
            continue;
        }

        // Enforce strict word-start boundary: previous char cannot be a word char or ZWNJ.
        let at_word_start = i == 0 || !is_word_or_zwnj(chars[i - 1].1);
        if at_word_start {
            let mut matched: Option<(usize, String)> = None;
            for rule in &rules {
                let klen = rule.norm_key.len();
                if i + klen > norm.len() {
                    continue;
                }
                if norm[i..i + klen] != rule.norm_key[..] {
                    continue;
                }
                let after = i + klen;
                let span_end_byte = if after < chars.len() { chars[after].0 } else { text.len() };
                // Never allow a multi-word match starting before a protected span
                // (e.g. version number or URL) to overlap and rewrite it.
                if overlaps_spans(byte_pos, span_end_byte, &protected) {
                    continue;
                }
                if rule.tier == 2 && is_everyday_word(&rule.norm_key, &norm[..i], &norm[after..]) {
                    continue;
                }
                // Case A: exact word boundary immediately after key (ZWNJ is word-internal!).
                if after == chars.len() || !is_word_or_zwnj(chars[after].1) {
                    let held_mark = (rule.tier == 0).then(|| hold(&rule.replacement, held)).flatten();
                    let written = held_mark.map_or_else(|| rule.replacement.clone(), String::from);
                    matched = Some((after, written));
                    break;
                }
                // Case B: Persian transliteration followed by ZWNJ + allowed enclitic,
                // or directly attached unambiguous multi-char plural suffix (`ها`, `های`, ...).
                if rule.allow_persian_suffix {
                    if let Some((end_idx, suffix_str)) = match_persian_suffix(&chars, &norm, after) {
                        let full_end_byte =
                            if end_idx < chars.len() { chars[end_idx].0 } else { text.len() };
                        if overlaps_spans(byte_pos, full_end_byte, &protected) {
                            continue;
                        }
                        let mut combined = String::with_capacity(rule.replacement.len() + suffix_str.len() + 3);
                        combined.push_str(&rule.replacement);
                        combined.push('\u{200c}');
                        combined.push_str(&suffix_str);
                        matched = Some((end_idx, combined));
                        break;
                    }
                }
            }
            if let Some((next_i, replacement)) = matched {
                out.push_str(&replacement);
                i = next_i;
                continue;
            }
        }

        out.push(chars[i].1);
        i += 1;
    }
    out
}

/// Match an optional safe Persian suffix starting at char index `pos` and ending
/// at a strict word boundary.
fn match_persian_suffix(chars: &[(usize, char)], norm: &[char], pos: usize) -> Option<(usize, String)> {
    // Variant 1: explicit ZWNJ (`\u{200c}`) followed by an allowed enclitic/plural.
    if pos < chars.len() && chars[pos].1 == '\u{200c}' {
        let s_start = pos + 1;
        for &suf in ZWNJ_SUFFIXES {
            let sc: Vec<char> = suf.chars().collect();
            let end = s_start + sc.len();
            if end <= norm.len()
                && norm[s_start..end] == sc[..]
                && (end == chars.len() || !is_word_or_zwnj(chars[end].1))
            {
                return Some((end, suf.to_owned()));
            }
        }
        return None;
    }
    // Variant 2: directly attached unambiguous multi-char plural (`ها`, `های`, ...).
    for &suf in ATTACHED_PLURAL_SUFFIXES {
        let sc: Vec<char> = suf.chars().collect();
        let end = pos + sc.len();
        if end <= norm.len()
            && norm[pos..end] == sc[..]
            && (end == chars.len() || !is_word_or_zwnj(chars[end].1))
        {
            return Some((end, suf.to_owned()));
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

fn clean_persian_typography(text: &str, persian: bool) -> String {
    let protected = find_protected_spans(text);

    // Step A: token-level Persian ZWNJ fixes (`می ` / `نمی ` + allowlisted verb,
    // and `<persian_word> ها` / ` های` -> `<persian_word>‌ها` / `‌های`).
    let mut tokens: Vec<(&str, bool)> = Vec::new();
    let mut idx = 0;
    while idx < text.len() {
        let ch = text[idx..].chars().next().unwrap();
        if ch.is_whitespace() {
            idx += ch.len_utf8();
            continue;
        }
        let start = idx;
        while idx < text.len() {
            let c = text[idx..].chars().next().unwrap();
            if c.is_whitespace() {
                break;
            }
            idx += c.len_utf8();
        }
        let is_prot = in_spans(start, &protected);
        tokens.push((&text[start..idx], is_prot));
    }

    let mut joined = String::with_capacity(text.len() + 16);
    let mut t = 0;
    while t < tokens.len() {
        let (tok, prot) = tokens[t];
        if !joined.is_empty() {
            joined.push(' ');
        }
        let after_next = tokens.get(t + 2).map(|(word, _)| *word);
        if persian && !prot && (tok == "می" || tok == "نمی") && t + 1 < tokens.len() && !tokens[t + 1].1 {
            let next_tok = tokens[t + 1].0;
            let trimmed_next = next_tok.trim_end_matches(['،', '؛', '؟', '.', '!', ',']);
            if MI_VERB_FORMS.contains(&trimmed_next) && !is_may_and_number(next_tok, after_next) {
                joined.push_str(tok);
                joined.push('\u{200c}');
                joined.push_str(next_tok);
                t += 2;
                continue;
            }
        }
        if persian
            && !prot
            && t + 1 < tokens.len()
            && !tokens[t + 1].1
            && tok
                .chars()
                .last()
                .is_some_and(|c| is_persian_letter(c) || c.is_ascii_alphabetic())
            && tok.chars().count() >= 2
        {
            let next_tok = tokens[t + 1].0;
            let trimmed_next = next_tok.trim_end_matches(['،', '؛', '؟', '.', '!', ',']);
            if matches!(trimmed_next, "ها" | "های" | "هایی")
                && !is_emphatic_ha(tok, next_tok, after_next.is_none())
            {
                joined.push_str(tok);
                joined.push('\u{200c}');
                joined.push_str(next_tok);
                t += 2;
                continue;
            }
        }
        joined.push_str(tok);
        t += 1;
    }

    // Step B: remove stray spaces before Persian/Latin sentence punctuation
    // outside protected spans.
    let prot2 = find_protected_spans(&joined);
    let chars: Vec<(usize, char)> = joined.char_indices().collect();
    let mut out = String::with_capacity(joined.len());
    for (ci, &(bpos, ch)) in chars.iter().enumerate() {
        if ch == ' '
            && ci + 1 < chars.len()
            && !in_spans(chars[ci + 1].0, &prot2)
            && matches!(chars[ci + 1].1, '،' | '؛' | '؟' | '!' | ',' | ';' | '?')
        {
            continue;
        }
        if !in_spans(bpos, &prot2)
            && matches!(ch, '،' | '؛' | '؟')
            && ci + 1 < chars.len()
            && is_word_char(chars[ci + 1].1)
        {
            out.push(ch);
            out.push(' ');
            continue;
        }
        out.push(ch);
    }
    out
}

fn strip_terminal_trailing_period(text: &str) -> String {
    let trimmed = text.trim_end();
    if trimmed.ends_with('.') && !trimmed.ends_with("..") {
        let without = &trimmed[..trimmed.len() - 1];
        // Do not strip if the last token looks like a path or hidden dotfile (e.g. `cd .` or `ls ..`).
        let last_tok = trimmed.split_whitespace().last().unwrap_or("");
        if last_tok == "." || last_tok.contains('/') || last_tok.contains('\\') {
            return trimmed.to_owned();
        }
        without.to_owned()
    } else {
        trimmed.to_owned()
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
    fn emphatic_ha_and_the_month_of_may_stay_separate_words() {
        let opts = default_opts(&[], &[], &[]);
        for same in ["یادت نره ها", "یادت نره ها!", "تا اول می ده روز مونده"] {
            assert_eq!(apply_offline(same, &opts), same);
        }
        assert_eq!(apply_offline("کتاب ها رو آوردم", &opts), "کتاب‌ها رو آوردم");
        assert_eq!(apply_offline("این خونه ها", &opts), "این خونه‌ها");
        assert_eq!(apply_offline("اون می ده به من", &opts), "اون می‌ده به من");
    }
}
