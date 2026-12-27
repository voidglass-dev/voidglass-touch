//! Per-key visual settings shared by every keypad key type; a malformed value reads as the default.

use std::sync::PoisonError;

use serde_json::Value;

pub const BACKGROUND: &str = "background";
/// 0–100: how opaque the key's own face, or its art, is over [`BACKGROUND`].
pub const BG_OPACITY: &str = "bg_opacity";
pub const DEFAULT_OPACITY: u8 = 90;
pub const BG_COLOR: &str = "bg_color";
pub const DEAD_TINT: &str = "dead_tint";
pub const ART_BLEND: &str = "art_blend";
pub const SEE_THROUGH: &str = "see_through";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceKind {
    Drawn,
    Art,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// This colour blended toward `to` by `amount` (0–1).
    #[must_use]
    pub fn mix(self, to: Rgb, amount: f32) -> Rgb {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // between two u8s
        let channel = |a: u8, b: u8| {
            (f32::from(a) + (f32::from(b) - f32::from(a)) * amount.clamp(0.0, 1.0)).round() as u8
        };
        Rgb(
            channel(self.0, to.0),
            channel(self.1, to.1),
            channel(self.2, to.2),
        )
    }

    /// `#rrggbb` or `#rgb`, case-insensitive; anything else is `None`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.trim().strip_prefix('#')?;
        let channel = |at: usize, len: usize| u8::from_str_radix(hex.get(at..at + len)?, 16).ok();
        match hex.len() {
            6 => Some(Self(channel(0, 2)?, channel(2, 2)?, channel(4, 2)?)),
            3 => {
                let short = |at| channel(at, 1).map(|v| v * 17);
                Some(Self(short(0)?, short(1)?, short(2)?))
            }
            _ => None,
        }
    }
}

impl std::fmt::Display for Rgb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

pub mod palette {
    use super::Rgb;

    pub const OFF: Rgb = Rgb(0x2c, 0x3e, 0x55);
    pub const WARN: Rgb = Rgb(0xf0, 0xa0, 0x20);
    pub const DEAD: Rgb = Rgb(0xb0, 0x14, 0x1c);
    pub const DROOP: Rgb = Rgb(0xe8, 0x58, 0x4a);
    pub const BLOOD: Rgb = Rgb(0xc8, 0x12, 0x1c);
    pub const DEAD_FRAME: Rgb = Rgb(0x9c, 0x1a, 0x20);
}

/// The role defaults; reachable only through `Role::default_rgb`, so a renderer reads the theme.
mod defaults {
    use super::Rgb;

    pub const FACE: Rgb = Rgb(0x0a, 0x12, 0x20);
    pub const LABEL: Rgb = Rgb(0x8f, 0xb3, 0xd9);
    pub const VALUE: Rgb = Rgb(0xea, 0xf4, 0xff);
    pub const ACCENT: Rgb = Rgb(0x3d, 0x9d, 0xf2);
    pub const TRACK: Rgb = Rgb(0x16, 0x26, 0x3a);
    pub const GOLD: Rgb = Rgb(0xd9, 0xa4, 0x41);
    pub const CRIT: Rgb = Rgb(0xff, 0x41, 0x36);
    pub const ABSENT: Rgb = Rgb(0x4f, 0x63, 0x78);
    pub const CHARGE: Rgb = Rgb(0x2f, 0xc4, 0xa8);
    pub const LAMP: Rgb = Rgb(0x4c, 0xd9, 0x6a);
    pub const STEALTH: Rgb = Rgb(0x9b, 0x7c, 0xf2);
    pub const ACTIVE: Rgb = Rgb(0xff, 0xd0, 0x1c);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Role {
    Accent,
    Mode,
    Danger,
    Caution,
    /// Something in progress: spooling, calibrating, a toggle changing.
    Active,
    /// A lit indicator lamp on a switch.
    Ready,
    Charge,
    Label,
    Value,
    Track,
    Face,
    Absent,
}

impl Role {
    pub const ALL: [Role; 12] = [
        Role::Accent,
        Role::Mode,
        Role::Danger,
        Role::Caution,
        Role::Active,
        Role::Ready,
        Role::Charge,
        Role::Label,
        Role::Value,
        Role::Track,
        Role::Face,
        Role::Absent,
    ];

    /// Warning roles are invariant in every theme (M7), including
    /// Default with legacy per-role colours stored.
    pub const WARNING: [Role; 4] = [Role::Danger, Role::Caution, Role::Active, Role::Ready];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Role::Accent => "accent",
            Role::Mode => "mode",
            Role::Danger => "danger",
            Role::Caution => "caution",
            Role::Active => "active",
            Role::Ready => "ready",
            Role::Charge => "charge",
            Role::Label => "label",
            Role::Value => "value",
            Role::Track => "track",
            Role::Face => "face",
            Role::Absent => "absent",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|role| role.name() == name)
    }

    #[must_use]
    const fn default_rgb(self) -> Rgb {
        match self {
            Role::Accent => defaults::ACCENT,
            Role::Mode => defaults::STEALTH,
            Role::Danger => defaults::CRIT,
            Role::Caution => defaults::GOLD,
            Role::Active => defaults::ACTIVE,
            Role::Ready => defaults::LAMP,
            Role::Charge => defaults::CHARGE,
            Role::Label => defaults::LABEL,
            Role::Value => defaults::VALUE,
            Role::Track => defaults::TRACK,
            Role::Face => defaults::FACE,
            Role::Absent => defaults::ABSENT,
        }
    }

    #[must_use]
    pub fn setting(self) -> &'static str {
        match self {
            Role::Accent => "theme_accent",
            Role::Mode => "theme_mode",
            Role::Danger => "theme_danger",
            Role::Caution => "theme_caution",
            Role::Active => "theme_active",
            Role::Ready => "theme_ready",
            Role::Charge => "theme_charge",
            Role::Label => "theme_label",
            Role::Value => "theme_value",
            Role::Track => "theme_track",
            Role::Face => "theme_face",
            Role::Absent => "theme_absent",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// A colour default: a theme role or a fixed value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shade {
    Role(Role),
    Fixed(Rgb),
}

