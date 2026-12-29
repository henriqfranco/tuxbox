//! The tools whose work doesn't fit the common page.

mod annotate;
mod ask;
mod capture_text;
mod clipboard_history;
mod colors;
mod diff;
mod duplicates;
mod forms;
mod map;
mod pixels;
mod record_audio;
mod record_screen;
mod redact;
mod screenshot;
mod sign;
mod storage;
mod uninstall;

use gpui::{App, AppContext, Window};
use tuxbox_core::Tool;

use super::{board::BoardPage, screen::AnyScreen, tool_page::ToolPage};

pub fn open(tool: &'static Tool, window: &mut Window, cx: &mut App) -> AnyScreen {
    if let Some(board) = tool.board {
        return cx.new(|cx| BoardPage::new(tool, board, window, cx)).into();
    }
    match tool.id {
        "annotate-screenshot" => cx.new(|cx| annotate::AnnotatePage::new(tool, window, cx)).into(),
        "ask-a-document" => cx.new(|cx| ask::AskPage::new(tool, window, cx)).into(),
        "capture-text" => cx.new(|cx| capture_text::CaptureTextPage::new(tool, window, cx)).into(),
        "clipboard-history" => cx.new(|cx| clipboard_history::ClipboardPage::new(tool, window, cx)).into(),
        "color-picker" => cx.new(|cx| colors::ColorsPage::new(tool, window, cx)).into(),
        "coordinate-picker" => cx.new(|cx| map::MapPage::new(tool, window, cx)).into(),
        "dead-pixel-test" => cx.new(|_| pixels::PixelsPage::new(tool)).into(),
        "diff-checker" => cx.new(|cx| diff::DiffPage::new(tool, window, cx)).into(),
        "find-duplicates" => cx.new(|cx| duplicates::DuplicatesPage::new(tool, window, cx)).into(),
        "record-audio" => cx.new(|cx| record_audio::RecordAudioPage::new(tool, window, cx)).into(),
        "record-screen" => cx.new(|cx| record_screen::RecordScreenPage::new(tool, window, cx)).into(),
        "screenshot" => cx.new(|cx| screenshot::ScreenshotPage::new(tool, window, cx)).into(),
        "storage-explorer" => cx.new(|cx| storage::StoragePage::new(tool, window, cx)).into(),
        "uninstall-app" => cx.new(|cx| uninstall::UninstallPage::new(tool, window, cx)).into(),
        "make-pdf-fillable" => cx.new(|cx| forms::FormsPage::new(tool, window, cx)).into(),
        "sign-pdf" => cx.new(|cx| sign::SignPage::new(tool, window, cx)).into(),
        "redact-image" | "redact-pdf" => cx.new(|cx| redact::RedactPage::new(tool, window, cx)).into(),
        _ => cx.new(|cx| ToolPage::new(tool, window, cx)).into(),
    }
}
