//! Entrega downloads ao Free Download Manager pela ponte que ele instala para
//! as extensões de navegador: mensagens JSON precedidas do tamanho.

use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

/// `NITTY_FDM` indica uma ponte falsa nos testes.
fn host() -> PathBuf {
    std::env::var_os("NITTY_FDM").map_or_else(
        || "/opt/freedownloadmanager/wenativehost".into(),
        PathBuf::from,
    )
}

const LIMIT: u32 = 1 << 20;

pub fn is_installed() -> bool {
    host().exists()
}

/// O FDM abre a janela dele, que pergunta a pasta. Cookies não são enviados.
pub fn send(url: &str, referrer: &str, name: &str) -> Result<(), String> {
    let mut host = Command::new(host())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("FDM: {e}"))?;
    let mut input = host.stdin.take().unwrap();
    let mut output = host.stdout.take().unwrap();
    let (tx, answers) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(message) = read(&mut output) {
            if tx.send(message).is_err() {
                break;
            }
        }
    });
    let mut talk = || -> Result<(), String> {
        let hello = json!({"api_version": "1", "browser": "Chrome"});
        let hello = json!({"id": "1", "type": "handshake", "handshake": hello});
        write(&mut input, &hello).map_err(|e| format!("FDM: {e}"))?;
        // Se estiver fechado, a ponte o abre antes de responder.
        let answer = answers
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| "o FDM não respondeu")?;
        check(&answer)?;
        let download = json!({
            "url": url,
            "originalUrl": url,
            "httpReferer": referrer,
            "userAgent": user_agent(),
            "httpCookies": "",
            "suggestedName": name,
        });
        let request = json!({
            "id": "2",
            "type": "create_downloads",
            "create_downloads": {"downloads": [download]},
        });
        write(&mut input, &request).map_err(|e| format!("FDM: {e}"))?;
        // Só responde depois que o usuário decide na janela dele: um erro
        // aparece logo, e o silêncio quer dizer que ela abriu.
        match answers.recv_timeout(Duration::from_secs(3)) {
            Ok(answer) => check(&answer),
            Err(_) => Ok(()),
        }
    };
    let result = talk();
    drop(input);
    // Encerra sozinha ao perder a entrada.
    std::thread::sleep(Duration::from_millis(300));
    let _ = host.kill();
    let _ = host.wait();
    result
}

fn user_agent() -> String {
    format!(
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
         Chrome/{}.0.0.0 Safari/537.36",
        cef::sys::CHROME_VERSION_MAJOR
    )
}

fn check(answer: &Value) -> Result<(), String> {
    match answer["error"].as_str() {
        Some(e) if !e.is_empty() => Err(format!("o FDM recusou: {e}")),
        _ => Ok(()),
    }
}

fn write(to: &mut impl Write, message: &Value) -> io::Result<()> {
    let text = message.to_string();
    to.write_all(&(text.len() as u32).to_ne_bytes())?;
    to.write_all(text.as_bytes())?;
    to.flush()
}

fn read(from: &mut impl Read) -> io::Result<Value> {
    let mut size = [0; 4];
    from.read_exact(&mut size)?;
    let size = u32::from_ne_bytes(size);
    if size > LIMIT {
        return Err(io::Error::other("mensagem grande demais"));
    }
    let mut text = vec![0; size as usize];
    from.read_exact(&mut text)?;
    Ok(serde_json::from_slice(&text)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        let mut wire = vec![];
        write(&mut wire, &json!({"nome": "ação"})).unwrap();
        assert_eq!(read(&mut wire.as_slice()).unwrap()["nome"], "ação");
        assert!(read(&mut [255u8, 255, 255, 255].as_slice()).is_err());
        assert!(check(&json!({"error": ""})).is_ok());
        assert!(check(&json!({"error": "x"})).is_err());
    }
}
