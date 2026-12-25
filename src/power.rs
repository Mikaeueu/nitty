//! Ritmo de quadros conforme a energia: tomada ou bateria.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const FULL_FPS: i32 = 60;
pub const ECO_FPS: i32 = 30;
const CHECK: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    /// Segue a tomada.
    Auto,
    Eco,
    Full,
    /// Ritmo escolhido em `NITTY_FPS`.
    Fixed(i32),
}

pub struct Power {
    dir: PathBuf,
    mode: Mode,
    battery: bool,
    checked: Instant,
}

impl Power {
    /// `dir` é normalmente `/sys/class/power_supply`.
    pub fn new(dir: PathBuf, fixed: Option<i32>) -> Self {
        Self {
            battery: on_battery(&dir),
            dir,
            mode: fixed.map_or(Mode::Auto, Mode::Fixed),
            checked: Instant::now(),
        }
    }

    pub fn fps(&self) -> i32 {
        match self.mode {
            Mode::Fixed(fps) => fps,
            Mode::Full => FULL_FPS,
            Mode::Auto if !self.battery => FULL_FPS,
            Mode::Auto | Mode::Eco => ECO_FPS,
        }
    }

    pub fn is_eco(&self) -> bool {
        !matches!(self.mode, Mode::Fixed(_)) && self.fps() == ECO_FPS
    }

    /// Verdadeiro quando o ritmo mudou por causa da tomada.
    pub fn poll(&mut self) -> bool {
        if self.mode != Mode::Auto || self.checked.elapsed() < CHECK {
            return false;
        }
        self.checked = Instant::now();
        let before = self.fps();
        self.battery = on_battery(&self.dir);
        self.fps() != before
    }

    /// Passa ao próximo modo e o descreve.
    pub fn cycle(&mut self) -> String {
        self.mode = match self.mode {
            Mode::Auto => Mode::Eco,
            Mode::Eco => Mode::Full,
            Mode::Full | Mode::Fixed(_) => Mode::Auto,
        };
        self.battery = on_battery(&self.dir);
        let name = match self.mode {
            Mode::Eco => "economia",
            Mode::Full => "desempenho",
            _ if self.battery => "automático (na bateria)",
            _ => "automático (na tomada)",
        };
        format!("energia: {name}, {} fps", self.fps())
    }
}

/// Há bateria e nenhuma fonte externa ligada. Baterias de mouse e fone
/// (`scope` Device) não contam.
fn on_battery(dir: &Path) -> bool {
    let Ok(supplies) = fs::read_dir(dir) else {
        return false;
    };
    let mut battery = false;
    for path in supplies.flatten().map(|s| s.path()) {
        let read = |name: &str| fs::read_to_string(path.join(name)).unwrap_or_default();
        if read("scope").trim() == "Device" {
            continue;
        }
        if read("type").trim() == "Battery" {
            battery = true;
        } else if read("online").trim() == "1" {
            return false;
        }
    }
    battery
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_plug_unless_told_otherwise() {
        let dir = std::env::temp_dir().join(format!("nitty-energia-{}", std::process::id()));
        let put = |name: &str, file: &str, text: &str| {
            fs::create_dir_all(dir.join(name)).unwrap();
            fs::write(dir.join(name).join(file), text).unwrap();
        };
        // Sem bateria: computador de mesa.
        assert!(!on_battery(&dir));
        put("mouse", "type", "Battery\n");
        put("mouse", "scope", "Device\n");
        assert!(!on_battery(&dir));
        put("BAT1", "type", "Battery\n");
        put("ACAD", "type", "Mains\n");
        put("ACAD", "online", "1\n");
        let mut p = Power::new(dir.clone(), None);
        assert_eq!((p.fps(), p.is_eco()), (FULL_FPS, false));

        put("ACAD", "online", "0\n");
        assert!(!p.poll());
        p.checked = Instant::now() - CHECK;
        assert!(p.poll() && p.is_eco());
        p.cycle();
        assert_eq!((p.mode, p.fps()), (Mode::Eco, ECO_FPS));
        p.cycle();
        assert_eq!((p.mode, p.fps()), (Mode::Full, FULL_FPS));
        p.checked = Instant::now() - CHECK;
        assert!(!p.poll());
        p.cycle();
        assert_eq!((p.mode, p.fps()), (Mode::Auto, ECO_FPS));

        let fixed = Power::new(dir.clone(), Some(90));
        assert_eq!((fixed.fps(), fixed.is_eco()), (90, false));
        fs::remove_dir_all(dir).unwrap();
    }
}
