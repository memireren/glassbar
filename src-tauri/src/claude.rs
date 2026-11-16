//! Claude Code usage, counted from the session transcripts on this PC.
//!
//! Claude Code (the terminal tool and the desktop app's Code tab) writes
//! every conversation to `<home>\.claude\projects\...\*.jsonl`. Each
//! assistant reply in those files records how many tokens it used. This
//! module adds them up.
//!
//! It deliberately does NOT read the Claude sign-in or call any Claude API:
//! Anthropic does not allow other tools to use those credentials. The price
//! is that the numbers only cover work done on this computer, and the
//! 5-hour "session" is an estimate built from local activity.
//!
//! No Windows calls in here, so the same file can be compiled and checked
//! against real transcripts on any machine.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Claude's usage window: limits reset five hours after a session starts.
const SESSION_SECS: u64 = 5 * 3600;
const WEEK_SECS: u64 = 7 * 86400;
/// Files and replies older than this are ignored.
const KEEP_SECS: u64 = 8 * 86400;
const MAX_DEPTH: usize = 8;

#[derive(Serialize, Clone, Default, PartialEq, Debug)]
pub struct ModelUse {
    pub model: String,
    pub tokens: u64,
}

#[derive(Serialize, Clone, Default, PartialEq, Debug)]
pub struct ClaudeStats {
    /// The transcripts folder exists (Claude Code has been used here).
    pub available: bool,
    /// The headline numbers (`session_tokens`, `today_tokens`,
    /// `week_tokens` and the per-model figures) leave out cache reads.
    /// Claude re-reads the cached conversation on every turn, so cache
    /// reads are typically 95%+ of the raw total and would drown out the
    /// actual work. They are still reported in `week_cache_read`.
    ///
    /// Tokens in the current 5-hour session, and when it ends (unix
    /// seconds, 0 = no session running).
    pub session_tokens: u64,
    pub session_ends_at: u64,
    pub today_tokens: u64,
    pub week_tokens: u64,
    pub week_input: u64,
    pub week_output: u64,
    pub week_cache_write: u64,
    pub week_cache_read: u64,
    /// Last 7 days per model, biggest first.
    pub models: Vec<ModelUse>,
    /// Set while Claude is refusing requests because a plan limit was hit:
    /// which limit ("five_hour", "seven_day", ...) and when it lifts.
    pub limit_type: String,
    pub limit_resets_at: u64,
}

// What we read from one transcript line. Everything else is skipped.
#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    message: Option<Message>,
    #[serde(rename = "quotaLimits")]
    quota: Option<Quota>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct Quota {
    status: Option<String>,
    #[serde(rename = "resetsAt")]
    resets_at: Option<u64>,
    #[serde(rename = "rateLimitType")]
    limit_type: Option<String>,
}

/// One assistant reply.
struct Entry {
    ts: u64,
    model: u16,
    /// input, output, cache write, cache read
    tok: [u64; 4],
    /// Identifies the reply: a reply is written to the file several times
    /// (once per piece of its content) and must be counted once.
    key: u64,
}

impl Entry {
    fn total(&self) -> u64 {
        self.tok.iter().sum()
    }
    /// Input + output + cache writes: everything except cache reads.
    fn work(&self) -> u64 {
        self.tok[0] + self.tok[1] + self.tok[2]
    }
}

#[derive(Default)]
struct FileState {
    /// How far into the file we have read. Transcripts only grow, so each
    /// pass reads just the new lines.
    offset: u64,
    entries: Vec<Entry>,
}

#[derive(Default)]
pub struct Scanner {
    files: HashMap<PathBuf, FileState>,
    models: Vec<String>,
    /// Latest "limit reached" notice: (when it was logged, when it lifts, kind)
    limit: Option<(u64, u64, String)>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `<home>/.claude/projects`, honouring Claude Code's own override.
pub fn projects_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("projects"));
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .filter(|v| !v.is_empty())?;
    Some(PathBuf::from(home).join(".claude").join("projects"))
}

