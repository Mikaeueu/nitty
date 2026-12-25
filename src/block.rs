//! Bloqueio de anúncios e rastreadores com as listas do EasyList.

use crate::vpn;
use adblock::{Engine, FilterSet, lists::ParseOptions, request::Request};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, RwLock},
    time::Duration,
};

const LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    (
        "easyprivacy.txt",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
    (
        "easylistportuguese.txt",
        "https://easylist-downloads.adblockplus.org/easylistportuguese.txt",
    ),
];
/// Motor já montado a partir das listas; abre em poucos milissegundos.
const CACHE: &str = "motor.bin";
const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 3600);

#[derive(Default)]
pub struct Blocker {
    engine: RwLock<Option<Engine>>,
    /// Sites em que o usuário desligou o bloqueio.
    allowed: RwLock<HashSet<String>>,
}

impl Blocker {
    pub fn new(allowed: impl IntoIterator<Item = String>) -> Arc<Self> {
        Arc::new(Self {
            engine: RwLock::default(),
            allowed: RwLock::new(allowed.into_iter().collect()),
        })
    }

    /// Deixa o bloqueio pronto antes da primeira página e, em segundo plano,
    /// renova as listas velhas.
    pub fn start(self: &Arc<Self>, dir: PathBuf) {
        if let Err(e) = fs::create_dir_all(&dir) {
            eprintln!("bloqueio: {e}");
            return;
        }
        if !self.load_cache(&dir) {
            self.load_lists(&dir);
        }
        let this = self.clone();
        std::thread::spawn(move || {
            let mut changed = false;
            for (name, url) in LISTS {
                let path = dir.join(name);
                if !is_fresh(&path) {
                    match download(url, &path) {
                        Ok(()) => changed = true,
                        Err(e) => eprintln!("bloqueio: {name}: {e}"),
                    }
                }
            }
            if changed {
                this.load_lists(&dir);
            }
        });
    }

    fn load_cache(&self, dir: &Path) -> bool {
        let Ok(bytes) = fs::read(dir.join(CACHE)) else {
            return false;
        };
        let mut engine = Engine::default();
        // Falha se o arquivo for de outra versão da biblioteca.
        if engine.deserialize(&bytes).is_err() {
            return false;
        }
        *self.engine.write().unwrap() = Some(engine);
        true
    }

    fn load_lists(&self, dir: &Path) {
        let mut set = FilterSet::new(false);
        let mut any = false;
        for (name, _) in LISTS {
            if let Ok(text) = fs::read_to_string(dir.join(name)) {
                set.add_filter_list(text, ParseOptions::default());
                any = true;
            }
        }
        if !any {
            return;
        }
        let engine = Engine::new_with_filter_set(set);
        let tmp = dir.join("motor.novo");
        let saved =
            fs::write(&tmp, engine.serialize()).and_then(|()| fs::rename(&tmp, dir.join(CACHE)));
        if let Err(e) = saved {
            eprintln!("bloqueio: {e}");
        }
        *self.engine.write().unwrap() = Some(engine);
    }

    /// `page` é o endereço da página que faz o pedido.
    pub fn blocks(&self, url: &str, page: &str, kind: &str) -> bool {
        if self.is_allowed(page) {
            return false;
        }
        let engine = self.engine.read().unwrap();
        let Some(engine) = engine.as_ref() else {
            return false;
        };
        Request::new(url, page, kind, "get")
            .is_ok_and(|r| engine.check_network_request(&r).should_block())
    }

    /// CSS que esconde os espaços vazios deixados pelos anúncios. `names` são as
    /// classes e os ids presentes na página.
    pub fn css(&self, page: &str, classes: &[String], ids: &[String]) -> String {
        if self.is_allowed(page) {
            return String::new();
        }
        let engine = self.engine.read().unwrap();
        let Some(engine) = engine.as_ref() else {
            return String::new();
        };
        let site = engine.url_cosmetic_resources(page);
        let mut selectors: Vec<String> = site.hide_selectors.into_iter().collect();
        if !site.generichide {
            selectors.extend(engine.hidden_class_id_selectors(classes, ids, &site.exceptions));
        }
        // Uma regra por seletor: um inválido não anula os demais.
        selectors
            .iter()
            .map(|s| format!("{s}{{display:none!important}}\n"))
            .collect()
    }

