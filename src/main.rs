//! Nitty: navegador web dentro do terminal kitty.

mod ai;
mod app;
mod bench;
mod block;
mod clipboard;
mod downloads;
mod engine;
mod fdm;
mod firefox;
mod input;
mod nss;
mod power;
mod privacy;
mod screen;
mod store;
mod term;
mod ui;
mod url;
mod vault;
mod video;
mod vpn;
mod window;

use ai::Settings;
use app::App;
use block::Blocker;
use downloads::Prefs;
use engine::{Engine, Shared};
use input::Parser;
use power::Power;
use screen::Screen;
use std::{
    fs,
    io::{self, IsTerminal, Write},
    os::{fd::AsRawFd, unix::fs::PermissionsExt},
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};
use store::Store;
use term::{Term, WAKE_CLOSED, WAKE_REDRAW};
use vault::Vault;
use vpn::Vpn;
use zeroize::Zeroizing;

const HELP: &str = "\
nitty — navegador web dentro do kitty

uso: nitty [endereço ou busca]
     nitty --importar-firefox [PERFIL]   traz favoritos e cookies
     nitty --importar-senhas [PERFIL]    traz as senhas do Firefox para o cofre
     nitty --bench SEGUNDOS [endereço]   mede FPS, latência, CPU e memória

teclas: f mostra os links · o abre endereço · t nova aba · ? lista todas
        Ctrl+Q sai

variáveis: NITTY_PROFILE  pasta do perfil
           NITTY_DOWNLOADS  pasta dos arquivos baixados
           NITTY_FPS      quadros por segundo (padrão: 60 na tomada, 30 na bateria)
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
    let profile = args.get(1).map(PathBuf::from);
    let command = args.first().map_or("", String::as_str);
    if command == "--importar-firefox" || command == "--importar-senhas" {
        let result = if command == "--importar-senhas" {
            import_passwords(profile)
        } else {
            import_firefox(engine, profile)
        };
        match result {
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
    // Restos de um fechamento forçado; a trava indica outro Nitty aberto.
    if profile.join("SingletonLock").symlink_metadata().is_err() {
        privacy::forget(&profile);
    }
    engine.start(&profile, &out.log)?;
    term.enter()?;
    let fps = std::env::var("NITTY_FPS").ok().and_then(|v| v.parse().ok());
    // `NITTY_POWER_DIR` simula a tomada nos testes.
    let supplies = std::env::var_os("NITTY_POWER_DIR")
        .map_or_else(|| "/sys/class/power_supply".into(), PathBuf::from);
    let power = Power::new(supplies, fps);
    let size = term.size()?;
    let screen = Screen::new(term.writer()?, seconds.is_some());
    // Antes de qualquer conexão. Sem conseguir proteger, não abre.
    let mut vpn = Vpn::new(data.join("vpn"));
    if vpn.was_on() {
        engine::set_proxy(Some(vpn.reserve()?))?;
        vpn.connect();
    } else {
        engine::set_proxy(None)?;
    }
    let blocker = Blocker::new(store.ads_allowed()?);
    blocker.start(data.join("listas"));
    let shared = Shared::new(size.page(), screen, power.fps(), blocker);
    shared.open(&url::to_url(target), false)?;
    let mut app = App::new(
        shared.clone(),
        size,
        store,
        Vault::new(data.join("cofre")),
        power,
        Settings::new(data.join("ia.json")),
        vpn,
        Prefs::new(data.join("baixar.json"), download_dir()?),
    );
    let report = event_loop(&mut term, &mut app, seconds)?;
    app.window.set_fullscreen(false);
    shared.screen.lock().unwrap().cleanup();
    term::restore();
    engine.stop();
    privacy::forget(&profile);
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
        let dir = dir("XDG_STATE_HOME", ".local/state")?;
        // Separado: o Chromium recria o arquivo dele ao iniciar.
        let log = dir.join("chromium.log");
        let file = fs::File::create(dir.join("nitty.log"))?;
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

fn download_dir() -> io::Result<PathBuf> {
    let configured = std::env::var_os("NITTY_DOWNLOADS")
        .map(PathBuf::from)
        .or_else(|| {
            let out = Command::new("xdg-user-dir").arg("DOWNLOAD").output().ok()?;
            Some(PathBuf::from(String::from_utf8(out.stdout).ok()?.trim()))
        })
        .filter(|p| p.is_absolute());
    let dir = match configured {
        Some(dir) => dir,
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Downloads"),
    };
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Pergunta uma senha no terminal, sem mostrá-la.
fn ask_secret(question: &str) -> io::Result<String> {
    let mut tty = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")?;
    write!(tty, "{question}: ")?;
    let fd = tty.as_raw_fd();
    let mut old: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut old) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut hidden = old;
    hidden.c_lflag &= !libc::ECHO;
    unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &hidden) };
    let mut line = String::new();
    let read = io::BufRead::read_line(&mut io::BufReader::new(&tty), &mut line);
    unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &old) };
    writeln!(tty)?;
    read?;
    line.truncate(line.trim_end_matches(['\r', '\n']).len());
    Ok(line)
}

