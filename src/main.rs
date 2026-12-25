//! Nitty: navegador web dentro do terminal kitty.

mod app;
mod bench;
mod engine;
mod firefox;
mod input;
mod screen;
mod store;
mod term;
mod ui;
mod url;

use app::App;
use engine::{Engine, Shared};
use input::Parser;
use screen::Screen;
use std::{
    fs,
    io::{self, IsTerminal},
    os::{fd::AsRawFd, unix::fs::PermissionsExt},
    path::PathBuf,
    time::{Duration, Instant},
};
use store::Store;
use term::{Term, WAKE_CLOSED, WAKE_REDRAW};

const HELP: &str = "\
nitty — navegador web dentro do kitty

uso: nitty [endereço ou busca]
     nitty --importar-firefox [PERFIL]   traz favoritos, histórico e cookies
     nitty --bench SEGUNDOS [endereço]   mede FPS, latência, CPU e memória

teclas: f mostra os links · o abre endereço · t nova aba · ? lista todas
        Ctrl+Q sai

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
    let import = args.first().is_some_and(|a| a == "--importar-firefox");
    if import {
        match import_firefox(engine, args.get(1).map(PathBuf::from)) {
            Ok(summary) => println!("{summary}"),
            Err(e) => {
                println!("nitty: {e}");
                std::process::exit(1);
            }
        }
        return;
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
    term.size()?;
    let out = Redirected::new()?;
    let (data, profile) = data_dirs()?;
    let store = Store::open(&data.join("nitty.db"))?;
    engine.start(&profile, &out.log)?;
    term.enter()?;
    let fps = std::env::var("NITTY_FPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);
    let size = term.size()?;
    let screen = Screen::new(term.writer()?, seconds.is_some());
    let shared = Shared::new(size.page(), screen, fps);
    shared.open(&url::to_url(target), false)?;
    let mut app = App::new(shared.clone(), size, store);
    let report = event_loop(&mut term, &mut app, seconds)?;
    shared.screen.lock().unwrap().cleanup();
    term::restore();
    engine.stop();
    Ok(report)
}

/// O Chromium escreve avisos em stdout/stderr, o que estragaria a tela.
/// Enquanto este valor existir, os dois vão para o arquivo de log.
struct Redirected {
    log: PathBuf,
    saved_out: i32,
}

impl Redirected {
    fn new() -> io::Result<Self> {
        let log = dir("XDG_STATE_HOME", ".local/state")?.join("nitty.log");
        let file = fs::File::create(&log)?;
        let saved_out = unsafe { libc::fcntl(1, libc::F_DUPFD_CLOEXEC, 3) };
        unsafe {
            libc::dup2(file.as_raw_fd(), 1);
            libc::dup2(file.as_raw_fd(), 2);
        }
        Ok(Self { log, saved_out })
    }
}

impl Drop for Redirected {
    fn drop(&mut self) {
        unsafe {
            libc::dup2(self.saved_out, 1);
            libc::close(self.saved_out);
        }
    }
}

/// Pasta dos dados do Nitty e, dentro dela, a do Chromium. Guardam sessões de
/// login, então só o próprio usuário pode ler.
fn data_dirs() -> io::Result<(PathBuf, PathBuf)> {
    let data = match std::env::var_os("NITTY_PROFILE") {
        Some(p) => {
            fs::create_dir_all(&p)?;
            fs::canonicalize(p)?
        }
        None => dir("XDG_DATA_HOME", ".local/share")?,
    };
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700))?;
    let chromium = data.join("chromium");
    fs::create_dir_all(&chromium)?;
    Ok((data, chromium))
}

fn import_firefox(
    mut engine: Engine,
    profile: Option<PathBuf>,
) -> Result<String, Box<dyn std::error::Error>> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME não definido")?);
    let source = profile
        .or_else(|| firefox::find_profile(&home))
        .ok_or("nenhum perfil do Firefox encontrado")?;
    let found = firefox::read(&source)?;
    let out = Redirected::new()?;
    let (data, chromium) = data_dirs()?;
    engine.start(&chromium, &out.log)?;
    let cookies = engine.import_cookies(&found.cookies);
    engine.stop();
    let cookies = cookies?;
    Store::open(&data.join("nitty.db"))?.import(&found.history, &found.bookmarks)?;
    Ok(format!(
        "Importado do Firefox:\n  {} páginas do histórico\n  {} favoritos\n  \
         {cookies} de {} cookies\n  {} cookies ignorados (contêineres ou particionados)",
        found.history.len(),
        found.bookmarks.len(),
        found.cookies.len(),
        found.skipped
    ))
}

fn event_loop(term: &mut Term, app: &mut App, seconds: Option<u64>) -> io::Result<Option<String>> {
    const WARMUP: Duration = Duration::from_secs(3);
    let started = Instant::now();
    let mut bench = None;
    let mut report = None;
    let mut last_probe = Instant::now();

    let shared = app.shared.clone();
    let mut parser = Parser::default();
    let mut buf = [0; 4096];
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
                        && new != app.size
                    {
                        app.resized(new)?;
                    }
                }
                _ => quit = true,
            }
        }
        for event in parser.feed(&buf[..n]) {
            quit |= app.event(event)?;
        }
        app.requests();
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
                    app.mouse.send(&host, 0, (200, 200), 0, false, false);
                    app.mouse.send(&host, 0, (200, 200), 0, false, true);
                }
            }
            if started.elapsed() > WARMUP + Duration::from_secs(secs)
                && let Some(b) = bench.take()
            {
                let screen = shared.screen.lock().unwrap();
                report = screen.stats.as_ref().map(|s| b.finish(s, app.size.page()));
                quit = true;
            }
        }
        if quit && closing.is_none() {
            closing = Some(Instant::now());
            shared.close_all();
        }
        // Página que se recusa a fechar não prende o terminal.
        if closing.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            shared.screen.lock().unwrap().cleanup();
            term::restore();
            std::process::exit(0);
        }
        app.draw()?;
    }
}
