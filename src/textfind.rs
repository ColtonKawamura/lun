//! Finding cards: fuzzy title matching and text-inside-a-card search.
//!
//! One implementation shared by the web board's `/api/tasks/find` endpoint
//! (`db::find_card_text`) and the TUI's text finder (which searches its
//! in-memory snapshot). The web page's `Space f f` picker uses the same fuzzy
//! scoring algorithm in JavaScript (`static/index.html`, `fuzzyScore`).

/// Where a text hit was found. Ordered by how directly it answers "what is
/// this card about": the title first, then notes, then metadata, then the
/// side tables, then history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HitField {
    Title,
    Notes,
    Labels,
    Branch,
    Link,
    Attachment,
    Log,
}

impl HitField {
    pub fn name(self) -> &'static str {
        match self {
            HitField::Title => "title",
            HitField::Notes => "notes",
            HitField::Labels => "labels",
            HitField::Branch => "branch",
            HitField::Link => "link",
            HitField::Attachment => "attachment",
            HitField::Log => "log",
        }
    }
}

/// One card that matched, with its best snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTextHit {
    pub task_key: String,
    pub title: String,
    pub status: String,
    pub project_id: Option<i64>,
    pub field: String,
    pub snippet: String,
    pub hits: usize,
}

crate::impl_to_json!(TaskTextHit { task_key, title, status, project_id, field, snippet, hits });

/// Everything searchable on one card, borrowed from a DB row or the TUI's
/// snapshot.
pub struct FindSource<'a> {
    pub task_key: &'a str,
    pub title: &'a str,
    pub status: &'a str,
    pub project_id: Option<i64>,
    pub labels: &'a str,
    pub branch: &'a str,
    pub notes: &'a str,
    /// `(label, uri)` pairs, newest first.
    pub links: Vec<(&'a str, &'a str)>,
    pub attachments: Vec<&'a str>,
    /// Log messages, newest first.
    pub logs: Vec<&'a str>,
}

