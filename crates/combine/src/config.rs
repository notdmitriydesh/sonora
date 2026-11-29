//! The listener's choices, kept in `combine.json` beside the app's `settings.json`.
//!
//! The order and the on/off of the sound sources are read again every time a track loads, so
//! changing them needs no restart. The library service and the proxy apply at the next start.

use std::path::PathBuf;
use std::{fs, io};

use serde::{Deserialize, Serialize};

/// The services the sound may come from. Spotify is never one of them.
pub const SOUND: [&str; 2] = ["deezer", "youtube"];
/// The services the library, playlists and search may come from.
pub const LIBRARY: [&str; 3] = ["spotify", "deezer", "youtube"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Where the library, playlists and search come from: `spotify`, `deezer` or `youtube`.
    pub metadata: String,
    /// The sound sources in the order they are tried. One left out here is off.
    pub sources: Vec<Source>,
    /// A proxy for the app's web requests, such as `http://127.0.0.1:8080` or
    /// `socks5://127.0.0.1:1080`. Empty for none.
    pub proxy: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// `deezer` or `youtube`.
    pub id: String,
    pub enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            metadata: "spotify".to_owned(),
            sources: SOUND
                .iter()
                .map(|id| Source {
                    id: (*id).to_owned(),
                    enabled: true,
                })
                .collect(),
            proxy: String::new(),
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("sonora")
            .join("combine.json")
    }

    /// Reads the file. With none yet, the defaults are written first so there is something to
    /// edit. A file that cannot be read is reported and the defaults stand in for it.
    pub fn load() -> Self {
        let path = Self::path();
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                log::warn!("combine: cannot parse {}: {error}", path.display());
                Self::default()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let config = Self::default();
                if let Err(error) = config.save() {
                    log::warn!("combine: cannot write {}: {error}", path.display());
                }
                config
            }
            Err(error) => {
                log::warn!("combine: cannot read {}: {error}", path.display());
                Self::default()
            }
        }
    }

    fn save(&self) -> io::Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_json::to_string_pretty(self)?)
    }

    /// The service the library comes from, `spotify` when the file names none that exists.
    pub fn library(&self) -> &'static str {
        LIBRARY
            .iter()
            .copied()
            .find(|id| *id == self.metadata)
            .unwrap_or("spotify")
    }

    /// The sound sources that are on, in the order they are tried. An id that is unknown or
    /// repeated is skipped.
    pub fn order(&self) -> Vec<&'static str> {
        let mut order = Vec::new();
        for source in self.sources.iter().filter(|source| source.enabled) {
            if let Some(id) = SOUND.iter().copied().find(|id| *id == source.id)
                && !order.contains(&id)
            {
                order.push(id);
            }
        }
        order
    }
}

/// Points the app's web requests at the proxy in the file, when it names one. It changes the
/// process environment, so it runs first thing in `main`, before any thread exists.
pub fn apply_proxy() {
    let config = Config::load();
    let proxy = config.proxy.trim();
    if proxy.is_empty() {
        return;
    }
    for name in ["ALL_PROXY", "HTTP_PROXY", "HTTPS_PROXY"] {
        // SAFETY: nothing else is running yet, so nothing reads the environment meanwhile.
        unsafe { std::env::set_var(name, proxy) };
    }
    // SAFETY: as above.
    unsafe { std::env::set_var("NO_PROXY", "localhost,127.0.0.1") };
}