impl Shade {
    /// `role:<name>` or `#rrggbb`; anything else is `None`.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.strip_prefix("role:") {
            Some(name) => Role::from_name(name).map(Self::Role),
            None => Rgb::parse(value).map(Self::Fixed),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    colors: [Rgb; Role::ALL.len()],
}

impl Theme {
    const DEFAULT: Theme = {
        let mut colors = [defaults::FACE; Role::ALL.len()];
        let mut i = 0;
        while i < colors.len() {
            colors[i] = Role::ALL[i].default_rgb();
            i += 1;
        }
        Theme { colors }
    };
}

impl Default for Theme {
    fn default() -> Self {
        Self::DEFAULT
    }
}

// -------------------------------------------------------------------------------------------
// Manufacturer themes (Appearance)
//
// Colour facts only: the accent/bright/text/value/panel hex values below are the
// manufacturer palettes the tester supplied from SC Overlay screenshots/values (25 Dec 2026);
// no CSS or code was copied from it. Mirai's pink secondary and Argo's safety-yellow
// bright/value and Crusader's deep-blue panel are likewise from the tester's screenshots.
// Colour/panel only: no geometry changes, and the warning roles (danger, caution,
// active, ready) are invariant across every manufacturer/custom theme.

/// The five user-facing colour slots of a theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub accent: Rgb,
    pub bright: Rgb,
    pub text: Rgb,
    pub value: Rgb,
    pub panel: Rgb,
    /// A brand secondary that takes the Mode role instead of `bright`
    /// (Mirai pink, Argo safety yellow).
    pub secondary: Option<Rgb>,
}

impl Palette {
    /// The Default (StarDeck) theme expressed as five slots.
    pub const DEFAULT: Palette = Palette {
        accent: defaults::ACCENT,
        bright: defaults::STEALTH,
        text: defaults::LABEL,
        value: defaults::VALUE,
        panel: defaults::FACE,
        secondary: None,
    };

    fn themed(self) -> Theme {
        // Start from the default theme so danger/caution/active/ready stay invariant.
        Theme::default()
            .with(Role::Accent, self.accent)
            .with(Role::Mode, self.secondary.unwrap_or(self.bright))
            .with(Role::Charge, self.bright)
            .with(Role::Label, self.text)
            .with(Role::Value, self.value)
            .with(Role::Face, self.panel)
            .with(Role::Track, self.panel.mix(self.accent, 0.25))
            .with(Role::Absent, self.text.mix(self.panel, 0.55))
    }
}

/// One manufacturer's palette. `aliases` are the uppercase word sequences telemetry
/// may report for it (`Aegis Dynamics`, `Roberts Space Industries`, `Grey's …`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Manufacturer {
    pub id: &'static str,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub palette: Palette,
}

