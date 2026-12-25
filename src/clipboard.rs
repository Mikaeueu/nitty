//! Área de transferência do sistema. O Chromium roda sem janela, e o Wayland
//! só atende janelas em foco; por isso a ponte é feita por fora.

use std::{
    io::Write,
    process::{Command, Stdio},
};
use zeroize::Zeroizing;

fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Texto copiado, se houver.
pub fn read() -> Option<Zeroizing<String>> {
    // `timeout`: o programa dono do texto pode não responder.
    let mut command = Command::new("timeout");
    if is_wayland() {
        command.args(["2", "wl-paste", "--no-newline", "--type", "text"]);
    } else {
        command.args(["2", "xclip", "-selection", "clipboard", "-o"]);
    }
    let out = command.stdin(Stdio::null()).output().ok()?;
    let text = Zeroizing::new(String::from_utf8(out.stdout).ok()?);
    (out.status.success() && !text.is_empty()).then_some(text)
}

pub fn write(text: &str) -> std::io::Result<()> {
    let mut command = if is_wayland() {
        let mut c = Command::new("wl-copy");
        c.args(["--type", "text/plain"]);
        c
    } else {
        let mut c = Command::new("xclip");
        c.args(["-selection", "clipboard", "-i"]);
        c
    };
    // O programa segue em segundo plano, servindo o texto a quem colar.
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child.stdin.take().unwrap().write_all(text.as_bytes())?;
    if child.wait()?.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("a área de transferência recusou"))
    }
}
