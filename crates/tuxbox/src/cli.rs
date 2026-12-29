//! The command line.

use std::{
    io::{IsTerminal, Read},
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tuxbox_core::{
    Category, Control, Input, Job, Missing, Monitor, Output, OutputDir, Tone, Tool, catalog, tools::counted,
};

use crate::config::Config;

const USAGE: &str = "\
TuxBox: everyday tools for Linux and Windows

  tuxbox                                 Open the app
  tuxbox open TOOL [FILE…]               Open the app at a tool
  tuxbox open --search                   Open the search, for a keyboard shortcut
  tuxbox background                      Start without a window
  tuxbox list                            List the tools
  tuxbox help TOOL                       Show what a tool needs and its settings
  tuxbox TOOL [FILE… | TEXT] [OPTIONS]   Run a tool here
  tuxbox mcp                             Serve the tools to AI apps

Options for running a tool:
  --SETTING VALUE   Change a setting. “--SETTING” and “--no-SETTING” turn switches on and off
  --out FOLDER      Save results here
  --preview         Show what would happen
  --json            Print the result as JSON
  -                 Read text from standard input";

/// Runs the command in `args`.
pub fn run(args: &[String]) -> Result<()> {
    let (command, rest) = args.split_first().context(USAGE)?;
    match command.as_str() {
        "help" | "--help" | "-h" => match rest.first() {
            Some(name) => find(name).map(|tool| println!("{}", describe(tool))),
            None => {
                println!("{USAGE}");
                Ok(())
            }
        },
        "--version" | "-V" => {
            println!("tuxbox {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "list" => {
            list();
            Ok(())
        }
        name => find(name).and_then(|tool| run_tool(tool, rest)),
    }
}

fn find(name: &str) -> Result<&'static Tool> {
    catalog::find(name).with_context(|| format!("There is no tool called {name}. See “tuxbox list”"))
}

fn list() {
    for category in Category::ALL {
        println!("{}", category.name());
        for tool in catalog::all().filter(|tool| tool.category == category) {
            let place = if tool.scriptable { "" } else { " (in the app)" };
            println!("  {:<26} {}{place}", tool.id, tool.summary);
        }
        println!();
    }
}

fn describe(tool: &Tool) -> String {
    let input = match tool.input {
        Input::None => "",
        Input::Files { many: false, .. } => " FILE",
        Input::Files { .. } => " FILE…",
        Input::Text { .. } => " TEXT",
        Input::TextOrFiles { .. } => " TEXT | FILE…",
    };
    let mut text = format!("{}: {}\n\n  tuxbox {}{input} [OPTIONS]\n", tool.name, tool.summary, tool.id);
    if !tool.scriptable {
        text += "\nThis tool only works in the app. “tuxbox open” starts it there.\n";
    }
    if let Some(extensions) = tool.input.extensions().filter(|list| !list.is_empty()) {
        text += &format!("\nFiles: {}\n", extensions.join(", "));
    }
    for field in tool.fields {
        text += &format!("\n  --{:<16} {}: {}", field.key, field.label, values(&field.control));
        if !field.default().is_empty() {
            text += &format!(" (default {})", field.default());
        }
        if let Some((key, values)) = field.when {
            text += &format!(", with --{key} {}", values.join(" or "));
        }
    }
    text
}

/// What a setting accepts, in words.
pub fn values(control: &Control) -> String {
    match control {
        Control::Choice(choices) => choices.iter().map(|(value, _)| *value).collect::<Vec<_>>().join(", "),
        Control::Dynamic(_) => "an ID, or empty for the default".into(),
        Control::Toggle(_) => "true or false".into(),
        Control::Number { min, max, unit, .. } => format!("{min} to {max} {unit}").trim_end().to_owned(),
        Control::Text { placeholder, .. } | Control::LongText { placeholder } if !placeholder.is_empty() => {
            format!("text, such as {placeholder}")
        }
        Control::Text { .. } | Control::LongText { .. } | Control::Secret => "text".into(),
        Control::Color(_) => "a color, such as #f0a020".into(),
        Control::File(extensions) => format!("a file ({})", extensions.join(", ")),
        Control::Folder => "a folder".into(),
        Control::Region => "x,y,width,height, each from 0 to 1".into(),
        Control::TimeRange => "start-end in seconds, such as 5-12.5".into(),
        Control::Pages => "pages, such as 1-3,8,10-".into(),
        Control::PageOrder => "pages in their new order, such as 3,1r90,2".into(),
    }
}

#[derive(Default)]
struct Request {
    files: Vec<PathBuf>,
    text: Vec<String>,
    settings: Vec<(String, String)>,
    out: Option<PathBuf>,
    preview: bool,
    json: bool,
}

fn parse(tool: &Tool, args: &[String]) -> Result<Request> {
    let mut request = Request::default();
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let Some(option) = arg.strip_prefix("--").filter(|option| !option.is_empty()) else {
            let is_file = match tool.input {
                Input::Files { .. } => true,
                Input::TextOrFiles { .. } => Path::new(arg).is_file(),
                Input::None | Input::Text { .. } => false,
            };
            match is_file {
                true => request.files.push(arg.into()),
                false if matches!(tool.input, Input::None) => bail!("{} doesn’t take “{arg}”", tool.name),
                false => request.text.push(arg.clone()),
            }
            continue;
        };
        let (key, given) =
            option.split_once('=').map_or((option, None), |(key, value)| (key, Some(value.to_owned())));
        let field = |key: &str| {
            tool.fields.iter().find(|field| field.key == key || field.key.replace('_', "-") == key)
        };
        let is_toggle =
            |key: &str| field(key).is_some_and(|field| matches!(field.control, Control::Toggle(_)));
        match key {
            "preview" => request.preview = true,
            "json" => request.json = true,
            key if given.is_none() && is_toggle(key) => {
                // “--sort” alone is enough, but “--sort false” works too.
                let value = args.next_if(|next| ["true", "false"].contains(&next.as_str()));
                request.settings.push((
                    field(key).map_or(key, |field| field.key).into(),
                    value.map_or("true", |v| v).into(),
                ));
            }
            key if key.strip_prefix("no-").is_some_and(is_toggle) => {
                let field = field(&key[3..]).context("checked above")?;
                request.settings.push((field.key.into(), "false".into()));
            }
            key => {
                let value = given
                    .or_else(|| args.next().cloned())
                    .with_context(|| format!("--{key} needs a value"))?;
                match key {
                    "out" => request.out = Some(value.into()),
                    key => request.settings.push((field(key).map_or(key, |field| field.key).into(), value)),
                }
            }
        }
    }
    Ok(request)
}

