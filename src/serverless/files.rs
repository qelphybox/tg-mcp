//! A bot's files and schedules as the tools take them (#220), and the plan
//! of one deploy: which modules, static files and schedules change against
//! what `GET /get` says is deployed. Pure: no call to Telegram here.
//!
//! - **Paths** are POSIX and relative: at most [`MAX_PATH_SEGMENTS`]
//!   segments of `[A-Za-z0-9._-]`, no `.` or `..` segment.
//! - **Modules:** `handlers/<name>.js`, `endpoints/<name>.js`,
//!   `tasks/<name>.js` (one level, as `@tgcloud/cli` 0.3.0 lays them out),
//!   `lib/….js` (nested) and `schema.js`. On the wire a module is its path
//!   without `.js`.
//! - **Static:** `static/…` ending in one of [`STATIC_EXTENSIONS`]; on the
//!   wire a static path is relative to `static/`.
//! - **Size:** at most [`MAX_FILES_PER_CALL`] files a call, [`MAX_FILE_BYTES`]
//!   a file and [`MAX_CALL_BYTES`] in all, UTF-8 text (a `String`).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Files one call may give.
pub const MAX_FILES_PER_CALL: usize = 50;
/// The largest file, in bytes of UTF-8.
pub const MAX_FILE_BYTES: usize = 256 * 1024;
/// All the files of one call, in bytes.
pub const MAX_CALL_BYTES: usize = 1024 * 1024;
/// The deepest path.
pub const MAX_PATH_SEGMENTS: usize = 8;
/// The longest path, in bytes.
pub const MAX_PATH_BYTES: usize = 256;
/// Schedules a bot may have.
pub const MAX_SCHEDULES: usize = 20;
/// Longest cron expression, in bytes.
pub const MAX_CRON_BYTES: usize = 100;
/// Largest `input` of a schedule, as JSON.
pub const MAX_INPUT_BYTES: usize = 4 * 1024;

/// The folders of modules that are one level deep.
const FLAT_MODULE_DIRS: [&str; 3] = ["handlers", "endpoints", "tasks"];
/// The static file types a bot may serve.
pub const STATIC_EXTENSIONS: [&str; 7] = [".html", ".css", ".js", ".json", ".svg", ".txt", ".md"];

/// What the tools say is wrong with the files or schedules they were given:
/// before any call to Telegram, so nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidFiles(pub String);

fn invalid(msg: impl Into<String>) -> InvalidFiles {
    InvalidFiles(msg.into())
}

/// Where a file goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileKind {
    /// A code module, by its module name (`handlers/message`).
    Module(String),
    /// A static file, by its path inside `static/` (`index.html`).
    Static(String),
}

/// What `path` is, or why it can't be one of a bot's files.
pub fn classify(path: &str) -> Result<FileKind, InvalidFiles> {
    let bad = |why: &str| invalid(format!("{}: {why}", shown(path)));
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err(bad("a path is 1 to 256 characters"));
    }
    if !path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
    {
        return Err(bad("a path has only letters, digits and . _ - /"));
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() > MAX_PATH_SEGMENTS {
        return Err(bad("a path has at most 8 segments"));
    }
    if segments
        .iter()
        .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return Err(bad(
            "a path is relative, without empty, `.` or `..` segments",
        ));
    }
    if path == "schema.js" {
        return Ok(FileKind::Module("schema".into()));
    }
    let dir = segments[0];
    if dir == "static" {
        if segments.len() < 2 || !STATIC_EXTENSIONS.iter().any(|e| path.ends_with(e)) {
            return Err(bad(
                "a static file is static/… ending in .html .css .js .json .svg .txt or .md",
            ));
        }
        return Ok(FileKind::Static(segments[1..].join("/")));
    }
    let module = path.strip_suffix(".js");
    let flat = FLAT_MODULE_DIRS.contains(&dir);
    if !(flat || dir == "lib") || segments.len() < 2 {
        return Err(bad(
            "a bot's files are handlers/, endpoints/, tasks/, lib/, schema.js or static/",
        ));
    }
    if flat && segments.len() != 2 {
        return Err(bad("handlers/, endpoints/ and tasks/ have no subfolders"));
    }
    match module {
        Some(module)
            if !module.ends_with('/') && !segments[segments.len() - 1].starts_with('.') =>
        {
            Ok(FileKind::Module(module.into()))
        }
        _ => Err(bad("a module ends in .js")),
    }
}