pub const MANUFACTURERS: [Manufacturer; 15] = [
    Manufacturer {
        id: "drake",
        name: "Drake",
        aliases: &["DRAKE"],
        palette: Palette {
            accent: Rgb(0xe4, 0x80, 0x2f),
            bright: Rgb(0xfb, 0xb2, 0x4a),
            text: Rgb(0xe7, 0xd6, 0xc0),
            value: Rgb(0xff, 0xc2, 0x4a),
            panel: Rgb(0x10, 0x0b, 0x06),
            secondary: None,
        },
    },
    Manufacturer {
        id: "anvil",
        name: "Anvil",
        aliases: &["ANVIL"],
        palette: Palette {
            accent: Rgb(0x26, 0xd6, 0xab),
            bright: Rgb(0x5f, 0xe8, 0xcc),
            text: Rgb(0xc4, 0xe7, 0xdf),
            value: Rgb(0xe7, 0xbc, 0x52),
            panel: Rgb(0x06, 0x0f, 0x0d),
            secondary: None,
        },
    },
    Manufacturer {
        id: "greys",
        name: "Grey's",
        aliases: &["GREY", "GREYS", "GREYCAT"],
        palette: Palette {
            accent: Rgb(0x83, 0xd9, 0x3e),
            bright: Rgb(0xa6, 0xf0, 0x62),
            text: Rgb(0xdc, 0xef, 0xc4),
            value: Rgb(0xef, 0xa2, 0x3e),
            panel: Rgb(0x08, 0x0a, 0x06),
            secondary: None,
        },
    },
    Manufacturer {
        id: "cnou",
        name: "Consolidated Outland (CNOU)",
        aliases: &["CNOU", "CONSOLIDATED OUTLAND"],
        palette: Palette {
            accent: Rgb(0xcf, 0xf0, 0xf6),
            bright: Rgb(0xea, 0xfb, 0xfe),
            text: Rgb(0xdb, 0xee, 0xf3),
            value: Rgb(0xff, 0xd2, 0x7a),
            panel: Rgb(0x09, 0x12, 0x18),
            secondary: None,
        },
    },
    Manufacturer {
        id: "esperia",
        name: "Esperia",
        aliases: &["ESPERIA"],
        palette: Palette {
            accent: Rgb(0xe8, 0x45, 0x5a),
            bright: Rgb(0xff, 0x7e, 0x8c),
            text: Rgb(0xeb, 0xc7, 0xcd),
            value: Rgb(0xf4, 0xb4, 0x4e),
            panel: Rgb(0x11, 0x07, 0x09),
            secondary: None,
        },
    },
    Manufacturer {
        id: "misc",
        name: "MISC",
        aliases: &["MISC", "MUSASHI"],
        palette: Palette {
            accent: Rgb(0xe7, 0xb9, 0x3e),
            bright: Rgb(0xf8, 0xd4, 0x68),
            text: Rgb(0xe6, 0xdb, 0xc4),
            value: Rgb(0x6f, 0xdc, 0xec),
            panel: Rgb(0x0f, 0x0c, 0x05),
            secondary: None,
        },
    },
    Manufacturer {
        id: "banu",
        name: "Banu",
        aliases: &["BANU"],
        palette: Palette {
            accent: Rgb(0xf2, 0x51, 0x1e),
            bright: Rgb(0xff, 0x7a, 0x4a),
            text: Rgb(0xef, 0xd0, 0xc0),
            value: Rgb(0xf5, 0xce, 0x4e),
            panel: Rgb(0x12, 0x08, 0x04),
            secondary: None,
        },
    },
    Manufacturer {
        id: "gatac",
        name: "Gatac",
        aliases: &["GATAC"],
        palette: Palette {
            accent: Rgb(0xa4, 0x7c, 0xe8),
            bright: Rgb(0xc4, 0xa6, 0xf5),
            text: Rgb(0xd8, 0xcb, 0xec),
            value: Rgb(0xf2, 0xc8, 0x5a),
            panel: Rgb(0x0d, 0x08, 0x16),
            secondary: None,
        },
    },
    Manufacturer {
        id: "mirai",
        name: "Mirai",
        aliases: &["MIRAI"],
        palette: Palette {
            accent: Rgb(0x3e, 0x9b, 0xf2),
            bright: Rgb(0x6f, 0xb8, 0xfa),
            text: Rgb(0xc4, 0xda, 0xf0),
            value: Rgb(0xf2, 0xb8, 0x4e),
            panel: Rgb(0x06, 0x0c, 0x16),
            secondary: Some(Rgb(0xe8, 0x6a, 0xa8)),
        },
    },
    Manufacturer {
        id: "origin",
        name: "Origin",
        aliases: &["ORIGIN"],
        palette: Palette {
            accent: Rgb(0x77, 0xa9, 0xf4),
            bright: Rgb(0xcf, 0xda, 0xec),
            text: Rgb(0xea, 0xf2, 0xff),
            value: Rgb(0xe8, 0xc9, 0x8a),
            panel: Rgb(0x0b, 0x12, 0x20),
            secondary: None,
        },
    },
    Manufacturer {
        id: "aegis",
        name: "Aegis Dynamics",
        aliases: &["AEGIS"],
        palette: Palette {
            accent: Rgb(0x5c, 0xbb, 0xd9),
            bright: Rgb(0x8a, 0xd6, 0xee),
            text: Rgb(0xc6, 0xde, 0xe8),
            value: Rgb(0xef, 0xe0, 0x77),
            panel: Rgb(0x07, 0x0d, 0x11),
            secondary: None,
        },
    },
    Manufacturer {
        id: "crusader",
        name: "Crusader",
        aliases: &["CRUSADER"],
        palette: Palette {
            accent: Rgb(0x00, 0x84, 0xdd),
            bright: Rgb(0x0b, 0xe3, 0xf9),
            text: Rgb(0xc6, 0xdc, 0xef),
            value: Rgb(0xf2, 0xc7, 0x66),
            panel: Rgb(0x0a, 0x1a, 0x3a),
            secondary: None,
        },
    },
    Manufacturer {
        id: "rsi",
        name: "RSI",
        aliases: &["RSI", "ROBERTS SPACE INDUSTRIES"],
        palette: Palette {
            accent: Rgb(0x8b, 0x90, 0xe9),
            bright: Rgb(0xae, 0xb2, 0xf4),
            text: Rgb(0xe6, 0xe8, 0xf7),
            value: Rgb(0xf5, 0x98, 0x3c),
            panel: Rgb(0x09, 0x09, 0x14),
            secondary: None,
        },
    },
    Manufacturer {
        id: "kruger",
        name: "Kruger",
        aliases: &["KRUGER"],
        palette: Palette {
            accent: Rgb(0x5c, 0xdd, 0x90),
            bright: Rgb(0x8c, 0xed, 0xb1),
            text: Rgb(0xcd, 0xe8, 0xd6),
            value: Rgb(0xf2, 0xd0, 0x6a),
            panel: Rgb(0x06, 0x0f, 0x0a),
            secondary: None,
        },
    },
    Manufacturer {
        id: "argo",
        name: "Argo",
        aliases: &["ARGO"],
        palette: Palette {
            // Safety orange/yellow on warm black: Drake is amber
            // (#e4802f/#ffc24a), and the sampled Argo accent sat
            // almost on top of it, so the two themes read identical.
            accent: Rgb(0xff, 0x7a, 0x1a),
            bright: Rgb(0xff, 0xe6, 0x00),
            text: Rgb(0xff, 0xf2, 0xd9),
            value: Rgb(0xff, 0xe6, 0x00),
            panel: Rgb(0x17, 0x11, 0x06),
            secondary: Some(Rgb(0xff, 0xe6, 0x00)),
        },
    },
];

