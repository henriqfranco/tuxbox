//! The vocabulary tools are described in.

use std::collections::BTreeMap;

use anyhow::{Result, bail};

use crate::job::{Job, Output};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Video,
    Audio,
    Images,
    Docs,
    Text,
    Files,
    System,
    Developer,
}

impl Category {
    pub const ALL: [Self; 8] = [
        Self::Video,
        Self::Audio,
        Self::Images,
        Self::Docs,
        Self::Text,
        Self::Files,
        Self::System,
        Self::Developer,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Images => "Images",
            Self::Docs => "Docs",
            Self::Text => "Text & Speech",
            Self::Files => "Files",
            Self::System => "System",
            Self::Developer => "Developer",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::Video => "Cut, convert and compress clips",
            Self::Audio => "Voice notes, music and sound from videos",
            Self::Images => "Edit many pictures at once, or one by hand",
            Self::Docs => "PDFs, scans, forms and office files",
            Self::Text => "Speech, scans and long documents as text",
            Self::Files => "Rename, sort and pack files",
            Self::System => "Disk space, battery, apps and settings",
            Self::Developer => "JSON, hashes, tokens and other small helpers",
        }
    }
}

/// What a tool works on.
#[derive(Clone, Copy, Debug)]
pub enum Input {
    None,
    /// Files with one of these extensions. An empty list accepts any file or folder.
    Files {
        extensions: &'static [&'static str],
        /// At least this many files are needed.
        min: usize,
        /// Whether more than `min` files make sense.
        many: bool,
    },
    Text {
        placeholder: &'static str,
    },
    /// Typed text, or files with one of these extensions.
    TextOrFiles {
        placeholder: &'static str,
        extensions: &'static [&'static str],
    },
}

impl Input {
    pub fn extensions(&self) -> Option<&'static [&'static str]> {
        match self {
            Self::Files { extensions, .. } | Self::TextOrFiles { extensions, .. } => Some(extensions),
            Self::None | Self::Text { .. } => None,
        }
    }

    pub fn placeholder(&self) -> Option<&'static str> {
        match self {
            Self::Text { placeholder } | Self::TextOrFiles { placeholder, .. } => Some(placeholder),
            Self::None | Self::Files { .. } => None,
        }
    }

    pub fn takes_many(&self) -> bool {
        !matches!(self, Self::Files { many: false, .. })
    }
}

pub type Choices = &'static [(&'static str, &'static str)];