/// A path as an error may quote it: the caller's own, cut short.
fn shown(path: &str) -> String {
    let cut: String = path.chars().take(80).collect();
    format!("`{}`", cut.escape_default())
}

/// The path of module `module` (`handlers/message` → `handlers/message.js`).
pub fn module_path(module: &str) -> String {
    format!("{module}.js")
}

/// The path of static file `rel` (`index.html` → `static/index.html`).
pub fn static_path(rel: &str) -> String {
    format!("static/{rel}")
}

/// Lowercase hex SHA-256, as static blobs are named.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// One static file as a bundle's manifest lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticEntry {
    /// Lowercase hex SHA-256 of its bytes.
    pub hash: String,
    pub size: u64,
}

/// The deployed static bundle, as `GET /get` reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct StaticBundle {
    pub hash: String,
    /// By path inside `static/`.
    pub manifest: BTreeMap<String, StaticEntry>,
    /// The serving config, kept as it is.
    pub config: Value,
}

/// A bot's deployed state, as `GET /get` reports it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BotState {
    /// `None` while nothing is deployed.
    pub revision: Option<i64>,
    /// Module name → code.
    pub modules: BTreeMap<String, String>,
    pub bundle: Option<StaticBundle>,
    /// Name → the schedule as Telegram holds it; `None` when it reports none.
    pub schedules: Option<Map<String, Value>>,
}

/// A schedule as a tool takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct NewSchedule {
    /// A module in `tasks/`, without the folder or `.js`.
    pub task: String,
    /// 5 fields, UTC.
    pub cron: String,
    pub input: Option<Map<String, Value>>,
    pub enabled: Option<bool>,
}

/// What one deploy_bot call asks for.
#[derive(Debug, Clone, Default)]
pub struct Changes {
    /// Path → text, upserted.
    pub files: Vec<(String, String)>,
    /// Paths to delete.
    pub delete: Vec<String>,
    /// Name → schedule, upserted.
    pub schedules: Vec<(String, NewSchedule)>,
    /// Schedule names to remove.
    pub remove_schedules: Vec<String>,
}

/// The static part of a deploy.
#[derive(Debug, Clone, PartialEq)]
pub enum StaticPlan {
    /// No static file is left: `static: {hash: false}`.
    Remove,
    /// A new bundle: prepare `manifest`, upload what is missing of `blobs`.
    Upload {
        manifest: BTreeMap<String, StaticEntry>,
        config: Value,
        /// Hash → bytes, for the files this call gives.
        blobs: BTreeMap<String, Vec<u8>>,
    },
}

/// One deploy, planned against the deployed state.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub expected_revision: Option<i64>,
    /// The full module list, when code changed.
    pub manifest: Option<Vec<String>>,
    /// Only the modules whose text changed.
    pub changed_sources: BTreeMap<String, String>,
    pub bundle: Option<StaticPlan>,
    /// The full set of schedules, when it changed.
    pub schedules: Option<Map<String, Value>>,
    /// Paths written (new or changed), sorted.
    pub changed: Vec<String>,
    /// Paths deleted, sorted.
    pub deleted: Vec<String>,
    /// Schedule names added or changed, sorted.
    pub schedules_set: Vec<String>,
    /// Schedule names removed, sorted.
    pub schedules_removed: Vec<String>,
}

impl Plan {
    /// Nothing differs from what is deployed: no call is needed.
    pub fn is_unchanged(&self) -> bool {
        self.manifest.is_none() && self.bundle.is_none() && self.schedules.is_none()
    }
}

