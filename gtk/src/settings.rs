//! Preferences: JSON in $XDG_CONFIG_HOME, applied through one CssProvider.
use crate::nbt;
use gtk::glib;
use serde_json::{json, Value};
use std::path::PathBuf;

pub const ACCENTS: [(&str, &str); 10] = [
    ("Sistema", ""),
    ("Azul", "#3584e4"),
    ("Verde azulado", "#2190a4"),
    ("Verde", "#3a944a"),
    ("Amarillo", "#c88800"),
    ("Naranja", "#ed5b00"),
    ("Rojo", "#e62d42"),
    ("Rosa", "#d56199"),
    ("Morado", "#9141ac"),
    ("Pizarra", "#6f8396"),
];
pub const THEMES: [(&str, &str); 3] = [("Sistema", "system"), ("Claro", "light"), ("Oscuro", "dark")];
pub const DENSITIES: [(&str, &str); 3] = [("Compacta", "compact"), ("Normal", "normal"), ("Amplia", "wide")];
pub const FONT_SIZE: f64 = 11.0;
const BADGE_COLORS: [&str; 12] = [
    "#b3261e", "#a84800", "#1a5fb4", "#613583", "#1b7a43", "#0b6e75", "#8a3a34", "#8a6100", "#a0306e", "#4a5568", "#2a5a8a",
    "#5b4a85",
];

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub theme: String,
    pub accent: String,
    pub font_family: String,
    pub font_size: f64,
    pub density: String,
    pub zoom: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: "system".into(),
            accent: String::new(),
            font_family: String::new(),
            font_size: FONT_SIZE,
            density: "normal".into(),
            zoom: 1.0,
        }
    }
}

/// The family ends up inside a quoted CSS string.
pub fn css_safe(family: &str) -> String {
    family
        .chars()
        .filter(|c| !"\"\\;{}".contains(*c) && !c.is_control())
        .collect()
}

fn path() -> PathBuf {
    glib::user_config_dir().join("nbtexplorer-gtk/settings.json")
}

impl Settings {
    /// Anything missing, corrupt or out of range falls back to the default.
    pub fn parse(data: &[u8]) -> Settings {
        let mut s = Settings::default();
        let Ok(v) = serde_json::from_slice::<Value>(data) else {
            return s;
        };
        let choice = |key: &str, options: &[(&str, &str)], slot: &mut String| {
            if let Some(x) = v[key].as_str().filter(|x| options.iter().any(|o| o.1 == *x)) {
                *slot = x.into();
            }
        };
        choice("theme", &THEMES, &mut s.theme);
        choice("accent", &ACCENTS, &mut s.accent);
        choice("density", &DENSITIES, &mut s.density);
        if let Some(f) = v["font_family"].as_str().filter(|f| css_safe(f) == *f) {
            s.font_family = f.into();
        }
        if let Some(x) = v["font_size"].as_f64().filter(|x| (6.0..=40.0).contains(x)) {
            s.font_size = x;
        }
        if let Some(x) = v["zoom"].as_f64().filter(|x| (0.6..=2.5).contains(x)) {
            s.zoom = x;
        }
        s
    }

    pub fn load() -> Settings {
        std::fs::read(path()).map_or_else(|_| Settings::default(), |d| Settings::parse(&d))
    }

    fn to_json(&self) -> String {
        json!({"theme": self.theme, "accent": self.accent, "font_family": self.font_family,
               "font_size": self.font_size, "density": self.density, "zoom": self.zoom})
        .to_string()
    }

    pub fn save(&self) -> nbt::Result<()> {
        let path = path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        nbt::atomic_write(&path, self.to_json().as_bytes(), None)
    }

    pub fn css(&self) -> String {
        let size = self.font_size * self.zoom;
        let family = if self.font_family.is_empty() {
            String::new()
        } else {
            format!("font-family: \"{}\";", self.font_family)
        };
        let padding = match self.density.as_str() {
            "compact" => 0,
            "wide" => 8,
            _ => 3,
        };
        let mut css = format!(
            "window.nbt {{ font-size: {size:.2}pt; {family} }}\n\
             columnview.nbt-tree > listview > row > cell {{ padding-top: {padding}px; padding-bottom: {padding}px; }}\n\
             columnview.nbt-tree image {{ -gtk-icon-size: {}px; }}\n\
             .badge {{ color: white; border-radius: 6px; padding: 0 4px; font-weight: bold; font-size: 0.78em; }}\n\
             .modified {{ font-weight: bold; color: var(--accent-color); }}\n",
            (size * 1.45).round()
        );
        for (i, color) in BADGE_COLORS.iter().enumerate() {
            css += &format!(".badge.tag-{} {{ background: {color}; }}\n", i + 1);
        }
        if !self.accent.is_empty() {
            css += &format!(":root {{ --accent-bg-color: {}; --accent-fg-color: white; }}\n", self.accent);
        }
        css
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_settings_fall_back() {
        for bad in [
            &b"{"[..],
            b"[1]",
            b"null",
            b"{\"zoom\": 99, \"theme\": 3, \"font_family\": \"a\\\"}\"}",
        ] {
            assert_eq!(Settings::parse(bad), Settings::default());
        }
        let s = Settings {
            theme: "dark".into(),
            zoom: 1.5,
            ..Default::default()
        };
        assert_eq!(Settings::parse(s.to_json().as_bytes()), s);
    }
}
