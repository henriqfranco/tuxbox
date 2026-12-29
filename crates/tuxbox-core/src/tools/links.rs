//! Taking the tracking out of links.

use std::sync::LazyLock;

use anyhow::Result;
use fancy_regex::Regex;
use url::Url;

use crate::job::{Job, Output};

/// Parameters that only identify where a visitor came from. A trailing `*` matches any ending.
const TRACKING: &[&str] = &[
    "utm_*",
    "mtm_*",
    "pk_*",
    "piwik_*",
    "matomo_*",
    "hsa_*",
    "ga_*",
    "_ga",
    "_gl",
    "fbclid",
    "fb_action_ids",
    "fb_action_types",
    "fb_ref",
    "fb_source",
    "gclid",
    "gclsrc",
    "dclid",
    "gbraid",
    "wbraid",
    "gad_source",
    "gad_campaignid",
    "srsltid",
    "msclkid",
    "yclid",
    "ysclid",
    "ttclid",
    "twclid",
    "li_fat_id",
    "igshid",
    "igsh",
    "mc_cid",
    "mc_eid",
    "mkt_tok",
    "_hsenc",
    "_hsmi",
    "__hssc",
    "__hstc",
    "__hsfp",
    "hsctatracking",
    "vero_id",
    "vero_conv",
    "oly_enc_id",
    "oly_anon_id",
    "rb_clickid",
    "s_cid",
    "wickedid",
    "ref_src",
    "ref_url",
    "cmpid",
    "irclickid",
    "irgwc",
    "_branch_match_id",
    "_openstat",
    "spm",
    "scm",
    "trk",
    "trackingid",
    "at_medium",
    "at_campaign",
    "guccounter",
    "guce_referrer",
    "guce_referrer_sig",
];
/// The same for parameters that mean something else on other sites.
const ON_SITE: &[(&str, &[&str])] = &[
    ("youtube.com", &["si", "feature", "pp", "ab_channel"]),
    ("youtu.be", &["si", "feature"]),
    ("spotify.com", &["si", "context", "nd"]),
    ("x.com", &["s", "t"]),
    ("twitter.com", &["s", "t"]),
    ("tiktok.com", &["_t", "_r", "is_from_webapp", "sender_device", "sender_web_id", "web_id"]),
    ("instagram.com", &["img_index"]),
    ("reddit.com", &["share_id", "rdt"]),
    ("linkedin.com", &["trackingid", "refid", "lipi", "licu"]),
    ("aliexpress.com", &["algo_pvid", "algo_exp_id", "pdp_npi", "gatewayadapt", "aff_*", "sk"]),
    ("ebay.com", &["_trkparms", "_trksid", "campid", "toolid", "customid", "mkevt", "mkcid", "mkrid"]),
    (
        "google.com",
        &["ved", "ei", "sxsrf", "gs_lcp", "gs_lcrp", "sca_esv", "sourceid", "usg", "sa", "iflsig", "uact"],
    ),
];
/// Pages that only send visitors on, and the parameter that holds the real address.
const REDIRECTS: &[(&str, &str, &str)] = &[
    ("google.com", "/url", "q"),
    ("google.com", "/url", "url"),
    ("youtube.com", "/redirect", "q"),
    ("facebook.com", "/l.php", "u"),
    ("l.instagram.com", "/", "u"),
    ("l.threads.com", "/", "u"),
    ("l.threads.net", "/", "u"),
    ("out.reddit.com", "/", "url"),
    ("duckduckgo.com", "/l/", "uddg"),
    ("safelinks.protection.outlook.com", "/", "url"),
    ("steamcommunity.com", "/linkfilter/", "u"),
    ("steamcommunity.com", "/linkfilter/", "url"),
    ("slack-redir.net", "/link", "url"),
    ("linkedin.com", "/redir/redirect", "url"),
    ("linkedin.com", "/safety/go", "url"),
    ("vk.com", "/away.php", "to"),
    ("t.umblr.com", "/redirect", "z"),
    ("medium.com", "/r/", "url"),
];

fn is_on(host: &str, site: &str) -> bool {
    host == site || host.strip_suffix(site).is_some_and(|rest| rest.ends_with('.'))
}

fn matches(name: &str, pattern: &str) -> bool {
    pattern.strip_suffix('*').map_or(name == pattern, |start| name.starts_with(start))
}