/// Search every source of every card and return one row per matching card,
/// best field first. Case-insensitive. An empty needle matches nothing.
pub fn find_text_in(sources: &[FindSource<'_>], needle: &str) -> Vec<TaskTextHit> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(HitField, TaskTextHit)> = Vec::new();
    for s in sources {
        let mut best: Option<(HitField, String, usize)> = None;
        let mut consider = |field: HitField, snippet: String, hits: usize| {
            let better = match &best {
                Some((f, _, _)) => field < *f,
                None => true,
            };
            if better {
                best = Some((field, snippet, hits));
            }
        };
        if let Some((snippet, hits)) = first_hit(s.title, needle) {
            consider(HitField::Title, snippet, hits);
        }
        if let Some((snippet, hits)) = first_hit(s.notes, needle) {
            consider(HitField::Notes, snippet, hits);
        }
        if let Some((snippet, hits)) = first_hit(s.labels, needle) {
            consider(HitField::Labels, snippet, hits);
        }
        if let Some((snippet, hits)) = first_hit(s.branch, needle) {
            consider(HitField::Branch, snippet, hits);
        }
        let mut link_hits = 0usize;
        let mut link_snippet: Option<String> = None;
        for (label, uri) in &s.links {
            let label_hit = first_hit(label, needle);
            let uri_hit = first_hit(uri, needle);
            if label_hit.is_some() || uri_hit.is_some() {
                link_hits += 1;
                if link_snippet.is_none() {
                    link_snippet = Some(if label_hit.is_some() {
                        clip_text(&format!("{label} — {uri}"), needle, 140)
                    } else {
                        clip_text(uri, needle, 140)
                    });
                }
            }
        }
        if let Some(snippet) = link_snippet {
            consider(HitField::Link, snippet, link_hits);
        }
        let mut att_hits = 0usize;
        let mut att_snippet: Option<String> = None;
        for name in &s.attachments {
            if first_hit(name, needle).is_some() {
                att_hits += 1;
                if att_snippet.is_none() {
                    att_snippet = Some(clip_text(name, needle, 140));
                }
            }
        }
        if let Some(snippet) = att_snippet {
            consider(HitField::Attachment, snippet, att_hits);
        }
        let mut log_hits = 0usize;
        let mut log_snippet: Option<String> = None;
        for message in &s.logs {
            if let Some((snippet, _)) = first_hit(message, needle) {
                log_hits += 1;
                if log_snippet.is_none() {
                    log_snippet = Some(snippet);
                }
            }
        }
        if let Some(snippet) = log_snippet {
            consider(HitField::Log, snippet, log_hits);
        }
        if let Some((field, snippet, hits)) = best {
            out.push((
                field,
                TaskTextHit {
                    task_key: s.task_key.to_string(),
                    title: s.title.to_string(),
                    status: s.status.to_string(),
                    project_id: s.project_id,
                    field: field.name().to_string(),
                    snippet,
                    hits,
                },
            ));
        }
    }
    out.sort_by(|(af, a), (bf, b)| af.cmp(bf).then_with(|| a.task_key.cmp(&b.task_key)));
    out.into_iter().map(|(_, hit)| hit).collect()
}

/// Fuzzy-match `needle` against `haystack`, case-insensitive. `None` when the
/// needle's characters do not all appear in order; otherwise a score where
/// higher is better. Consecutive characters and word starts score extra, so
/// `fix` ranks "fix card" above "prefix box".
pub fn fuzzy_score(haystack: &str, needle: &str) -> Option<i64> {
    if needle.is_empty() {
        return Some(0);
    }
    let hay: Vec<char> = haystack.to_lowercase().chars().collect();
    let need: Vec<char> = needle.to_lowercase().chars().collect();
    let mut score: i64 = 0;
    let mut from = 0usize;
    let mut prev: Option<usize> = None;
    for &nc in &need {
        let mut found = None;
        for (i, &hc) in hay.iter().enumerate().skip(from) {
            if hc == nc {
                found = Some(i);
                break;
            }
        }
        let idx = found?;
        score += 10;
        if prev.is_some_and(|p| idx == p + 1) {
            score += 15;
        }
        if idx == 0 || !hay[idx - 1].is_alphanumeric() {
            score += 20;
        }
        prev = Some(idx);
        from = idx + 1;
    }
    Some(score)
}

/// The first line of `text` that contains `needle`, clipped to about
/// `max` characters around the match, plus the number of matching lines.
pub fn first_hit(text: &str, needle: &str) -> Option<(String, usize)> {
    let needle = needle.trim();
    if needle.is_empty() {
        return None;
    }
    let needle_lower: Vec<char> = needle.to_lowercase().chars().collect();
    let mut hits = 0usize;
    let mut first: Option<String> = None;
    for line in text.lines() {
        let line_lower: Vec<char> = line.to_lowercase().chars().collect();
        if find_chars(&line_lower, &needle_lower).is_some() {
            hits += 1;
            if first.is_none() {
                first = Some(clip_text(line, needle, 140));
            }
        }
    }
    first.map(|s| (s, hits))
}

/// Clip one line to `max` characters, keeping the match in view and marking
/// each cut with an ellipsis. Trims surrounding whitespace.
fn clip_text(line: &str, needle: &str, max: usize) -> String {
    let chars: Vec<char> = line.chars().collect();
    let trimmed: String = line.trim().to_string();
    if chars.len() <= max {
        return trimmed;
    }
    let needle_lower: Vec<char> = needle.to_lowercase().chars().collect();
    let line_lower: Vec<char> = line.to_lowercase().chars().collect();
    let at = find_chars(&line_lower, &needle_lower).unwrap_or(0);
    let span = needle.chars().count().max(1);
    let room = max.saturating_sub(span).max(1);
    let start = at.saturating_sub(room / 2);
    let end = (start + max).min(chars.len());
    let start = end.saturating_sub(max);
    let mut s = String::new();
    if start > 0 {
        s.push('…');
    }
    s.extend(chars[start..end].iter());
    if end < chars.len() {
        s.push('…');
    }
    s.trim().to_string()
}

/// Case-insensitive contiguous match on char slices: the first index where
/// `needle` occurs in `hay`.
fn find_chars(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_prefers_consecutive_and_word_start() {
        let exact = fuzzy_score("fix card", "fix").unwrap();
        let scattered = fuzzy_score("prefix box", "fix").unwrap();
        assert!(exact > scattered, "{exact} vs {scattered}");
        assert_eq!(fuzzy_score("abc", "x"), None);
        assert_eq!(fuzzy_score("anything", ""), Some(0));
        assert!(fuzzy_score("T-cpgv", "cpgv").is_some());
    }

    #[test]
    fn first_hit_reports_the_line_and_the_count() {
        let text = "first line\nanother line with bug here\nlast bug again";
        let (snippet, hits) = first_hit(text, "bug").unwrap();
        assert_eq!(hits, 2);
        assert_eq!(snippet, "another line with bug here");
        assert_eq!(first_hit(text, "missing"), None);
    }

    #[test]
    fn long_lines_keep_the_match_visible() {
        let long = format!("{} needle {}", "a".repeat(300), "b".repeat(300));
        let snippet = clip_text(&long, "needle", 60);
        assert!(snippet.contains("needle"), "{snippet}");
        assert!(snippet.starts_with('…') && snippet.ends_with('…'), "{snippet}");
        assert!(snippet.chars().count() <= 62);
    }

    #[test]
    fn one_row_per_card_with_the_best_field() {
        let sources = vec![FindSource {
            task_key: "T-aaaa",
            title: "a card",
            status: "review",
            project_id: Some(3),
            labels: "",
            branch: "finder",
            notes: "the finder notes mention telescope",
            links: Vec::new(),
            attachments: Vec::new(),
            logs: vec!["finder work continued", "telescope everywhere"],
        }];
        let hits = find_text_in(&sources, "finder");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].field, "notes");
        assert_eq!(hits[0].hits, 1);
        assert!(hits[0].snippet.contains("finder"));
    }

    #[test]
    fn title_beats_everything_and_logs_are_last() {
        let sources = vec![
            FindSource {
                task_key: "T-bbbb",
                title: "old card",
                status: "closed",
                project_id: None,
                labels: "",
                branch: "",
                notes: "",
                links: Vec::new(),
                attachments: Vec::new(),
                logs: vec!["needle in the log"],
            },
            FindSource {
                task_key: "T-aaaa",
                title: "needle card",
                status: "planning",
                project_id: None,
                labels: "",
                branch: "",
                notes: "",
                links: Vec::new(),
                attachments: Vec::new(),
                logs: Vec::new(),
            },
        ];
        let hits = find_text_in(&sources, "needle");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].task_key, "T-aaaa");
        assert_eq!(hits[0].field, "title");
        assert_eq!(hits[1].field, "log");
    }
}
