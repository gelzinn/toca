//! Preferences, turned on and off from the button at the foot of the sidebar. What costs more
//! work than most people want to pay for starts off, for whoever wants it to turn on.

use std::{fs, io};

use crate::store;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Folders show how much they hold, counted through every folder inside them.
    pub folder_sizes: bool,
    /// Entries show what git says about them, and the toolbar the branch.
    pub git_status: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { folder_sizes: false, git_status: true }
    }
}

impl Settings {
    /// A value that doesn't parse keeps its default.
    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for (key, value) in store::pairs(text) {
            let Some(on) = store::flag(value) else { continue };
            match key {
                "folder_sizes" => settings.folder_sizes = on,
                "git_status" => settings.git_status = on,
                _ => {}
            }
        }
        settings
    }

    pub fn to_text(self) -> String {
        format!("folder_sizes={}\ngit_status={}\n", self.folder_sizes, self.git_status)
    }
}

pub fn load() -> Settings {
    fs::read_to_string(store::config_dir().join("settings")).map(|text| Settings::parse(&text)).unwrap_or_default()
}

pub fn save(settings: Settings) -> io::Result<()> {
    store::replace(&store::config_dir().join("settings"), &settings.to_text())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn costly_things_start_off() {
        assert!(!Settings::default().folder_sizes);
        assert_eq!(Settings::parse(""), Settings::default());
        assert_eq!(Settings::parse("folder_sizes=maybe\ngit_status=0"), Settings::default());
    }

    #[test]
    fn reads_what_it_writes() {
        let settings = Settings { folder_sizes: true, git_status: false };
        assert_eq!(Settings::parse(&settings.to_text()), settings);
    }
}
