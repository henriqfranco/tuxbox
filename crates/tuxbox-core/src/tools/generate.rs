//! Placeholder text and passwords.

use anyhow::Result;
use rand::{RngExt, seq::IndexedRandom};

use crate::job::{Job, Output};

const CLASSIC: &str = "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua.";
const WORDS: &[&str] = &[
    "a",
    "ac",
    "accumsan",
    "ad",
    "aenean",
    "aliquam",
    "aliquet",
    "ante",
    "arcu",
    "at",
    "auctor",
    "augue",
    "bibendum",
    "blandit",
    "commodo",
    "condimentum",
    "congue",
    "consequat",
    "convallis",
    "cras",
    "cursus",
    "dapibus",
    "diam",
    "dictum",
    "dignissim",
    "donec",
    "duis",
    "efficitur",
    "egestas",
    "eget",
    "eleifend",
    "enim",
    "erat",
    "eros",
    "est",
    "et",
    "etiam",
    "eu",
    "euismod",
    "ex",
    "facilisis",
    "faucibus",
    "felis",
    "fermentum",
    "feugiat",
    "finibus",
    "fringilla",
    "fusce",
    "gravida",
    "hendrerit",
    "iaculis",
    "id",
    "imperdiet",
    "in",
    "integer",
    "interdum",
    "justo",
    "lacinia",
    "lacus",
    "laoreet",
    "lectus",
    "leo",
    "libero",
    "ligula",
    "lobortis",
    "luctus",
    "maecenas",
    "massa",
    "mattis",
    "mauris",
    "maximus",
    "metus",
    "mi",
    "mollis",
    "morbi",
    "nec",
    "neque",
    "nibh",
    "nisi",
    "nisl",
    "non",
    "nulla",
    "nunc",
    "odio",
    "orci",
    "ornare",
    "pellentesque",
    "pharetra",
    "placerat",
    "porta",
    "praesent",
    "pretium",
    "pulvinar",
    "purus",
    "quam",
    "quis",
    "rhoncus",
    "risus",
    "rutrum",
    "sagittis",
    "sapien",
    "scelerisque",
    "sem",
    "semper",
    "sodales",
    "sollicitudin",
    "suscipit",
    "tellus",
    "tempus",
    "tincidunt",
    "tortor",
    "tristique",
    "turpis",
    "ultrices",
    "ultricies",
    "urna",
    "ut",
    "varius",
    "vehicula",
    "vel",
    "velit",
    "vestibulum",
    "vitae",
    "vivamus",
    "viverra",
    "volutpat",
    "vulputate",
];

fn sentence() -> String {
    let mut rng = rand::rng();
    let length = rng.random_range(6..=14);
    let comma = rng.random_range(3..length);
    let mut words: Vec<String> =
        (0..length).map(|_| WORDS.choose(&mut rng).expect("not empty").to_string()).collect();
    words[0][..1].make_ascii_uppercase();
    words[comma - 1].push(',');
    words.join(" ") + "."
}

pub fn lorem(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let count = s.number("count") as usize;
    let mut classic = s.on("classic");
    let mut next = || if std::mem::take(&mut classic) { CLASSIC.to_owned() } else { sentence() };
    let blocks: Vec<String> = match s.get("unit") {
        "words" => {
            let mut words: Vec<String> = Vec::new();
            while words.len() < count {
                words.extend(next().split(' ').map(str::to_owned));
            }
            words.truncate(count);
            vec![words.join(" ").trim_end_matches(['.', ',']).to_owned() + "."]
        }
        "sentences" => vec![(0..count).map(|_| next()).collect::<Vec<_>>().join(" ")],
        _ => (0..count)
            .map(|_| (0..rand::rng().random_range(4..=7)).map(|_| next()).collect::<Vec<_>>().join(" "))
            .collect(),
    };
    Ok(Output::text(match s.get("format") {
        "html" => blocks.iter().map(|block| format!("<p>{block}</p>")).collect::<Vec<_>>().join("\n"),
        "markdown" if blocks.len() > 1 => {
            let title = |i: usize| {
                if i.is_multiple_of(3) {
                    format!(
                        "## {}\n\n",
                        sentence()
                            .split(' ')
                            .take(3)
                            .collect::<Vec<_>>()
                            .join(" ")
                            .trim_end_matches([',', '.'])
                    )
                } else {
                    String::new()
                }
            };
            blocks.iter().enumerate().map(|(i, block)| title(i) + block).collect::<Vec<_>>().join("\n\n")
        }
        _ => blocks.join("\n\n"),
    }))
}