fn firefox_profile(given: Option<PathBuf>) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME não definido")?);
    given
        .or_else(|| firefox::find_profile(&home))
        .ok_or_else(|| "nenhum perfil do Firefox encontrado".into())
}

fn import_passwords(profile: Option<PathBuf>) -> Result<String, Box<dyn std::error::Error>> {
    let source = firefox_profile(profile)?;
    let ask = || ask_secret("Senha principal do Firefox");
    let (logins, skipped) = firefox::read_logins(&source, ask)?;
    let (data, _) = data_dirs()?;
    let mut vault = Vault::new(data.join("cofre"));
    if vault.exists() {
        vault.unlock(&Zeroizing::new(ask_secret(
            "Senha mestra do cofre do Nitty",
        )?))?;
    } else {
        println!(
            "Crie a senha mestra do cofre do Nitty, com {} caracteres ou mais.\n\
             Ela não pode ser recuperada: sem ela, as senhas do cofre se perdem.",
            vault::MIN_MASTER
        );
        let master = Zeroizing::new(ask_secret("Senha mestra")?);
        if *master != *Zeroizing::new(ask_secret("Repita a senha mestra")?) {
            return Err("as senhas não são iguais; nada foi importado".into());
        }
        vault.create(&master)?;
    }
    let total = logins.len();
    let changed = vault.put(logins)?;
    Ok(format!(
        "{changed} de {total} senhas importadas ou atualizadas no cofre.\n\
         {skipped} ignoradas (sites sem https ou autenticação HTTP)."
    ))
}

fn import_firefox(
    mut engine: Engine,
    profile: Option<PathBuf>,
) -> Result<String, Box<dyn std::error::Error>> {
    let source = firefox_profile(profile)?;
    let found = firefox::read(&source)?;
    let out = Redirected::new()?;
    let (data, chromium) = data_dirs()?;
    engine.start(&chromium, &out.log)?;
    let cookies = engine.import_cookies(&found.cookies);
    engine.stop();
    let cookies = cookies?;
    Store::open(&data.join("nitty.db"))?.import(&found.bookmarks)?;
    Ok(format!(
        "Importado do Firefox:\n  {} favoritos\n  \
         {cookies} de {} cookies\n  {} cookies ignorados (contêineres ou particionados)",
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
                    if let Ok(mut new) = term.size() {
                        new.bars = app.size.bars;
                        if new != app.size {
                            app.resized(new)?;
                        }
                    }
                }
                _ => quit = true,
            }
        }
        for event in parser.feed(&buf[..n]) {
            quit |= app.event(event)?;
        }
        app.requests();
        app.poll_power();
        app.poll_vpn();
        app.poll_search();
        app.poll_files();
        app.poll_fullscreen()?;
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
            app.window.set_fullscreen(false);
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