/// Checks a call's files against the caps: count, sizes, paths. The kind of
/// each, in order.
pub fn check_files(files: &[(String, String)]) -> Result<Vec<FileKind>, InvalidFiles> {
    if files.len() > MAX_FILES_PER_CALL {
        return Err(invalid(format!(
            "at most {MAX_FILES_PER_CALL} files a call; split the deploy"
        )));
    }
    let mut total = 0;
    let mut seen = BTreeSet::new();
    let mut kinds = Vec::with_capacity(files.len());
    for (path, text) in files {
        let kind = classify(path)?;
        if text.len() > MAX_FILE_BYTES {
            return Err(invalid(format!(
                "{}: a file is at most 256 KiB",
                shown(path)
            )));
        }
        total += text.len();
        if total > MAX_CALL_BYTES {
            return Err(invalid("at most 1 MiB of files a call; split the deploy"));
        }
        if !seen.insert(path.as_str()) {
            return Err(invalid(format!("{} is given twice", shown(path))));
        }
        kinds.push(kind);
    }
    Ok(kinds)
}

/// A schedule's name: `^[A-Za-z0-9_-]{1,64}$`.
pub fn is_schedule_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A schedule as Telegram normalizes it: `{task, cron, input, enabled}`
/// with defaults, the cron's fields single-spaced; other keys kept.
pub fn normalize_schedule(entry: &Value) -> Value {
    let mut out = entry.as_object().cloned().unwrap_or_default();
    if let Some(Value::String(cron)) = out.get("cron") {
        let cron = cron.split_whitespace().collect::<Vec<_>>().join(" ");
        out.insert("cron".into(), Value::String(cron));
    }
    out.entry("input").or_insert_with(|| json!({}));
    out.entry("enabled").or_insert(Value::Bool(true));
    Value::Object(out)
}

fn check_schedule(name: &str, schedule: &NewSchedule) -> Result<(), InvalidFiles> {
    if !is_schedule_name(name) {
        return Err(invalid(format!(
            "schedule {}: a name is 1 to 64 letters, digits, _ or -",
            shown(name)
        )));
    }
    let task = &schedule.task;
    if task.is_empty()
        || task.len() > 64
        || !task
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        || task.ends_with(".js")
        || task.starts_with('.')
    {
        return Err(invalid(format!(
            "schedule {name}: `task` names a module in tasks/ without the folder or .js \
             (\"digest\" for tasks/digest.js)"
        )));
    }
    let cron = schedule.cron.trim();
    if cron.len() > MAX_CRON_BYTES
        || !cron.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        || cron.split_whitespace().count() != 5
    {
        return Err(invalid(format!(
            "schedule {name}: `cron` has 5 fields (minute hour day-of-month month day-of-week, \
             UTC), no seconds and no @daily, e.g. \"0 6 * * *\""
        )));
    }
    if let Some(input) = &schedule.input {
        let bytes = serde_json::to_vec(input)
            .map(|v| v.len())
            .unwrap_or(usize::MAX);
        if bytes > MAX_INPUT_BYTES {
            return Err(invalid(format!(
                "schedule {name}: `input` is at most 4 KiB of JSON"
            )));
        }
    }
    Ok(())
}

