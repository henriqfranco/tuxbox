//! A Model Context Protocol server on standard input and output, for AI apps on this computer.

use std::{
    collections::HashMap,
    io::{BufRead, Write},
    sync::{Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value, json};
use tuxbox_core::{Control, Input, Job, Missing, Monitor, Outdated, OutputDir, Tool};

use crate::{
    cli::{to_json, values},
    config::Config,
};

const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const STATUS: &str = "tuxbox_status";
/// More at once would slow each other and the computer down.
const AT_ONCE: usize = 2;
/// These change files or settings in place. All others write new files.
const CHANGES_THINGS: [&str; 6] =
    ["batch-rename", "organize-downloads", "find-duplicates", "eject-disks", "fix-app", "reset-permissions"];

struct Running {
    tool: &'static Tool,
    monitor: Monitor,
    since: Instant,
}

#[derive(Default)]
struct Server {
    jobs: Mutex<HashMap<String, Running>>,
    busy: Mutex<usize>,
    free: Condvar,
}

pub fn serve() -> Result<()> {
    let server = &Server::default();
    // Every request gets its own thread, so a long job doesn't hold up the next question.
    thread::scope(|threads| {
        for line in std::io::stdin().lock().lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(&line) {
                Ok(message) => {
                    threads.spawn(move || server.handle(&message));
                }
                Err(_) => send(&json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": "Not valid JSON" },
                })),
            }
        }
        // The AI app is gone, so nobody waits for these.
        server.jobs.lock().unwrap().values().for_each(|job| job.monitor.cancel());
        Ok(())
    })
}

fn send(message: &Value) {
    let mut out = std::io::stdout().lock();
    // Nobody is listening if this fails.
    writeln!(out, "{message}").and_then(|()| out.flush()).ok();
}

fn mcp_name(tool: &Tool) -> String {
    tool.id.replace('-', "_")
}

fn schema(tool: &Tool) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    let extensions = tool.input.extensions().unwrap_or_default().join(", ");
    let files = json!({ "type": "array", "items": { "type": "string" },
        "description": format!("Full paths. {}", if extensions.is_empty() { "Any file" } else { &extensions }) });
    let text = |placeholder: &str| json!({ "type": "string", "description": placeholder });
    match tool.input {
        Input::None => {}
        Input::Files { .. } => {
            properties.insert("files".into(), files);
            required.push("files");
        }
        Input::Text { placeholder } => {
            properties.insert("text".into(), text(placeholder));
        }
        Input::TextOrFiles { placeholder, .. } => {
            properties.insert("text".into(), text(placeholder));
            properties.insert("files".into(), files);
        }
    }
    for field in tool.fields {
        let mut description = format!("{}: {}", field.label, values(&field.control));
        if let Some((key, values)) = field.when {
            description += &format!(". Only with {key} set to {}", values.join(" or "));
        }
        let mut property = match field.control {
            Control::Choice(choices) => {
                json!({ "type": "string", "enum": choices.iter().map(|(id, _)| id).collect::<Vec<_>>() })
            }
            Control::Toggle(_) => json!({ "type": "boolean" }),
            Control::Number { min, max, .. } => json!({ "type": "number", "minimum": min, "maximum": max }),
            _ => json!({ "type": "string" }),
        };
        property["description"] = description.into();
        if !field.default().is_empty() {
            property["default"] = match field.control {
                Control::Toggle(_) | Control::Number { .. } => {
                    serde_json::from_str(&field.default()).unwrap()
                }
                _ => field.default().into(),
            };
        }
        properties.insert(field.key.into(), property);
    }
    properties
        .insert("output_folder".into(), text("Where to save results. A new folder in Downloads if missing"));
    if tool.preview {
        properties.insert(
            "preview".into(),
            json!({ "type": "boolean", "description": "Only show what would happen" }),
        );
    }
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn list(config: &Config) -> Value {
    let tools = config.agent_tools().map(|tool| {
        json!({
            "name": mcp_name(tool), "title": tool.name, "description": tool.summary, "inputSchema": schema(tool),
            "annotations": { "destructiveHint": CHANGES_THINGS.contains(&tool.id) },
        })
    });
    let status = json!({
        "name": STATUS, "title": "TuxBox status", "description": "See which TuxBox jobs are running and how far they are.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "annotations": { "readOnlyHint": true },
    });
    json!({ "tools": tools.chain([status]).collect::<Vec<_>>() })
}

/// Turns the arguments of a call into a job. This is where untrusted input is checked.
fn job(tool: &Tool, arguments: &Value, monitor: Monitor) -> Result<Job> {
    let mut settings = Vec::new();
    let (mut files, mut text, mut preview) = (Vec::new(), String::new(), false);
    let mut out = OutputDir::dated(&Config::load().output_folder(), tool);
    for (key, value) in arguments.as_object().into_iter().flatten() {
        match (key.as_str(), value) {
            (_, Value::Null) => {}
            ("files", Value::Array(paths)) => {
                files = paths
                    .iter()
                    .map(|path| path.as_str().map(Into::into).context("files must be paths"))
                    .collect::<Result<_>>()?;
            }
            ("text", Value::String(value)) => text = value.clone(),
            ("preview", Value::Bool(value)) => preview = *value,
            ("output_folder", Value::String(folder)) => out = OutputDir::new(std::path::absolute(folder)?),
            (_, Value::String(value)) => settings.push((key, value.clone())),
            (_, Value::Number(_) | Value::Bool(_)) => settings.push((key, value.to_string())),
            _ => bail!("{key} has the wrong type"),
        }
    }
    Ok(Job { files, text, settings: tool.settings(settings)?, out, monitor, preview })
}

