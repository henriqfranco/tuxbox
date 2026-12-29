//! Language models that run on this computer, through Ollama.

use std::{
    env,
    io::{BufRead, BufReader},
    sync::mpsc::SyncSender,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{
    job::{Job, Monitor, Output},
    tool::{Control, Field},
};

pub const MODEL: Field = Field::new("model", "Model", Control::Dynamic(models));

fn host() -> String {
    let host = env::var("OLLAMA_HOST").unwrap_or_default();
    match host.trim_end_matches('/') {
        "" | "0.0.0.0" => "http://127.0.0.1:11434".into(),
        host if host.contains("://") => host.into(),
        host if host.contains(':') => format!("http://{host}"),
        host => format!("http://{host}:11434"),
    }
}

/// The installed models as `(id, name)`.
pub fn models() -> Vec<(String, String)> {
    let load = || -> Result<Value> {
        let agent: ureq::Agent =
            ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(2))).build().into();
        Ok(serde_json::from_str(
            &agent.get(format!("{}/api/tags", host())).call()?.body_mut().read_to_string()?,
        )?)
    };
    let list = load().unwrap_or_default();
    let names = list["models"].as_array().into_iter().flatten().filter_map(|model| model["name"].as_str());
    names.map(|name| (name.into(), name.trim_end_matches(":latest").into())).collect()
}

/// Sends a conversation and passes on the answer as it is written. `format` can hold a JSON schema.
pub fn chat(
    monitor: &Monitor,
    model: &str,
    messages: &[Value],
    format: Option<Value>,
    mut on_text: impl FnMut(&str),
) -> Result<String> {
    let model = match model {
        "" => models().into_iter().next().map(|(id, _)| id).context(
            "This tool needs Ollama with a model. Install it from ollama.com, then run: ollama pull qwen3.5:4b",
        )?,
        model => model.to_owned(),
    };
    let letters: usize =
        messages.iter().filter_map(|message| message["content"].as_str()).map(str::len).sum();
    // About three letters per token, plus room for the answer.
    let context = (letters / 3 + 2048).next_multiple_of(2048).min(32768);
    let mut body = json!({
        "model": model, "messages": messages, "stream": true, "think": false,
        "options": { "num_ctx": context, "temperature": 0.2 },
    });
    if let Some(format) = format {
        body["format"] = format;
    }
    monitor.message(format!("Asking {model}"));
    let ask = move |lines: SyncSender<String>| {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let mut response = agent
            .post(format!("{}/api/chat", host()))
            .content_type("application/json")
            .send(body.to_string())
            .context("Ollama isn’t running. Start it, then try again")?;
        if !response.status().is_success() {
            let error: Value =
                serde_json::from_str(&response.body_mut().read_to_string()?).unwrap_or_default();
            bail!("Ollama said: {}", error["error"].as_str().unwrap_or("something went wrong"));
        }
        for line in BufReader::new(response.body_mut().as_reader()).lines() {
            // Ollama stops as well when nobody listens any more.
            if lines.send(line?).is_err() {
                break;
            }
        }
        Ok(())
    };
    let mut answer = String::new();
    monitor.receive(ask, |line| {
        let part: Value = serde_json::from_str(&line)?;
        if let Some(error) = part["error"].as_str() {
            bail!("Ollama said: {error}");
        }
        let text = part["message"]["content"].as_str().unwrap_or("");
        answer.push_str(text);
        on_text(text);
        Ok(())
    })?;
    Ok(answer.trim().to_owned())
}

pub fn system(text: impl Into<String>) -> Value {
    json!({ "role": "system", "content": text.into() })
}

pub fn user(text: impl Into<String>) -> Value {
    json!({ "role": "user", "content": text.into() })
}