/// Cleans one link and adds what was taken out to `removed`. Everything else stays exactly as written.
fn clean(link: &str, unwrap: bool, removed: &mut Vec<String>) -> String {
    let Ok(url) = Url::parse(link) else { return link.to_owned() };
    let host = url.host_str().unwrap_or_default().to_lowercase();
    if unwrap {
        for (site, path, parameter) in REDIRECTS {
            if is_on(&host, site)
                && url.path() == *path
                && let Some((_, target)) = url.query_pairs().find(|(name, _)| name == parameter)
                && target.starts_with("http")
            {
                removed.push(format!("{site} redirect"));
                return clean(&target, true, removed);
            }
        }
    }
    let (address, fragment) =
        link.split_once('#').map_or((link, None), |(address, fragment)| (address, Some(fragment)));
    let (mut address, query) =
        address.split_once('?').map_or((address, ""), |(address, query)| (address, query));
    let is_amazon = host.split('.').any(|part| part == "amazon");
    // Amazon puts its tracking at the end of the path.
    if is_amazon && let Some(position) = address.find("/ref=") {
        removed.push("ref".into());
        address = &address[..position];
    }
    let kept: Vec<_> = query
        .split('&')
        .filter(|pair| {
            let name = pair.split('=').next().unwrap_or_default().to_lowercase();
            let on_site = ON_SITE.iter().filter(|(site, _)| is_on(&host, site)).flat_map(|(_, names)| *names);
            let amazon = [
                "pd_rd_*",
                "pf_rd_*",
                "ref",
                "ref_",
                "tag",
                "linkcode",
                "linkid",
                "qid",
                "sr",
                "crid",
                "sprefix",
                "dib",
                "dib_tag",
                "content-id",
                "ascsubtag",
            ];
            let tracks = TRACKING.iter().chain(on_site).any(|pattern| matches(&name, pattern))
                || is_amazon && amazon.iter().any(|pattern| matches(&name, pattern));
            if tracks {
                removed.push(name);
            }
            !tracks && !pair.is_empty()
        })
        .collect();
    let mut result = address.to_owned();
    if !kept.is_empty() {
        result += &format!("?{}", kept.join("&"));
    }
    match fragment {
        // Text highlights and page positions are useful. Campaign names are not.
        Some(fragment) if !fragment.starts_with("utm_") => result + "#" + fragment,
        _ => result,
    }
}

/// Cleans every link in `text`. Also returns the names of what was removed.
pub fn clean_text(text: &str, unwrap: bool) -> (String, Vec<String>) {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?://[^\s<>"“”]+"#).expect("valid"));
    let (mut result, mut removed, mut position) = (String::new(), Vec::new(), 0);
    for link in LINK.find_iter(text).filter_map(Result::ok) {
        let mut address = link.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', ']', '}']);
        // A bracket at the end belongs to the sentence, unless it was opened in the link.
        while address.ends_with(')') && address.matches(')').count() > address.matches('(').count() {
            address = &address[..address.len() - 1];
        }
        result.push_str(&text[position..link.start()]);
        result.push_str(&clean(address, unwrap, &mut removed));
        position = link.start() + address.len();
    }
    result.push_str(&text[position..]);
    (result, removed)
}

pub fn run(job: &Job) -> Result<Output> {
    if job.text.trim().is_empty() {
        return Ok(Output::default());
    }
    let (text, mut removed) = clean_text(&job.text, job.settings.on("unwrap"));
    let count = removed.len();
    removed.sort();
    removed.dedup();
    let output = Output::text(text);
    Ok(match count {
        0 => output.note("Nothing to remove. These links don’t track you."),
        1 => output.note(format!("Removed {}.", removed[0])),
        count => {
            output.row("Removed", removed.join(", ")).note(format!("Removed {count} pieces of tracking."))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_tracking_and_nothing_else() {
        let clean = |link| clean_text(link, true).0;
        assert_eq!(
            clean("https://a.com/p?id=1&utm_source=x&q=a%20b&fbclid=2#top"),
            "https://a.com/p?id=1&q=a%20b#top"
        );
        assert_eq!(clean("https://a.com/?utm_source=x"), "https://a.com/");
        assert_eq!(
            clean("https://www.youtube.com/watch?v=abc&si=x&t=10"),
            "https://www.youtube.com/watch?v=abc&t=10"
        );
        assert_eq!(clean("https://example.com/?t=1&s=2&si=3"), "https://example.com/?t=1&s=2&si=3");
        assert_eq!(
            clean("https://www.amazon.com.br/Book/dp/123/ref=sr_1_1?qid=9&th=1"),
            "https://www.amazon.com.br/Book/dp/123?th=1"
        );
        assert_eq!(
            clean("(see https://en.wikipedia.org/wiki/Rust_(fungus)?utm_x=1)."),
            "(see https://en.wikipedia.org/wiki/Rust_(fungus))."
        );
    }

    #[test]
    fn follows_redirect_pages_only_to_web_pages() {
        let link = "https://l.facebook.com/l.php?u=https%3A%2F%2Fa.com%2F%3Fx%3D1%26fbclid%3D2&h=abc";
        assert_eq!(clean_text(link, true).0, "https://a.com/?x=1");
        assert_eq!(clean_text(link, false).0, link);
        let odd = "https://www.google.com/url?q=javascript:alert(1)";
        assert_eq!(clean_text(odd, true).0, odd);
        assert_eq!(
            clean_text("https://notgoogle.com/url?q=https://a.com", true).0,
            "https://notgoogle.com/url?q=https://a.com"
        );
    }
}
