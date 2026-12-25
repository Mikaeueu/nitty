//! Relatório do modo `--bench`: FPS, latência, CPU e memória.

use crate::screen::Stats;
use std::{
    collections::HashMap,
    fs,
    time::{Duration, Instant},
};

/// (tempo de CPU em ticks, memória PSS em KiB) desta árvore de processos.
fn tree_usage(root: u32) -> (u64, u64) {
    let mut parents: HashMap<u32, (u32, u64)> = HashMap::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        if let Some(info) = stat(pid) {
            parents.insert(pid, info);
        }
    }
    let in_tree = |mut pid: u32| loop {
        if pid == root {
            return true;
        }
        match parents.get(&pid) {
            Some((ppid, _)) if *ppid > 1 => pid = *ppid,
            _ => return false,
        }
    };
    let (mut cpu, mut mem) = (0, 0);
    for (pid, (_, ticks)) in &parents {
        if in_tree(*pid) {
            cpu += ticks;
            mem += pss(*pid);
        }
    }
    (cpu, mem)
}

fn stat(pid: u32) -> Option<(u32, u64)> {
    let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let f: Vec<&str> = s.rsplit_once(')')?.1.split_whitespace().collect();
    Some((
        f[1].parse().ok()?,
        f[11].parse::<u64>().ok()? + f[12].parse::<u64>().ok()?,
    ))
}

fn pss(pid: u32) -> u64 {
    fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("Pss:")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
        })
        .unwrap_or(0)
}

pub struct Bench {
    start: Instant,
    cpu: u64,
    kitty: Option<(u32, u64)>,
}

impl Bench {
    pub fn begin() -> Self {
        let kitty = std::env::var("KITTY_PID")
            .ok()
            .and_then(|p| p.parse().ok())
            .and_then(|p| Some((p, stat(p)?.1)));
        Self {
            start: Instant::now(),
            cpu: tree_usage(std::process::id()).0,
            kitty,
        }
    }

    pub fn finish(self, stats: &Stats, size: (u32, u32)) -> String {
        let secs = self.start.elapsed().as_secs_f64();
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
        let (cpu, mem) = tree_usage(std::process::id());
        let pct = |ticks: u64| ticks as f64 / hz / secs * 100.0;
        let count = |v: &[Instant]| v.iter().filter(|t| **t >= self.start).count() as f64 / secs;
        let gaps: Vec<Duration> = stats.shown.windows(2).map(|w| w[1] - w[0]).collect();
        let mut out = format!(
            "área: {}x{} | duração: {secs:.1}s\n\
             FPS do motor: {:.1} | FPS confirmado pelo kitty: {:.1} | quadros trocados: {}\n",
            size.0,
            size.1,
            count(&stats.painted),
            count(&stats.shown),
            stats.replaced
        );
        for (name, v) in [
            ("cópia do quadro", &stats.copy),
            ("quadro pronto -> kitty confirmou", &stats.ack),
            ("intervalo entre quadros", &gaps),
            ("clique -> quadro novo", &stats.click_to_paint),
            ("clique -> kitty confirmou", &stats.click_to_shown),
        ] {
            out.push_str(&format!("{name}: {}\n", quantiles(v)));
        }
        let kitty = self
            .kitty
            .and_then(|(p, before)| Some(pct(stat(p)?.1 - before)))
            .map_or("?".into(), |v| format!("{v:.0}%"));
        out.push_str(&format!(
            "CPU (100% = 1 thread): nitty+Chromium {:.0}% | kitty {kitty}\n\
             memória (PSS): {} MB\nerros do kitty: {:?}\n",
            pct(cpu.saturating_sub(self.cpu)),
            mem / 1024,
            stats.errors
        ));
        out
    }
}

fn quantiles(v: &[Duration]) -> String {
    if v.is_empty() {
        return "sem amostras".into();
    }
    let mut ms: Vec<f64> = v.iter().map(|d| d.as_secs_f64() * 1e3).collect();
    ms.sort_by(f64::total_cmp);
    let q = |p: f64| ms[((ms.len() - 1) as f64 * p) as usize];
    format!(
        "mediana {:.1} ms, p95 {:.1} ms, máx {:.1} ms (n={})",
        q(0.5),
        q(0.95),
        q(1.0),
        ms.len()
    )
}