#[must_use]
pub fn manufacturer_by_id(id: &str) -> Option<&'static Manufacturer> {
    MANUFACTURERS.iter().find(|maker| maker.id == id)
}

/// The manufacturer telemetry names, matched on whole uppercase words so
/// `Grey's Market` and `Greycat Industrial` both land on Grey's while an
/// unknown maker (or a substring of a longer word) matches nothing. When
/// several makers' aliases appear in one string, the alias that occurs
/// first in the string wins (the longest alias breaks a tie at the same
/// word), never the table order: the maker is named first, anything
/// after it is a model or trim word that happens to share a name.
#[must_use]
pub fn manufacturer_for(reported: &str) -> Option<&'static Manufacturer> {
    let words: Vec<String> = reported
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_uppercase)
        .collect();
    // (first word index, alias length in words, maker)
    let mut best: Option<(usize, usize, &'static Manufacturer)> = None;
    for maker in &MANUFACTURERS {
        for alias in maker.aliases {
            let alias: Vec<&str> = alias.split_whitespace().collect();
            if alias.is_empty() || alias.len() > words.len() {
                continue;
            }
            let Some(at) = words
                .windows(alias.len())
                .position(|window| window.iter().map(String::as_str).eq(alias.iter().copied()))
            else {
                continue;
            };
            let better = match best {
                None => true,
                Some((best_at, best_len, _)) => {
                    at < best_at || (at == best_at && alias.len() > best_len)
                }
            };
            if better {
                best = Some((at, alias.len(), maker));
            }
        }
    }
    best.map(|(_, _, maker)| maker)
}

/// Where the deck's theme comes from: the Appearance choice in App settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ThemeSource {
    #[default]
    Default,
    Auto,
    Pinned,
    Custom,
}

impl ThemeSource {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "default" => Some(Self::Default),
            "auto" => Some(Self::Auto),
            "pinned" => Some(Self::Pinned),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Auto => "auto",
            Self::Pinned => "pinned",
            Self::Custom => "custom",
        }
    }
}

/// The user's tweaks to one theme's five slots (`theme_custom` in the globals).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaletteOverrides {
    pub accent: Option<Rgb>,
    pub bright: Option<Rgb>,
    pub text: Option<Rgb>,
    pub value: Option<Rgb>,
    pub panel: Option<Rgb>,
}

impl PaletteOverrides {
    pub const SLOTS: [&'static str; 5] = ["accent", "bright", "text", "value", "panel"];

    pub fn set(&mut self, slot: &str, colour: Rgb) -> bool {
        let into = match slot {
            "accent" => &mut self.accent,
            "bright" => &mut self.bright,
            "text" => &mut self.text,
            "value" => &mut self.value,
            "panel" => &mut self.panel,
            _ => return false,
        };
        *into = Some(colour);
        true
    }

    fn apply(self, mut palette: Palette) -> Palette {
        if let Some(colour) = self.accent {
            palette.accent = colour;
        }
        if let Some(colour) = self.bright {
            palette.bright = colour;
        }
        if let Some(colour) = self.text {
            palette.text = colour;
        }
        if let Some(colour) = self.value {
            palette.value = colour;
        }
        if let Some(colour) = self.panel {
            palette.panel = colour;
        }
        palette
    }

    /// The same tweaks over the legacy per-role Default theme: only the
    /// slots the user actually changed move, everything else (including a
    /// legacy track/absent colour) is kept exactly as stored; warning
    /// roles are forced invariant by the caller (M7).
    fn apply_to_theme(self, mut theme: Theme) -> Theme {
        if let Some(colour) = self.accent {
            theme = theme.with(Role::Accent, colour);
        }
        if let Some(colour) = self.bright {
            theme = theme.with(Role::Mode, colour).with(Role::Charge, colour);
        }
        if let Some(colour) = self.text {
            theme = theme.with(Role::Label, colour);
        }
        if let Some(colour) = self.value {
            theme = theme.with(Role::Value, colour);
        }
        if let Some(colour) = self.panel {
            theme = theme
                .with(Role::Face, colour)
                .with(Role::Track, colour.mix(theme.get(Role::Accent), 0.25));
        }
        theme
    }
}

/// The Appearance settings as parsed from the globals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeConfig {
    pub source: ThemeSource,
    /// The pinned manufacturer id (`theme_pinned`); unknown ids resolve as Default.
    pub pinned: String,
    /// The legacy per-role colours (`theme_accent` …): the Default theme.
    pub legacy: Theme,
    /// Per-theme slot tweaks keyed by theme id (`default`, `custom`, a maker id).
    pub custom: std::collections::BTreeMap<String, PaletteOverrides>,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            source: ThemeSource::Default,
            pinned: "drake".to_owned(),
            legacy: Theme::default(),
            custom: std::collections::BTreeMap::new(),
        }
    }
}

/// A resolved theme plus the truthful name of what it is, for App settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTheme {
    pub theme: Theme,
    /// `default`, `custom`, or a manufacturer id.
    pub id: &'static str,
    pub name: &'static str,
}

