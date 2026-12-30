//! Preferences that last, shared by the app, the command line and the MCP server.

use std::{collections::BTreeSet, env, fs, path::PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tuxbox_core::{Tool, catalog};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Where results go. The Downloads folder if empty.
    pub output: Option<PathBuf>,
    pub appearance: Appearance,
    /// The latest first.
    pub recent: Vec<String>,
    /// The latest colors from the color picker.
    pub colors: Vec<String>,
    /// Tools that AI apps may not use.
    pub agents_off: BTreeSet<String>,
    pub clipboard_history: bool,
    pub clipboard_days: i64,
    pub clipboard_most: usize,
    /// Take the tracking out of links as they are copied.
    pub clean_copied_links: bool,
    /// Stay in the background when the window is closed.
    pub keep_running: bool,
    /// Listen to shortcuts in every app.
    pub shortcuts: bool,
    /// Look for a newer version whenever the window opens.
    pub check_for_updates: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            output: None,
            appearance: Appearance::System,
            recent: Vec::new(),
            colors: Vec::new(),
            // The only tool that gives away a secret.
            agents_off: BTreeSet::from(["wifi-password".into()]),
            clipboard_history: false,
            clipboard_days: 30,
            clipboard_most: 200,
            clean_copied_links: false,
            keep_running: false,
            shortcuts: false,
            check_for_updates: true,
        }
    }
}

fn file() -> PathBuf {
    dirs::config_dir().unwrap_or_else(env::temp_dir).join("tuxbox/settings.json")
}

impl Config {
    pub fn load() -> Self {
        fs::read(file()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let file = file();
        fs::create_dir_all(file.parent().context("the settings are in a folder")?)?;
        let partial = file.with_extension("part");
        fs::write(&partial, serde_json::to_vec_pretty(self)?)?;
        Ok(fs::rename(partial, file)?)
    }

    /// Whether something still has to work when the window is closed.
    pub fn needs_background(&self) -> bool {
        self.shortcuts || self.clipboard_history || self.clean_copied_links
    }

    pub fn output_folder(&self) -> PathBuf {
        let folder = self.output.clone().or_else(dirs::download_dir).or_else(dirs::home_dir);
        folder.unwrap_or_else(env::temp_dir)
    }

    /// The tools AI apps may use.
    pub fn agent_tools(&self) -> impl Iterator<Item = &'static Tool> {
        catalog::all().filter(|tool| tool.scriptable && !self.agents_off.contains(tool.id))
    }
}
