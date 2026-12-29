//! Hashes, UUIDs and tokens.

use std::{fs::File, io::Read, path::Path};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use jiff::Timestamp;
use md5::Md5;
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use uuid::Uuid;

use super::inspect;
use crate::{
    engine::hex,
    job::{Job, Output, Tone},
};

/// All five digests in a single pass over the data.
fn digests(
    mut data: impl Read,
    mut on_read: impl FnMut(u64) -> Result<()>,
) -> Result<[(&'static str, String); 5]> {
    let (mut md5, mut sha1, mut sha256, mut sha384, mut sha512) =
        (Md5::new(), Sha1::new(), Sha256::new(), Sha384::new(), Sha512::new());
    let mut chunk = vec![0; 1 << 18];
    let mut total = 0;
    loop {
        let n = data.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        let part = &chunk[..n];
        md5.update(part);
        sha1.update(part);
        sha256.update(part);
        sha384.update(part);
        sha512.update(part);
        total += n as u64;
        on_read(total)?;
    }
    Ok([
        ("MD5", hex(&md5.finalize())),
        ("SHA-1", hex(&sha1.finalize())),
        ("SHA-256", hex(&sha256.finalize())),
        ("SHA-384", hex(&sha384.finalize())),
        ("SHA-512", hex(&sha512.finalize())),
    ])
}

pub fn hash(job: &Job) -> Result<Output> {
    // Checksum files put the file name after the hash.
    let expected = job.settings.get("expected").split_whitespace().next().unwrap_or("").to_lowercase();
    let mut found = false;
    let mut rows = |prefix: &str, digests: [(&'static str, String); 5]| {
        digests.into_iter().fold(Output::default(), |output, (name, digest)| {
            let matches = digest == expected;
            found |= matches;
            output.toned(format!("{prefix}{name}"), digest, if matches { Tone::Good } else { Tone::Plain })
        })
    };
    let output = if job.files.is_empty() {
        rows("", digests(job.text.as_bytes(), |_| Ok(()))?)
    } else {
        job.each(|file: &Path| {
            let length = file.metadata()?.len().max(1);
            ensure!(file.is_file(), "Folders don’t have a hash");
            let digests = digests(File::open(file)?, |done| {
                job.file_progress(file, done as f32 / length as f32);
                job.monitor.check()
            })?;
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            Ok(rows(&if job.files.len() > 1 { format!("{name} ") } else { String::new() }, digests))
        })?
    };
    Ok(match (expected.is_empty(), found) {
        (true, _) => output,
        (false, true) => output.toned("Match", "The hash is the one you expected", Tone::Good),
        (false, false) => output.toned("No match", "None of these is the hash you expected", Tone::Bad),
    })
}

pub fn uuid(job: &Job) -> Result<Output> {
    let s = &job.settings;
    let given = job.text.trim();
    if !given.is_empty() {
        let id = Uuid::try_parse(given).context("This isn’t a UUID")?;
        let kind = match id.get_version_num() {
            1 => "1, time and network card",
            3 => "3, MD5 of a name",
            4 => "4, random",
            5 => "5, SHA-1 of a name",
            6 => "6, time, sortable",
            7 => "7, time, sortable",
            _ if id.is_nil() => "none, all zeros",
            _ if id.is_max() => "none, all ones",
            _ => "custom",
        };
        let mut output = Output::default().row("UUID", id.to_string()).row("Version", kind);
        if let Some(time) = id.get_timestamp() {
            let (seconds, nanoseconds) = time.to_unix();
            output = output.row("Created", Timestamp::new(seconds as i64, nanoseconds as i32)?.to_string());
        }
        return Ok(output.row("As a number", id.as_u128().to_string()).row("URN", id.urn().to_string()));
    }
    let new = || if s.is("version", "7") { Uuid::now_v7() } else { Uuid::new_v4() };
    let ids = (0..s.number("count") as usize).map(|_| new()).map(|id| match s.get("style") {
        "upper" => id.to_string().to_uppercase(),
        "compact" => id.simple().to_string(),
        _ => id.to_string(),
    });
    Ok(Output::text(ids.collect::<Vec<_>>().join("\n")))
}

fn has_valid_signature(algorithm: &str, signed: &str, signature: &[u8], secret: &str) -> Option<bool> {
    macro_rules! verify {
        ($hash:ty) => {{
            let mut mac = Hmac::<$hash>::new_from_slice(secret.as_bytes()).ok()?;
            mac.update(signed.as_bytes());
            Some(mac.verify_slice(signature).is_ok())
        }};
    }
    match algorithm {
        "HS256" => verify!(Sha256),
        "HS384" => verify!(Sha384),
        "HS512" => verify!(Sha512),
        _ => None,
    }
}

pub fn decode_jwt(job: &Job) -> Result<Output> {
    let token = job.text.trim().trim_start_matches("Bearer ").trim();
    if token.is_empty() {
        return Ok(Output::default());
    }
    let parts: Vec<_> = token.split('.').collect();
    ensure!(parts.len() == 3, "A token has three parts with dots between them. This has {}", parts.len());
    let bytes =
        |part: &str| URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).context("The token is damaged");
    let object = |part: &str| -> Result<Value> {
        serde_json::from_slice(&bytes(part)?).context("The token is damaged")
    };
    let (header, claims) = (object(parts[0])?, object(parts[1])?);
    let algorithm = header["alg"].as_str().unwrap_or("none");
    let now = Timestamp::now();
    let time =
        |claim: &str| claims[claim].as_f64().and_then(|seconds| Timestamp::from_second(seconds as i64).ok());
    let mut output = Output::text(format!("{header:#}\n\n{claims:#}")).row("Algorithm", algorithm);
    output = match (time("exp"), time("nbf")) {
        (Some(end), _) if end <= now => {
            output.toned("Status", format!("Expired {}", inspect::relative(end, now)), Tone::Bad)
        }
        (_, Some(start)) if start > now => {
            output.toned("Status", format!("Starts to work {}", inspect::relative(start, now)), Tone::Bad)
        }
        (Some(end), _) => {
            output.toned("Status", format!("Expires {}", inspect::relative(end, now)), Tone::Good)
        }
        (None, _) => output.row("Status", "Never expires"),
    };
    let secret = job.settings.get("secret");
    let check =
        has_valid_signature(algorithm, &format!("{}.{}", parts[0], parts[1]), &bytes(parts[2])?, secret);
    output = match check {
        _ if algorithm.eq_ignore_ascii_case("none") => {
            output.toned("Signature", "This token isn’t signed", Tone::Bad)
        }
        None => {
            output.row("Signature", format!("{algorithm} needs a public key, which this tool can’t check"))
        }
        Some(_) if secret.is_empty() => output.row("Signature", "Enter the secret to check it"),
        Some(true) => output.toned("Signature", "Matches the secret", Tone::Good),
        Some(false) => output.toned("Signature", "Doesn’t match the secret", Tone::Bad),
    };
    for (claim, label) in [
        ("iss", "Issued by"),
        ("sub", "Subject"),
        ("aud", "Audience"),
        ("iat", "Issued"),
        ("nbf", "Valid from"),
        ("exp", "Expires"),
    ] {
        let value = match (&claims[claim], time(claim)) {
            (Value::Null, _) => continue,
            (_, Some(time)) => time.to_string(),
            (Value::String(text), _) => text.clone(),
            (other, _) => other.to_string(),
        };
        output = output.row(label, value);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_the_published_ones() {
        let [md5, sha1, sha256, ..] = digests(&b"abc"[..], |_| Ok(())).unwrap();
        assert_eq!(md5.1, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(sha1.1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha256.1, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn checks_token_signatures() {
        // The example from jwt.io.
        let token = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ";
        let signature = URL_SAFE_NO_PAD.decode("SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c").unwrap();
        assert_eq!(has_valid_signature("HS256", token, &signature, "your-256-bit-secret"), Some(true));
        assert_eq!(has_valid_signature("HS256", token, &signature, "wrong"), Some(false));
        assert_eq!(has_valid_signature("RS256", token, &signature, "x"), None);
    }
}
