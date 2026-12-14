use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use crate::config::HISTORY_MAX;
use crate::models::{sanitize_text, write_private_atomic_fast};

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

    /// Return references to entries matching `filter` case-insensitively without cloning strings.
    /// Uses a zero-allocation ASCII fast path and falls back to full Unicode case folding only
    /// when either `filter` or an entry contains non-ASCII characters.
    pub fn filtered(&self, filter: &str) -> Vec<&str> {
        let trimmed = filter.trim();
        if trimmed.is_empty() {
            return self.entries.iter().map(String::as_str).collect();
        }
        if trimmed.is_ascii() {
            let needle_bytes = trimmed.as_bytes();
            let mut needle_lower_unicode: Option<String> = None;
            return self
                .entries
                .iter()
                .filter_map(|e| {
                    if e.is_ascii() {
                        let hay = e.as_bytes();
                        (hay.len() >= needle_bytes.len()
                            && hay
                                .windows(needle_bytes.len())
                                .any(|w| w.eq_ignore_ascii_case(needle_bytes)))
                        .then_some(e.as_str())
                    } else {
                        let lower =
                            needle_lower_unicode.get_or_insert_with(|| trimmed.to_lowercase());
                        e.to_lowercase()
                            .contains(lower.as_str())
                            .then_some(e.as_str())
                    }
                })
                .collect();
        }
        let filter_lower = trimmed.to_lowercase();
        self.entries
            .iter()
            .filter(|e| e.to_lowercase().contains(&filter_lower))
            .map(String::as_str)
            .collect()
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
        let input_ascii = input.is_ascii();
        let mut input_lower_cache: Option<String> = None;

        for candidate in &self.entries {
            if input_ascii && candidate.is_ascii() {
                if candidate.len() > input.len()
                    && candidate.as_bytes()[..input.len()].eq_ignore_ascii_case(input.as_bytes())
                {
                    return Some((candidate.clone(), candidate[input.len()..].to_string()));
                }
                continue;
            }

            let input_lower = input_lower_cache.get_or_insert_with(|| input.to_lowercase());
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
        let mut buf = String::new();
        for entry in &self.entries {
            buf.push_str(entry);
            buf.push('\n');
        }
        write_private_atomic_fast(&self.path, buf.as_bytes())
    }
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

    #[test]
    fn test_filtered_ascii_and_unicode_case_insensitive() {
        let hist = SearchHistory {
            path: PathBuf::from("/dev/null"),
            entries: vec![
                "Rust Programming Tutorial".into(),
                "İstanbul Travel Guide".into(),
                "lofi hip hop".into(),
            ],
        };
        assert_eq!(hist.filtered("").len(), 3);
        assert_eq!(hist.filtered("RUST"), vec!["Rust Programming Tutorial"]);
        assert_eq!(hist.filtered("LOFI"), vec!["lofi hip hop"]);
        assert_eq!(hist.filtered("İSTAN"), vec!["İstanbul Travel Guide"]);
        assert_eq!(
            hist.filtered("i"),
            vec![
                "Rust Programming Tutorial",
                "İstanbul Travel Guide",
                "lofi hip hop"
            ]
        );
    }
}