    pub fn is_allowed(&self, page: &str) -> bool {
        self.allowed.read().unwrap().contains(host(page))
    }

    pub fn set_allowed(&self, page: &str, allow: bool) {
        let mut allowed = self.allowed.write().unwrap();
        if allow {
            allowed.insert(host(page).to_owned());
        } else {
            allowed.remove(host(page));
        }
    }
}

/// Host de um endereço, sem usuário nem porta.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or("", |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.starts_with('[') {
        return host.split_inclusive(']').next().unwrap_or("");
    }
    host.split(':').next().unwrap_or("")
}

fn is_fresh(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < MAX_AGE))
}

/// Só troca a lista atual por uma que chegou inteira e parece uma lista.
fn download(url: &str, path: &Path) -> io::Result<()> {
    let tmp = path.with_extension("novo");
    let status = Command::new("curl")
        .args(["-fsSL", "--proto", "=https", "--max-time", "60", "-o"])
        .arg(&tmp)
        .args(vpn::curl_proxy().map(|p| format!("--proxy={p}")))
        .arg(url)
        .stdin(Stdio::null())
        .status()?;
    let ok = status.success() && fs::read(&tmp)?.starts_with(b"[Adblock");
    if ok {
        fs::rename(&tmp, path)
    } else {
        let _ = fs::remove_file(&tmp);
        Err(io::Error::other("download falhou"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocker() -> Arc<Blocker> {
        let b = Blocker::new([]);
        let mut set = FilterSet::new(false);
        let rules = "||ads.test^\n##.banner\nloja.test###promo\n@@||ads.test/ok$script";
        set.add_filter_list(rules.into(), ParseOptions::default());
        *b.engine.write().unwrap() = Some(Engine::new_with_filter_set(set));
        b
    }

    #[test]
    fn blocks_and_respects_allowed_sites() {
        let b = blocker();
        let page = "https://loja.test/x";
        assert!(b.blocks("https://ads.test/a.js", page, "script"));
        assert!(!b.blocks("https://ads.test/ok", page, "script"));
        assert!(!b.blocks("https://loja.test/a.js", page, "script"));
        b.set_allowed(page, true);
        assert!(!b.blocks("https://ads.test/a.js", page, "script"));
        assert!(b.css(page, &[], &[]).is_empty());
        b.set_allowed(page, false);
        assert!(b.blocks("https://ads.test/a.js", page, "script"));
    }

    #[test]
    fn hides_only_what_is_present() {
        let b = blocker();
        let css = |page, class: &str| b.css(page, &[class.to_owned()], &[]);
        assert!(css("https://loja.test/", "banner").contains(".banner{"));
        assert!(css("https://loja.test/", "x").contains("#promo{"));
        assert!(css("https://outro.test/", "x").is_empty());
    }

    #[test]
    fn cache_gives_the_same_answers() {
        let dir = std::env::temp_dir().join(format!("nitty-listas-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(LISTS[0].0), "||ads.test^").unwrap();
        Blocker::new([]).load_lists(&dir);
        let b = Blocker::new([]);
        assert!(b.load_cache(&dir));
        assert!(b.blocks("https://ads.test/a.js", "https://a.b/", "script"));
        fs::write(dir.join(CACHE), "lixo").unwrap();
        assert!(!Blocker::new([]).load_cache(&dir));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hosts() {
        assert_eq!(host("https://a.b:8080/c?d"), "a.b");
        assert_eq!(host("https://a.b@mau.test/"), "mau.test");
        assert_eq!(host("http://[::1]:80/"), "[::1]");
        assert_eq!(host("about:blank"), "");
    }
}
