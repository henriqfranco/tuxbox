//! Which icon stands for what.

use gpui::AssetSource;
use gpui_component::Icon;
use gpui_kit_assets::AllAssets;
use tuxbox_core::{Category, Tool};

/// An icon of the Lucide set by its name.
pub fn lucide(name: &str) -> Icon {
    let path = format!("icons/{name}.svg");
    debug_assert!(matches!(AllAssets.load(&path), Ok(Some(_))), "there is no icon called {name}");
    Icon::empty().path(path)
}

pub fn category(category: Category) -> Icon {
    lucide(match category {
        Category::Video => "clapperboard",
        Category::Audio => "audio-lines",
        Category::Images => "image",
        Category::Docs => "file-text",
        Category::Text => "quote",
        Category::Files => "folder",
        Category::System => "monitor-cog",
        Category::Developer => "square-terminal",
    })
}

fn name(id: &str) -> &'static str {
    match id {
        "download-video" => "cloud-download",
        "burn-in-subtitles" => "captions",
        "change-video-speed" => "gauge",
        "extract-frames" => "film",
        "record-screen" => "screen-share",
        "compress-video" | "compress-pdf" => "shrink",
        "convert-video" => "file-video-camera",
        "resize-video" => "proportions",
        "crop-video" | "crop-pdf" => "crop",
        "media-info" => "info",
        "trim-video" | "trim-audio" => "scissors",
        "merge-videos" | "merge-pdfs" => "combine",
        "mute-video" => "volume-off",
        "replace-audio" => "music-3",
        "video-to-gif" => "image-play",
        "clean-up-audio" => "audio-waveform",
        "record-audio" => "mic",
        "extract-audio" => "audio-lines",
        "convert-audio" => "file-music",
        "screenshot" => "camera",
        "blur-faces" => "scan-face",
        "beautify-screenshot" => "sparkles",
        "remove-image-background" => "eraser",
        "convert-images" => "images",
        "compress-images" => "image-down",
        "resize-images" => "scaling",
        "rotate-images" => "rotate-cw-square",
        "remove-image-metadata" => "map-pin-off",
        "color-picker" => "pipette",
        "redact-image" => "square-dashed",
        "annotate-screenshot" => "pen-tool",
        "add-watermark" => "stamp",
        "scan-document" => "scan-line",
        "redact-pdf" => "highlighter",
        "make-pdf-fillable" => "text-cursor-input",
        "make-pdf-searchable" => "file-search",
        "pdf-to-word" => "file-type",
        "sign-pdf" => "signature",
        "split-pdf" => "split",
        "organize-pdf" => "layout-grid",
        "delete-pdf-pages" => "file-minus",
        "extract-pdf-pages" => "file-output",
        "images-to-pdf" => "file-image",
        "add-pdf-password" => "lock",
        "remove-pdf-password" => "lock-open",
        "pdf-to-images" => "gallery-vertical-end",
        "convert-documents" => "repeat-2",
        "word-to-pdf" => "file-text",
        "powerpoint-to-pdf" => "presentation",
        "excel-to-pdf" => "file-spreadsheet",
        "web-page-to-pdf" => "globe",
        "markdown-to-pdf" => "hash",
        "transcribe" => "audio-lines",
        "summarize" => "list-collapse",
        "extract-text" => "scan-text",
        "capture-text" => "scan-text",
        "translate" => "languages",
        "text-to-speech" => "speech",
        "ask-a-document" => "message-circle-question-mark",
        "word-counter" => "whole-word",
        "case-converter" => "case-sensitive",
        "qr-code" => "qr-code",
        "batch-rename" => "text-cursor",
        "find-duplicates" => "copy",
        "zip-unzip" => "file-archive",
        "organize-downloads" => "folder-tree",
        "network-speed-test" => "gauge",
        "clipboard-history" => "clipboard-list",
        "storage-explorer" => "chart-pie",
        "wifi-password" => "wifi",
        "disk-speed-test" => "hard-drive",
        "battery-health" => "battery-medium",
        "keep-awake" => "coffee",
        "uninstall-app" => "trash",
        "presentation-mode" => "presentation",
        "clean-keyboard" => "keyboard",
        "dead-pixel-test" => "monitor",
        "eject-disks" => "usb",
        "login-items" => "log-in",
        "fix-app" => "wrench",
        "reset-permissions" => "shield-check",
        "hidden-settings" => "sliders-horizontal",
        "display-control" => "sun",
        "mouse-fixes" => "mouse",
        "json-formatter" => "braces",
        "base64-hex" => "binary",
        "hash-generator" => "fingerprint-pattern",
        "uuid-generator" => "id-card",
        "jwt-decoder" => "key-round",
        "timestamp-converter" => "clock",
        "diff-checker" => "diff",
        "regex-tester" => "regex",
        "clean-links" => "link",
        "coordinate-picker" => "map-pin",
        "unicode-inspector" => "omega",
        "lorem-ipsum" => "text-align-start",
        "password-generator" => "rectangle-ellipsis",
        "csv-json" => "table",
        _ => "",
    }
}

pub fn tool(tool: &Tool) -> Icon {
    lucide(name(tool.id))
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;
    use tuxbox_core::catalog;

    use super::*;

    #[test]
    fn every_tool_has_an_icon_that_exists() {
        for tool in catalog::all() {
            let path = format!("icons/{}.svg", name(tool.id));
            assert!(
                gpui_kit_assets::AllAssets.load(&path).is_ok_and(|icon| icon.is_some()),
                "{}: {path}",
                tool.id
            );
        }
    }
}
