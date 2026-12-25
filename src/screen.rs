//! Envio de quadros ao kitty por memória compartilhada.
//!
//! Cada quadro vai para um objeto em /dev/shm e o kitty recebe só o nome dele.
//! O kitty responde "OK" ao carregar cada um; no máximo `MAX_IN_FLIGHT` ficam
//! sem resposta, e os quadros intermediários são trocados pelo mais novo.

use crate::term::BAR_ROWS;
use std::{
    collections::VecDeque,
    ffi::CString,
    fs::File,
    io::{self, Write},
    time::{Duration, Instant},
};

const MAX_IN_FLIGHT: usize = 2;
const ACK_TIMEOUT: Duration = Duration::from_secs(1);
/// Abaixo deste limite o kitty desenha o fundo colorido do texto por cima da
/// imagem; é o que permite dicas e sugestões sobre a página.
const Z: i32 = i32::MIN / 2 - 1;
const IMAGE_IDS: [u32; 4] = [7001, 7002, 7003, 7004];

struct Frame {
    name: String,
    width: u32,
    height: u32,
    painted: Instant,
    probe: Option<Instant>,
}

#[derive(Default)]
pub struct Stats {
    pub painted: Vec<Instant>,
    pub shown: Vec<Instant>,
    pub copy: Vec<Duration>,
    pub ack: Vec<Duration>,
    pub click_to_paint: Vec<Duration>,
    pub click_to_shown: Vec<Duration>,
    pub replaced: u64,
    pub errors: Vec<String>,
}

/// Menu de um `<select>`, que o Chromium desenha separado da página.
#[derive(Default)]
struct Popup {
    x: i32,
    y: i32,
    width: u32,
    pixels: Vec<u32>,
}

pub struct Screen {
    out: File,
    seq: u64,
    next_id: usize,
    on_screen: Option<u32>,
    in_flight: VecDeque<(u32, Frame)>,
    pending: Option<Frame>,
    /// Quadros confirmados pelo kitty desde o início.
    pub shown_total: u64,
    /// Coleta detalhada, só no modo de medição.
    pub stats: Option<Stats>,
    probe: Option<(Instant, u32)>,
    last_marker: u32,
    popup: Option<Popup>,
    /// Última página sem o menu; só existe enquanto há um aberto.
    under_popup: Option<(Vec<u32>, u32, u32)>,
}

