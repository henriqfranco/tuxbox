//! Developer tools.

use super::{data, diff, generate, geo, inspect, links, secrets};
use crate::tool::{Category, Control, Field, Tool};

const fn tool(id: &'static str, name: &'static str, summary: &'static str) -> Tool {
    Tool::new(Category::Developer, id, name, summary)
}

const ENCODE: &[&str] = &["encode"];
const BASE64: &[&str] = &["base64"];
const RANDOM: &[&str] = &["random"];
const PHRASE: &[&str] = &["phrase"];

pub const TOOLS: &[Tool] = &[
    tool(
        "json-formatter",
        "JSON Formatter",
        "Format, minify and check JSON. Errors show their line and column.",
    )
    .text_or_files("Paste JSON", &["json", "geojson", "webmanifest", "txt"])
    .fields(&[
        Field::choice(
            "indent",
            "Layout",
            &[("2", "2 spaces"), ("4", "4 spaces"), ("tab", "Tabs"), ("none", "Minified")],
        ),
        Field::toggle("sort", "Sort keys", false),
    ])
    .job("Format", data::format_json)
    .live(),
    tool("base64-hex", "Base64, Hex & Binary", "Encode and decode text and files as Base64, hex or binary.")
        .text_or_files("Type text, or paste something to decode", &[])
        .fields(&[
            Field::choice("mode", "Direction", &[("encode", "Encode"), ("decode", "Decode")]),
            Field::choice("format", "Format", &[("base64", "Base64"), ("hex", "Hex"), ("binary", "Binary")]),
            Field::toggle("url", "Safe for links", false).when("format", BASE64),
            Field::choice("wrap", "Wrap lines", &[("0", "Never"), ("64", "At 64"), ("76", "At 76")])
                .when("mode", ENCODE),
            Field::toggle("data_uri", "As a data URI", false).when("mode", ENCODE),
        ])
        .job("Save File", data::convert_bytes)
        .live()
        .preview(),
    tool(
        "hash-generator",
        "Hash Generator",
        "Make MD5 and SHA checksums, and compare them with the one you expect.",
    )
    .text_or_files("Type text, or drop files", &[])
    .fields(&[Field::text("expected", "Expected hash", "Paste a hash to compare")])
    .job("Hash", secrets::hash)
    .live(),
    tool(
        "uuid-generator",
        "UUID Generator",
        "Create random or time-ordered UUIDs, or look inside an existing one.",
    )
    .text("Paste a UUID to look inside it, or leave this empty to create new ones")
    .fields(&[
        Field::choice("version", "Version", &[("4", "4, random"), ("7", "7, in time order")]),
        Field::number("count", "How many", (1.0, 10_000.0, 1.0), 5.0, ""),
        Field::choice(
            "style",
            "Style",
            &[("plain", "Lowercase"), ("upper", "Uppercase"), ("compact", "No dashes")],
        ),
    ])
    .job("Generate", secrets::uuid)
    .live(),
    tool("jwt-decoder", "JWT Decoder", "Read the claims and dates in a token, and check its signature.")
        .text("Paste a token")
        .fields(&[Field::new("secret", "Secret, to check the signature", Control::Secret)])
        .job("Decode", secrets::decode_jwt)
        .live(),
    tool(
        "timestamp-converter",
        "Timestamp Converter",
        "Convert between Unix time and readable dates in any time zone.",
    )
    .text("1767225600, 2026-01-01 09:30 or now")
    .fields(&[Field::new("zone", "Time zone", Control::Dynamic(inspect::time_zones))])
    .job("Convert", inspect::timestamp)
    .live(),
    tool("diff-checker", "Diff Checker", "Compare two texts and see what changed, down to the word.")
        .text_or_files("Paste the original, or drop two files", &[])
        .fields(&[
            Field::new(
                "other",
                "Changed text",
                Control::LongText { placeholder: "Paste the changed version" },
            ),
            Field::toggle("ignore_space", "Ignore spaces", false),
            Field::toggle("ignore_case", "Ignore upper and lower case", false),
        ])
        .job("Compare", diff::run)
        .live()
        .screen(),
    tool(
        "regex-tester",
        "Regex Tester",
        "Try a regular expression and see its matches, groups and replacements.",
    )
    .text("Paste the text to search")
    .fields(&[
        Field::text("pattern", "Pattern", r"(\w+)@(\w+\.\w+)"),
        Field::text("replace", "Replace with", "$2"),
        Field::toggle("i", "Ignore case (i)", false),
        Field::toggle("m", "^ and $ match each line (m)", false),
        Field::toggle("s", ". matches line breaks (s)", false),
        Field::toggle("x", "Ignore spaces in the pattern (x)", false),
    ])
    .job("Test", inspect::test_regex)
    .live(),
    tool("clean-links", "Clean Links", "Remove tracking from links and skip redirects.")
        .text("Paste links, or text with links in it")
        .fields(&[Field::toggle("unwrap", "Skip redirect pages", true)])
        .job("Clean", links::run)
        .live(),
    tool(
        "coordinate-picker",
        "Coordinate Picker",
        "Pick a place on a map and copy its coordinates in eight formats.",
    )
    .text_or_files("Paste coordinates, map links or addresses, one per line", &["csv", "txt"])
    .fields(&[Field::toggle("addresses", "Look up addresses online", false)])
    .job("Convert", geo::run)
    .screen(),
    tool(
        "unicode-inspector",
        "Unicode Inspector",
        "See every character by name, and find hidden or look-alike ones.",
    )
    .text("Paste text")
    .fields(&[Field::toggle("clean", "Remove hidden characters", false)])
    .job("Inspect", inspect::unicode)
    .live(),
    tool("lorem-ipsum", "Lorem Ipsum", "Create placeholder text by the word, sentence or paragraph.")
        .fields(&[
            Field::choice(
                "unit",
                "Unit",
                &[("paragraphs", "Paragraphs"), ("sentences", "Sentences"), ("words", "Words")],
            ),
            Field::number("count", "How many", (1.0, 1000.0, 1.0), 3.0, ""),
            Field::choice(
                "format",
                "Format",
                &[("plain", "Plain"), ("html", "HTML"), ("markdown", "Markdown")],
            ),
            Field::toggle("classic", "Start with “Lorem ipsum”", true),
        ])
        .job("Generate", generate::lorem)
        .live(),
    tool("password-generator", "Password Generator", "Create strong passwords and easy-to-type passphrases.")
        .fields(&[
            Field::choice("kind", "Kind", &[("random", "Characters"), ("phrase", "Words")]),
            Field::number("length", "Length", (8.0, 128.0, 1.0), 20.0, "").when("kind", RANDOM),
            Field::toggle("capitals", "Capital letters", true).when("kind", RANDOM),
            Field::toggle("digits", "Digits", true).when("kind", RANDOM),
            Field::toggle("symbols", "Symbols", true).when("kind", RANDOM),
            Field::toggle("clear", "Avoid look-alikes such as l and 1", true).when("kind", RANDOM),
            Field::number("words", "Words", (3.0, 12.0, 1.0), 6.0, "").when("kind", PHRASE),
            Field::choice(
                "separator",
                "Between words",
                &[("-", "Dash"), (" ", "Space"), (".", "Dot"), ("_", "Underscore")],
            )
            .when("kind", PHRASE),
            Field::toggle("number", "Add a capital and a digit", false).when("kind", PHRASE),
            Field::number("count", "How many", (1.0, 50.0, 1.0), 1.0, ""),
        ])
        .job("Generate", generate::password)
        .live(),
    tool("csv-json", "CSV, JSON & Markdown", "Turn CSV, JSON and Markdown tables into each other.")
        .text_or_files("Paste CSV, a JSON list or a Markdown table", &["csv", "tsv", "json", "md", "txt"])
        .fields(&[
            Field::choice(
                "to",
                "Convert to",
                &[("json", "JSON"), ("csv", "CSV"), ("tsv", "TSV"), ("markdown", "Markdown")],
            ),
            Field::choice(
                "delimiter",
                "CSV separator",
                &[("auto", "Detect"), (",", "Comma"), (";", "Semicolon"), ("\t", "Tab"), ("|", "Pipe")],
            ),
            Field::toggle("header", "First row has the names", true),
            Field::toggle("typed", "Recognize numbers and true/false", true),
        ])
        .job("Convert", data::convert_table)
        .live(),
];
