use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::config::HISTORY_MAX;
use crate::models::sanitize_text;

#[derive(Debug, Clone)]
pub struct SearchHistory {
    path: PathBuf,
    entries: Vec<String>,
}

impl SearchHistory {
    pub fn load(path: PathBuf) -> Self {
        let entries = fs::read_to_string(&path).map_or_else(
            |_| Vec::new(),
            |content| {
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                for raw_line in content.lines() {
                    let cleaned = sanitize_text(raw_line);
                    if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
                        out.push(cleaned);
                        if out.len() >= HISTORY_MAX {
                            break;
                        }
                    }
                }
                out
            },
        );
        Self { path, entries }
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Add entry at front (MRU), deduplicating exact matches and capping at HISTORY_MAX.
    /// Persists atomically via temp file + rename.
    pub fn add(&mut self, query: &str) {
        let cleaned = sanitize_text(query);
        if cleaned.is_empty() {
            return;
        }
        self.entries.retain(|e| e != &cleaned);
        self.entries.insert(0, cleaned);
        if self.entries.len() > HISTORY_MAX {
            self.entries.truncate(HISTORY_MAX);
        }
        let _ = self.save_atomic();
    }

    /// Remove a single entry by exact value and persist atomically.
    pub fn remove(&mut self, target: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e != target);
        if self.entries.len() != before {
            let _ = self.save_atomic();
            true
        } else {
            false
        }
    }

    /// Clear all history entries and persist atomically.
    pub fn clear(&mut self) -> usize {
        let count = self.entries.len();
        if count > 0 {
            self.entries.clear();
            let _ = self.save_atomic();
        }
        count
    }

    /// Fish-style case-insensitive prefix ghost-text suggestion.
    /// Returns `(full_suggestion, suffix_to_display)`.
    pub fn suggest(&self, input: &str) -> Option<(String, String)> {
        if input.is_empty() {
            return None;
        }
        let input_lower = input.to_lowercase();

        for candidate in &self.entries {
            let mut cand_chars = candidate.chars();
            let mut lower_prefix = String::with_capacity(input_lower.len() + 4);
            let mut matched = false;

            for ch in cand_chars.by_ref() {
                for lc in ch.to_lowercase() {
                    lower_prefix.push(lc);
                }
                if !input_lower.starts_with(&lower_prefix) {
                    break;
                }
                if lower_prefix.len() == input_lower.len() {
                    matched = true;
                    break;
                }
            }

            if matched {
                let suffix: String = cand_chars.collect();
                if !suffix.is_empty() {
                    return Some((candidate.clone(), suffix));
                }
            }
        }
        None
    }

    fn save_atomic(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_path = temp_path_for(&self.path);
        let mut file = create_private_file(&tmp_path)?;
        for entry in &self.entries {
            writeln!(file, "{entry}")?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, &self.path).inspect_err(|_e| {
            let _ = fs::remove_file(&tmp_path);
        })
    }
}

#[cfg(unix)]
fn create_private_file(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private_file(path: &Path) -> std::io::Result<fs::File> {
    fs::File::create(path)
}

fn temp_path_for(path: &Path) -> PathBuf {
    let pid = std::process::id();
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(".{pid}.tmp"));
    PathBuf::from(tmp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_suggest_unicode_case_insensitive() {
        let hist = SearchHistory {
            path: PathBuf::from("/dev/null"),
            entries: vec![
                "Rust Programming Tutorial".into(),
                "İstanbul Travel Guide".into(),
                "lofi hip hop".into(),
            ],
        };
        let (full, suffix) = hist.suggest("rust prog").unwrap();
        assert_eq!(full, "Rust Programming Tutorial");
        assert_eq!(suffix, "ramming Tutorial");
        assert!(hist.suggest("Rust Programming Tutorial").is_none());

        // Multi-char Unicode lowercase expansion ('İ' -> "i\u{307}") stays aligned
        let (tr_full, tr_suffix) = hist.suggest("İstan").unwrap();
        assert_eq!(tr_full, "İstanbul Travel Guide");
        assert_eq!(tr_suffix, "bul Travel Guide");
    }

    #[test]
    fn test_load_deduplicates_external_edits() {
        let tmp = std::env::temp_dir().join(format!("yfyt_hist_dedup_{}.txt", std::process::id()));
        fs::write(&tmp, "rust\n  \ngo\nrust\nzig\ngo\n").unwrap();
        let hist = SearchHistory::load(tmp.clone());
        assert_eq!(hist.entries(), &["rust", "go", "zig"]);
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn test_remove_and_clear_history() {
        let tmp = std::env::temp_dir().join(format!("yfyt_hist_test_{}.txt", std::process::id()));
        let mut hist = SearchHistory::load(tmp.clone());
        hist.add("first");
        hist.add("second");
        hist.add("third");
        assert_eq!(hist.entries(), &["third", "second", "first"]);

        assert!(hist.remove("second"));
        assert_eq!(hist.entries(), &["third", "first"]);
        assert!(!hist.remove("nonexistent"));

        // Verify persisted on disk
        let reloaded = SearchHistory::load(tmp.clone());
        assert_eq!(reloaded.entries(), &["third", "first"]);

        assert_eq!(hist.clear(), 2);
        assert!(hist.entries().is_empty());
        let reloaded_empty = SearchHistory::load(tmp.clone());
        assert!(reloaded_empty.entries().is_empty());

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn test_add_sanitizes_newlines_without_corrupting_file() {
        let tmp = std::env::temp_dir().join(format!("yfyt_hist_nl_{}.txt", std::process::id()));
        let _ = fs::remove_file(&tmp);
        let mut hist = SearchHistory::load(tmp.clone());
        hist.add("rust\nasync\r\ntutorial");
        assert_eq!(hist.entries(), &["rust async  tutorial"]);

        let reloaded = SearchHistory::load(tmp.clone());
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0], "rust async  tutorial");
        let _ = fs::remove_file(&tmp);
    }
}
