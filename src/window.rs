//! Tela cheia da janela do kitty. O kitty não oferece isso a programas, então
//! pedimos ao Hyprland; em outros ambientes, só a barra do Nitty some.

use serde_json::Value;
use std::process::{Command, Stdio};

#[derive(Default)]
pub struct Window {
    /// Janela que nós pusemos em tela cheia, para desfazer depois.
    ours: Option<String>,
}

impl Window {
    pub fn set_fullscreen(&mut self, on: bool) {
        if on {
            // Se já estava em tela cheia, não mexemos nem desfazemos.
            if let Some(address) = find().filter(|_| self.ours.is_none())
                && dispatch(&address, "set")
            {
                self.ours = Some(address);
            }
        } else if let Some(address) = self.ours.take() {
            dispatch(&address, "unset");
        }
    }
}

/// Endereço da janela deste kitty, se não estiver em tela cheia.
fn find() -> Option<String> {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let pid: i64 = std::env::var("KITTY_PID").ok()?.parse().ok()?;
    pick(&query("clients")?, &query("activewindow")?, pid)
}

/// Um kitty pode ter várias janelas; nesse caso, vale a que está em foco.
fn pick(clients: &Value, active: &Value, pid: i64) -> Option<String> {
    let all: Vec<&Value> = clients
        .as_array()?
        .iter()
        .filter(|c| c["pid"] == pid)
        .collect();
    let window = match all[..] {
        [one] => one,
        _ if active["pid"] == pid => active,
        _ => return None,
    };
    let address = window["address"].as_str()?;
    let valid = address.strip_prefix("0x")?;
    (window["fullscreen"] == 0 && valid.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| address.to_owned())
}

fn query(what: &str) -> Option<Value> {
    let out = hyprctl(&["-j", what])?;
    serde_json::from_str(&out).ok()
}

fn dispatch(address: &str, action: &str) -> bool {
    let call = format!(
        "hl.dsp.window.fullscreen({{ mode = 'fullscreen', action = '{action}', \
         window = 'address:{address}' }})"
    );
    let reply = hyprctl(&["dispatch", &call]).unwrap_or_default();
    if reply.trim() != "ok" {
        eprintln!("tela cheia: {}", reply.trim());
    }
    reply.trim() == "ok"
}

fn hyprctl(args: &[&str]) -> Option<String> {
    let out = Command::new("hyprctl")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8(out.stdout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_only_our_window() {
        let w = |pid, address, fullscreen| json!({ "pid": pid, "address": address, "fullscreen": fullscreen });
        let clients = json!([
            w(1, "0xa", 0),
            w(2, "0xb", 0),
            w(2, "0xc", 0),
            w(3, "0xd", 2)
        ]);
        let active = w(2, "0xc", 0);
        assert_eq!(pick(&clients, &active, 1).as_deref(), Some("0xa"));
        assert_eq!(pick(&clients, &active, 2).as_deref(), Some("0xc"));
        assert_eq!(pick(&clients, &w(1, "0xa", 0), 2), None);
        assert_eq!(pick(&clients, &active, 3), None);
        assert_eq!(pick(&json!([w(1, "0x';x", 0)]), &active, 1), None);
    }
}
