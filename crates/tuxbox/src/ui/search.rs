//! Finds tools by what people type.

use tuxbox_core::{Tool, catalog};

/// Words people use for things that tools call differently.
const ALSO: &[(&str, &str)] = &[
    ("download-video", "youtube tiktok instagram save"),
    ("burn-in-subtitles", "captions srt"),
    ("record-screen", "screencast capture"),
    ("compress-video", "smaller shrink reduce"),
    ("compress-images", "smaller shrink reduce tinypng"),
    ("compress-pdf", "smaller shrink reduce"),
    ("trim-video", "cut clip shorten"),
    ("trim-audio", "cut ringtone shorten"),
    ("merge-videos", "join concatenate combine"),
    ("merge-pdfs", "join combine"),
    ("clean-up-audio", "denoise noise hum"),
    ("remove-image-background", "cutout transparent"),
    ("remove-image-metadata", "exif gps location privacy"),
    ("redact-image", "blur censor hide"),
    ("redact-pdf", "black out censor"),
    ("make-pdf-searchable", "ocr"),
    ("extract-text", "ocr image to text"),
    ("capture-text", "ocr screen copy"),
    ("color-picker", "eyedropper hex rgb contrast"),
    ("sign-pdf", "signature"),
    ("transcribe", "speech to text whisper subtitles"),
    ("text-to-speech", "read aloud voice"),
    ("ask-a-document", "chat pdf ai question"),
    ("zip-unzip", "extract archive rar 7z compress"),
    ("find-duplicates", "copies dedupe"),
    ("network-speed-test", "internet wifi bandwidth"),
    ("storage-explorer", "disk space usage clean cache"),
    ("keep-awake", "caffeine amphetamine sleep"),
    ("uninstall-app", "remove delete program"),
    ("login-items", "startup autostart"),
    ("display-control", "monitor brightness ddc"),
    ("mouse-fixes", "scroll touchpad natural"),
    ("hidden-settings", "tweaks gnome"),
    ("hash-generator", "checksum md5 sha256"),
    ("base64-hex", "encode decode"),
    ("diff-checker", "compare"),
    ("timestamp-converter", "epoch unix date"),
    ("csv-json", "table spreadsheet"),
    ("clean-links", "utm tracking url"),
    ("coordinate-picker", "gps latitude longitude map"),
];

/// How well `tool` matches one word. Higher is better.
fn score(tool: &Tool, word: &str) -> Option<u32> {
    let name = tool.name.to_lowercase();
    let starts = |text: &str| text.split(|c: char| !c.is_alphanumeric()).any(|part| part.starts_with(word));
    let also = ALSO.iter().find(|(id, _)| *id == tool.id).map_or("", |(_, words)| words);
    // The letters in order, such as “jsfm” for “JSON Formatter”.
    let skips = || {
        let mut rest = name.chars();
        word.chars().count() > 2 && word.chars().all(|c| rest.any(|other| other == c))
    };
    if name.starts_with(word) {
        Some(100)
    } else if starts(&name) {
        Some(80)
    } else if starts(also) {
        Some(60)
    } else if starts(&tool.category.name().to_lowercase()) {
        Some(45)
    } else if starts(&tool.summary.to_lowercase()) {
        Some(40)
    } else if name.contains(word) {
        Some(30)
    } else {
        skips().then_some(10)
    }
}

/// The tools that match every word, the best first.
pub fn search(query: &str) -> Vec<&'static Tool> {
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let mut found: Vec<_> = catalog::all()
        .filter_map(|tool| Some((words.iter().map(|word| score(tool, word)).sum::<Option<u32>>()?, tool)))
        .collect();
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    // A loose match is only worth showing when there is nothing better.
    let best = found.first().map_or(0, |(score, _)| *score);
    found.into_iter().take_while(|(score, _)| score * 4 >= best).map(|(_, tool)| tool).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_the_expected_tool_first() {
        for (query, id) in [
            ("json", "json-formatter"),
            ("ocr", "make-pdf-searchable"),
            ("compress vid", "compress-video"),
            ("youtube", "download-video"),
            ("exif", "remove-image-metadata"),
            ("qr", "qr-code"),
            ("caffeine", "keep-awake"),
            ("jsfm", "json-formatter"),
        ] {
            assert_eq!(search(query).first().map(|tool| tool.id), Some(id), "{query}");
        }
        assert!(search("qqqq").is_empty());
        assert_eq!(search("").len(), catalog::all().count());
    }

    #[test]
    fn other_names_belong_to_tools() {
        assert!(ALSO.iter().all(|(id, _)| catalog::find(id).is_some()));
    }
}