impl Screen {
    pub fn new(out: File, bench: bool) -> Self {
        remove_stale();
        Self {
            out,
            seq: 0,
            next_id: 0,
            on_screen: None,
            in_flight: VecDeque::new(),
            pending: None,
            shown_total: 0,
            stats: bench.then(Stats::default),
            probe: None,
            last_marker: 0,
            popup: None,
            under_popup: None,
        }
    }

    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.write_all(bytes)
    }

    /// O kitty reorganiza as linhas ao mudar de tamanho; apaga os restos da
    /// barra antiga. O próximo quadro vem no tamanho novo.
    pub fn resized(&mut self) -> io::Result<()> {
        self.out.write_all(b"\x1b[H\x1b[0m\x1b[J")
    }

    /// Marca o instante de um clique; o próximo quadro em que o pixel (5,5)
    /// mudar de cor é a resposta a ele.
    pub fn start_probe(&mut self) {
        self.probe = Some((Instant::now(), self.last_marker));
    }

    pub fn popup_show(&mut self, show: bool) {
        self.popup = show.then(Popup::default);
        self.under_popup = None;
    }

    pub fn popup_move(&mut self, x: i32, y: i32) {
        if let Some(p) = &mut self.popup {
            (p.x, p.y) = (x, y);
        }
    }

    pub fn popup_paint(&mut self, bgra: &[u32], width: u32) -> io::Result<()> {
        if let Some(p) = &mut self.popup {
            p.width = width;
            p.pixels = bgra.to_vec();
        }
        match self.under_popup.take() {
            Some((page, w, h)) => self.paint(&page, w, h),
            None => Ok(()),
        }
    }

    /// Recebe a página em BGRA e a envia, com o menu aberto por cima.
    pub fn paint(&mut self, bgra: &[u32], width: u32, height: u32) -> io::Result<()> {
        let Some(popup) = &self.popup else {
            return self.show(bgra, width, height);
        };
        let mut merged = bgra.to_vec();
        overlay(&mut merged, width, popup);
        self.under_popup = Some((bgra.to_vec(), width, height));
        self.show(&merged, width, height)
    }

    fn show(&mut self, bgra: &[u32], width: u32, height: u32) -> io::Result<()> {
        let painted = Instant::now();
        let marker = bgra
            .get(5 * width as usize + 5)
            .copied()
            .unwrap_or_default();
        let mut probe = None;
        if let Some((at, old)) = self.probe
            && marker != old
        {
            self.probe = None;
            probe = Some(at);
            if let Some(s) = &mut self.stats {
                s.click_to_paint.push(at.elapsed());
            }
        }
        self.last_marker = marker;

        self.seq += 1;
        let name = format!("/nitty-{}-{}", std::process::id(), self.seq);
        write_shm(&name, bgra)?;
        if let Some(s) = &mut self.stats {
            s.painted.push(painted);
            s.copy.push(painted.elapsed());
        }
        let mut frame = Frame {
            name,
            width,
            height,
            painted,
            probe,
        };
        if let Some(old) = self.pending.take() {
            unlink(&old.name);
            frame.probe = frame.probe.or(old.probe);
            if let Some(s) = &mut self.stats {
                s.replaced += 1;
            }
        }
        // Resposta perdida: não travar a tela por causa dela.
        while let Some((_, f)) = self.in_flight.front()
            && f.painted.elapsed() > ACK_TIMEOUT
        {
            let (_, f) = self.in_flight.pop_front().unwrap();
            unlink(&f.name);
        }
        if self.in_flight.len() < MAX_IN_FLIGHT {
            self.send(frame)
        } else {
            self.pending = Some(frame);
            Ok(())
        }
    }

    fn send(&mut self, frame: Frame) -> io::Result<()> {
        let id = IMAGE_IDS[self.next_id];
        self.next_id = (self.next_id + 1) % IMAGE_IDS.len();
        // Atualização sincronizada: o quadro novo entra e o velho sai juntos.
        let mut cmd = format!(
            "\x1b[?2026h\x1b[{};1H\x1b_Ga=T,f=32,t=s,s={},v={},i={id},p=1,C=1,z={Z};{}\x1b\\",
            BAR_ROWS + 1,
            frame.width,
            frame.height,
            base64(frame.name.as_bytes()),
        );
        if let Some(old) = self.on_screen {
            cmd.push_str(&format!("\x1b_Ga=d,d=I,i={old},q=2\x1b\\"));
        }
        cmd.push_str("\x1b[?2026l");
        self.out.write_all(cmd.as_bytes())?;
        self.on_screen = Some(id);
        self.in_flight.push_back((id, frame));
        Ok(())
    }

    /// Resposta do kitty a um quadro.
    pub fn ack(&mut self, id: u32, message: &str) -> io::Result<()> {
        let Some(pos) = self.in_flight.iter().position(|(i, _)| *i == id) else {
            return Ok(());
        };
        let (_, frame) = self.in_flight.remove(pos).unwrap();
        if message == "OK" {
            self.shown_total += 1;
            if let Some(s) = &mut self.stats {
                s.shown.push(Instant::now());
                s.ack.push(frame.painted.elapsed());
                if let Some(at) = frame.probe {
                    s.click_to_shown.push(at.elapsed());
                }
            }
        } else {
            unlink(&frame.name);
            eprintln!("kitty recusou o quadro {id}: {message}");
            if let Some(s) = &mut self.stats {
                s.errors.push(message.to_owned());
            }
        }
        match self.pending.take() {
            Some(next) => self.send(next),
            None => Ok(()),
        }
    }

    pub fn cleanup(&mut self) {
        for (_, f) in self.in_flight.drain(..) {
            unlink(&f.name);
        }
        if let Some(f) = self.pending.take() {
            unlink(&f.name);
        }
    }
}

