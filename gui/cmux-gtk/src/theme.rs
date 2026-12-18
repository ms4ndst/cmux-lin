//! The window's look, from the active cmux theme.
//!
//! Terminals already follow the theme (the server sends their colours). The
//! window's chrome is drawn from a small set of colour *roles* read from the
//! same theme, the way termwerk and scrollwerk do it: a background, a raised
//! surface, an outline, text and muted text, an accent, and a few status
//! colours. Every other colour (the darker sidebar layer, hover and
//! selection tints, input fields, borders) is mixed from those, so any theme
//! (one of ours, an upstream one, or one written by hand) gives a coherent
//! window, and a theme switch restyles everything at once.
//!
//! Where the roles come from, first match wins:
//! 1. the cmux theme's chrome keys in `cmux-tui.json` (`status_bg`,
//!    `sidebar_selected_fg`, `border_active`, `notification_error`, ...);
//! 2. the terminal colours from the Ghostty colour block (background,
//!    foreground and the ANSI palette);
//! 3. a built-in dark palette.
//!
//! Accent and status colours used as text are nudged towards the foreground
//! until they're readable on the layer they sit on (3:1, WCAG's large-text
//! minimum), so pastel and low-contrast themes stay legible.
//!
//! Each theme family also has its own monospace font for the chrome (the
//! same pairing termwerk uses), when that font is installed; otherwise the
//! chrome uses JetBrains Mono, then any monospace font.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gtk::prelude::*;
use serde_json::Value;

fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

/// The cmux config file `cmux-theme` writes (watched for theme changes).
pub fn config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("cmux/cmux-tui.json"))
}

/// The terminal config the server reads (watched with the cmux config, so a
/// theme switch recolours terminals even if only this file changed).
pub fn ghostty_config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("ghostty/config"))
}

fn read_config() -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(config_path()?).ok()?).ok()
}