fn run_tool(tool: &'static Tool, args: &[String]) -> Result<()> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{}", describe(tool));
        return Ok(());
    }
    let request = parse(tool, args)?;
    let mut text = request.text.join(" ");
    if text == "-" {
        text.clear();
        std::io::stdin().read_to_string(&mut text)?;
    }
    let out = match request.out {
        Some(folder) => OutputDir::new(std::path::absolute(folder)?),
        None => OutputDir::dated(&Config::load().output_folder(), tool),
    };
    let settings = tool.settings(request.settings)?;
    let monitor = RUNNING.get_or_init(Monitor::default).clone();
    #[cfg(target_os = "linux")]
    watch_signals()?;
    #[cfg(windows)]
    crate::windows::watch_console()?;
    let job =
        Job { files: request.files, text, settings, out, monitor: monitor.clone(), preview: request.preview };
    let output =
        with_progress(monitor, || job.run(tool)).map_err(|error| match error.downcast_ref::<Missing>() {
            Some(_) => error.context("Open the tool in the app once to install what it needs"),
            None => error,
        })?;
    print(&output, request.json);
    // The rows say why, but a script only sees whether this ended well.
    ensure!(output.failed == 0, "{} didn’t work", counted(output.failed, "file"));
    Ok(())
}

/// What Ctrl+C stops.
static RUNNING: OnceLock<Monitor> = OnceLock::new();