/// How long guessing takes at ten billion tries a second, as for a stolen password list.
fn strength(bits: f64) -> &'static str {
    match bits {
        ..50.0 => "Weak",
        50.0..70.0 => "Fair",
        70.0..90.0 => "Strong",
        _ => "Very strong",
    }
}

pub fn password(job: &Job) -> Result<Output> {
    let s = &job.settings;
    // Seeded by the system and cryptographically secure.
    let mut rng = rand::rng();
    let count = s.number("count") as usize;
    let (passwords, bits): (Vec<String>, f64) = if s.is("kind", "phrase") {
        let list = bip39::Language::English.word_list();
        let words = s.number("words") as usize;
        let phrase = || {
            let mut chosen: Vec<String> =
                (0..words).map(|_| list.choose(&mut rng).expect("not empty").to_string()).collect();
            if s.on("number") {
                let position = rng.random_range(0..words);
                chosen[position][..1].make_ascii_uppercase();
                let digit = rng.random_range(0..10u8).to_string();
                chosen[rng.random_range(0..words)].push_str(&digit);
            }
            chosen.join(s.get("separator"))
        };
        let extra = if s.on("number") { ((words * words * 10) as f64).log2() } else { 0.0 };
        (std::iter::repeat_with(phrase).take(count).collect(), words as f64 * 11.0 + extra)
    } else {
        let mut sets = vec!["abcdefghijklmnopqrstuvwxyz"];
        sets.extend(s.on("capitals").then_some("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
        sets.extend(s.on("digits").then_some("0123456789"));
        sets.extend(s.on("symbols").then_some("!@#$%^&*()-_=+[]{};:,.?/"));
        let clear = |c: &char| !s.on("clear") || !"Il1O0o".contains(*c);
        let sets: Vec<Vec<char>> = sets.iter().map(|set| set.chars().filter(clear).collect()).collect();
        let all = sets.concat();
        let length = s.number("length") as usize;
        let mut new = || loop {
            let password: String = (0..length).map(|_| all.choose(&mut rng).expect("not empty")).collect();
            // Sites want one of each kind. Drawing again keeps every valid password equally likely.
            if sets.iter().all(|set| password.contains(&set[..])) {
                return password;
            }
        };
        ((0..count).map(|_| new()).collect(), length as f64 * (all.len() as f64).log2())
    };
    let note = format!("{}: about {bits:.0} bits. Nothing is saved.", strength(bits));
    Ok(Output::text(passwords.join("\n")).note(note))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog,
        job::{Monitor, OutputDir},
    };

    fn run(tool: &str, settings: &[(&str, &str)]) -> String {
        let tool = catalog::find(tool).unwrap();
        let settings = tool.settings(settings.iter().map(|(key, value)| (*key, value.to_string()))).unwrap();
        let job = Job {
            files: vec![],
            text: String::new(),
            settings,
            out: OutputDir::new("/nonexistent"),
            monitor: Monitor::default(),
            preview: false,
        };
        job.run(tool).unwrap().text.unwrap()
    }

    #[test]
    fn passwords_have_every_kind_of_character() {
        let all = run("password-generator", &[("count", "50"), ("length", "8")]);
        assert_eq!(all.lines().count(), 50);
        for password in all.lines() {
            assert_eq!(password.len(), 8);
            assert!(
                password.contains(char::is_uppercase)
                    && password.contains(char::is_lowercase)
                    && password.contains(char::is_numeric)
            );
            assert!(!password.contains(['I', 'l', '1', 'O', '0', 'o']), "{password}");
        }
        assert_eq!(run("password-generator", &[("kind", "phrase"), ("words", "4")]).split('-').count(), 4);
    }

    #[test]
    fn lorem_has_the_right_length() {
        assert_eq!(run("lorem-ipsum", &[("unit", "words"), ("count", "50")]).split(' ').count(), 50);
        assert_eq!(run("lorem-ipsum", &[("count", "4"), ("format", "html")]).matches("<p>").count(), 4);
        assert!(run("lorem-ipsum", &[]).starts_with(CLASSIC));
    }
}
