//! Interpreta os bytes do terminal: teclado do kitty, mouse em pixels e
//! respostas do protocolo gráfico.

pub const SHIFT: u32 = 1;
pub const ALT: u32 = 2;
pub const CTRL: u32 = 4;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum KeyKind {
    Press,
    Repeat,
    Release,
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Key {
        /// Código Unicode da tecla; 0 para texto já composto (acentos).
        code: u32,
        /// Código de tecla do Windows, que é o que o Chromium espera.
        vk: i32,
        mods: u32,
        kind: KeyKind,
        text: String,
    },
    Mouse {
        button: u32,
        x: i32,
        y: i32,
        mods: u32,
        motion: bool,
        release: bool,
    },
    Graphics {
        id: u32,
        message: String,
    },
    Paste(String),
}

#[derive(Default)]
pub struct Parser {
    buf: Vec<u8>,
}

impl Parser {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.buf.extend_from_slice(bytes);
        let mut events = vec![];
        let mut pos = 0;
        while pos < self.buf.len() {
            match step(&self.buf[pos..]) {
                Some((used, event)) => {
                    pos += used;
                    events.extend(event);
                }
                None => break, // sequência incompleta
            }
        }
        self.buf.drain(..pos);
        // Lixo sem fim de sequência não pode crescer para sempre.
        let limit = if self.buf.starts_with(PASTE) {
            1 << 24
        } else {
            1 << 16
        };
        if self.buf.len() > limit {
            self.buf.clear();
        }
        events
    }
}

const PASTE: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

fn step(b: &[u8]) -> Option<(usize, Option<Event>)> {
    if b[0] != 0x1b {
        return Some((1, None)); // com o teclado do kitty, tudo chega como escape
    }
    match b.get(1)? {
        b'[' if b.starts_with(PASTE) => {
            let len = b[PASTE.len()..]
                .windows(PASTE_END.len())
                .position(|w| w == PASTE_END)?;
            let text = String::from_utf8_lossy(&b[PASTE.len()..PASTE.len() + len]);
            Some((
                PASTE.len() + len + PASTE_END.len(),
                Some(Event::Paste(text.into_owned())),
            ))
        }
        b'[' => {
            let end = 2 + b[2..].iter().position(|c| (0x40..=0x7e).contains(c))?;
            let body = std::str::from_utf8(&b[2..end]).unwrap_or("");
            Some((end + 1, csi(body, b[end])))
        }
        b'_' | b'P' | b']' => {
            let end = 2 + b[2..].windows(2).position(|w| w == b"\x1b\\")?;
            let body = std::str::from_utf8(&b[2..end]).unwrap_or("");
            let event = (b[1] == b'_').then(|| graphics(body)).flatten();
            Some((end + 2, event))
        }
        _ => Some((1, None)),
    }
}

fn graphics(body: &str) -> Option<Event> {
    let (control, message) = body.strip_prefix('G')?.split_once(';')?;
    let id = control.split(',').find_map(|kv| kv.strip_prefix("i="))?;
    Some(Event::Graphics {
        id: id.parse().ok()?,
        message: message.to_owned(),
    })
}

fn csi(body: &str, end: u8) -> Option<Event> {
    if let Some(rest) = body.strip_prefix('<') {
        return mouse(rest, end == b'm');
    }
    let mut fields = body.split(';');
    let mut first = fields.next().unwrap_or("").split(':');
    let number: u32 = first.next().unwrap_or("").parse().unwrap_or(0);
    let mut modifier = fields.next().unwrap_or("").split(':');
    let mods = modifier
        .next()
        .and_then(|m| m.parse::<u32>().ok())
        .unwrap_or(1)
        .saturating_sub(1);
    let kind = match modifier.next() {
        Some("2") => KeyKind::Repeat,
        Some("3") => KeyKind::Release,
        _ => KeyKind::Press,
    };
    let text = fields
        .next()
        .unwrap_or("")
        .split(':')
        .filter_map(|c| char::from_u32(c.parse().ok()?))
        .filter(|c| !c.is_control())
        .collect();
    let (code, vk) = match end {
        b'u' => (number, vk_from_code(number)),
        b'~' => (
            0xE000 + number,
            match number {
                2 => 0x2D,
                3 => 0x2E,
                5 => 0x21,
                6 => 0x22,
                7 => 0x24,
                8 => 0x23,
                11..=15 => 0x70 + number as i32 - 11,
                17..=21 => 0x75 + number as i32 - 17,
                23 | 24 => 0x7A + number as i32 - 23,
                _ => return None,
            },
        ),
        b'A' => (0xE100, 0x26),
        b'B' => (0xE101, 0x28),
        b'C' => (0xE102, 0x27),
        b'D' => (0xE103, 0x25),
        b'H' => (0xE104, 0x24),
        b'F' => (0xE105, 0x23),
        b'P' => (0xE106, 0x70),
        b'Q' => (0xE107, 0x71),
        b'S' => (0xE108, 0x73),
        _ => return None,
    };
    Some(Event::Key {
        code,
        vk,
        mods,
        kind,
        text,
    })
}