/// Splits text into parts of at most about `limit` bytes, between paragraphs where possible.
pub fn chunks(text: &str, limit: usize) -> Vec<String> {
    let mut chunks = vec![String::new()];
    for line in text.split_inclusive('\n') {
        let mut rest = line;
        while !rest.is_empty() {
            let last = chunks.last_mut().expect("never empty");
            if !last.is_empty() && last.len() + rest.len() > limit {
                chunks.push(String::new());
                continue;
            }
            // Only a single line that is longer than a whole part is cut in the middle.
            let mut end = rest.len().min(limit);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            last.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }
    chunks.retain(|chunk| !chunk.trim().is_empty());
    chunks
}

pub fn summarize(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let text = super::text::input(job)?;
    ensure!(!text.trim().is_empty(), "Paste some text or open a document first");
    let style = match (s.get("style"), s.get("length")) {
        ("tldr", _) => "one plain sentence",
        ("points", "short") => "a Markdown list of the 3 most important points",
        ("points", "detailed") => "a Markdown list of 8 to 12 points",
        ("points", _) => "a Markdown list of about 6 points",
        (_, "short") => "a paragraph of 2 or 3 sentences",
        (_, "detailed") => "3 or 4 detailed paragraphs",
        _ => "a paragraph of about 6 sentences",
    };
    let ask = |text: &str, style: &str| {
        let rules = format!(
            "Summarize the text the user sends as {style}. Write in the language of the text. Only use what the text says. \
             Answer with the summary alone, without an introduction."
        );
        chat(&job.monitor, s.get("model"), &[system(rules), user(text)], None, |_| {})
    };
    let parts = chunks(&text, 30_000);
    if let [whole] = &parts[..] {
        return Ok(Output::text(ask(whole, style)?));
    }
    let mut notes = String::new();
    for (index, part) in parts.iter().enumerate() {
        job.monitor.progress(index as f32 / parts.len() as f32);
        notes += &ask(part, "a dense list of facts, names and numbers")?;
        notes.push('\n');
    }
    Ok(Output::text(ask(&notes, style)?))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Passage {
    /// Starting from 1.
    pub page: usize,
    pub text: String,
}

fn terms(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() > 2)
        .map(str::to_lowercase)
        .collect()
}

/// The passages that share the most telling words with the question, in document order.
fn relevant(pages: &[String], question: &str, limit: usize) -> Vec<Passage> {
    let passages: Vec<_> = pages
        .iter()
        .enumerate()
        .flat_map(|(index, page)| {
            chunks(page, 1200).into_iter().map(move |text| Passage { page: index + 1, text })
        })
        .collect();
    let words: Vec<_> = passages.iter().map(|passage| terms(&passage.text)).collect();
    let mut wanted = terms(question);
    wanted.sort();
    wanted.dedup();
    let mut scores = vec![0.0; passages.len()];
    for term in &wanted {
        // Compare the start of words, so that “payment” also finds “payments”.
        let hits: Vec<_> = words
            .iter()
            .map(|words| words.iter().filter(|word| word.starts_with(term.as_str())).count() as f64)
            .collect();
        let found = hits.iter().filter(|hits| **hits > 0.0).count() as f64;
        let rarity = ((passages.len() as f64 - found + 0.5) / (found + 0.5) + 1.0).ln();
        for (score, hits) in scores.iter_mut().zip(&hits) {
            *score += rarity * hits / (hits + 1.2);
        }
    }
    let mut order: Vec<_> = (0..passages.len()).collect();
    order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
    order.truncate(limit);
    order.sort();
    order.into_iter().map(|index| passages[index].clone()).collect()
}

/// Answers a question about a document. Returns the passages the answer is based on.
pub fn ask(
    monitor: &Monitor,
    model: &str,
    pages: &[String],
    history: &[Value],
    question: &str,
    on_text: impl FnMut(&str),
) -> Result<(String, Vec<Passage>)> {
    let passages = relevant(pages, question, 14);
    let sources: String =
        passages.iter().map(|passage| format!("[p. {}]\n{}\n\n", passage.page, passage.text)).collect();
    let mut messages = vec![system(format!(
        "Answer questions about the document below. Only use what it says, and say so if the answer isn’t in it. \
         After each fact, give the page it came from, exactly like [p. 3]. Be brief.\n\n{sources}"
    ))];
    messages.extend_from_slice(history);
    messages.push(user(question));
    let answer = chat(monitor, model, &messages, None, on_text)?;
    Ok((answer, passages))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_keep_all_text() {
        let text = format!("one\ntwo\n{}\nend é", "é".repeat(30));
        let parts = chunks(&text, 25);
        assert_eq!(parts.concat(), text);
        assert!(parts.iter().all(|part| part.len() <= 25));
        assert!(chunks(" \n ", 10).is_empty());
    }

    #[test]
    fn finds_the_right_page() {
        let pages = [
            "The weather is fine.",
            "The rent is due on the first. Payments by transfer.",
            "Dogs are allowed.",
        ];
        let found = relevant(&pages.map(String::from), "When is the payment due?", 1);
        assert_eq!(found[0].page, 2);
    }
}