/// How a setting is edited, and which values it allows.
#[derive(Clone, Copy, Debug)]
pub enum Control {
    /// `(value, label)` pairs. The first one is the default, unless the field starts with another.
    Choice(Choices),
    /// Choices only known at run time, such as saved Wi-Fi networks.
    Dynamic(fn() -> Vec<(String, String)>),
    Toggle(bool),
    Number {
        min: f64,
        max: f64,
        step: f64,
        default: f64,
        unit: &'static str,
    },
    Text {
        placeholder: &'static str,
        default: &'static str,
    },
    LongText {
        placeholder: &'static str,
    },
    Secret,
    Color(&'static str),
    File(&'static [&'static str]),
    Folder,
    /// A part of the picture as `x,y,width,height`, each from 0 to 1. Empty means everything.
    Region,
    /// `start-end` in seconds. An empty end means the end of the file.
    TimeRange,
    /// Pages such as `1-3,8,10-`. Empty means none.
    Pages,
    /// Pages in their new order, with a clockwise turn where needed, such as `3,1r90,2`.
    PageOrder,
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub control: Control,
    /// Only relevant while another setting has one of these values.
    pub when: Option<(&'static str, &'static [&'static str])>,
    start: Option<&'static str>,
}

impl Field {
    pub const fn new(key: &'static str, label: &'static str, control: Control) -> Self {
        Self { key, label, control, when: None, start: None }
    }

    pub const fn choice(key: &'static str, label: &'static str, choices: Choices) -> Self {
        Self::new(key, label, Control::Choice(choices))
    }

    pub const fn toggle(key: &'static str, label: &'static str, default: bool) -> Self {
        Self::new(key, label, Control::Toggle(default))
    }

    /// `range` is `(min, max, step)`.
    pub const fn number(
        key: &'static str,
        label: &'static str,
        range: (f64, f64, f64),
        default: f64,
        unit: &'static str,
    ) -> Self {
        let (min, max, step) = range;
        Self::new(key, label, Control::Number { min, max, step, default, unit })
    }

    pub const fn text(key: &'static str, label: &'static str, placeholder: &'static str) -> Self {
        Self::new(key, label, Control::Text { placeholder, default: "" })
    }

    pub const fn when(mut self, key: &'static str, values: &'static [&'static str]) -> Self {
        self.when = Some((key, values));
        self
    }

    /// Starts with this choice instead of the first one, so that they can stay in a natural order.
    pub const fn starting_with(mut self, value: &'static str) -> Self {
        self.start = Some(value);
        self
    }

    pub fn default(&self) -> String {
        match self.control {
            Control::Choice(choices) => self.start.unwrap_or(choices[0].0).into(),
            Control::Toggle(on) => on.to_string(),
            Control::Number { default, .. } => default.to_string(),
            Control::Text { default, .. } | Control::Color(default) => default.into(),
            _ => String::new(),
        }
    }

    pub fn is_visible(&self, settings: &Settings) -> bool {
        self.when.is_none_or(|(key, values)| values.contains(&settings.get(key)))
    }

    fn check(&self, value: &str) -> Result<()> {
        match self.control {
            Control::Choice(choices) if !choices.iter().any(|(v, _)| *v == value) => {
                let allowed: Vec<_> = choices.iter().map(|(v, _)| *v).collect();
                bail!("{} must be one of: {}", self.key, allowed.join(", "))
            }
            Control::Toggle(_) if value.parse::<bool>().is_err() => {
                bail!("{} must be true or false", self.key)
            }
            Control::Number { min, max, .. } => match value.parse::<f64>() {
                Ok(n) if (min..=max).contains(&n) => Ok(()),
                _ => bail!("{} must be a number from {min} to {max}", self.key),
            },
            Control::Color(_) if parse_color(value).is_none() => {
                bail!("{} must be a color such as #1b2733", self.key)
            }
            _ => Ok(()),
        }
    }
}

/// Parses `#rgb`, `#rrggbb` or `#rrggbbaa`.
pub fn parse_color(hex: &str) -> Option<[u8; 4]> {
    let hex = hex.trim().trim_start_matches('#');
    if !hex.is_ascii() {
        return None;
    }
    let full = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).chain("ff".chars()).collect(),
        6 => format!("{hex}ff"),
        8 => hex.to_owned(),
        _ => return None,
    };
    Some(u32::from_str_radix(&full, 16).ok()?.to_be_bytes())
}

/// Validated values for a tool's fields. Every field has a value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings(BTreeMap<&'static str, String>);

impl Settings {
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map_or("", String::as_str)
    }

    pub fn is(&self, key: &str, value: &str) -> bool {
        self.get(key) == value
    }

    pub fn on(&self, key: &str) -> bool {
        self.is(key, "true")
    }

    pub fn number(&self, key: &str) -> f64 {
        self.get(key).parse().unwrap_or_default()
    }

    /// The color as `[r, g, b, a]`.
    pub fn color(&self, key: &str) -> [u8; 4] {
        parse_color(self.get(key)).unwrap_or([0, 0, 0, 255])
    }

    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.0.iter().map(|(key, value)| (*key, value.as_str()))
    }
}

pub type Run = fn(&Job) -> Result<Output>;