/// The active theme's colour keys (`#rrggbb` values only).
fn theme_keys(config: Option<&Value>) -> HashMap<String, String> {
    config
        .and_then(|c| c.get("theme"))
        .and_then(Value::as_object)
        .map(|theme| {
            theme
                .iter()
                .filter_map(|(key, value)| {
                    let color = value.as_str()?;
                    color.starts_with('#').then(|| (key.clone(), color.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The installed theme whose colours are the active ones (as `cmux-theme
/// current` finds it), or `None` for the default or a hand-edited theme.
fn theme_name(config: Option<&Value>) -> Option<String> {
    let live = config?.get("theme")?;
    let dir = config_dir()?.join("cmux/themes");
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    names.sort();
    names.into_iter().find_map(|path| {
        let stem = path.file_stem()?.to_str()?.to_string();
        if path.extension()? != "json" {
            return None;
        }
        let theme: Value = serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
        (theme.get("theme") == Some(live)).then_some(stem)
    })
}

// --- colour arithmetic ---------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb(f64, f64, f64);

impl Rgb {
    pub fn parse(text: &str) -> Option<Rgb> {
        let hex = text.trim().trim_start_matches('#');
        let hex = match hex.len() {
            3 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
            6 | 8 => hex[..6].to_string(),
            _ => return None,
        };
        let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|v| v as f64 / 255.0);
        Some(Rgb(channel(0)?, channel(2)?, channel(4)?))
    }

    /// Blend towards `other` by `t` (0..1).
    pub fn mix(self, other: Rgb, t: f64) -> Rgb {
        Rgb(self.0 + (other.0 - self.0) * t, self.1 + (other.1 - self.1) * t, self.2 + (other.2 - self.2) * t)
    }

    pub fn luminance(self) -> f64 {
        let ch = |v: f64| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * ch(self.0) + 0.7152 * ch(self.1) + 0.0722 * ch(self.2)
    }

    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// This colour as text on `on`: unchanged if readable, else moved
    /// towards `toward` (the foreground) until it is.
    pub fn readable(self, on: Rgb, toward: Rgb, minimum: f64) -> Rgb {
        let mut color = self;
        let mut step = 0;
        while color.contrast(on) < minimum && step < 10 {
            step += 1;
            color = self.mix(toward, step as f64 / 10.0);
        }
        color
    }

    /// Hue in degrees and saturation (HSL).
    fn hue_saturation(self) -> (f64, f64) {
        let (r, g, b) = (self.0, self.1, self.2);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        if delta < 1e-6 {
            return (0.0, 0.0);
        }
        let lightness = (max + min) / 2.0;
        let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs()).max(1e-6);
        let hue = if max == r {
            60.0 * (((g - b) / delta).rem_euclid(6.0))
        } else if max == g {
            60.0 * ((b - r) / delta + 2.0)
        } else {
            60.0 * ((r - g) / delta + 4.0)
        };
        (hue, saturation)
    }

    pub fn hex(self) -> String {
        let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}", c(self.0), c(self.1), c(self.2))
    }

    pub fn alpha(self, a: f64) -> String {
        let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("rgba({},{},{},{a})", c(self.0), c(self.1), c(self.2))
    }
}

const BLACK: Rgb = Rgb(0.0, 0.0, 0.0);
const WHITE: Rgb = Rgb(1.0, 1.0, 1.0);
const MIN_CONTRAST: f64 = 3.0;

// --- the palette -----------------------------------------------------------

/// The colour roles the chrome is drawn from, plus the chrome font.
#[derive(Clone, Debug)]
pub struct Palette {
    pub dark: bool,
    /// Tab strips, the palette and popovers.
    pub base: Rgb,
    /// The outer layer: header bar, sidebar, footer.
    pub mantle: Rgb,
    /// Input fields.
    pub crust: Rgb,
    /// Raised: hover, the selected row, chips.
    pub surface: Rgb,
    pub surface1: Rgb,
    /// Thin borders and dividers.
    pub outline: Rgb,
    pub text: Rgb,
    /// Secondary text.
    pub subtext: Rgb,
    /// Hints, captions.
    pub muted: Rgb,
    pub accent: Rgb,
    /// Text on an accent fill.
    pub on_accent: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub success: Rgb,
    pub info: Rgb,
    /// Behind the terminal grid.
    pub pane: Rgb,
    /// The chrome font families, best first.
    pub fonts: Vec<String>,
}

/// The default when the theme names nothing: night sea with a vermilion
/// accent (Hayabune's own).
fn builtin() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        ("base", "#15171d"),
        ("surface", "#22252e"),
        ("outline", "#464b58"),
        ("text", "#e8e2d4"),
        ("subtext", "#b5ae9f"),
        ("accent", "#e8603c"),
        ("error", "#e2616a"),
        ("success", "#93b979"),
        ("warning", "#e7b75a"),
        ("info", "#74a0d6"),
    ])
}

/// The terminal's default colours and ANSI palette from the Ghostty colour
/// block (last value of each key wins, as in Ghostty).
pub fn terminal_colors() -> TerminalColors {
    let mut colors = TerminalColors::default();
    let Some(text) = ghostty_config_path().and_then(|path| std::fs::read_to_string(path).ok()) else {
        return colors;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim().to_string();
        match key.trim() {
            "background" => colors.background = Some(value),
            "foreground" => colors.foreground = Some(value),
            "cursor-color" => colors.cursor = Some(value),
            "selection-background" => colors.selection_background = Some(value),
            "selection-foreground" => colors.selection_foreground = Some(value),
            "palette" => {
                if let Some((index, color)) = value.split_once('=') {
                    if let Ok(index) = index.trim().parse::<usize>() {
                        if index < 16 {
                            colors.palette[index] = Some(color.trim().to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    colors
}

/// The palette for the active theme.
pub fn palette() -> Palette {
    let config = read_config();
    let keys = theme_keys(config.as_ref());
    let term = terminal_colors();
    let defaults = builtin();
    let key = |names: &[&str]| names.iter().find_map(|k| keys.get(*k).and_then(|v| Rgb::parse(v)));
    let ansi = |i: usize| term.palette[i].as_deref().and_then(Rgb::parse);
    let term_bg = term.background.as_deref().and_then(Rgb::parse);
    let term_fg = term.foreground.as_deref().and_then(Rgb::parse);
    let builtin = |name: &str| Rgb::parse(defaults[name]).unwrap();

    // Without chrome keys, a terminal scheme alone decides (termwerk's
    // `fromAnsi`), and with neither, the built-in palette.
    let base = key(&["status_bg", "tab_bar_bg", "tab_bg"])
        .or_else(|| term_bg.map(|bg| bg.mix(if bg.luminance() < 0.4 { BLACK } else { WHITE }, 0.12)))
        .unwrap_or_else(|| builtin("base"));
    let dark = base.luminance() < 0.4;
    let text = key(&["sidebar_selected_fg", "menu_fg", "status_active_fg"]).or(term_fg).unwrap_or_else(|| builtin("text"));
    let text = text.readable(base, if dark { WHITE } else { BLACK }, 7.0);
    let subtext = key(&["sidebar_fg", "status_fg"])
        .or_else(|| keys.is_empty().then(|| term_fg.map(|fg| fg.mix(base, 0.22))).flatten())
        .unwrap_or_else(|| if keys.is_empty() && term_fg.is_none() { builtin("subtext") } else { text.mix(base, 0.22) });
    let surface = key(&["sidebar_active_bg", "tab_active_bg", "sidebar_selected_bg"])
        .filter(|s| *s != base)
        .unwrap_or_else(|| if keys.is_empty() && term_bg.is_none() { builtin("surface") } else { base.mix(text, 0.08) });
    let outline = key(&["border_inactive", "sidebar_border", "menu_border"])
        .unwrap_or_else(|| if keys.is_empty() && term_bg.is_none() { builtin("outline") } else { base.mix(text, 0.22) });
    let accent = key(&["border_active", "sidebar_rail", "tab_rail"]).or_else(|| ansi(4)).unwrap_or_else(|| builtin("accent"));
    let error = key(&["notification_error"]).or_else(|| ansi(1)).unwrap_or_else(|| builtin("error"));
    let warning = key(&["notification_warning"]).or_else(|| ansi(3)).unwrap_or_else(|| builtin("warning"));
    let info = key(&["notification_info"]).or_else(|| ansi(4)).unwrap_or_else(|| builtin("info"));
    // Green by hue, not by slot: the scrollwerk themes put their secondary
    // colour in ANSI green.
    let success = closest_hue((0..16).filter_map(ansi), 120.0, 45.0).unwrap_or_else(|| builtin("success"));
    let pane = term_bg.unwrap_or(base);

    let mantle = if dark { base.mix(BLACK, 0.22) } else { base.mix(text, 0.05) };
    let crust = if dark { mantle.mix(BLACK, 0.25) } else { base.mix(WHITE, 0.5) };
    let surface1 = surface.mix(text, 0.08);
    let muted = subtext.mix(base, 0.35).readable(mantle, text, MIN_CONTRAST);
    // Status colours as text, readable on the darkest layer they sit on.
    let read = |c: Rgb| c.readable(mantle, text, MIN_CONTRAST);
    let on_accent = if accent.luminance() > 0.25 { if dark { base.mix(BLACK, 0.3) } else { BLACK } } else { WHITE };

    Palette {
        dark,
        base,
        mantle,
        crust,
        surface,
        surface1,
        outline,
        text,
        subtext: read(subtext),
        muted,
        accent: read(accent),
        on_accent,
        warning: read(warning),
        error: read(error),
        success: read(success),
        info: read(info),
        pane,
        fonts: chrome_fonts(theme_name(config.as_ref()).as_deref()),
    }
}

/// The colour nearest `hue` (within `within` degrees) among saturated ones.
fn closest_hue(colors: impl Iterator<Item = Rgb>, hue: f64, within: f64) -> Option<Rgb> {
    let distance = |h: f64| {
        let d = (h - hue).abs();
        d.min(360.0 - d)
    };
    colors
        .filter_map(|c| {
            let (h, s) = c.hue_saturation();
            (s > 0.2 && distance(h) <= within).then_some((distance(h), c))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, c)| c)
}

// --- fonts -----------------------------------------------------------------

/// The font that goes with each theme family (termwerk's pairing).
const THEME_FONTS: &[(&str, &str)] = &[
    ("ayu", "DM Mono"),
    ("catppuccin", "JetBrains Mono"),
    ("latte", "JetBrains Mono"),
    ("mocha", "JetBrains Mono"),
    ("dracula", "Fira Code"),
    ("eldritch", "Space Mono"),
    ("everforest", "Cascadia Code"),
    ("gruvbox", "JetBrains Mono"),
    ("kanagawa", "M PLUS 1 Code"),
    ("monokai", "Inconsolata"),
    ("noctalia", "Geist Mono"),
    ("nord", "Red Hat Mono"),
    ("one", "Fira Code"),
    ("oxocarbon", "IBM Plex Mono"),
    ("ros-pine", "Victor Mono"),
    ("rose-pine", "Victor Mono"),
    ("solarized", "Source Code Pro"),
    ("synthwave", "Share Tech Mono"),
    ("tokyo-night", "JetBrains Mono"),
];

/// Nerd Font builds of those fonts carry other family names.
fn nerd_names(family: &str) -> Vec<String> {
    let base = match family {
        "JetBrains Mono" => "JetBrainsMono",
        "Fira Code" => "FiraCode",
        "Cascadia Code" => "CaskaydiaCove",
        "IBM Plex Mono" => "BlexMono",
        "Source Code Pro" => "SauceCodePro",
        "Victor Mono" => "VictorMono",
        "Red Hat Mono" => "RedHatMono",
        "Geist Mono" => "GeistMono",
        "Space Mono" => "SpaceMono",
        "Inconsolata" => "Inconsolata",
        other => other,
    };
    vec![format!("{base} Nerd Font"), format!("{base} Nerd Font Mono"), family.to_string()]
}

thread_local! {
    static FAMILIES: OnceCell<HashSet<String>> = const { OnceCell::new() };
}

/// Installed font families, lower-cased.
fn installed() -> HashSet<String> {
    FAMILIES.with(|cell| {
        cell.get_or_init(|| {
            let label = gtk::Label::new(None);
            label.pango_context().list_families().iter().map(|f| f.name().to_lowercase()).collect()
        })
        .clone()
    })
}

/// Whether any Nerd Font is installed (for the icon glyphs).
pub fn has_nerd_font() -> bool {
    installed().iter().any(|f| f.contains("nerd font"))
}

fn chrome_fonts(theme: Option<&str>) -> Vec<String> {
    let have = installed();
    let wanted = theme.and_then(|name| {
        let slug = name.trim_start_matches("sw-");
        THEME_FONTS.iter().find(|(family, _)| slug.starts_with(family)).map(|(_, font)| *font)
    });
    let mut fonts: Vec<String> = Vec::new();
    for family in wanted.into_iter().chain(["JetBrains Mono"]) {
        for name in nerd_names(family) {
            if have.contains(&name.to_lowercase()) && !fonts.contains(&name) {
                fonts.push(name);
            }
        }
    }
    fonts.push("monospace".into());
    fonts
}

/// The terminal colours the theme defines: the Ghostty colour block that
/// `cmux-theme` writes (and the server would load at start).
#[derive(Debug, Default, Clone)]
pub struct TerminalColors {
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub cursor: Option<String>,
    pub selection_background: Option<String>,
    pub selection_foreground: Option<String>,
    pub palette: [Option<String>; 16],
}

// --- the style sheet ------------------------------------------------------

/// The whole window's CSS, from the palette.
pub fn css(p: &Palette) -> String {
    let fonts = p.fonts.iter().map(|f| if f == "monospace" { f.clone() } else { format!("\"{f}\"") }).collect::<Vec<_>>().join(", ");
    let base = p.base.hex();
    let mantle = p.mantle.hex();
    let crust = p.crust.hex();
    let surface = p.surface.hex();
    let surface1 = p.surface1.hex();
    let outline = p.outline.hex();
    let border = p.outline.mix(p.base, 0.15).hex();
    let line = p.surface.mix(p.outline, 0.35).hex();
    let text = p.text.hex();
    let subtext = p.subtext.hex();
    let muted = p.muted.hex();
    let accent = p.accent.hex();
    let on_accent = p.on_accent.hex();
    let accent_hover = p.accent.mix(p.text, 0.18).hex();
    let tint = p.accent.alpha(0.13);
    let tint_strong = p.accent.alpha(0.22);
    let selection = p.accent.alpha(0.35);
    let hover = p.surface.alpha(0.7);
    let error = p.error.hex();
    let error_tint = p.error.alpha(0.12);
    let warning = p.warning.hex();
    let success = p.success.hex();
    let info = p.info.hex();
    let pane = p.pane.hex();
    let shadow = if p.dark { "rgba(0,0,0,0.45)" } else { "rgba(0,0,0,0.18)" };

    format!(
        r#"
/* ── base ───────────────────────────────────────────────────────── */
* {{ outline-color: {accent}; }}
window {{
  background-color: {base}; color: {text};
  font-family: {fonts}; font-size: 10pt;
}}
window.cmux {{ background-color: {mantle}; }}
label.dim-label, .dim-label {{ color: {muted}; opacity: 1; }}
label.caption, .caption {{ font-size: 8.5pt; }}
tooltip, tooltip.background {{
  background-color: {mantle}; color: {text}; border: 1px solid {border}; border-radius: 6px;
}}
tooltip label {{ color: {text}; }}
selection {{ background-color: {selection}; color: {text}; }}
scrollbar {{ background: transparent; border: none; }}
scrollbar slider {{ background-color: {surface1}; min-width: 4px; min-height: 4px; border-radius: 4px; border: none; }}
scrollbar slider:hover {{ background-color: {outline}; }}
separator {{ background-color: {line}; min-width: 1px; min-height: 1px; }}
paned > separator {{ background: {line}; min-width: 1px; min-height: 1px; }}

/* ── header bar ─────────────────────────────────────────────────── */
headerbar {{
  background: {mantle}; color: {text}; border-bottom: 1px solid {line};
  box-shadow: none; min-height: 40px; padding: 0 6px;
}}
headerbar .title {{ color: {subtext}; font-weight: normal; }}
headerbar windowcontrols button {{ color: {subtext}; min-width: 24px; min-height: 24px; padding: 0; background: none; box-shadow: none; }}
headerbar windowcontrols button image {{ background: none; box-shadow: none; }}
headerbar windowcontrols button:hover {{ color: {error}; background: none; }}
button.launcher {{
  background-color: {crust}; border: 1px solid {line}; border-radius: 8px;
  padding: 3px 12px; color: {muted};
}}
button.launcher:hover {{ border-color: {accent}; background-color: {crust}; }}
button.launcher .glyph {{ color: {accent}; }}
button.launcher .keys {{ color: {muted}; font-size: 8.5pt; }}
button.brand-add {{ background-color: {accent}; color: {on_accent}; font-weight: bold; padding: 2px 12px; }}
button.brand-add label {{ color: {on_accent}; }}
button.brand-add:hover {{ background-color: {accent_hover}; color: {on_accent}; }}

/* ── buttons and inputs ─────────────────────────────────────────── */
button, menubutton > button {{
  background: none; background-color: transparent; color: {subtext};
  border: 1px solid transparent; border-radius: 6px; box-shadow: none; text-shadow: none;
  padding: 2px 8px; min-height: 22px;
}}
button:hover, menubutton > button:hover {{ background-color: {surface}; color: {text}; }}
button:active, button:checked, menubutton > button:checked {{ background-color: {surface1}; color: {accent}; }}
button:disabled {{ opacity: 0.45; }}
button.suggested-action {{ background-color: {accent}; color: {on_accent}; font-weight: bold; }}
button.suggested-action:hover {{ background-color: {accent_hover}; }}
button.destructive-action {{ color: {error}; border-color: {error}; }}
button.destructive-action:hover {{ background-color: {error_tint}; }}
button .glyph, .glyph {{ font-size: 10.5pt; }}
entry, searchentry, entry.search, spinbutton {{
  background-color: {crust}; color: {text}; border: 1px solid {line}; border-radius: 8px;
  box-shadow: none; padding: 2px 8px; min-height: 26px; caret-color: {accent};
}}
entry:focus-within, searchentry:focus-within, spinbutton:focus-within {{ border-color: {accent}; }}
entry > text > placeholder, text > placeholder {{ color: {muted}; }}
entry image, searchentry image {{ color: {accent}; -gtk-icon-style: symbolic; }}
entry.error {{ color: {error}; border-color: {error}; }}
spinbutton > text {{ background: none; }}
spinbutton > button {{ border: none; }}
dropdown > button, fontbutton > button {{ border: 1px solid {line}; background-color: {crust}; }}
dropdown > button:hover, fontbutton > button:hover {{ border-color: {accent}; }}
textview, textview text {{ background-color: {crust}; color: {text}; caret-color: {accent}; }}
checkbutton {{ color: {subtext}; }}
checkbutton check {{
  background-color: {crust}; border: 1px solid {border}; border-radius: 4px;
  min-width: 14px; min-height: 14px; color: {on_accent}; box-shadow: none;
}}
checkbutton check:checked {{ background-color: {accent}; border-color: {accent}; }}
checkbutton:hover check {{ border-color: {accent}; }}
switch {{ background-color: {surface1}; border: 1px solid {border}; border-radius: 999px; }}
switch:checked {{ background-color: {accent}; border-color: {accent}; }}
switch slider {{ background-color: {text}; border-radius: 999px; box-shadow: none; border: none; }}
switch:checked slider {{ background-color: {on_accent}; }}

/* ── popovers and menus ─────────────────────────────────────────── */
popover, popover.background {{ background: none; border: none; box-shadow: none; padding: 0; }}
popover > contents {{
  background-color: {base}; color: {text}; border: 1px solid {border};
  border-radius: 8px; padding: 6px; box-shadow: 0 6px 24px {shadow};
}}
popover > arrow {{ background-color: {base}; border: 1px solid {border}; }}
popover.menu > contents {{ padding: 4px; }}
popover.menu modelbutton {{ color: {text}; border-radius: 5px; padding: 4px 10px; min-height: 24px; }}
popover.menu modelbutton:hover, popover.menu modelbutton:selected {{ background-color: {tint_strong}; color: {text}; }}
popover.menu modelbutton accelerator {{ color: {muted}; }}
popover.menu modelbutton arrow {{ color: {muted}; }}
popover.menu separator {{ margin: 4px 6px; }}
popover.menu check, popover.menu radio {{ color: {accent}; }}
popover label.heading, .heading {{ color: {subtext}; font-weight: bold; letter-spacing: 1px; }}

/* ── fieldset: a box with its title cut into the border ─────────── */
.fieldset {{ border: 1px solid {border}; border-radius: 6px; padding: 12px 4px 4px 4px; }}
.fieldset-title {{
  color: {subtext}; font-size: 8.5pt; letter-spacing: 1px; padding: 0 6px;
  background-color: {mantle};
}}
.fieldset-title .count {{ color: {accent}; font-weight: bold; }}

/* ── sidebar ────────────────────────────────────────────────────── */
.cmux-sidebar {{ background-color: {mantle}; color: {text}; }}
.cmux-sidebar list, .cmux-sidebar scrolledwindow, .cmux-sidebar viewport {{ background: transparent; color: {text}; }}
.brand {{ color: {accent}; font-weight: 800; letter-spacing: 3px; font-size: 10.5pt; }}
.brand-sub {{ color: {muted}; font-size: 8.5pt; }}
.seg {{ border: 1px solid {border}; border-radius: 6px; padding: 0; }}
.seg button {{ border-radius: 0; border: none; border-right: 1px solid {border}; padding: 2px 6px; color: {subtext}; font-size: 9pt; }}
.seg button:last-child {{ border-right: none; border-radius: 0 5px 5px 0; }}
.seg button:first-child {{ border-radius: 5px 0 0 5px; }}
.seg button:checked {{ color: {accent}; background-color: {tint}; }}
list.nav {{ background: transparent; }}
list.nav > row {{
  background: transparent; color: {subtext}; border-radius: 6px; margin: 1px 6px;
  padding: 0 4px 0 8px; border-left: 2px solid transparent; min-height: 0;
}}
list.nav > row:hover {{ background-color: {hover}; color: {text}; }}
list.nav > row:selected {{ background-color: {tint}; color: {text}; border-left-color: {accent}; }}
list.nav > row:selected .ws-name {{ color: {accent}; font-weight: bold; }}
.ws-name {{ color: {text}; }}
.ws-title {{ color: {muted}; font-size: 8.5pt; }}
.ws-description {{ color: {subtext}; font-size: 8.5pt; font-style: italic; }}
.ws-details {{ color: {info}; font-size: 8.5pt; }}
.agent-title {{ color: {text}; }}
.agent-place {{ color: {muted}; font-size: 8.5pt; }}
list.nav > row.drop-hover {{ background-color: {tint_strong}; }}

/* ── screens strip (a view title, then underlined tabs) ─────────── */
.screen-strip {{ background-color: {base}; border-bottom: 1px solid {line}; padding: 0 8px; min-height: 32px; }}
.view-title {{ color: {accent}; font-weight: bold; letter-spacing: 2px; margin-right: 10px; }}
.view-meta {{ color: {muted}; font-size: 8.5pt; margin-left: 10px; }}
.screen-strip button {{ padding: 4px 8px; min-height: 0; border: none; border-bottom: 2px solid transparent; border-radius: 0; color: {subtext}; }}
.screen-strip button:hover {{ color: {text}; background: none; }}
.screen-strip button.tab-active {{ color: {accent}; border-bottom-color: {accent}; background: none; }}
.screen-strip button.tab-close {{ padding: 0 3px; color: {muted}; border-bottom: none; }}
.screen-strip button.tab-close:hover {{ color: {error}; }}

/* ── panes and their tab strips ─────────────────────────────────── */
.pane, .pane vte-terminal {{ background-color: {pane}; }}
.pane-tabs {{ background-color: {base}; border-bottom: 1px solid {line}; padding: 2px 4px; min-height: 28px; }}
.pane.focused .pane-tabs {{ box-shadow: inset 0 2px {accent}; }}
.pane-tabs .tab-group {{ border-radius: 6px; margin: 1px 1px; }}
.pane-tabs .tab-group:hover {{ background-color: {hover}; }}
.pane-tabs button {{ padding: 1px 8px; min-height: 0; color: {muted}; }}
.pane-tabs .tab-group button:hover {{ background: none; color: {text}; }}
.pane-tabs .tab-group.active {{ background-color: {surface}; }}
.pane-tabs .tab-group.active button.tab {{ color: {text}; }}
.pane.focused .pane-tabs .tab-group.active button.tab {{ color: {accent}; }}
.pane-tabs button.tab-close {{ padding: 0 4px 0 0; min-width: 0; color: {muted}; }}
.pane-tabs .tab-group button.tab-close:hover {{ color: {error}; }}
.pane-tabs button.action {{ padding: 1px 6px; color: {muted}; }}
.pane-tabs button.action:hover {{ color: {accent}; background-color: {surface}; }}
.pane.flash {{ box-shadow: inset 0 0 0 2px {accent}; }}
.column-handle {{ min-width: 3px; background-color: {line}; }}
.column-handle:hover {{ background-color: {accent}; }}
.browser-bar, .find-bar {{ background-color: {base}; border-bottom: 1px solid {line}; padding: 3px 6px; }}
.browser-bar entry, .find-bar entry {{ min-height: 22px; }}

/* ── footer: status and key hints ───────────────────────────────── */
.footer {{ background-color: {mantle}; border-top: 1px solid {line}; padding: 3px 12px; min-height: 22px; }}
.status {{ color: {success}; font-weight: bold; font-size: 8.5pt; }}
.status.busy {{ color: {warning}; }}
.status.error {{ color: {error}; }}
.footer-info {{ color: {subtext}; font-size: 8.5pt; }}
.hints {{ color: {muted}; font-size: 8.5pt; }}

/* ── command palette (a rofi-style popup) ───────────────────────── */
.palette {{
  background-color: {base}; color: {text}; border: 1px solid {accent}; border-radius: 10px;
  padding: 10px; box-shadow: 0 10px 32px {shadow};
}}
.palette entry {{ margin-bottom: 4px; }}
.palette list {{ background: transparent; }}
.palette list > row {{ border-radius: 6px; padding: 3px 6px; color: {subtext}; border-left: 2px solid transparent; }}
.palette list > row:selected {{ background-color: {tint_strong}; color: {text}; border-left-color: {accent}; }}
.palette list > row:selected label {{ color: {text}; }}
.palette .keys {{ color: {accent}; font-size: 8.5pt; }}

/* ── side views (files, ssh) and the notification panel ─────────── */
list.navigation-sidebar {{ background: transparent; }}
list.navigation-sidebar > row {{ border-radius: 6px; margin: 1px 4px; padding: 3px 6px; color: {subtext}; border-left: 2px solid transparent; }}
list.navigation-sidebar > row:hover {{ background-color: {hover}; color: {text}; }}
list.navigation-sidebar > row:selected {{ background-color: {tint}; color: {text}; border-left-color: {accent}; }}
list.navigation-sidebar image {{ color: {accent}; }}
.notes-count {{ color: {on_accent}; background-color: {accent}; border-radius: 999px; padding: 0 5px; font-size: 7.5pt; font-weight: bold; }}

/* ── attention badges ───────────────────────────────────────────── */
.att {{ font-weight: bold; margin: 0 5px 0 0; }}
.att-blocked, .att-error {{ color: {error}; }}
.att-warning {{ color: {warning}; }}
.att-info {{ color: {info}; }}
.att-done {{ color: {success}; }}
.att-working {{ color: {accent}; }}
.att-idle {{ color: {muted}; }}
"#
    )
}