impl ThemeConfig {
    fn overrides(&self, id: &str) -> PaletteOverrides {
        self.custom.get(id).copied().unwrap_or_default()
    }

    fn default_resolved(&self) -> ResolvedTheme {
        ResolvedTheme {
            // Legacy per-role colours keep the non-warning roles
            // exact, but warning roles are forced invariant (M7):
            // a stored theme_danger/theme_caution/theme_active/
            // theme_ready must never recolour a warning.
            theme: self
                .overrides("default")
                .apply_to_theme(self.legacy)
                .with_warnings_invariant(),
            id: "default",
            name: "Default (StarDeck)",
        }
    }

    fn maker_resolved(&self, maker: &'static Manufacturer) -> ResolvedTheme {
        ResolvedTheme {
            theme: self.overrides(maker.id).apply(maker.palette).themed(),
            id: maker.id,
            name: maker.name,
        }
    }

    /// The theme to show now. `manufacturer` is the current ship's maker as
    /// telemetry (or the demo) reports it; Auto with no ship, an unknown
    /// maker, or a pinned id this build does not know falls back to Default.
    #[must_use]
    pub fn resolve(&self, manufacturer: Option<&str>) -> ResolvedTheme {
        match self.source {
            ThemeSource::Default => self.default_resolved(),
            // Custom starts exactly as Default and moves only the
            // slots the user tweaks (warnings included: untouched).
            ThemeSource::Custom => ResolvedTheme {
                theme: self.overrides("custom").apply_to_theme(Theme::default()),
                id: "custom",
                name: "Custom",
            },
            ThemeSource::Pinned => manufacturer_by_id(&self.pinned)
                .map_or_else(|| self.default_resolved(), |maker| self.maker_resolved(maker)),
            ThemeSource::Auto => manufacturer
                .and_then(manufacturer_for)
                .map_or_else(|| self.default_resolved(), |maker| self.maker_resolved(maker)),
        }
    }
}

static CURRENT: std::sync::RwLock<Theme> = std::sync::RwLock::new(Theme::DEFAULT);

impl Theme {
    #[must_use]
    pub fn get(&self, role: Role) -> Rgb {
        self.colors[role.index()]
    }

    #[must_use]
    pub fn with(mut self, role: Role, color: Rgb) -> Self {
        self.colors[role.index()] = color;
        self
    }

    #[must_use]
    pub fn with_warnings_invariant(mut self) -> Self {
        for role in Role::WARNING {
            self.colors[role.index()] = role.default_rgb();
        }
        self
    }

    #[must_use]
    pub fn resolve(&self, shade: Shade) -> Rgb {
        match shade {
            Shade::Role(role) => self.get(role),
            Shade::Fixed(color) => color,
        }
    }

    /// A setting's colour: `role:<name>` through this theme, `#rrggbb` as is, else `default`.
    #[must_use]
    pub fn color(&self, settings: &Value, key: &str, default: Shade) -> Rgb {
        let own = text(settings, key).and_then(Shade::parse);
        self.resolve(own.unwrap_or(default))
    }

    #[must_use]
    pub fn current() -> Theme {
        *CURRENT.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes `theme` the process-wide theme; true when it differs from the one before.
    pub fn install(theme: Theme) -> bool {
        let mut current = CURRENT.write().unwrap_or_else(PoisonError::into_inner);
        let changed = *current != theme;
        *current = theme;
        changed
    }
}

/// [`Theme::color`] on the process-wide theme.
#[must_use]
pub fn color(settings: &Value, key: &str, default: Shade) -> Rgb {
    Theme::current().color(settings, key, default)
}

#[must_use]
pub fn flag(settings: &Value, key: &str, default: bool) -> bool {
    settings
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

#[must_use]
pub fn number(settings: &Value, key: &str) -> Option<f64> {
    let value = settings.get(key)?;
    let number = value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())?;
    number.is_finite().then_some(number)
}

#[must_use]
pub fn percent(settings: &Value, key: &str) -> Option<u8> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped first
    number(settings, key).map(|value| value.clamp(0.0, 100.0).round() as u8)
}

#[must_use]
pub fn text<'a>(settings: &'a Value, key: &str) -> Option<&'a str> {
    settings
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Face {
    pub background: Option<String>,
    pub opacity: u8,
    pub color: Rgb,
    pub screen: bool,
    pub dead_tint: bool,
    pub tinted: bool,
    pub see_through: bool,
    pub default_opacity: u8,
}

impl Face {
    #[must_use]
    pub fn from_settings(settings: &Value, dead: bool, kind: FaceKind) -> Self {
        let background = text(settings, BACKGROUND).map(str::to_owned);
        let over_background = background.is_some();
        let default_opacity = match (kind, over_background) {
            (FaceKind::Drawn, true) => 0,
            (FaceKind::Drawn, false) => DEFAULT_OPACITY,
            (FaceKind::Art, _) => 100,
        };
        let opacity = percent(settings, BG_OPACITY).unwrap_or(default_opacity);
        let screen = match text(settings, ART_BLEND) {
            Some("screen") => true,
            Some("normal") => false,
            _ => over_background && kind == FaceKind::Art,
        };
        let dead_tint = flag(settings, DEAD_TINT, true);
        Self {
            background,
            opacity,
            color: color(settings, BG_COLOR, Shade::Role(Role::Face)),
            screen,
            dead_tint,
            tinted: dead_tint && dead,
            see_through: flag(settings, SEE_THROUGH, false),
            default_opacity,
        }
    }

