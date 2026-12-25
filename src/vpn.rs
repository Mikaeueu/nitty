//! VPN do navegador: Cloudflare WARP pelo `wireproxy`, que roda sem
//! administrador e oferece o túnel como um proxy local.
//!
//! Regra: ligada, nada sai por fora do túnel. O motor e o curl são apontados
//! para o proxy antes de ele existir; se ele cair, as conexões falham.

use crate::term::{WAKE_REDRAW, wake};
use std::{
    fs,
    io::{self, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::{Duration, Instant},
};

pub const TERMS: &str = "https://www.cloudflare.com/application/terms/";
const TRACE: &str = "https://www.cloudflare.com/cdn-cgi/trace";
/// Entrada do WARP em IPv4. O nome do perfil também leva a um IPv6, que falha
/// em redes que só o suportam em parte.
const ENDPOINT: &str = "162.159.192.1:2408";
const RETRY: Duration = Duration::from_secs(10);

/// Porta do proxy, ou zero com a VPN desligada.
static PORT: AtomicU16 = AtomicU16::new(0);

/// Proxy que o curl deve usar; o nome do site também é resolvido no túnel.
pub fn curl_proxy() -> Option<String> {
    let port = PORT.load(Ordering::SeqCst);
    (port != 0).then(|| format!("socks5h://127.0.0.1:{port}"))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Off,
    Connecting,
    On,
    /// Ligada, mas sem conexão: a navegação fica parada.
    Down,
}

pub struct Vpn {
    dir: PathBuf,
    /// Trocado a cada tentativa: a resposta de uma antiga cai no vazio.
    state: Arc<Mutex<State>>,
    seen: State,
    tried: Instant,
    failures: u32,
    child: Option<Child>,
}

impl Vpn {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            state: Arc::new(Mutex::new(State::Off)),
            seen: State::Off,
            tried: Instant::now(),
            failures: 0,
            child: None,
        }
    }

    pub fn state(&self) -> State {
        *self.state.lock().unwrap()
    }

    pub fn is_registered(&self) -> bool {
        self.profile().exists()
    }

    /// Estava ligada quando o Nitty fechou.
    pub fn was_on(&self) -> bool {
        self.dir.join("ligada").exists()
    }

    fn profile(&self) -> PathBuf {
        self.dir.join("warp.conf")
    }

    /// Reserva a porta. A partir daqui o curl só sai pela VPN.
    pub fn reserve(&mut self) -> io::Result<u16> {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        PORT.store(port, Ordering::SeqCst);
        Ok(port)
    }

    /// Abre o túnel na porta reservada e o testa em segundo plano.
    pub fn connect(&mut self) {
        self.state = Arc::new(Mutex::new(State::Connecting));
        self.tried = Instant::now();
        if let Err(e) = write_private(&self.dir.join("ligada"), "") {
            eprintln!("vpn: {e}");
        }
        if let Err(e) = self.spawn() {
            eprintln!("vpn: {e}");
            *self.state.lock().unwrap() = State::Down;
            return;
        }
        self.check();
    }

    fn check(&self) {
        let state = self.state.clone();
        std::thread::spawn(move || {
            let up = (0..2).any(|_| is_tunneled());
            *state.lock().unwrap() = if up { State::On } else { State::Down };
            wake(WAKE_REDRAW);
        });
    }

    fn spawn(&mut self) -> io::Result<()> {
        self.kill();
        let port = PORT.load(Ordering::SeqCst);
        let config = self.dir.join("proxy.conf");
        let profile = fs::read_to_string(self.profile())?;
        let direct = self.failures.is_multiple_of(2);
        write_private(&config, &proxy_config(&profile, direct, port))?;
        let mut command = Command::new(program(&self.dir, "wireproxy")?);
        command
            .arg("-s")
            .arg("-c")
            .arg(&config)
            // O wireproxy escreve o nome de cada site acessado.
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: prctl é uma chamada de sistema simples, permitida após fork.
        unsafe {
            // Não sobrevive ao Nitty, nem se ele for morto.
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        self.child = Some(command.spawn()?);
        // Costuma abrir em poucos milissegundos.
        let limit = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < limit {
            if TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(io::Error::other("o wireproxy não abriu"))
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Só depois de o motor voltar à conexão normal.
    pub fn disconnect(&mut self) {
        PORT.store(0, Ordering::SeqCst);
        self.state = Arc::new(Mutex::new(State::Off));
        self.seen = State::Off;
        self.kill();
        let _ = fs::remove_file(self.dir.join("ligada"));
    }

    /// Reabre o túnel se ele caiu. Devolve a situação quando ela muda.
    pub fn poll(&mut self) -> Option<State> {
        let state = self.state();
        let died = match &mut self.child {
            Some(child) => !matches!(child.try_wait(), Ok(None)),
            None => false,
        };
        if state != State::Off && (died || state == State::Down) && self.tried.elapsed() > RETRY {
            self.failures += 1;
            self.connect();
        } else if died && state == State::On {
            *self.state.lock().unwrap() = State::Down;
        }
        let state = self.state();
        // Reconectando, "caiu" continua valendo até dar certo.
        if state == self.seen || (state, self.seen) == (State::Connecting, State::Down) {
            return None;
        }
        self.seen = state;
        if state == State::On {
            self.failures = 0;
        }
        Some(state)
    }

    /// Cria o registro anônimo no WARP. O usuário já aceitou os termos.
    pub fn register(&self) -> impl FnOnce() -> Result<(), String> + Send + use<> {
        let (dir, profile) = (self.dir.clone(), self.profile());
        move || register(&dir, &profile).map_err(|e| e.to_string())
    }

    /// Diz o que falta instalar.
    pub fn missing(&self) -> Option<String> {
        let mut need = vec!["wireproxy"];
        if !self.is_registered() {
            need.push("wgcf");
        }
        need.retain(|name| program(&self.dir, name).is_err());
        (!need.is_empty()).then(|| format!("falta instalar: sudo pacman -S {}", need.join(" ")))
    }
}

impl Drop for Vpn {
    fn drop(&mut self) {
        self.kill();
    }
}

fn register(dir: &Path, profile: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    let account = dir.join("conta.toml");
    let new = dir.join("warp.novo");
    let run = |args: &[&str]| -> io::Result<()> {
        let status = Command::new("timeout")
            .arg("40")
            .arg(program(dir, "wgcf")?)
            .args(args)
            .arg("--config")
            .arg(&account)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other("a Cloudflare não respondeu ao registro"))
        }
    };
    if !account.exists() {
        run(&["register", "--accept-tos", "--name", "Nitty"])?;
    }
    run(&["generate", "--profile", &new.to_string_lossy()])?;
    for path in [&account, &new] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(new, profile)
}

