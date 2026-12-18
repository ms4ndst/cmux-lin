//! Icons for the chrome: Nerd Font glyphs, which match the monospace chrome
//! font and take its colour, when a Nerd Font is installed; otherwise the
//! icon theme's symbolic icons (or plain text where there's none).

use gtk::prelude::*;

/// One icon: its Nerd Font glyph and what to use without one (an icon name
/// ending in `-symbolic`, else text).
#[derive(Clone, Copy)]
pub struct Icon(pub &'static str, pub &'static str);

pub const ADD: Icon = Icon("\u{f067}", "list-add-symbolic");
pub const BROWSER: Icon = Icon("\u{f0ac}", "web-browser-symbolic");
pub const SPLIT_RIGHT: Icon = Icon("\u{eb56}", "┃");
pub const SPLIT_DOWN: Icon = Icon("\u{eb57}", "━");
pub const MORE: Icon = Icon("\u{f142}", "view-more-symbolic");
pub const CLOSE: Icon = Icon("\u{f00d}", "window-close-symbolic");
pub const MENU: Icon = Icon("\u{f0c9}", "open-menu-symbolic");
pub const BELL: Icon = Icon("\u{f0f3}", "preferences-system-notifications-symbolic");
pub const SEARCH: Icon = Icon("\u{f002}", "system-search-symbolic");
pub const TERMINAL: Icon = Icon("\u{f120}", ">_");
pub const CHECK: Icon = Icon("\u{f00c}", "✓");
pub const WAIT: Icon = Icon("\u{f017}", "…");
pub const BRANCH: Icon = Icon("\u{e725}", "⎇");

fn nerd() -> bool {
    thread_local! {
        static NERD: bool = crate::theme::has_nerd_font();
    }
    NERD.with(|n| *n)
}

/// The icon as a widget (a label with the glyph, or an image).
pub fn widget(icon: Icon) -> gtk::Widget {
    if !nerd() && icon.1.ends_with("-symbolic") {
        return gtk::Image::from_icon_name(icon.1).upcast();
    }
    let label = gtk::Label::new(Some(&text(icon)));
    label.add_css_class("glyph");
    label.upcast()
}

/// The icon as text: the glyph, else the text fallback (empty when the
/// fallback is an icon name).
fn text(icon: Icon) -> String {
    match (nerd(), icon.1.ends_with("-symbolic")) {
        (true, _) => icon.0.to_string(),
        (false, true) => String::new(),
        (false, false) => icon.1.to_string(),
    }
}

/// A flat button showing the icon.
pub fn button(icon: Icon, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_child(Some(&widget(icon)));
    button.set_tooltip_text(Some(tooltip));
    button.set_focus_on_click(false);
    button
}

/// A button with the icon and a text label after it.
pub fn labelled(icon: Icon, label: &str) -> gtk::Button {
    let inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    inner.append(&widget(icon));
    inner.append(&gtk::Label::new(Some(label)));
    let button = gtk::Button::new();
    button.set_child(Some(&inner));
    button.set_focus_on_click(false);
    button
}

/// Text with a leading glyph, for labels like the branch line; just the text
/// without a Nerd Font.
pub fn prefix(icon: Icon, text_after: &str) -> String {
    if nerd() { format!("{} {text_after}", icon.0) } else if icon.1.ends_with("-symbolic") { text_after.to_string() } else { format!("{} {text_after}", icon.1) }
}

/// A search field. With a Nerd Font, the icon theme's search icon (drawn
/// in full colour by some icon themes) gives way to the font's glyph at the
/// start of the placeholder, so it matches the rest of the chrome.
pub fn search_entry(placeholder: &str) -> gtk::SearchEntry {
    let entry = gtk::SearchEntry::new();
    if !nerd() {
        entry.set_placeholder_text(Some(placeholder));
        return entry;
    }
    entry.set_placeholder_text(Some(&format!("{}  {placeholder}", SEARCH.0)));
    let mut child = entry.first_child();
    while let Some(widget) = child {
        if widget.is::<gtk::Image>() {
            widget.set_visible(false);
            break;
        }
        child = widget.next_sibling();
    }
    entry
}

/// A shortcut as key caps: `Ctrl+Shift+P` → [Ctrl] [Shift] [P].
pub fn key_chips(shortcut: &str) -> gtk::Box {
    let keys = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    keys.set_valign(gtk::Align::Center);
    for key in shortcut.split('+') {
        let cap = gtk::Label::new(Some(key));
        cap.add_css_class("kbd");
        keys.append(&cap);
    }
    keys
}