/// Days from 1970-01-01 to the given date (proleptic Gregorian calendar).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Seconds since 1970 for a date and time of day.
pub fn civil_to_secs(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s
}

/// Parses "2026-11-16T13:53:49.338Z" (always UTC in transcripts).
fn parse_ts(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |from: usize, to: usize| -> Option<i64> { s.get(from..to)?.parse::<i64>().ok() };
    let secs = civil_to_secs(
        num(0, 4)?,
        num(5, 7)?,
        num(8, 10)?,
        num(11, 13)?,
        num(14, 16)?,
        num(17, 19)?,
    );
    u64::try_from(secs).ok()
}

fn intern(models: &mut Vec<String>, name: &str) -> u16 {
    if let Some(i) = models.iter().position(|m| m == name) {
        return i as u16;
    }
    models.push(name.to_string());
    (models.len() - 1) as u16
}

impl Scanner {
    /// Reads whatever was added to the transcripts since the last call and
    /// returns fresh totals. `tz_offset_secs` is local time minus UTC, used
    /// to decide where "today" starts.
    pub fn refresh(&mut self, tz_offset_secs: i64) -> ClaudeStats {
        let Some(root) = projects_dir().filter(|p| p.is_dir()) else {
            return ClaudeStats::default();
        };
        let now = now_secs();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut stack: Vec<(PathBuf, usize)> = vec![(root, 0)];

        while let Some((dir, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for item in rd.flatten() {
                let path = item.path();
                let Ok(kind) = item.file_type() else { continue };
                if kind.is_dir() {
                    if depth < MAX_DEPTH {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }
                if path.extension().map(|e| e != "jsonl").unwrap_or(true) {
                    continue;
                }
                let Ok(meta) = item.metadata() else { continue };
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(now);
                if modified + KEEP_SECS < now {
                    continue;
                }
                self.read_new_lines(&path, meta.len(), now);
                seen.insert(path);
            }
        }
        self.files.retain(|p, _| seen.contains(p));
        self.aggregate(now, tz_offset_secs)
    }

    fn read_new_lines(&mut self, path: &Path, len: u64, now: u64) {
        let Scanner { files, models, limit } = self;
        let state = files.entry(path.to_path_buf()).or_default();
        if len < state.offset {
            // The file was replaced by a shorter one: start over.
            state.offset = 0;
            state.entries.clear();
        }
        if len == state.offset {
            return;
        }
        let Ok(mut file) = File::open(path) else { return };
        if file.seek(SeekFrom::Start(state.offset)).is_err() {
            return;
        }
        let mut reader = BufReader::with_capacity(1 << 20, file);
        let mut buf: Vec<u8> = Vec::new();
        loop {
            buf.clear();
            let n = match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if buf.last() != Some(&b'\n') {
                break; // a line still being written; pick it up next time
            }
            state.offset += n as u64;

            // Cheap test first: most lines (prompts, tool output, file
            // snapshots) are not assistant replies and can be large.
            let has_usage = memchr::memmem::find(&buf, b"\"usage\"").is_some();
            let has_quota = memchr::memmem::find(&buf, b"\"quotaLimits\"").is_some();
            if !has_usage && !has_quota {
                continue;
            }
            let Ok(line) = serde_json::from_slice::<Line>(&buf) else { continue };
            if line.kind.as_deref() != Some("assistant") {
                continue;
            }
            let Some(ts) = line.timestamp.as_deref().and_then(parse_ts) else { continue };
            if ts + KEEP_SECS < now {
                continue;
            }

            if let Some(q) = &line.quota {
                if q.status.as_deref() == Some("rejected") {
                    if let Some(resets) = q.resets_at {
                        if limit.as_ref().map(|l| ts >= l.0).unwrap_or(true) {
                            *limit = Some((ts, resets, q.limit_type.clone().unwrap_or_default()));
                        }
                    }
                }
            }

            let Some(msg) = line.message else { continue };
            let Some(usage) = msg.usage else { continue };
            let model = msg.model.unwrap_or_default();
            // "<synthetic>" marks messages Claude Code made up itself
            // (errors and the like), not real model replies.
            if model.is_empty() || model.starts_with('<') {
                continue;
            }
            let tok = [
                usage.input_tokens.unwrap_or(0),
                usage.output_tokens.unwrap_or(0),
                usage.cache_creation_input_tokens.unwrap_or(0),
                usage.cache_read_input_tokens.unwrap_or(0),
            ];
            let mut hasher = DefaultHasher::new();
            match (&msg.id, &line.request_id) {
                (None, None) => (ts, tok).hash(&mut hasher),
                (id, req) => (id, req).hash(&mut hasher),
            }
            state.entries.push(Entry {
                ts,
                model: intern(models, &model),
                tok,
                key: hasher.finish(),
            });
        }
    }

    fn aggregate(&self, now: u64, tz_offset_secs: i64) -> ClaudeStats {
        // One entry per reply. A resumed conversation copies earlier
        // replies into a new file, so duplicates also cross files.
        let mut unique: HashMap<u64, &Entry> = HashMap::new();
        for entry in self.files.values().flat_map(|f| f.entries.iter()) {
            if entry.ts + KEEP_SECS < now {
                continue;
            }
            unique
                .entry(entry.key)
                .and_modify(|cur| {
                    if entry.total() > cur.total() {
                        *cur = entry;
                    }
                })
                .or_insert(entry);
        }
        let mut list: Vec<&Entry> = unique.into_values().collect();
        list.sort_by_key(|e| e.ts);

        let today_start = {
            let local = now as i64 + tz_offset_secs;
            (local - local.rem_euclid(86400) - tz_offset_secs).max(0) as u64
        };
        let week_start = now.saturating_sub(WEEK_SECS);

        let mut stats = ClaudeStats {
            available: true,
            ..Default::default()
        };
        let mut per_model: HashMap<u16, u64> = HashMap::new();

        // Sessions: a session starts at the top of the hour of its first
        // reply and runs five hours. The next reply after that, or after a
        // five-hour silence, starts a new one.
        let mut block_start = 0u64;
        let mut block_tokens = 0u64;
        let mut last_ts = 0u64;
        let mut have_block = false;

        for e in &list {
            let total = e.work();
            if !have_block || e.ts >= block_start + SESSION_SECS || e.ts >= last_ts + SESSION_SECS {
                block_start = e.ts - e.ts % 3600;
                block_tokens = 0;
                have_block = true;
            }
            block_tokens += total;
            last_ts = e.ts;

            if e.ts >= week_start {
                stats.week_tokens += total;
                stats.week_input += e.tok[0];
                stats.week_output += e.tok[1];
                stats.week_cache_write += e.tok[2];
                stats.week_cache_read += e.tok[3];
                *per_model.entry(e.model).or_default() += total;
            }
            if e.ts >= today_start {
                stats.today_tokens += total;
            }
        }
        if have_block && now < block_start + SESSION_SECS {
            stats.session_tokens = block_tokens;
            stats.session_ends_at = block_start + SESSION_SECS;
        }

        let mut models: Vec<ModelUse> = per_model
            .into_iter()
            .map(|(i, tokens)| ModelUse {
                model: self.models.get(i as usize).cloned().unwrap_or_default(),
                tokens,
            })
            .collect();
        models.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.model.cmp(&b.model)));
        stats.models = models;

        // A limit notice counts only until it lifts, and only if Claude
        // has not answered normally since (extra usage, early reset...).
        if let Some((logged, resets, kind)) = &self.limit {
            if *resets > now && last_ts <= *logged {
                stats.limit_type = kind.clone();
                stats.limit_resets_at = *resets;
            }
        }
        stats
    }
}