fn mouse(body: &str, release: bool) -> Option<Event> {
    let mut n = body.split(';').map(|v| v.parse::<i32>().ok());
    let b = n.next()?? as u32;
    let (x, y) = (n.next()??, n.next()??);
    let mut mods = 0;
    for (bit, m) in [(4, SHIFT), (8, ALT), (16, CTRL)] {
        if b & bit != 0 {
            mods |= m;
        }
    }
    Some(Event::Mouse {
        button: b & !(4 | 8 | 16 | 32),
        x,
        y,
        mods,
        motion: b & 32 != 0,
        release,
    })
}

fn vk_from_code(code: u32) -> i32 {
    match code {
        0x61..=0x7a => code as i32 - 0x20,           // a-z
        0x30..=0x39 => code as i32,                  // 0-9
        9 | 13 | 27 | 32 => code as i32,             // Tab, Enter, Esc, Espaço
        127 => 0x08,                                 // Backspace
        0x3b => 0xBA,                                // ;
        0x3d => 0xBB,                                // =
        0x2c => 0xBC,                                // ,
        0x2d => 0xBD,                                // -
        0x2e => 0xBE,                                // .
        0x2f => 0xBF,                                // /
        0x60 => 0xC0,                                // `
        0x5b => 0xDB,                                // [
        0x5c => 0xDC,                                // \
        0x5d => 0xDD,                                // ]
        0x27 => 0xDE,                                // '
        57399..=57408 => 0x60 + code as i32 - 57399, // teclado numérico 0-9
        57414 => 13,
        57441 | 57447 => 0x10, // Shift
        57442 | 57448 => 0x11, // Ctrl
        57443 | 57449 => 0x12, // Alt
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: u32, vk: i32, mods: u32, kind: KeyKind, text: &str) -> Event {
        Event::Key {
            code,
            vk,
            mods,
            kind,
            text: text.into(),
        }
    }

    #[test]
    fn keyboard() {
        let mut p = Parser::default();
        let got =
            p.feed("\x1b[97;;97u\x1b[97;1:3u\x1b[113;5u\x1b[0;;227u\x1b[1;1:2B\x1b[5~".as_bytes());
        assert_eq!(
            got,
            [
                key(97, 0x41, 0, KeyKind::Press, "a"),
                key(97, 0x41, 0, KeyKind::Release, ""),
                key(113, 0x51, CTRL, KeyKind::Press, ""),
                key(0, 0, 0, KeyKind::Press, "ã"),
                key(0xE101, 0x28, 0, KeyKind::Repeat, ""),
                key(0xE005, 0x21, 0, KeyKind::Press, ""),
            ]
        );
    }

    #[test]
    fn split_sequences_are_joined() {
        let mut p = Parser::default();
        assert!(p.feed(b"\x1b_Gi=70").is_empty());
        assert!(p.feed(b"01,p=1;OK\x1b").is_empty());
        assert_eq!(
            p.feed(b"\\"),
            [Event::Graphics {
                id: 7001,
                message: "OK".into()
            }]
        );
    }

    #[test]
    fn paste_keeps_escapes_as_text() {
        let mut p = Parser::default();
        assert!(p.feed(b"\x1b[200~a\x1b[Ab").is_empty());
        assert_eq!(p.feed(b"c\x1b[201~"), [Event::Paste("a\x1b[Abc".into())]);
    }

    #[test]
    fn mouse_wheel_and_click() {
        let mut p = Parser::default();
        let got = p.feed(b"\x1b[<65;300;400M\x1b[<0;10;20m\x1b[<35;1;2M");
        assert_eq!(
            got,
            [
                Event::Mouse {
                    button: 65,
                    x: 300,
                    y: 400,
                    mods: 0,
                    motion: false,
                    release: false
                },
                Event::Mouse {
                    button: 0,
                    x: 10,
                    y: 20,
                    mods: 0,
                    motion: false,
                    release: true
                },
                Event::Mouse {
                    button: 3,
                    x: 1,
                    y: 2,
                    mods: 0,
                    motion: true,
                    release: false
                },
            ]
        );
    }
}
