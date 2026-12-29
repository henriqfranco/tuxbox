//! System tools.

use super::{desktop, disks, display, fix, keyboard, network, permissions, power, startup, storage};
use crate::tool::{Category, Control, Field, Tool};

const fn tool(id: &'static str, name: &'static str, summary: &'static str) -> Tool {
    Tool::new(Category::System, id, name, summary)
}

const PRESENT: &str = if cfg!(windows) {
    "Hide icons, the taskbar and notifications while you share your screen."
} else {
    "Hide icons, the dock and notifications while you share your screen."
};
const HIDE_DOCK: &str = if cfg!(windows) { "Hide the taskbar" } else { "Hide the dock" };

pub const TOOLS: &[Tool] = &[
    tool(
        "network-speed-test",
        "Network Speed Test",
        "Measure download, upload and how well calls hold up under load.",
    )
    .job("Start Test", network::speed_test),
    tool(
        "clipboard-history",
        "Clipboard History",
        "Find and reuse what you copied: text, links, pictures, files and colors.",
    ),
    tool(
        "storage-explorer",
        "Storage Explorer",
        "See what fills your disk, and clear out what you don’t need.",
    )
    .fields(&[Field::new("folder", "Folder", Control::Folder)])
    .job("Scan", storage::run)
    .screen(),
    tool(
        "wifi-password",
        "Wi-Fi Password & QR",
        "Show the password of a saved network, with a code guests can scan.",
    )
    .fields(&[Field::new("network", "Network", Control::Dynamic(network::saved))])
    .job("Show Password", network::wifi_password),
    tool(
        "disk-speed-test",
        "Disk Speed Test",
        "Measure how fast a drive reads and writes, and what that’s good for.",
    )
    .fields(&[
        Field::new("folder", "Folder on the drive", Control::Folder),
        Field::choice("size", "Test file", &[("1", "1 GB"), ("2", "2 GB"), ("5", "5 GB")]),
    ])
    .job("Start Test", disks::speed_test),
    tool(
        "battery-health",
        "Battery Health",
        "Check battery wear and cycles, and the charge of mice and headphones.",
    )
    .job("Check Again", power::battery)
    .live(),
    tool("keep-awake", "Keep Awake", "Stop this computer from sleeping for as long as you need.")
        .fields(&[
            Field::choice(
                "duration",
                "For",
                &[
                    ("0", "Until I stop it"),
                    ("30", "30 minutes"),
                    ("60", "1 hour"),
                    ("120", "2 hours"),
                    ("300", "5 hours"),
                    ("time", "Until a time"),
                ],
            ),
            Field::text("until", "Until", "18:30").when("duration", &["time"]),
            Field::toggle("display", "Keep the display on", true),
            Field::toggle("plugged", "Only while plugged in", false),
        ])
        .job("Keep Awake", power::keep_awake)
        .app_only(),
    tool("uninstall-app", "Uninstall App", "Remove an app together with the files it leaves behind."),
    tool("presentation-mode", "Presentation Mode", PRESENT)
        .fields(&[
            Field::toggle("icons", "Hide desktop icons", true),
            Field::toggle("dock", HIDE_DOCK, true),
            Field::toggle("notifications", "Silence notifications", true),
            Field::toggle("awake", "Keep the display on", true),
        ])
        .job("Start Presenting", desktop::present)
        .app_only(),
    tool("clean-keyboard", "Clean Keyboard", "Lock the keyboard while you wipe it.")
        .fields(&[
            Field::choice(
                "seconds",
                "For",
                &[("30", "30 seconds"), ("60", "1 minute"), ("120", "2 minutes")],
            ),
            #[cfg(target_os = "linux")]
            Field::toggle("touchpad", "Lock the touchpad too", false),
        ])
        .job("Lock Keyboard", keyboard::run)
        .app_only(),
    tool(
        "dead-pixel-test",
        "Dead Pixel Test",
        "Fill the screen with solid colors to find stuck pixels and dirt.",
    ),
    tool("eject-disks", "Eject All Disks", "Safely remove every USB drive, card and disc at once.")
        .fields(&[Field::new("disk", "Drive", Control::Dynamic(disks::removable))])
        .job("Eject", disks::eject),
    tool(
        "login-items",
        "Login & Background Items",
        "See what starts by itself, who put it there, and turn it off.",
    )
    .board(&startup::BOARD),
    tool("fix-app", "Fix an App That Won’t Open", "Find out why a downloaded app doesn’t start, and fix it.")
        .files(&[])
        .job("Check and Fix", fix::run)
        .preview(),
    tool(
        "reset-permissions",
        "Reset App Permissions",
        "Make apps ask again for the camera, location, screen and more.",
    )
    .fields(&[
        Field::new("app", "App", Control::Dynamic(permissions::apps)),
        Field::choice("kind", "Permission", permissions::KINDS),
    ])
    .job("Reset", permissions::reset)
    .preview(),
    tool("hidden-settings", "Hidden Settings", "Useful desktop options that the Settings app doesn’t show.")
        .board(&desktop::HIDDEN),
    tool(
        "display-control",
        "Display Control",
        "Change the brightness, contrast and volume of external displays.",
    )
    .board(&display::BOARD),
    tool(
        "mouse-fixes",
        "Mouse Fixes",
        "Set scroll direction and speed separately for the mouse and touchpad.",
    )
    .board(&desktop::MOUSE),
];
