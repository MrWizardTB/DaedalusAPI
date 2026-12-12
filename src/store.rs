//! Where API keeps things: one TOML file per collection in
//! `<data>/collections/`, `environments.toml` and `history.toml` (the last
//! [`HISTORY_LEN`] sends) in the user's data folder.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{Collection, Environment, Request};

pub const HISTORY_LEN: usize = 100;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Environments {
    pub active: Option<String>,
    pub environments: Vec<Environment>,
}

impl Environments {
    pub fn active(&self) -> Option<&Environment> {
        let name = self.active.as_deref()?;
        self.environments.iter().find(|e| e.name == name)
    }
}

/// One send: the request as written (variables not filled in, so secrets
/// held in `$env:` variables are not copied here) and its outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryEntry {
    pub request: Request,
    /// Seconds since 1970.
    pub when: u64,
    /// 0 when curl failed.
    pub status: u16,
    pub time_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    pub entries: Vec<HistoryEntry>,
}

impl History {
    /// Newest first; keeps [`HISTORY_LEN`].
    pub fn push(&mut self, e: HistoryEntry) {
        self.entries.insert(0, e);
        self.entries.truncate(HISTORY_LEN);
    }
}

/// A file name for a collection: lower case, `-` between words.
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.trim().chars() {
        if c.is_alphanumeric() {
            s.extend(c.to_lowercase());
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_end_matches('-').to_owned();
    if s.is_empty() { "collection".into() } else { s }
}

pub struct Store {
    pub root: PathBuf,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn collections_dir(&self) -> PathBuf {
        self.root.join("collections")
    }

    /// Every collection, sorted by name. Files that do not parse are
    /// reported, not dropped silently.
    pub fn load_collections(&self) -> (Vec<Collection>, Vec<String>) {
        let mut out = Vec::new();
        let mut errors = Vec::new();
        let Ok(rd) = std::fs::read_dir(self.collections_dir()) else {
            return (out, errors);
        };
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        files.sort();
        for f in files {
            match std::fs::read_to_string(&f)
                .map_err(|e| e.to_string())
                .and_then(|t| toml::from_str::<Collection>(&t).map_err(|e| e.to_string()))
            {
                Ok(mut c) => {
                    if c.name.trim().is_empty() {
                        c.name = f
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                    }
                    out.push(c);
                }
                Err(e) => errors.push(format!("{}: {e}", f.display())),
            }
        }
        out.sort_by_key(|c| c.name.to_lowercase());
        (out, errors)
    }

    pub fn collection_path(&self, name: &str) -> PathBuf {
        self.collections_dir().join(format!("{}.toml", slug(name)))
    }

    pub fn save_collection(&self, c: &Collection) -> Result<(), String> {
        write_toml(&self.collection_path(&c.name), c)
    }

    pub fn delete_collection(&self, name: &str) -> Result<(), String> {
        let p = self.collection_path(name);
        match std::fs::remove_file(&p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", p.display())),
        }
    }

    pub fn load_environments(&self) -> Environments {
        read_toml(&self.root.join("environments.toml")).unwrap_or_default()
    }

    pub fn save_environments(&self, e: &Environments) -> Result<(), String> {
        write_toml(&self.root.join("environments.toml"), e)
    }

    pub fn load_history(&self) -> History {
        read_toml(&self.root.join("history.toml")).unwrap_or_default()
    }

    pub fn save_history(&self, h: &History) -> Result<(), String> {
        write_toml(&self.root.join("history.toml"), h)
    }
}

fn read_toml<T: for<'de> Deserialize<'de>>(p: &Path) -> Option<T> {
    toml::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

/// Write through a temporary file and rename, so a crash never leaves
/// half a file.
fn write_toml<T: Serialize>(p: &Path, value: &T) -> Result<(), String> {
    let text = toml::to_string_pretty(value).map_err(|e| e.to_string())?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = p.with_extension("toml.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, p).map_err(|e| format!("{}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{KeyValue, Method};

    fn temp(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("daedalus-api-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("My API v2"), "my-api-v2");
        assert_eq!(slug("  --Users / Admin!! "), "users-admin");
        assert_eq!(slug("///"), "collection");
    }

    #[test]
    fn collections_environments_and_history_round_trip() {
        let root = temp("store");
        let s = Store::new(root.clone());
        assert!(s.load_collections().0.is_empty());
        let c = Collection {
            name: "GitHub".into(),
            requests: vec![Request {
                name: "Me".into(),
                method: Method::Get,
                url: "{{base}}/user".into(),
                headers: vec![KeyValue::new("Accept", "application/json")],
                ..Default::default()
            }],
        };
        s.save_collection(&c).unwrap();
        s.save_collection(&Collection {
            name: "alpha".into(),
            requests: vec![],
        })
        .unwrap();
        std::fs::write(root.join("collections/broken.toml"), "requests = 3").unwrap();
        let (all, errors) = s.load_collections();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "alpha");
        assert_eq!(all[1], c);
        assert_eq!(errors.len(), 1);
        s.delete_collection("alpha").unwrap();
        s.delete_collection("never existed").unwrap();
        assert_eq!(s.load_collections().0.len(), 1);

        let env = Environments {
            active: Some("dev".into()),
            environments: vec![Environment {
                name: "dev".into(),
                vars: vec![KeyValue::new("base", "http://localhost:8080")],
            }],
        };
        s.save_environments(&env).unwrap();
        let back = s.load_environments();
        assert_eq!(back, env);
        assert_eq!(back.active().map(|e| e.vars.len()), Some(1));

        let mut h = History::default();
        for i in 0..(HISTORY_LEN + 5) {
            h.push(HistoryEntry {
                status: 200,
                when: i as u64,
                ..Default::default()
            });
        }
        assert_eq!(h.entries.len(), HISTORY_LEN);
        assert_eq!(h.entries[0].when, (HISTORY_LEN + 4) as u64);
        s.save_history(&h).unwrap();
        assert_eq!(s.load_history(), h);
        let _ = std::fs::remove_dir_all(&root);
    }
}
