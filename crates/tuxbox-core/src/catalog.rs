//! Every tool there is.

use crate::{
    tool::Tool,
    tools::{audio, developer, docs, files, images, system, text, video},
};

pub fn all() -> impl Iterator<Item = &'static Tool> {
    [
        video::TOOLS,
        audio::TOOLS,
        images::TOOLS,
        docs::TOOLS,
        text::TOOLS,
        files::TOOLS,
        system::TOOLS,
        developer::TOOLS,
    ]
    .into_iter()
    .flatten()
}

pub fn find(id: &str) -> Option<&'static Tool> {
    all().find(|tool| tool.id == id)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn tools_are_complete_and_consistent() {
        assert_eq!(all().count(), 102);
        let ids: HashSet<_> = all().map(|tool| tool.id).collect();
        assert_eq!(ids.len(), 102, "two tools share an id");
        for tool in all() {
            assert!(
                tool.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{}",
                tool.id
            );
            assert!(tool.summary.ends_with('.'), "{}", tool.id);
            assert!(tool.run.is_some() || tool.screen || tool.board.is_some(), "{} does nothing", tool.id);
            assert!(tool.settings::<&str>([]).is_ok());
            for field in tool.fields {
                if let Some((key, values)) = field.when {
                    let other = tool
                        .fields
                        .iter()
                        .find(|field| field.key == key)
                        .unwrap_or_else(|| panic!("{}: {key}", tool.id));
                    if let crate::Control::Choice(choices) = other.control {
                        assert!(
                            values.iter().all(|value| choices.iter().any(|(id, _)| id == value)),
                            "{}: {key}",
                            tool.id
                        );
                    }
                }
            }
        }
    }
}
