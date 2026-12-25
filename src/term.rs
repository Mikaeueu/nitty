//! Terminal: modo cru, tela alternativa, tamanho em pixels e sinais.

use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::fs::OpenOptionsExt,
    },
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicI32, Ordering},
    },
};

/// Tela alternativa, sem cursor, mouse em pixels (1003+1006+1016) e teclado
/// completo do kitty (27 = desambiguar + soltar tecla + tudo como escape + texto)
/// e colagem delimitada (2004).
const ENTER: &[u8] =
    b"\x1b[?1049h\x1b[2J\x1b[?25l\x1b[?1003h\x1b[?1006h\x1b[?1016h\x1b[?2004h\x1b[>27u";
const LEAVE: &[u8] =
    b"\x1b_Ga=d,d=A,q=2\x1b\\\x1b[<u\x1b[?2004l\x1b[?1016l\x1b[?1006l\x1b[?1003l\x1b[?25h\x1b[?1049l";

/// Linhas no topo: abas e endereço.
pub const BAR_ROWS: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u32,
    pub rows: u32,
    pub cell_w: u32,
    pub cell_h: u32,
    /// Linhas ocupadas pela barra; zero em tela cheia.
    pub bars: u32,
}

impl Size {
    /// Área da página, em pixels.
    pub fn page(&self) -> (u32, u32) {
        (
            (self.cols * self.cell_w).max(1),
            (self.rows.saturating_sub(self.bars) * self.cell_h).max(1),
        )
    }
}

struct Saved {
    tty: File,
    termios: libc::termios,
}

static SAVED: OnceLock<Mutex<Option<Saved>>> = OnceLock::new();
static WAKE_FD: AtomicI32 = AtomicI32::new(-1);

pub struct Term {
    tty: File,
    wake_rx: File,
}

impl Term {
    /// Abre `/dev/tty` com CLOEXEC, para que os subprocessos do Chromium nunca
    /// escrevam no terminal nem roubem o teclado.
    pub fn open() -> io::Result<Self> {
        let tty = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_CLOEXEC)
            .open("/dev/tty")?;
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(io::Error::last_os_error());
        }
        WAKE_FD.store(fds[1], Ordering::SeqCst);
        Ok(Self {
            tty,
            wake_rx: unsafe { File::from_raw_fd(fds[0]) },
        })
    }

    pub fn enter(&mut self) -> io::Result<()> {
        let fd = self.tty.as_raw_fd();
        let mut termios: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
            return Err(io::Error::last_os_error());
        }
        *SAVED.get_or_init(Default::default).lock().unwrap() = Some(Saved {
            tty: self.tty.try_clone()?,
            termios,
        });
        let mut raw = termios;
        unsafe { libc::cfmakeraw(&mut raw) };
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        for sig in [libc::SIGWINCH, libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            let handler = on_signal as extern "C" fn(libc::c_int);
            unsafe { libc::signal(sig, handler as libc::sighandler_t) };
        }
        self.tty.write_all(ENTER)
    }

    pub fn writer(&self) -> io::Result<File> {
        self.tty.try_clone()
    }

    pub fn size(&self) -> io::Result<Size> {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(self.tty.as_raw_fd(), libc::TIOCGWINSZ, &mut ws) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if ws.ws_col == 0 || ws.ws_row == 0 || ws.ws_xpixel == 0 || ws.ws_ypixel == 0 {
            return Err(io::Error::other(
                "o terminal não informa o tamanho em pixels",
            ));
        }
        Ok(Size {
            cols: ws.ws_col.into(),
            rows: ws.ws_row.into(),
            cell_w: (ws.ws_xpixel / ws.ws_col).into(),
            cell_h: (ws.ws_ypixel / ws.ws_row).into(),
            bars: BAR_ROWS,
        })
    }

    /// Espera teclado/mouse ou um aviso interno. Devolve (bytes lidos, avisos).
    pub fn wait(&mut self, buf: &mut [u8], timeout_ms: i32) -> io::Result<(usize, Vec<u8>)> {
        let mut fds = [self.tty.as_raw_fd(), self.wake_rx.as_raw_fd()].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout_ms) } < 0 {
            let err = io::Error::last_os_error();
            return if err.kind() == io::ErrorKind::Interrupted {
                Ok((0, vec![]))
            } else {
                Err(err)
            };
        }
        let mut wakes = vec![];
        if fds[1].revents & libc::POLLIN != 0 {
            wakes = vec![0; 256];
            let n = read_fd(self.wake_rx.as_raw_fd(), &mut wakes).unwrap_or(0);
            wakes.truncate(n);
        }
        let mut n = 0;
        if fds[0].revents & libc::POLLIN != 0 {
            n = read_fd(self.tty.as_raw_fd(), buf)?;
        }
        // Janela do terminal fechada.
        if n == 0 && fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            wakes.push(libc::SIGHUP as u8);
        }
        Ok((n, wakes))
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        restore();
    }
}

fn read_fd(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

/// Avisos internos usam bytes acima da faixa de sinais.
pub const WAKE_REDRAW: u8 = 200;
pub const WAKE_CLOSED: u8 = 201;

pub fn wake(code: u8) {
    let fd = WAKE_FD.load(Ordering::SeqCst);
    if fd >= 0 {
        unsafe { libc::write(fd, (&raw const code).cast(), 1) };
    }
}

extern "C" fn on_signal(sig: libc::c_int) {
    wake(sig as u8);
}

/// Devolve o terminal ao estado original. Pode ser chamada mais de uma vez.
pub fn restore() {
    let Some(lock) = SAVED.get() else { return };
    let Some(mut saved) = lock.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let _ = saved.tty.write_all(LEAVE);
    unsafe { libc::tcsetattr(saved.tty.as_raw_fd(), libc::TCSAFLUSH, &saved.termios) };
}