impl Server {
    fn handle(&self, message: &Value) {
        let method = message["method"].as_str().unwrap_or_default();
        if method == "notifications/cancelled" {
            if let Some(job) = self.jobs.lock().unwrap().get(&message["params"]["requestId"].to_string()) {
                job.monitor.cancel();
            }
            return;
        }
        // Notifications have no ID and get no answer.
        let Some(id) = message.get("id") else { return };
        let result = match method {
            "initialize" => {
                let asked = message["params"]["protocolVersion"].as_str().unwrap_or_default();
                let version = VERSIONS.iter().find(|version| **version == asked).unwrap_or(&VERSIONS[0]);
                Ok(json!({
                    "protocolVersion": version, "capabilities": { "tools": {} },
                    "serverInfo": { "name": "tuxbox", "title": "TuxBox", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Tools for files, media, documents and this computer. Everything runs locally. Originals are kept unless a tool says otherwise.",
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(list(&Config::load())),
            "tools/call" => self.call(id, &message["params"]),
            _ => Err(anyhow!("There is no method called {method}")),
        };
        send(&match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("{error:#}") } })
            }
        });
    }

    fn call(&self, id: &Value, params: &Value) -> Result<Value> {
        let name = params["name"].as_str().unwrap_or_default();
        if name == STATUS {
            return Ok(answer(&self.status(), false));
        }
        let config = Config::load();
        let tool = config
            .agent_tools()
            .find(|tool| mcp_name(tool) == name)
            .with_context(|| format!("There is no tool called {name}"))?;
        let monitor = Monitor::default();
        self.jobs
            .lock()
            .unwrap()
            .insert(id.to_string(), Running { tool, monitor: monitor.clone(), since: Instant::now() });
        let result = job(tool, &params["arguments"], monitor.clone())
            .and_then(|job| self.run(tool, job, &params["_meta"]["progressToken"]));
        self.jobs.lock().unwrap().remove(&id.to_string());
        // Problems of the tool itself go to the model, which can do something about them.
        Ok(match result {
            Ok(output) => answer(&to_json(&output), false),
            Err(error) if error.is::<Missing>() => {
                answer(&json!(format!("{error}. Open the tool in TuxBox to install it.")), true)
            }
            Err(error) if error.is::<Outdated>() => {
                answer(&json!(format!("{error:#}\nTry the same in the TuxBox window to update it.")), true)
            }
            Err(error) => answer(&json!(format!("{error:#}")), true),
        })
    }

    fn run(&self, tool: &Tool, job: Job, token: &Value) -> Result<tuxbox_core::Output> {
        let monitor = job.monitor.clone();
        let mut busy = self.busy.lock().unwrap();
        while *busy >= AT_ONCE {
            monitor.message("Waiting for other jobs");
            monitor.check()?;
            busy = self.free.wait_timeout(busy, Duration::from_millis(200)).unwrap().0;
        }
        *busy += 1;
        drop(busy);
        let result = thread::scope(|scope| {
            let work = scope.spawn(|| job.run(tool));
            let mut last = None;
            while !work.is_finished() {
                let status = monitor.status();
                if !token.is_null() && last.as_ref() != Some(&status) {
                    let progress = json!({ "progressToken": token, "progress": status.fraction.unwrap_or(0.0), "total": 1, "message": status.message });
                    send(
                        &json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": progress }),
                    );
                    last = Some(status);
                }
                thread::sleep(Duration::from_millis(100));
            }
            work.join().unwrap_or_else(|_| Err(anyhow!("The tool stopped unexpectedly")))
        });
        *self.busy.lock().unwrap() -= 1;
        self.free.notify_one();
        result
    }

    fn status(&self) -> Value {
        let jobs = self.jobs.lock().unwrap();
        let jobs = jobs.values().map(|job| {
            let status = job.monitor.status();
            let percent = status.fraction.map(|fraction| (fraction * 100.0).round());
            json!({ "tool": job.tool.name, "percent": percent, "message": status.message, "seconds": job.since.elapsed().as_secs() })
        });
        json!({ "running": jobs.collect::<Vec<_>>() })
    }
}

fn answer(content: &Value, is_error: bool) -> Value {
    let text = content.as_str().map_or_else(|| content.to_string(), str::to_owned);
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuxbox_core::catalog;

    #[test]
    fn describes_every_setting() {
        let schema = schema(catalog::find("compress-images").unwrap());
        assert_eq!(schema["required"], json!(["files"]));
        for field in catalog::find("compress-images").unwrap().fields {
            assert!(schema["properties"][field.key]["description"].is_string(), "{}", field.key);
        }
    }

    #[test]
    fn checks_arguments() {
        let tool = catalog::find("password-generator").unwrap();
        let run = |arguments| job(tool, &arguments, Monitor::default());
        assert_eq!(
            run(json!({ "length": 12, "symbols": false, "kind": null })).unwrap().settings.get("length"),
            "12"
        );
        for bad in [
            json!({ "length": 1000 }),
            json!({ "nope": 1 }),
            json!({ "kind": ["random"] }),
            json!({ "files": [1] }),
        ] {
            assert!(run(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_offers_tools_that_are_switched_on() {
        let mut config = Config::default();
        let names = |config: &Config| list(config)["tools"].to_string();
        assert!(!names(&config).contains("wifi_password"), "a secret is only shared on request");
        config.agents_off.clear();
        assert!(names(&config).contains("wifi_password"));
    }
}