/// O programa do sistema ou, sem ele, o da pasta da VPN.
fn program(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .chain([dir.to_owned()])
        .map(|p| p.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| io::Error::other(format!("{name} não encontrado")))
}

/// `direct` usa o endereço IPv4 e uma porta de saída própria deste registro:
/// religando de portas variadas, o WARP ignora boa parte das tentativas. Sem
/// ele, vale o perfil como veio.
fn proxy_config(profile: &str, direct: bool, port: u16) -> String {
    let mut out = String::new();
    for line in profile.lines() {
        if direct && line.trim_start().starts_with("Endpoint") {
            out.push_str(&format!("Endpoint = {ENDPOINT}\n"));
            continue;
        }
        out.push_str(&format!("{line}\n"));
        if direct && line.trim() == "[Interface]" {
            out.push_str(&format!("ListenPort = {}\n", source_port(profile)));
        }
    }
    out + &format!("\n[Socks5]\nBindAddress = 127.0.0.1:{port}\n")
}

/// Sempre a mesma para o mesmo registro, fora da faixa que o Linux sorteia.
fn source_port(profile: &str) -> u16 {
    let sum = profile
        .bytes()
        .fold(0u32, |sum, b| sum.wrapping_mul(31).wrapping_add(b.into()));
    20_000 + (sum % 10_000) as u16
}

fn write_private(path: &Path, text: &str) -> io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(text.as_bytes())
}

/// Pergunta à Cloudflare se chegamos pelo WARP.
fn is_tunneled() -> bool {
    let Some(proxy) = curl_proxy() else {
        return false;
    };
    let out = Command::new("curl")
        .args(["-q", "-s", "--proto", "=https", "--max-time", "6"])
        .args(["--proxy", &proxy, TRACE])
        .stdin(Stdio::null())
        .output();
    let ok = out.is_ok_and(|o| came_through(&String::from_utf8_lossy(&o.stdout)));
    if !ok {
        std::thread::sleep(Duration::from_millis(500));
    }
    ok
}

fn came_through(trace: &str) -> bool {
    trace
        .lines()
        .any(|l| matches!(l.trim(), "warp=on" | "warp=plus"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_trace() {
        assert!(came_through("ip=1.2.3.4\nwarp=on\nloc=BR\n"));
        assert!(!came_through("ip=1.2.3.4\nwarp=off\n") && !came_through(""));
    }

    #[test]
    fn writes_the_config() {
        let profile = "[Interface]\nMTU = 1280\n[Peer]\nEndpoint = nome.test:2408";
        let from = source_port(profile);
        assert!((20_000..30_000).contains(&from));
        assert_eq!(
            proxy_config(profile, true, 7),
            format!(
                "[Interface]\nListenPort = {from}\nMTU = 1280\n[Peer]\nEndpoint = {ENDPOINT}\n\n\
                 [Socks5]\nBindAddress = 127.0.0.1:7\n"
            )
        );
        let plain = proxy_config(profile, false, 7);
        assert!(plain.contains("nome.test:2408") && !plain.contains("ListenPort"));
    }

    #[test]
    fn stays_closed_without_a_tunnel() {
        let dir = std::env::temp_dir().join(format!("nitty-vpn-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // Um wireproxy que morre na hora.
        let fake = dir.join("wireproxy");
        fs::write(dir.join("warp.conf"), "").unwrap();
        fs::write(&fake, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let mut vpn = Vpn::new(dir.clone());
        assert!(vpn.is_registered() && !vpn.was_on() && curl_proxy().is_none());
        let port = vpn.reserve().unwrap();
        vpn.connect();
        assert_eq!(curl_proxy(), Some(format!("socks5h://127.0.0.1:{port}")));
        if program(&dir, "wireproxy").unwrap() == fake {
            assert_eq!(vpn.poll(), Some(State::Down));
        }
        assert!(vpn.was_on());
        vpn.disconnect();
        assert!(!vpn.was_on() && curl_proxy().is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
