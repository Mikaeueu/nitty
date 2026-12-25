//! Nitty: navegador web dentro do terminal kitty.

mod bench;
mod engine;
mod input;
mod screen;
mod term;

use cef::ImplBrowserHost;
use engine::{Engine, Mouse, Page, Shared};
use input::{CTRL, Event, KeyKind, Parser};
use screen::Screen;
use std::{
    fs,
    io::{self, IsTerminal},
    os::fd::AsRawFd,
    path::PathBuf,
    time::{Duration, Instant},
};
use term::{BAR_ROWS, Size, Term, WAKE_CLOSED, WAKE_REDRAW};
use unicode_width::UnicodeWidthChar;

const HOME: &str = "https://duckduckgo.com/";
const HELP: &str = "\
nitty — navegador web dentro do kitty

uso: nitty [endereço ou busca]
     nitty --bench SEGUNDOS [endereço]   mede FPS, latência, CPU e memória

teclas: Ctrl+Q sai · Alt+← volta · Alt+→ avança · F5 recarrega

variáveis: NITTY_PROFILE  pasta do perfil
           NITTY_FPS      limite de quadros (padrão 60)
           NITTY_FLAGS    opções extras do Chromium, separadas por espaço";

fn main() {
    let flags = std::env::var("NITTY_FLAGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(|f| f.trim_start_matches("--").to_owned())
        .collect();
    let engine = match Engine::bootstrap(flags) {
        Ok(engine) => engine,
        Err(code) => std::process::exit(code),
    };
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return;
    }
    let mut seconds = None;
    if args.first().is_some_and(|a| a == "--bench") {
        seconds = args.get(1).and_then(|s| s.parse().ok());
        if seconds.is_none() {
            eprintln!("{HELP}");
            std::process::exit(2);
        }
        args.drain(..2);
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        term::restore();
        default_hook(info);
    }));
    match run(engine, &args.join(" "), seconds) {
        Ok(Some(report)) => println!("{report}"),
        Ok(None) => {}
        Err(e) => {
            term::restore();
            println!("nitty: {e}");
            std::process::exit(1);
        }
    }
}

/// Transforma o que foi digitado em endereço ou busca.
fn to_url(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return HOME.into();
    }
    if text.contains("://") || text.starts_with("about:") || text.starts_with("data:") {
        return text.into();
    }
    if let Ok(path) = fs::canonicalize(text)
        && path.is_file()
    {
        return format!("file://{}", encode(&path.to_string_lossy(), b"/"));
    }
    let host = text.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.split(':').next().unwrap_or("");
    if name == "localhost"
        || name
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
    {
        return format!("http://{text}");
    }
    if !text.contains(char::is_whitespace) && name.contains('.') && !name.ends_with('.') {
        return format!("https://{text}");
    }
    format!("https://duckduckgo.com/?q={}", encode(text, b""))
}

fn encode(text: &str, keep: &[u8]) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || keep.contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn dir(var: &str, fallback: &str) -> io::Result<PathBuf> {
    let base = std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(fallback)))
        .ok_or_else(|| io::Error::other("HOME não definido"))?;
    let path = base.join("nitty");
    fs::create_dir_all(&path)?;
    Ok(path)
}

fn run(
    mut engine: Engine,
    target: &str,
    seconds: Option<u64>,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("precisa rodar em um terminal".into());
    }
    if std::env::var_os("KITTY_WINDOW_ID").is_none() || std::env::var_os("TMUX").is_some() {
        return Err("rode direto no kitty (sem tmux): é ele que desenha as páginas".into());
    }
    let mut term = Term::open()?;
    let mut size = term.size()?;

    // O Chromium escreve avisos em stdout/stderr, o que estragaria a tela.
    let log = dir("XDG_STATE_HOME", ".local/state")?.join("nitty.log");
    let log_file = fs::File::create(&log)?;
    let saved_out = unsafe { libc::fcntl(1, libc::F_DUPFD_CLOEXEC, 3) };
    unsafe {
        libc::dup2(log_file.as_raw_fd(), 1);
        libc::dup2(log_file.as_raw_fd(), 2);
    }
    let result = (|| {
        let profile = match std::env::var_os("NITTY_PROFILE") {
            Some(p) => {
                fs::create_dir_all(&p)?;
                fs::canonicalize(p)?
            }
            None => dir("XDG_DATA_HOME", ".local/share")?,
        };
        engine.start(&profile, &log)?;
        term.enter()?;
        let shared = Shared::new(size.page(), Screen::new(term.writer()?, seconds.is_some()));
        let fps = std::env::var("NITTY_FPS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        engine.open(&shared, &to_url(target), fps)?;
        let report = event_loop(&mut term, &shared, &mut size, seconds)?;
        shared.screen.lock().unwrap().cleanup();
        term::restore();
        engine.stop();
        Ok(report)
    })();
    unsafe { libc::dup2(saved_out, 1) };
    result
}

