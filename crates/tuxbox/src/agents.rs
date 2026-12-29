//! Tells AI apps about the MCP server by adding it to their settings.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use tuxbox_core::{
    Monitor,
    engine::{command, which},
};

const NAME: &str = "tuxbox";

enum Format {
    /// JSON with an entry for each server under this key.
    Json(&'static str),
    Toml,
    /// The app changes its large settings file all the time, so its own command does it.
    ClaudeCode,
}

pub struct Client {
    pub name: &'static str,
    /// Its settings, inside the home folder.
    file: &'static str,
    format: Format,
}

pub static ALL: [Client; 7] = [
    Client {
        name: "Claude",
        file: if cfg!(windows) {
            "AppData/Roaming/Claude/claude_desktop_config.json"
        } else {
            ".config/Claude/claude_desktop_config.json"
        },
        format: Format::Json("mcpServers"),
    },
    Client { name: "Claude Code", file: ".claude.json", format: Format::ClaudeCode },
    Client { name: "Codex", file: ".codex/config.toml", format: Format::Toml },
    Client { name: "Cursor", file: ".cursor/mcp.json", format: Format::Json("mcpServers") },
    Client { name: "LM Studio", file: ".lmstudio/mcp.json", format: Format::Json("mcpServers") },
    Client {
        name: "VS Code",
        file: if cfg!(windows) { "AppData/Roaming/Code/User/mcp.json" } else { ".config/Code/User/mcp.json" },
        format: Format::Json("servers"),
    },
    Client {
        name: "Windsurf",
        file: ".codeium/windsurf/mcp_config.json",
        format: Format::Json("mcpServers"),
    },
];

/// The command that starts the server.
fn entry(program: &Path) -> Value {
    json!({ "command": program, "args": ["mcp"] })
}

/// Settings to paste into any other app.
pub fn snippet() -> Result<String> {
    let servers = json!({ "mcpServers": { NAME: entry(&std::env::current_exe()?) } });
    Ok(serde_json::to_string_pretty(&servers)?)
}

fn read(file: &Path) -> Result<Map<String, Value>> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    let hint = "has something in it that TuxBox can’t read, so it was left alone";
    serde_json::from_str(&text).with_context(|| format!("{} {hint}", file.display()))
}

/// Replaces the file in one step. A link stays a link.
fn write(file: &Path, text: &str) -> Result<()> {
    let file = fs::canonicalize(file).unwrap_or_else(|_| file.to_owned());
    fs::create_dir_all(file.parent().context("the file is in a folder")?)?;
    let partial = file.with_extension("tuxbox-part");
    fs::write(&partial, text)?;
    if let Ok(meta) = file.metadata() {
        fs::set_permissions(&partial, meta.permissions())?;
    }
    Ok(fs::rename(partial, file)?)
}

/// Our table in a TOML file, from its header up to the next one.
fn table(text: &str) -> Option<std::ops::Range<usize>> {
    let header = format!("[mcp_servers.{NAME}]");
    let mut start = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        match start {
            None if line.trim() == header => start = Some(at),
            Some(start) if line.starts_with('[') => return Some(start..at),
            _ => {}
        }
        at += line.len();
    }
    start.map(|start| start..at)
}

impl Client {
    fn file(&self, home: &Path) -> PathBuf {
        let file = home.join(self.file);
        // Claude from the Microsoft Store has a private copy of the settings folder.
        let packages = home.join("AppData/Local/Packages").read_dir().ok().filter(|_| self.name == "Claude");
        let packages = packages.into_iter().flatten().flatten();
        let mut claude = packages.filter(|entry| entry.file_name().to_string_lossy().starts_with("Claude_"));
        let private = claude.next().map(|entry| entry.path().join("LocalCache/Roaming/Claude"));
        match (private, file.file_name()) {
            (Some(folder), Some(name)) if folder.is_dir() => folder.join(name),
            _ => file,
        }
    }

    pub fn is_installed(&self, home: &Path) -> bool {
        match self.format {
            Format::ClaudeCode => which("claude").is_some(),
            _ => self.file(home).parent().is_some_and(Path::is_dir),
        }
    }

