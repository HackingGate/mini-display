//! What pages are made of besides values: fonts, icons and words.
use crate::config::Config;
use crate::files::Dirs;
use crate::icons::Icons;
use crate::ui::template::{Units, View};
use crate::ui::text::{self, Fonts};
use crate::words::{self, Words};
use std::io;
use std::sync::Arc;

/// The sections that a theme can have.
const OF_THEME: [&str; 5] = ["ui", "colors", "tint", "layout", "icons"];

/// The sections that a limited drop-in can have: none that runs commands, reads
/// files or chooses devices.
const OF_LIMITED: [&str; 7] = ["screen", "ui", "colors", "tint", "layout", "alert", "units"];
/// The keys of `[ui]` that name files.
const FILES: [&str; 5] = ["theme", "font", "font_bold", "font_fallback", "icon_fonts"];

/// Leaves only what cannot do more than change how the screen looks.
pub fn limit(file: &mut Config) {
    file.keep_only(&OF_LIMITED);
    file.drop_paths("ui", &FILES);
}

/// Puts the theme that the configuration names, and then the defaults, beneath
/// it.
pub fn add_theme(config: &mut Config, defaults: Config, dirs: &Dirs) {
    let theme = config.get("ui", "theme").or(defaults.get("ui", "theme")).map(str::to_owned);
    if let Some(name) = theme {
        let mut theme = config.apart();
        let path = dirs.find("themes", &format!("{name}.ini"));
        match path.ok_or(io::ErrorKind::NotFound.into()).and_then(|path| theme.load(&path)) {
            Ok(()) => {
                theme.keep_only(&OF_THEME);
                config.add_beneath(theme);
            }
            Err(e) => config.wrong_value("ui", "theme", &name, e),
        }
    }
    config.add_beneath(defaults);
}

pub struct Look {
    pub fonts: Fonts,
    pub icons: Arc<Icons>,
    pub words: Arc<Words>,
    pub view: View,
}

impl Look {
    /// Adds the texts of the language to the configuration, beneath those that
    /// it has already.
    pub fn load(config: &mut Config, dirs: &Dirs) -> io::Result<Look> {
        let main = text::main_fonts(config, dirs)?;
        let icons = Arc::new(Icons::new(config, dirs));
        let language = words::language(config, dirs);
        let name = language.as_ref().map(|l| l.name.as_str());
        let fonts = Fonts::load(config, dirs, icons.clone(), name, main);
        if let Some(language) = language {
            // English is easier to read than a box for every letter.
            let missing = fonts.missing(&Words::new(&language.texts).letters());
            if missing.is_empty() {
                config.add_beneath(language.texts);
            } else {
                let wrong = format!(
                    "texts stay in English: no font has \"{missing}\" for the language {}; \
                     install one, or name it in [ui] font_fallback",
                    language.name
                );
                config.wrong_key("ui", "language", wrong);
            }
        }
        let mut words = Words::new(config);
        words.drop_broken(config, &icons);
        let words = Arc::new(words);
        let view = View::new(words.clone(), icons.clone(), Units::new(config));
        Ok(Look { fonts, icons, words, view })
    }
}