/// One switch, slider or choice of a [`Board`].
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub group: String,
    pub name: String,
    pub detail: String,
    pub control: ItemControl,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ItemControl {
    Switch(bool),
    Slider { min: f64, max: f64, step: f64, unit: &'static str, value: f64 },
    Choice { choices: Choices, value: String },
}

impl ItemControl {
    /// The value in the form [`Board::set`] takes.
    pub fn value(&self) -> String {
        match self {
            Self::Switch(on) => on.to_string(),
            Self::Slider { value, .. } => value.to_string(),
            Self::Choice { value, .. } => value.clone(),
        }
    }
}

/// Settings of the system that change as soon as they are touched.
pub struct Board {
    pub note: &'static str,
    pub load: fn() -> Result<Vec<Item>>,
    pub set: fn(id: &str, value: &str) -> Result<()>,
}

#[derive(Clone, Copy)]
pub struct Tool {
    pub id: &'static str,
    pub name: &'static str,
    pub summary: &'static str,
    pub category: Category,
    pub input: Input,
    pub fields: &'static [Field],
    /// The verb on the button.
    pub action: &'static str,
    /// Runs in the background from inputs and settings alone, so any front end can offer it.
    pub run: Option<Run>,
    /// Needs pointing, drawing or watching, so the app has a dedicated screen for it.
    pub screen: bool,
    /// Runs again on every change. Together with `preview`, the button still does the real thing.
    pub live: bool,
    /// Can show its result on the first file before running on all of them.
    pub preview: bool,
    /// Offered to AI apps and on the command line.
    pub scriptable: bool,
    /// Shows system settings instead of running a job.
    pub board: Option<&'static Board>,
}

impl Tool {
    pub const fn new(
        category: Category,
        id: &'static str,
        name: &'static str,
        summary: &'static str,
    ) -> Self {
        Self {
            id,
            name,
            summary,
            category,
            input: Input::None,
            fields: &[],
            action: "Start",
            run: None,
            screen: true,
            live: false,
            preview: false,
            scriptable: false,
            board: None,
        }
    }

    pub const fn board(mut self, board: &'static Board) -> Self {
        self.board = Some(board);
        self.screen = false;
        self
    }

    /// Takes one or more files.
    pub const fn files(mut self, extensions: &'static [&'static str]) -> Self {
        self.input = Input::Files { extensions, min: 1, many: true };
        self
    }

    /// Takes at least two files, whose order matters.
    pub const fn several(mut self, extensions: &'static [&'static str]) -> Self {
        self.input = Input::Files { extensions, min: 2, many: true };
        self
    }

    pub const fn one_file(mut self, extensions: &'static [&'static str]) -> Self {
        self.input = Input::Files { extensions, min: 1, many: false };
        self
    }

    pub const fn text(mut self, placeholder: &'static str) -> Self {
        self.input = Input::Text { placeholder };
        self
    }

    pub const fn text_or_files(
        mut self,
        placeholder: &'static str,
        extensions: &'static [&'static str],
    ) -> Self {
        self.input = Input::TextOrFiles { placeholder, extensions };
        self
    }

    pub const fn fields(mut self, fields: &'static [Field]) -> Self {
        self.fields = fields;
        self
    }

    pub const fn job(mut self, action: &'static str, run: Run) -> Self {
        self.action = action;
        self.run = Some(run);
        self.screen = false;
        self.scriptable = true;
        self
    }

    /// Gives a tool that can run as a job a dedicated screen as well.
    pub const fn screen(mut self) -> Self {
        self.screen = true;
        self
    }

    pub const fn live(mut self) -> Self {
        self.live = true;
        self
    }

    pub const fn preview(mut self) -> Self {
        self.preview = true;
        self
    }

    /// Keeps the tool out of the command line and MCP server.
    pub const fn app_only(mut self) -> Self {
        self.scriptable = false;
        self
    }

    /// Fills in defaults and checks every given value.
    pub fn settings<K: AsRef<str>>(&self, given: impl IntoIterator<Item = (K, String)>) -> Result<Settings> {
        let mut settings: BTreeMap<_, _> =
            self.fields.iter().map(|field| (field.key, field.default())).collect();
        for (key, value) in given {
            let key = key.as_ref();
            let Some(field) = self.fields.iter().find(|field| field.key == key) else {
                bail!("{} has no setting called {key}", self.name)
            };
            field.check(&value)?;
            settings.insert(field.key, value);
        }
        Ok(Settings(settings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOOL: Tool = Tool::new(Category::Video, "t", "T", "").fields(&[
        Field::choice("size", "Size", &[("s", "Small"), ("l", "Large")]),
        Field::number("crf", "CRF", (0.0, 51.0, 1.0), 23.0, ""),
        Field::toggle("fast", "Fast", true).when("size", &["l"]),
    ]);

    fn given(key: &str, value: &str) -> Result<Settings> {
        TOOL.settings([(key, value.to_owned())])
    }

    #[test]
    fn fills_in_defaults_and_rejects_bad_values() {
        let settings = given("size", "l").unwrap();
        assert_eq!((settings.get("size"), settings.number("crf"), settings.on("fast")), ("l", 23.0, true));
        for (key, value) in [("size", "xl"), ("crf", "52"), ("crf", "NaN"), ("fast", "yes"), ("nope", "1")] {
            assert!(given(key, value).is_err(), "{key}={value}");
        }
    }

    #[test]
    fn hides_fields_that_do_not_apply() {
        assert!(TOOL.fields[2].is_visible(&given("size", "l").unwrap()));
        assert!(!TOOL.fields[2].is_visible(&given("size", "s").unwrap()));
    }

    #[test]
    fn parses_colors() {
        assert_eq!(parse_color("#f0a"), Some([255, 0, 170, 255]));
        assert_eq!(parse_color("1b273380"), Some([27, 39, 51, 128]));
        assert_eq!(parse_color("#12"), None);
        assert_eq!(parse_color("éé"), None);
    }
}
