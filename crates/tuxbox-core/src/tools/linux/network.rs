//! Saved Wi-Fi networks, from NetworkManager.

use anyhow::{Context, Result};

use crate::{
    engine::command,
    job::Monitor,
    tools::{
        network::{Password, Wifi},
        output,
    },
};

/// Splits a line of `nmcli -t`, where colons inside values have a backslash.
fn fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ':' => fields.push(String::new()),
            '\\' => fields.last_mut().expect("never empty").extend(chars.next()),
            c => fields.last_mut().expect("never empty").push(c),
        }
    }
    fields
}

/// Saved Wi-Fi networks as `(id, name)`, the connected one first.
pub fn saved() -> Vec<(String, String)> {
    let list =
        output("nmcli", &["-t", "-f", "ACTIVE,UUID,TYPE,NAME", "connection", "show"]).unwrap_or_default();
    let mut networks: Vec<_> =
        list.lines().map(fields).filter(|f| f.len() == 4 && f[2] == "802-11-wireless").collect();
    networks.sort_by_key(|f| f[0] != "yes");
    networks.into_iter().map(|f| (f[1].clone(), f[3].clone())).collect()
}

pub fn wifi(id: &str, monitor: &Monitor) -> Result<Wifi> {
    let get = |field: &str| -> Result<String> {
        let mut nmcli = command("nmcli");
        nmcli.args(["-s", "-g", field, "connection", "show", "uuid", id]);
        let text = monitor.exec(&mut nmcli).context("NetworkManager didn’t share this network")?;
        Ok(fields(String::from_utf8_lossy(&text).trim_end()).join(":"))
    };
    let password = match get("802-11-wireless-security.key-mgmt")?.as_str() {
        "" => Password::None,
        "none" => Password::Shared("WEP", get("802-11-wireless-security.wep-key0")?),
        "wpa-psk" | "sae" => Password::Shared("WPA", get("802-11-wireless-security.psk")?),
        _ => Password::Personal,
    };
    let is_hidden = get("802-11-wireless.hidden")? == "yes";
    Ok(Wifi { name: get("802-11-wireless.ssid")?, is_hidden, password })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_nmcli_lines() {
        assert_eq!(fields(r"yes:1-2:wifi:Caf\: 5\\G"), ["yes", "1-2", "wifi", r"Caf: 5\G"]);
    }
}
