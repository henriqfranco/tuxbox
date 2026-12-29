//! File tools.

use super::{archive, duplicates, images::IMAGES, organize, qr, rename};
use crate::tool::{Category, Control, Field, Tool};

const fn tool(id: &'static str, name: &'static str, summary: &'static str) -> Tool {
    Tool::new(Category::Files, id, name, summary)
}

const REPLACE: &[&str] = &["replace"];
const ADD: &[&str] = &["add"];
const FORMAT: &[&str] = &["format"];
const CREATE: &[&str] = &["create"];
const WIFI: &[&str] = &["wifi"];

const FIND_DUPLICATES: &str = if cfg!(windows) {
    "Find files with the same content and move the extra copies to the Recycle Bin."
} else {
    "Find files with the same content and move the extra copies to the Trash."
};
const TRASH_COPIES: &str = if cfg!(windows) {
    "Move the extra copies to the Recycle Bin"
} else {
    "Move the extra copies to the Trash"
};

pub const TOOLS: &[Tool] = &[
    tool("qr-code", "QR Code", "Create QR codes for links, text and Wi-Fi, or read the codes in a picture.")
        .text_or_files("Type a link or text, or drop a picture with a code in it", IMAGES)
        .fields(&[
            Field::choice("kind", "Kind", &[("text", "Link or text"), ("wifi", "Wi-Fi")]),
            Field::text("network", "Network name", "Home").when("kind", WIFI),
            Field::new("password", "Password", Control::Secret).when("kind", WIFI),
            Field::choice("security", "Security", &[("WPA", "WPA"), ("WEP", "WEP"), ("nopass", "None")])
                .when("kind", WIFI),
            Field::toggle("hidden", "Hidden network", false).when("kind", WIFI),
            Field::choice("format", "Save as", &[("png", "PNG"), ("svg", "SVG")]),
            Field::number("size", "Size", (128.0, 4096.0, 1.0), 1024.0, "px"),
            Field::new("color", "Color", Control::Color("#000000")),
            Field::new("background", "Background", Control::Color("#ffffff")),
            Field::choice(
                "correction",
                "Still works when damaged",
                &[("M", "15%"), ("L", "7%"), ("Q", "25%"), ("H", "30%")],
            ),
        ])
        .job("Save Code", qr::run)
        .live()
        .preview(),
    tool("batch-rename", "Batch Rename", "Rename many files at once, and see the new names first.")
        .files(&[])
        .fields(&[
            Field::choice(
                "mode",
                "Change",
                &[
                    ("replace", "Replace text"),
                    ("add", "Add text"),
                    ("format", "New names"),
                    ("case", "Upper and lower case"),
                ],
            ),
            Field::text("find", "Find", "IMG_").when("mode", REPLACE),
            Field::text("replace", "Replace with", "").when("mode", REPLACE),
            Field::toggle("regex", "Use a pattern (regex)", false).when("mode", REPLACE),
            Field::toggle("ignore_case", "Ignore upper and lower case", false).when("mode", REPLACE),
            Field::text("before", "Before the name", "").when("mode", ADD),
            Field::text("after", "After the name", "").when("mode", ADD),
            Field::new(
                "pattern",
                "New name",
                Control::Text { placeholder: "Trip {n}", default: "{name} {n}" },
            )
            .when("mode", FORMAT),
            Field::number("start", "Start at", (0.0, 1_000_000.0, 1.0), 1.0, "").when("mode", FORMAT),
            Field::number("digits", "Digits", (1.0, 8.0, 1.0), 2.0, "").when("mode", FORMAT),
            Field::choice(
                "case",
                "Letters",
                &[
                    ("lower", "lowercase"),
                    ("upper", "UPPERCASE"),
                    ("title", "Title Case"),
                    ("dashes", "with-dashes"),
                ],
            )
            .when("mode", &["case"]),
            Field::choice(
                "sort",
                "Order",
                &[("given", "As added"), ("name", "By name"), ("date", "By date")],
            ),
        ])
        .job("Rename", rename::run)
        .live()
        .preview(),
    tool("find-duplicates", "Find Duplicates", FIND_DUPLICATES)
        .files(&[])
        .fields(&[
            Field::choice(
                "keep",
                "Keep",
                &[
                    ("oldest", "The oldest"),
                    ("newest", "The newest"),
                    ("shortest", "The shortest path"),
                    ("folder", "The one in a folder"),
                ],
            ),
            Field::new("folder", "Folder to keep", Control::Folder).when("keep", &["folder"]),
            Field::number("smallest", "Skip files under", (0.0, 1000.0, 0.1), 0.1, "MB"),
            Field::toggle("hidden", "Include hidden files", false),
            Field::toggle("trash", TRASH_COPIES, false),
        ])
        .job("Find Duplicates", duplicates::run)
        .screen(),
    tool("zip-unzip", "Zip & Unzip", "Open ZIP, 7z, RAR, TAR and other archives, or create protected ones.")
        .files(&[])
        .fields(&[
            Field::choice("mode", "I want to", &[("extract", "Unpack"), ("create", "Pack")]),
            Field::new("password", "Password", Control::Secret),
            Field::choice("format", "Format", &[("zip", "ZIP"), ("7z", "7z"), ("tar.gz", "TAR.GZ")])
                .when("mode", CREATE),
            Field::text("name", "Name", "Archive").when("mode", CREATE),
        ])
        .job("Start", archive::run)
        .preview(),
    tool(
        "organize-downloads",
        "Organize Downloads",
        "Sort your downloads into folders by website, kind or month.",
    )
    .fields(&[
        Field::new("folder", "Folder", Control::Folder),
        Field::choice("by", "Sort by", &[("source", "Website"), ("kind", "Kind"), ("month", "Month")]),
    ])
    .job("Organize", organize::run)
    .live()
    .preview(),
];