/// Copia o menu sobre a página, cortando o que passar das bordas.
fn overlay(page: &mut [u32], page_width: u32, popup: &Popup) {
    if popup.width == 0 || page_width == 0 {
        return;
    }
    let page_width = page_width as i32;
    let left = popup.x.clamp(0, page_width);
    let right = (popup.x + popup.width as i32).clamp(left, page_width);
    if left == right {
        return;
    }
    for (i, line) in popup.pixels.chunks_exact(popup.width as usize).enumerate() {
        let y = popup.y + i as i32;
        if y < 0 {
            continue;
        }
        let row = (y * page_width) as usize;
        let Some(target) = page.get_mut(row + left as usize..row + right as usize) else {
            break;
        };
        let skip = (left - popup.x) as usize;
        target.copy_from_slice(&line[skip..skip + target.len()]);
    }
}

/// Copia o quadro para um objeto novo, trocando BGRA por RGBA opaco.
fn write_shm(name: &str, bgra: &[u32]) -> io::Result<()> {
    let cname = CString::new(name).unwrap();
    let bytes = std::mem::size_of_val(bgra);
    unsafe {
        let fd = libc::shm_open(
            cname.as_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_RDWR | libc::O_CLOEXEC,
            0o600,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // posix_fallocate falha com ENOSPC; ftruncate sozinho causaria SIGBUS.
        let err = libc::posix_fallocate(fd, 0, bytes as libc::off_t);
        let map = if err == 0 {
            libc::mmap(
                std::ptr::null_mut(),
                bytes,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_POPULATE,
                fd,
                0,
            )
        } else {
            libc::MAP_FAILED
        };
        let os_err = io::Error::last_os_error();
        libc::close(fd);
        if map == libc::MAP_FAILED {
            libc::shm_unlink(cname.as_ptr());
            return Err(if err != 0 {
                io::Error::from_raw_os_error(err)
            } else {
                os_err
            });
        }
        let dst = std::slice::from_raw_parts_mut(map.cast::<u32>(), bgra.len());
        swizzle(bgra, dst);
        libc::munmap(map, bytes);
    }
    Ok(())
}

fn swizzle(bgra: &[u32], rgba: &mut [u32]) {
    for (d, s) in rgba.iter_mut().zip(bgra) {
        *d = (s & 0x0000_ff00) | ((s >> 16) & 0xff) | ((s & 0xff) << 16) | 0xff00_0000;
    }
}

fn unlink(name: &str) {
    if let Ok(c) = CString::new(name) {
        unsafe { libc::shm_unlink(c.as_ptr()) };
    }
}

/// Remove quadros deixados por instâncias do nitty que já morreram.
fn remove_stale() {
    let Ok(dir) = std::fs::read_dir("/dev/shm") else {
        return;
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix("nitty-"))
            .and_then(|n| n.split('-').next())
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = u32::from(c[0]) << 16
            | u32::from(*c.get(1).unwrap_or(&0)) << 8
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        for (i, o) in [
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }

    #[test]
    fn popup_is_clipped_to_the_page() {
        let popup = |x, y| Popup {
            x,
            y,
            width: 2,
            pixels: vec![1, 2, 3, 4],
        };
        let merged = |x, y| {
            let mut page = vec![0; 9];
            overlay(&mut page, 3, &popup(x, y));
            page
        };
        assert_eq!(merged(0, 0), [1, 2, 0, 3, 4, 0, 0, 0, 0]);
        assert_eq!(merged(2, 2), [0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(merged(-1, -1), [4, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(merged(-9, 5), [0; 9]);
        assert_eq!(merged(9, 0), [0; 9]);
    }

    #[test]
    fn swizzle_swaps_red_and_blue_and_forces_opaque() {
        let src = [u32::from_le_bytes([1, 2, 3, 0])]; // B G R A
        let mut dst = [0];
        swizzle(&src, &mut dst);
        assert_eq!(dst[0].to_le_bytes(), [3, 2, 1, 255]);
    }
}
