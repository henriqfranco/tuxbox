//! Saved Wi-Fi networks, from the profiles that Windows keeps.

use std::fs;

use anyhow::{Context, Result, ensure};
use windows::Networking::Connectivity::NetworkInformation;

use super::{elements, run_as_admin, system_program, text_in};
use crate::{
    engine::command,
    job::Monitor,
    tools::network::{Password, Wifi},
};

/// Saves profiles as XML in a private folder and returns their texts. Unlike the lists that `netsh` prints, they are
/// the same in every language.
fn export(args: &[&str], monitor: &Monitor) -> Result<Vec<String>> {
    let work = tempfile::tempdir()?;
    let mut netsh = command(system_program("netsh.exe"));
    netsh.args(["wlan", "export", "profile"]).args(args);
    netsh.arg(format!("folder={}", work.path().display()));
    monitor.exec(&mut netsh).context("Windows didn’t share the Wi-Fi networks")?;
    Ok(read(work.path()))
}

fn read(folder: &std::path::Path) -> Vec<String> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    files.filter_map(|file| fs::read_to_string(file.path()).ok()).collect()
}

/// Saved Wi-Fi networks as `(id, name)`, the connected one first.
pub fn saved() -> Vec<(String, String)> {
    let profiles = export(&[], &Monitor::default()).unwrap_or_default();
    let connected =
        NetworkInformation::GetInternetConnectionProfile().and_then(|profile| profile.ProfileName());
    let connected = connected.unwrap_or_default().to_string();
    let mut saved: Vec<_> =
        profiles.iter().filter_map(|xml| Some((text_in(xml, "name")?, name(xml)?))).collect();
    saved.sort_by_key(|(id, name)| (*id != connected, name.to_lowercase()));
    saved.dedup();
    saved
}

/// The name that the router sends, which can differ from the one of the profile.
fn name(xml: &str) -> Option<String> {
    text_in(elements(xml, "SSID").next()?, "name")
}

fn parse(xml: &str) -> Result<Wifi> {
    let get = |tag: &str| text_in(xml, tag).unwrap_or_default();
    let key = get("keyMaterial");
    let password = match get("authentication").as_str() {
        _ if get("useOneX") == "true" => Password::Personal,
        "open" | "shared" if get("encryption") == "WEP" => Password::Shared("WEP", key),
        "open" | "OWE" => Password::None,
        _ => Password::Shared("WPA", key),
    };
    let name = name(xml).context("This network has no name")?;
    Ok(Wifi { name, is_hidden: get("nonBroadcast") == "true", password })
}

pub fn wifi(id: &str, monitor: &Monitor) -> Result<Wifi> {
    let profile = format!("name={id}");
    let texts = export(&[&profile, "key=clear"], monitor)?;
    let xml = texts.first().context("Windows doesn’t know this network any more")?;
    if text_in(xml, "protected").as_deref() != Some("true") {
        return parse(xml);
    }
    // Only an administrator sees passwords that someone else saved.
    ensure!(!id.contains('"') && !id.ends_with('\\'), "Windows keeps the password of this network to itself");
    monitor.message("Waiting for your permission");
    let work = tempfile::tempdir()?;
    let args = format!("wlan export profile \"{profile}\" key=clear \"folder={}\"", work.path().display());
    run_as_admin(&system_program("netsh.exe"), &args)?;
    let texts = read(work.path());
    let xml = texts.first().context("Windows didn’t share the password")?;
    ensure!(text_in(xml, "protected").as_deref() != Some("true"), "Windows didn’t share the password");
    parse(xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_profile() {
        let xml = "<WLANProfile><name>Home 2</name><SSIDConfig><SSID><hex>00</hex><name>Tom &amp; Mia</name></SSID>\
                   <nonBroadcast>true</nonBroadcast></SSIDConfig><MSM><security><authEncryption>\
                   <authentication>WPA2PSK</authentication><encryption>AES</encryption><useOneX>false</useOneX>\
                   </authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected>\
                   <keyMaterial>a&lt;b\"c</keyMaterial></sharedKey></security></MSM></WLANProfile>";
        let wifi = parse(xml).unwrap();
        assert_eq!((wifi.name.as_str(), wifi.is_hidden), ("Tom & Mia", true));
        assert!(matches!(wifi.password, Password::Shared("WPA", key) if key == "a<b\"c"));
        let open = xml.replace("WPA2PSK", "open").replace("AES", "none");
        assert!(matches!(parse(&open).unwrap().password, Password::None));
        let work = xml.replace("<useOneX>false", "<useOneX>true");
        assert!(matches!(parse(&work).unwrap().password, Password::Personal));
    }
}