    #[must_use]
    pub fn plain() -> Self {
        Self::from_settings(&Value::Null, false, FaceKind::Drawn)
    }

    #[must_use]
    pub fn needs_compositing(&self) -> bool {
        self.background.is_some() || self.tinted || self.opacity < 100 || self.see_through
    }

    #[must_use]
    pub fn is_transparent(&self) -> bool {
        self.see_through && self.background.is_none()
    }

    #[must_use]
    pub fn alpha(&self) -> f32 {
        f32::from(self.opacity) / 100.0
    }

    #[must_use]
    pub fn digest(&self) -> String {
        let mut out = String::new();
        if let Some(background) = &self.background {
            out.push('@');
            out.push_str(background);
        }
        if self.opacity != self.default_opacity {
            out.push_str(&format!("%{}", self.opacity));
        }
        if self.color != defaults::FACE {
            out.push_str(&self.color.to_string());
        }
        if self.screen {
            out.push('s');
        }
        if self.tinted {
            out.push('\u{2020}');
        }
        if self.see_through {
            out.push('k');
        }
        out
    }
}

#[must_use]
pub fn hash_of(value: &impl std::hash::Hash) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default().hash_one(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn role_resolves_through_the_theme() {
        let theme = Theme::default().with(Role::Mode, Rgb(0xff, 0, 0));
        let settings = json!({ "c": "role:mode" });
        assert_eq!(
            theme.color(&settings, "c", Shade::Fixed(palette::OFF)),
            Rgb(0xff, 0, 0)
        );
    }

    #[test]
    fn hex_is_used_as_is() {
        let theme = Theme::default().with(Role::Accent, Rgb(1, 2, 3));
        let settings = json!({ "c": "#123456" });
        assert_eq!(
            theme.color(&settings, "c", Shade::Role(Role::Accent)),
            Rgb(0x12, 0x34, 0x56)
        );
    }

    #[test]
    fn unknown_role_uses_the_default() {
        let theme = Theme::default().with(Role::Accent, Rgb(1, 2, 3));
        let settings = json!({ "c": "role:nope" });
        assert_eq!(
            theme.color(&settings, "c", Shade::Role(Role::Accent)),
            Rgb(1, 2, 3)
        );
    }

    #[test]
    fn a_setting_beats_a_different_default_role() {
        let theme = Theme::default()
            .with(Role::Mode, Rgb(9, 9, 9))
            .with(Role::Danger, Rgb(8, 8, 8));
        let settings = json!({ "c": "role:mode" });
        assert_eq!(
            theme.color(&settings, "c", Shade::Role(Role::Danger)),
            Rgb(9, 9, 9)
        );
    }

    #[test]
    fn role_indices_follow_all() {
        for (i, role) in Role::ALL.iter().enumerate() {
            assert_eq!(role.index(), i);
        }
    }

    #[test]
    fn unset_uses_the_default_shade() {
        let theme = Theme::default().with(Role::Label, Rgb(0, 0xff, 0));
        assert_eq!(
            theme.color(&json!({}), "c", Shade::Role(Role::Label)),
            Rgb(0, 0xff, 0)
        );
    }

    #[test]
    fn role_names_round_trip() {
        for role in Role::ALL {
            assert_eq!(Role::from_name(role.name()), Some(role));
            assert_eq!(role.setting(), format!("theme_{}", role.name()));
        }
    }

    #[test]
    fn default_theme_matches_the_palette() {
        let theme = Theme::default();
        assert_eq!(theme.get(Role::Accent), defaults::ACCENT);
        assert_eq!(theme.get(Role::Mode), defaults::STEALTH);
        assert_eq!(theme.get(Role::Danger), defaults::CRIT);
        assert_eq!(theme.get(Role::Caution), defaults::GOLD);
        assert_eq!(theme.get(Role::Active), defaults::ACTIVE);
        assert_eq!(theme.get(Role::Ready), defaults::LAMP);
        assert_eq!(theme.get(Role::Charge), defaults::CHARGE);
        assert_eq!(theme.get(Role::Label), defaults::LABEL);
        assert_eq!(theme.get(Role::Value), defaults::VALUE);
        assert_eq!(theme.get(Role::Track), defaults::TRACK);
        assert_eq!(theme.get(Role::Face), defaults::FACE);
        assert_eq!(theme.get(Role::Absent), defaults::ABSENT);
    }

    #[test]
    fn colours_parse_in_both_lengths_and_reject_the_rest() {
        assert_eq!(Rgb::parse("#3d9df2"), Some(Rgb(0x3d, 0x9d, 0xf2)));
        assert_eq!(Rgb::parse("#3D9DF2"), Some(Rgb(0x3d, 0x9d, 0xf2)));
        assert_eq!(Rgb::parse("#fff"), Some(Rgb(255, 255, 255)));
        for bad in ["3d9df2", "#3d9df", "#zzzzzz", "", "#"] {
            assert_eq!(Rgb::parse(bad), None, "{bad}");
        }
        assert_eq!(Rgb(0x3d, 0x9d, 0xf2).to_string(), "#3d9df2");
    }

    #[test]
    fn numbers_come_from_numbers_or_strings() {
        let settings = json!({ "a": 40, "b": "62.5", "c": "nope", "d": 250 });
        assert_eq!(number(&settings, "a"), Some(40.0));
        assert_eq!(number(&settings, "b"), Some(62.5));
        assert_eq!(number(&settings, "c"), None);
        assert_eq!(percent(&settings, "d"), Some(100));
    }

    #[test]
    fn opacity_defaults_by_whether_there_is_a_background() {
        assert_eq!(Face::plain().opacity, DEFAULT_OPACITY);
        assert_eq!(
            Face::from_settings(&json!({}), false, FaceKind::Art).opacity,
            100
        );
        assert!(!Face::from_settings(&json!({}), false, FaceKind::Art).needs_compositing());
        let over_art = Face::from_settings(
            &json!({ "background": "imgs/bg/x.png" }),
            false,
            FaceKind::Drawn,
        );
        assert_eq!(over_art.opacity, 0);
        let chosen = Face::from_settings(
            &json!({ "background": "imgs/bg/x.png", "bg_opacity": 60 }),
            false,
            FaceKind::Drawn,
        );
        assert_eq!(chosen.opacity, 60);

        let icon = Face::from_settings(
            &json!({ "background": "imgs/bg/x.png" }),
            false,
            FaceKind::Art,
        );
        assert_eq!(icon.opacity, 100, "art is screened rather than faded");
        assert!(icon.screen);
        assert!(!Face::plain().screen);
    }

    #[test]
    fn the_tint_shows_only_when_dead_and_wanted() {
        assert!(!Face::from_settings(&json!({}), false, FaceKind::Drawn).tinted);
        assert!(
            Face::from_settings(&json!({}), true, FaceKind::Drawn).tinted,
            "on by default"
        );
        assert!(!Face::from_settings(&json!({ "dead_tint": false }), true, FaceKind::Art).tinted);
    }

    #[test]
    fn a_plain_face_adds_nothing_to_a_digest() {
        assert_eq!(Face::plain().digest(), "");
        assert_ne!(
            Face::from_settings(&json!({}), true, FaceKind::Drawn).digest(),
            ""
        );
        assert_ne!(
            Face::from_settings(&json!({ "bg_opacity": 50 }), false, FaceKind::Drawn).digest(),
            ""
        );
    }

    #[test]
    fn manufacturer_names_match_telemetry_wording() {
        for (reported, id) in [
            ("Aegis Dynamics", "aegis"),
            ("Drake Interplanetary", "drake"),
            ("Roberts Space Industries", "rsi"),
            ("RSI", "rsi"),
            ("Consolidated Outland", "cnou"),
            ("CNOU", "cnou"),
            ("Musashi Industrial & Starflight Concern", "misc"),
            ("MISC", "misc"),
            ("Grey's Market", "greys"),
            ("Greycat Industrial", "greys"),
            ("Origin Jumpworks", "origin"),
            ("Crusader Industries", "crusader"),
            ("Argo Astronautics", "argo"),
            ("Anvil Aerospace", "anvil"),
        ] {
            assert_eq!(
                manufacturer_for(reported).map(|maker| maker.id),
                Some(id),
                "{reported}"
            );
        }
        for unknown in ["", "Unknown", "Drakeling", "Vanduul", "Tumbril Land Systems"] {
            assert_eq!(manufacturer_for(unknown), None, "{unknown}");
        }
        assert_eq!(MANUFACTURERS.len(), 15);
        // The alias that occurs first in the string wins, not the
        // first maker in the table (Drake precedes Aegis there).
        for (reported, id) in [
            ("Aegis Dynamics Drake", "aegis"),
            ("Drake Interplanetary Aegis", "drake"),
            ("Roberts Space Industries Anvil", "rsi"),
            ("Anvil Roberts Space Industries", "anvil"),
        ] {
            assert_eq!(
                manufacturer_for(reported).map(|maker| maker.id),
                Some(id),
                "{reported}"
            );
        }
    }

    #[test]
    fn auto_pinned_custom_and_default_resolve() {
        let mut config = ThemeConfig {
            source: ThemeSource::Auto,
            ..ThemeConfig::default()
        };
        let auto = config.resolve(Some("Aegis Dynamics"));
        assert_eq!(auto.id, "aegis");
        assert_eq!(auto.theme.get(Role::Accent), Rgb(0x5c, 0xbb, 0xd9));
        assert_eq!(auto.theme.get(Role::Face), Rgb(0x07, 0x0d, 0x11));
        // No ship and an unknown maker both fall back to Default.
        assert_eq!(config.resolve(None).id, "default");
        assert_eq!(config.resolve(Some("Vanduul")).id, "default");

        config.source = ThemeSource::Pinned;
        config.pinned = "mirai".to_owned();
        let pinned = config.resolve(Some("Drake Interplanetary"));
        assert_eq!(pinned.id, "mirai");
        // Mirai's pink secondary is Mode; bright is Charge.
        assert_eq!(pinned.theme.get(Role::Mode), Rgb(0xe8, 0x6a, 0xa8));
        assert_eq!(pinned.theme.get(Role::Charge), Rgb(0x6f, 0xb8, 0xfa));

        config.source = ThemeSource::Custom;
        assert_eq!(config.resolve(None).theme, Theme::default());
        config.source = ThemeSource::Default;
        assert_eq!(config.resolve(Some("Aegis Dynamics")).theme, Theme::default());
    }

    #[test]
    fn argo_safety_yellow_is_distinct_from_drake_amber() {
        // the tester's retest: Argo and Drake read exactly the same — the
        // sampled accents sat almost on top of each other. Every
        // slot must now differ, with Argo's Mode safety yellow.
        let drake = manufacturer_by_id("drake").expect("drake").palette;
        let argo = manufacturer_by_id("argo").expect("argo").palette;
        assert_ne!(argo.accent, drake.accent);
        assert_ne!(argo.bright, drake.bright);
        assert_ne!(argo.text, drake.text);
        assert_ne!(argo.value, drake.value);
        assert_ne!(argo.panel, drake.panel);
        assert_eq!(argo.secondary, Some(Rgb(0xff, 0xe6, 0x00)));
        let config = ThemeConfig {
            source: ThemeSource::Pinned,
            pinned: "argo".to_owned(),
            ..ThemeConfig::default()
        };
        let theme = config.resolve(None).theme;
        assert_eq!(theme.get(Role::Mode), Rgb(0xff, 0xe6, 0x00));
        assert_eq!(theme.get(Role::Value), Rgb(0xff, 0xe6, 0x00));
        assert_eq!(theme.get(Role::Accent), Rgb(0xff, 0x7a, 0x1a));
    }

    #[test]
    fn warning_roles_are_invariant_across_themes() {
        let default = Theme::default();
        // Every source, with every legacy warning colour poisoned and
        // tweaks stored: warnings still resolve to the defaults (M7).
        let mut poisoned = ThemeConfig::default();
        for role in Role::WARNING {
            poisoned.legacy = poisoned.legacy.with(role, Rgb(9, 9, 9));
        }
        let mut tweak = PaletteOverrides::default();
        tweak.set("accent", Rgb(1, 2, 3));
        for id in ["default", "custom", "drake"] {
            poisoned.custom.insert(id.to_owned(), tweak);
        }
        for source in [
            ThemeSource::Default,
            ThemeSource::Custom,
            ThemeSource::Pinned,
            ThemeSource::Auto,
        ] {
            let config = ThemeConfig {
                source,
                pinned: "drake".to_owned(),
                ..poisoned.clone()
            };
            for maker in [None, Some("Drake Interplanetary"), Some("Unknown Maker")] {
                let theme = config.resolve(maker).theme;
                for role in Role::WARNING {
                    assert_eq!(
                        theme.get(role),
                        default.get(role),
                        "{source:?} {maker:?} {role:?}"
                    );
                }
            }
        }
        for maker in MANUFACTURERS {
            let config = ThemeConfig {
                source: ThemeSource::Pinned,
                pinned: maker.id.to_owned(),
                ..ThemeConfig::default()
            };
            let theme = config.resolve(None).theme;
            for role in [Role::Danger, Role::Caution, Role::Active, Role::Ready] {
                assert_eq!(theme.get(role), default.get(role), "{} {role:?}", maker.id);
            }
        }
    }

    #[test]
    fn customize_tweaks_apply_per_theme_and_legacy_default_is_kept() {
        let mut config = ThemeConfig {
            source: ThemeSource::Pinned,
            pinned: "drake".to_owned(),
            ..ThemeConfig::default()
        };
        let mut tweak = PaletteOverrides::default();
        assert!(tweak.set("accent", Rgb(1, 2, 3)));
        assert!(!tweak.set("danger", Rgb(1, 2, 3)), "warnings are not a slot");
        config.custom.insert("drake".to_owned(), tweak);
        assert_eq!(config.resolve(None).theme.get(Role::Accent), Rgb(1, 2, 3));
        config.pinned = "anvil".to_owned();
        assert_eq!(
            config.resolve(None).theme.get(Role::Accent),
            Rgb(0x26, 0xd6, 0xab),
            "another theme keeps its own palette"
        );

        // Default keeps legacy non-warning colours exact and a tweak
        // moves only its slot, but legacy warning colours are forced
        // invariant (M7).
        let mut config = ThemeConfig::default();
        config.legacy = config
            .legacy
            .with(Role::Danger, Rgb(9, 9, 9))
            .with(Role::Track, Rgb(7, 7, 7));
        assert_eq!(config.resolve(None).theme.get(Role::Danger), defaults::CRIT);
        assert_eq!(config.resolve(None).theme.get(Role::Track), Rgb(7, 7, 7));
        let mut tweak = PaletteOverrides::default();
        tweak.set("panel", Rgb(4, 5, 6));
        config.custom.insert("default".to_owned(), tweak);
        let theme = config.resolve(None).theme;
        assert_eq!(theme.get(Role::Face), Rgb(4, 5, 6));
        assert_eq!(theme.get(Role::Danger), defaults::CRIT);
        assert_eq!(theme.get(Role::Accent), defaults::ACCENT);
    }

    #[test]
    fn a_per_button_custom_colour_wins_and_default_follows_the_theme() {
        // The per-button system: unset (Default) reads the role through
        // the theme; a stored hex is the user's override and wins; the
        // reset deletes it, returning the button to the theme.
        let drake = ThemeConfig {
            source: ThemeSource::Pinned,
            pinned: "drake".to_owned(),
            ..ThemeConfig::default()
        }
        .resolve(None)
        .theme;
        assert_eq!(
            drake.color(&json!({}), "icon_color", Shade::Role(Role::Accent)),
            Rgb(0xe4, 0x80, 0x2f)
        );
        assert_eq!(
            drake.color(
                &json!({ "icon_color": "#123456" }),
                "icon_color",
                Shade::Role(Role::Accent)
            ),
            Rgb(0x12, 0x34, 0x56)
        );
    }
}