fn event_loop(
    term: &mut Term,
    shared: &Shared,
    size: &mut Size,
    seconds: Option<u64>,
) -> io::Result<Option<String>> {
    const WARMUP: Duration = Duration::from_secs(3);
    let started = Instant::now();
    let mut bench = None;
    let mut report = None;
    let mut last_probe = Instant::now();

    let mut parser = Parser::default();
    let mut mouse = Mouse::default();
    let mut buf = [0; 4096];
    let mut bar = String::new();
    let mut fps = (Instant::now(), 0, 0);
    let mut closing: Option<Instant> = None;
    loop {
        let timeout = if seconds.is_some() { 20 } else { 500 };
        let (n, wakes) = term.wait(&mut buf, timeout)?;
        let mut quit = false;
        for w in wakes {
            match w {
                WAKE_CLOSED => return Ok(report),
                WAKE_REDRAW => {}
                w if i32::from(w) == libc::SIGWINCH => {
                    if let Ok(new) = term.size()
                        && new != *size
                    {
                        *size = new;
                        *shared.size.lock().unwrap() = new.page();
                        bar.clear();
                        shared.screen.lock().unwrap().resized()?;
                        if let Some(host) = shared.host() {
                            host.was_resized();
                        }
                    }
                }
                _ => quit = true,
            }
        }
        for event in parser.feed(&buf[..n]) {
            quit |= handle(event, shared, &mut mouse, size)?;
        }
        if let Some(secs) = seconds {
            if bench.is_none() && report.is_none() && started.elapsed() > WARMUP {
                if let Some(stats) = &mut shared.screen.lock().unwrap().stats {
                    *stats = Default::default();
                }
                bench = Some(bench::Bench::begin());
            }
            if bench.is_some() && last_probe.elapsed() > Duration::from_millis(230) {
                last_probe = Instant::now();
                if let Some(host) = shared.host() {
                    shared.screen.lock().unwrap().start_probe();
                    mouse.send(&host, 0, (200, 200), 0, false, false);
                    mouse.send(&host, 0, (200, 200), 0, false, true);
                }
            }
            if started.elapsed() > WARMUP + Duration::from_secs(secs)
                && let Some(b) = bench.take()
            {
                let screen = shared.screen.lock().unwrap();
                report = screen.stats.as_ref().map(|s| b.finish(s, size.page()));
                quit = true;
            }
        }
        if quit && closing.is_none() {
            closing = Some(Instant::now());
            match shared.host() {
                Some(host) => host.close_browser(1),
                None => return Ok(report),
            }
        }
        // Página que se recusa a fechar não prende o terminal.
        if closing.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            shared.screen.lock().unwrap().cleanup();
            term::restore();
            std::process::exit(0);
        }

        let mut screen = shared.screen.lock().unwrap();
        if fps.0.elapsed() >= Duration::from_millis(1000) {
            let shown = screen.shown_total;
            let rate = (shown - fps.1) as f64 / fps.0.elapsed().as_secs_f64();
            fps = (Instant::now(), shown, rate.round() as u64);
        }
        let page = shared.page.lock().unwrap().clone();
        let new_bar = draw_bar(&page, fps.2, size.cols as usize);
        if new_bar != bar {
            screen.write(new_bar.as_bytes())?;
            bar = new_bar;
        }
    }
}

/// Trata um evento; devolve `true` para sair.
fn handle(event: Event, shared: &Shared, mouse: &mut Mouse, size: &Size) -> io::Result<bool> {
    match event {
        Event::Graphics { id, message } => shared.screen.lock().unwrap().ack(id, &message)?,
        Event::Key {
            vk,
            mods,
            kind,
            text,
            ..
        } => {
            const Q: i32 = 0x51;
            const LEFT: i32 = 0x25;
            const RIGHT: i32 = 0x27;
            const F5: i32 = 0x74;
            // 7 = Shift, Alt e Ctrl; ignora Caps Lock e Num Lock.
            match (vk, mods & 7) {
                (Q, CTRL) => return Ok(kind == KeyKind::Press),
                (LEFT, input::ALT) | (RIGHT, input::ALT) | (F5, 0) => {
                    if kind == KeyKind::Press {
                        shared.with_browser(|b| {
                            use cef::ImplBrowser;
                            match vk {
                                LEFT => b.go_back(),
                                RIGHT => b.go_forward(),
                                _ => b.reload(),
                            }
                        });
                    }
                }
                _ => {
                    if let Some(host) = shared.host() {
                        engine::send_key(&host, vk, mods, kind, &text);
                    }
                }
            }
        }
        Event::Mouse {
            button,
            x,
            y,
            mods,
            motion,
            release,
        } => {
            let y = y - (BAR_ROWS * size.cell_h) as i32;
            if (y >= 0 || release || motion)
                && let Some(host) = shared.host()
            {
                mouse.send(&host, button, (x, y), mods, motion, release);
            }
        }
    }
    Ok(false)
}

fn draw_bar(page: &Page, fps: u64, cols: usize) -> String {
    let state = if page.error.is_some() {
        "✗"
    } else if page.loading {
        "…"
    } else {
        "●"
    };
    let detail = page.error.as_ref().unwrap_or(&page.url);
    let left = fit(
        &format!(" {state} {} — {detail}", page.title),
        cols.saturating_sub(9),
    );
    let right = format!("{fps:>4} fps ");
    let text = fit(&format!("{left}{right}"), cols);
    format!("\x1b[1;1H\x1b[0;7m{text}\x1b[0m")
}

/// Ajusta o texto à largura. Remove caracteres de controle: título e endereço
/// vêm do site e não podem injetar comandos no terminal.
fn fit(text: &str, cols: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let Some(w) = c.width() else { continue };
        if used + w > cols {
            break;
        }
        used += w;
        out.push(c);
    }
    out.push_str(&" ".repeat(cols - used));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        for (i, o) in [
            ("", HOME),
            ("youtube.com", "https://youtube.com"),
            ("https://a.b/c", "https://a.b/c"),
            ("localhost:3000/x", "http://localhost:3000/x"),
            (
                "receita de pão",
                "https://duckduckgo.com/?q=receita%20de%20p%C3%A3o",
            ),
            ("rust", "https://duckduckgo.com/?q=rust"),
        ] {
            assert_eq!(to_url(i), o);
        }
    }

    #[test]
    fn titles_cannot_inject_escapes() {
        let out = fit("a\x1b]0;x\x07b\u{9b}c", 10);
        assert!(!out.chars().any(char::is_control));
        assert_eq!(fit("日本語", 5), "日本 ");
    }
}