    pub fn is_connected(&self, home: &Path) -> bool {
        let file = self.file(home);
        match self.format {
            Format::Json(key) => {
                read(&file).is_ok_and(|json| json.get(key).is_some_and(|all| !all[NAME].is_null()))
            }
            Format::ClaudeCode => read(&file).is_ok_and(|json| !json["mcpServers"][NAME].is_null()),
            Format::Toml => fs::read_to_string(file).is_ok_and(|text| table(&text).is_some()),
        }
    }

    pub fn set_connected(&self, home: &Path, program: &Path, on: bool) -> Result<()> {
        let file = self.file(home);
        match self.format {
            Format::Json(key) => {
                let mut settings = read(&file)?;
                let servers = settings.entry(key).or_insert_with(|| json!({}));
                let Some(servers) = servers.as_object_mut() else {
                    bail!("{} has an unknown layout, so it was left alone", file.display())
                };
                if on {
                    servers.insert(NAME.into(), entry(program));
                } else {
                    servers.shift_remove(NAME);
                }
                write(&file, &(serde_json::to_string_pretty(&settings)? + "\n"))
            }
            Format::Toml => {
                let mut text = match fs::read_to_string(&file) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
                    text => text.unwrap_or_default(),
                };
                if let Some(old) = table(&text) {
                    text.replace_range(old, "");
                }
                if on {
                    // A JSON string is a TOML string as well.
                    let command = serde_json::to_string(program)?;
                    let gap = if text.trim().is_empty() { "" } else { "\n" };
                    text = format!("{}\n{gap}", text.trim_end()).trim_start().to_owned();
                    text += &format!("[mcp_servers.{NAME}]\ncommand = {command}\nargs = [\"mcp\"]\n");
                }
                write(&file, &text)
            }
            Format::ClaudeCode => {
                let claude = which("claude").context("Claude Code isn’t installed")?;
                let run = |args: &[&str]| Monitor::default().exec(command(&claude).arg("mcp").args(args));
                if self.is_connected(home) {
                    run(&["remove", "--scope", "user", NAME])?;
                }
                if on {
                    let program = program.to_str().context("The path of TuxBox isn’t valid text")?;
                    run(&["add", "--scope", "user", NAME, "--", program, "mcp"])?;
                }
                ensure!(self.is_connected(home) == on, "Claude Code didn’t save the change");
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(name: &str) -> &'static Client {
        ALL.iter().find(|client| client.name == name).unwrap()
    }

    #[test]
    fn keeps_the_other_settings() {
        let home = tempfile::tempdir().unwrap();
        let (claude, program) = (client("Claude"), Path::new("/usr/bin/tuxbox"));
        assert!(!claude.is_installed(home.path()));
        let file = claude.file(home.path());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let before = "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {\n    \"other\": {\n      \"command\": \"x\"\n    }\n  }\n}\n";
        fs::write(&file, before).unwrap();
        assert!(claude.is_installed(home.path()) && !claude.is_connected(home.path()));
        claude.set_connected(home.path(), program, true).unwrap();
        assert!(claude.is_connected(home.path()));
        assert_eq!(read(&file).unwrap()["mcpServers"]["tuxbox"]["command"], "/usr/bin/tuxbox");
        claude.set_connected(home.path(), program, false).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
        fs::write(&file, "{ // a comment\n}").unwrap();
        assert!(claude.set_connected(home.path(), program, true).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ // a comment\n}");
    }

    #[test]
    fn changes_only_its_own_table() {
        let home = tempfile::tempdir().unwrap();
        let (codex, program) = (client("Codex"), Path::new("/opt/my \"apps\"/tuxbox"));
        codex.set_connected(home.path(), program, true).unwrap();
        let file = codex.file(home.path());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "[mcp_servers.tuxbox]\ncommand = \"/opt/my \\\"apps\\\"/tuxbox\"\nargs = [\"mcp\"]\n"
        );
        let before = "model = \"x\"\n\n[mcp_servers.tuxbox]\ncommand = \"old\"\n\n[other]\na = 1\n";
        fs::write(&file, before).unwrap();
        codex.set_connected(home.path(), program, true).unwrap();
        codex.set_connected(home.path(), program, false).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap().replace("\n\n", "\n"),
            "model = \"x\"\n[other]\na = 1\n"
        );
    }
}