/// Plans a deploy of `changes` over `state`: merges files (upsert) and
/// deletions into the deployed set, schedules (upsert by name) and removals
/// into the deployed schedules, and keeps only what differs.
pub fn plan(state: &BotState, changes: &Changes) -> Result<Plan, InvalidFiles> {
    let kinds = check_files(&changes.files)?;
    let given: BTreeSet<&str> = changes.files.iter().map(|(p, _)| p.as_str()).collect();
    if changes.delete.len() > MAX_FILES_PER_CALL {
        return Err(invalid(format!(
            "at most {MAX_FILES_PER_CALL} paths to delete a call"
        )));
    }
    let mut delete_modules = BTreeSet::new();
    let mut delete_static = BTreeSet::new();
    for path in &changes.delete {
        if given.contains(path.as_str()) {
            return Err(invalid(format!(
                "{} is both given and deleted",
                shown(path)
            )));
        }
        match classify(path)? {
            FileKind::Module(m) => delete_modules.insert(m),
            FileKind::Static(s) => delete_static.insert(s),
        };
    }

    // Code.
    let mut modules = state.modules.clone();
    let mut changed_sources = BTreeMap::new();
    let mut changed = Vec::new();
    let mut deleted = Vec::new();
    let mut static_files = Vec::new();
    for ((path, text), kind) in changes.files.iter().zip(kinds) {
        match kind {
            FileKind::Module(module) => {
                if modules.get(&module) != Some(text) {
                    modules.insert(module.clone(), text.clone());
                    changed_sources.insert(module, text.clone());
                    changed.push(path.clone());
                }
            }
            FileKind::Static(rel) => static_files.push((rel, path.clone(), text.as_bytes())),
        }
    }
    for module in &delete_modules {
        if modules.remove(module).is_some() {
            deleted.push(module_path(module));
        }
    }
    // Only modules are deleted so far.
    let code_changed = !changed_sources.is_empty() || !deleted.is_empty();
    let manifest = code_changed.then(|| modules.keys().cloned().collect::<Vec<_>>());

    // Static.
    let old = state.bundle.as_ref();
    let mut bundle_manifest = old.map(|b| b.manifest.clone()).unwrap_or_default();
    let mut blobs = BTreeMap::new();
    for (rel, path, bytes) in static_files {
        let entry = StaticEntry {
            hash: sha256_hex(bytes),
            size: bytes.len() as u64,
        };
        if bundle_manifest.get(&rel) != Some(&entry) {
            blobs.insert(entry.hash.clone(), bytes.to_vec());
            bundle_manifest.insert(rel, entry);
            changed.push(path);
        }
    }
    for rel in &delete_static {
        if bundle_manifest.remove(rel).is_some() {
            deleted.push(static_path(rel));
        }
    }
    let old_manifest = old.map(|b| b.manifest.clone()).unwrap_or_default();
    let bundle = if bundle_manifest == old_manifest {
        None
    } else if bundle_manifest.is_empty() {
        Some(StaticPlan::Remove)
    } else {
        Some(StaticPlan::Upload {
            manifest: bundle_manifest,
            config: old.map(|b| b.config.clone()).unwrap_or_else(|| json!({})),
            blobs,
        })
    };

    // Schedules.
    let deployed = state.schedules.clone().unwrap_or_default();
    let mut next = deployed.clone();
    let mut names = BTreeSet::new();
    for (name, schedule) in &changes.schedules {
        check_schedule(name, schedule)?;
        if !names.insert(name.as_str()) {
            return Err(invalid(format!("schedule {name} is given twice")));
        }
        if changes.remove_schedules.contains(name) {
            return Err(invalid(format!("schedule {name} is both set and removed")));
        }
        let mut entry = Map::new();
        entry.insert("task".into(), Value::String(schedule.task.clone()));
        entry.insert(
            "cron".into(),
            Value::String(schedule.cron.trim().to_string()),
        );
        entry.insert(
            "input".into(),
            Value::Object(schedule.input.clone().unwrap_or_default()),
        );
        entry.insert(
            "enabled".into(),
            Value::Bool(schedule.enabled.unwrap_or(true)),
        );
        next.insert(name.clone(), Value::Object(entry));
    }
    let mut schedules_removed = Vec::new();
    for name in &changes.remove_schedules {
        if next.remove(name).is_some() {
            schedules_removed.push(name.clone());
        }
    }
    if next.len() > MAX_SCHEDULES {
        return Err(invalid(format!(
            "a bot has at most {MAX_SCHEDULES} schedules; remove_schedules some first"
        )));
    }
    let normalized = |set: &Map<String, Value>| -> BTreeMap<String, Value> {
        set.iter()
            .map(|(k, v)| (k.clone(), normalize_schedule(v)))
            .collect()
    };
    let before = normalized(&deployed);
    let after = normalized(&next);
    let mut schedules_set: Vec<String> = after
        .iter()
        .filter(|(name, entry)| before.get(*name) != Some(entry))
        .map(|(name, _)| name.clone())
        .collect();
    schedules_set.sort();
    let schedules = (before != after).then_some(next.clone());
    if schedules.is_some() {
        // Each task must be a tasks/ module once the code is merged.
        for (name, entry) in &next {
            let task = entry
                .get("task")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !modules.contains_key(&format!("tasks/{task}")) {
                return Err(invalid(format!(
                    "schedule {name} runs task `{}`, but there is no tasks/{}.js; deploy it in \
                     the same call or first",
                    task.escape_default(),
                    task.escape_default()
                )));
            }
        }
    }

    changed.sort();
    deleted.sort();
    schedules_removed.sort();
    Ok(Plan {
        expected_revision: state.revision,
        manifest,
        changed_sources,
        bundle,
        schedules,
        changed,
        deleted,
        schedules_set,
        schedules_removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(p, t)| (p.to_string(), t.to_string()))
            .collect()
    }

    #[test]
    fn paths_are_the_cli_layout() {
        assert_eq!(
            classify("handlers/message.js"),
            Ok(FileKind::Module("handlers/message".into()))
        );
        assert_eq!(classify("schema.js"), Ok(FileKind::Module("schema".into())));
        assert_eq!(
            classify("lib/a/b/c.js"),
            Ok(FileKind::Module("lib/a/b/c".into()))
        );
        assert_eq!(
            classify("static/css/app.css"),
            Ok(FileKind::Static("css/app.css".into()))
        );
        for bad in [
            "",
            "/handlers/message.js",
            "handlers/../schema.js",
            "handlers/./m.js",
            "handlers//m.js",
            "handlers/m.ts",
            "handlers/sub/m.js",
            "tasks/.js",
            "other/m.js",
            "handlers",
            "static/app.exe",
            "static/a b.html",
            "lib/a/b/c/d/e/f/g/h.js",
            "lib/é.js",
            "README.md",
        ] {
            assert!(classify(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn caps_on_count_size_and_repeats() {
        let many: Vec<_> = (0..51)
            .map(|i| (format!("lib/m{i}.js"), String::new()))
            .collect();
        assert!(check_files(&many).is_err());
        let big = vec![("lib/a.js".to_string(), "x".repeat(MAX_FILE_BYTES + 1))];
        assert!(check_files(&big).is_err());
        let total: Vec<_> = (0..5)
            .map(|i| (format!("lib/m{i}.js"), "x".repeat(MAX_FILE_BYTES)))
            .collect();
        assert!(check_files(&total).is_err());
        assert!(check_files(&files(&[("lib/a.js", ""), ("lib/a.js", "")])).is_err());
    }

    fn deployed() -> BotState {
        BotState {
            revision: Some(4),
            modules: [
                ("handlers/message".to_string(), "old".to_string()),
                ("tasks/digest".to_string(), "d".to_string()),
            ]
            .into(),
            bundle: None,
            schedules: Some(Map::new()),
        }
    }

    #[test]
    fn the_same_files_are_unchanged() {
        let changes = Changes {
            files: files(&[("handlers/message.js", "old")]),
            delete: vec!["lib/never.js".into()],
            remove_schedules: vec!["nope".into()],
            ..Changes::default()
        };
        let plan = plan(&deployed(), &changes).unwrap();
        assert!(plan.is_unchanged(), "{plan:?}");
        assert!(plan.changed.is_empty() && plan.deleted.is_empty());
    }

    #[test]
    fn only_changed_modules_are_sent_with_the_whole_manifest() {
        let changes = Changes {
            files: files(&[("handlers/message.js", "new"), ("lib/x.js", "x")]),
            delete: vec!["tasks/digest.js".into()],
            ..Changes::default()
        };
        let plan = plan(&deployed(), &changes).unwrap();
        assert_eq!(plan.expected_revision, Some(4));
        assert_eq!(
            plan.manifest.as_deref(),
            Some(&["handlers/message".to_string(), "lib/x".to_string()][..])
        );
        assert_eq!(plan.changed_sources.len(), 2);
        assert_eq!(plan.changed, ["handlers/message.js", "lib/x.js"]);
        assert_eq!(plan.deleted, ["tasks/digest.js"]);
        assert!(plan.bundle.is_none() && plan.schedules.is_none());
    }

    #[test]
    fn static_files_make_a_bundle_and_deleting_the_last_removes_it() {
        let changes = Changes {
            files: files(&[("static/index.html", "<p>hi</p>")]),
            ..Changes::default()
        };
        let plan = plan(&deployed(), &changes).unwrap();
        assert!(plan.manifest.is_none(), "no code changed");
        let Some(StaticPlan::Upload {
            manifest, blobs, ..
        }) = &plan.bundle
        else {
            panic!("{plan:?}")
        };
        let entry = &manifest["index.html"];
        assert_eq!(entry.size, 9);
        assert_eq!(blobs[&entry.hash], b"<p>hi</p>");

        let mut state = deployed();
        state.bundle = Some(StaticBundle {
            hash: "b1".into(),
            manifest: manifest.clone(),
            config: json!({"spa": true}),
        });
        let same = super::plan(&state, &changes).unwrap();
        assert!(same.is_unchanged());
        let gone = super::plan(
            &state,
            &Changes {
                delete: vec!["static/index.html".into()],
                ..Changes::default()
            },
        )
        .unwrap();
        assert_eq!(gone.bundle, Some(StaticPlan::Remove));
        assert_eq!(gone.deleted, ["static/index.html"]);
        assert!(gone.manifest.is_none());
    }

    fn tick(cron: &str) -> NewSchedule {
        NewSchedule {
            task: "digest".into(),
            cron: cron.into(),
            input: None,
            enabled: None,
        }
    }

    #[test]
    fn schedules_merge_by_name_and_send_the_full_set() {
        let mut state = deployed();
        state.schedules = Some(
            json!({"keep": {"task": "digest", "cron": "0  1 * * *"}})
                .as_object()
                .cloned()
                .unwrap(),
        );
        let changes = Changes {
            schedules: vec![("morning".into(), tick("0 6 * * *"))],
            ..Changes::default()
        };
        let plan = plan(&state, &changes).unwrap();
        let set = plan.schedules.clone().unwrap();
        assert_eq!(set.len(), 2, "the deployed one is kept: {set:?}");
        assert_eq!(plan.schedules_set, ["morning"]);
        assert!(plan.manifest.is_none());

        // The same schedule again, and "keep" written out with its defaults.
        let again = Changes {
            schedules: vec![("keep".into(), tick("0 1 * * *"))],
            ..Changes::default()
        };
        assert!(super::plan(&state, &again).unwrap().is_unchanged());

        let removed = super::plan(
            &state,
            &Changes {
                remove_schedules: vec!["keep".into()],
                ..Changes::default()
            },
        )
        .unwrap();
        assert_eq!(removed.schedules, Some(Map::new()));
        assert_eq!(removed.schedules_removed, ["keep"]);
    }

    #[test]
    fn schedules_are_checked_before_any_call() {
        let state = deployed();
        let one = |name: &str, s: NewSchedule| Changes {
            schedules: vec![(name.into(), s)],
            ..Changes::default()
        };
        for (name, s) in [
            ("bad name", tick("0 6 * * *")),
            ("x", tick("0 6 * *")),
            ("x", tick("0 0 6 * * *")),
            ("x", tick("@daily")),
            (
                "x",
                NewSchedule {
                    task: "tasks/digest".into(),
                    ..tick("0 6 * * *")
                },
            ),
            (
                "x",
                NewSchedule {
                    task: "missing".into(),
                    ..tick("0 6 * * *")
                },
            ),
        ] {
            assert!(plan(&state, &one(name, s.clone())).is_err(), "{name} {s:?}");
        }
        // A task deployed in the same call is fine.
        let with_task = Changes {
            files: files(&[("tasks/new.js", "export default async () => {}")]),
            schedules: vec![(
                "n".into(),
                NewSchedule {
                    task: "new".into(),
                    ..tick("*/5 * * * *")
                },
            )],
            ..Changes::default()
        };
        assert!(plan(&state, &with_task).is_ok());
        let too_many = Changes {
            schedules: (0..21)
                .map(|i| (format!("s{i}"), tick("0 6 * * *")))
                .collect(),
            ..Changes::default()
        };
        assert!(plan(&state, &too_many).is_err());
    }
}