/// Stops the tool, which then removes what it didn't finish. The second time, it doesn't wait for that.
pub fn stop() {
    match RUNNING.get() {
        Some(monitor) if !monitor.is_cancelled() => monitor.cancel(),
        _ => std::process::exit(130),
    }
}

/// Has to run before anything else starts a thread, because threads take over what is blocked here.
#[cfg(target_os = "linux")]
fn watch_signals() -> Result<()> {
    use nix::sys::signal::{SigSet, Signal};
    let signals = SigSet::from_iter([Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP]);
    signals.thread_block()?;
    thread::spawn(move || {
        while signals.wait().is_ok() {
            stop();
        }
    });
    Ok(())
}

/// Shows the progress of `work` while someone is watching.
fn with_progress<T>(monitor: Monitor, work: impl FnOnce() -> T) -> T {
    if !std::io::stderr().is_terminal() {
        return work();
    }
    let (done, finished) = mpsc::channel::<()>();
    thread::scope(|scope| {
        scope.spawn(move || {
            while finished.recv_timeout(Duration::from_millis(150)) == Err(mpsc::RecvTimeoutError::Timeout) {
                let status = monitor.status();
                let percent = status
                    .fraction
                    .map(|fraction| format!("{:3.0}%  ", fraction * 100.0))
                    .unwrap_or_default();
                eprint!("\r\x1b[2K{percent}{}", status.message);
            }
            eprint!("\r\x1b[2K");
        });
        let result = work();
        drop(done);
        result
    })
}

pub fn to_json(output: &Output) -> Value {
    let rows: Vec<_> = output
        .rows
        .iter()
        .map(|row| match row.tone {
            Tone::Plain => json!({ "label": row.label, "value": row.value }),
            Tone::Good => json!({ "label": row.label, "value": row.value, "status": "good" }),
            Tone::Bad => json!({ "label": row.label, "value": row.value, "status": "problem" }),
        })
        .collect();
    json!({ "files": output.files, "text": output.text, "rows": rows, "note": output.note })
}

fn print(output: &Output, as_json: bool) {
    if as_json {
        println!("{:#}", to_json(output));
        return;
    }
    let width = output.rows.iter().map(|row| row.label.chars().count()).max().unwrap_or(0).min(40);
    output.rows.iter().for_each(|row| println!("{:<width$}  {}", row.label, row.value));
    output.text.iter().for_each(|text| println!("{text}"));
    output.files.iter().for_each(|file| println!("{}", file.display()));
    // Notes are for people, so they stay out of pipes.
    output.note.iter().for_each(|note| eprintln!("{note}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(tool: &str, line: &str) -> Request {
        let args: Vec<_> = line.split(' ').map(str::to_owned).collect();
        parse(catalog::find(tool).unwrap(), &args).unwrap()
    }

    #[test]
    fn reads_files_text_and_settings() {
        let request = parsed("json-formatter", "{} --sort --indent=4 --json");
        assert_eq!(request.text, ["{}"]);
        assert_eq!(request.settings, [("sort".into(), "true".into()), ("indent".into(), "4".into())]);
        assert!(request.json && request.files.is_empty());
        let request = parsed("password-generator", "--no-symbols --length 12 --digits false");
        let expected = [("symbols", "false"), ("length", "12"), ("digits", "false")];
        assert_eq!(request.settings, expected.map(|(key, value)| (key.to_owned(), value.to_owned())));
        assert_eq!(parsed("compress-video", "a.mp4 --out /tmp/x").files, [PathBuf::from("a.mp4")]);
        assert!(parse(catalog::find("lorem-ipsum").unwrap(), &["extra".into()]).is_err());
    }
}
