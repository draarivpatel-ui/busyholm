//! Busyholm hook installer and uninstaller (WP-07).
//!
//! * Edits only the spans it owns: a targeted JSON span editor ([`span`]), with a design borrowed from status line settings editors. Nothing is re-serialised, so key order, indentation, line endings and BOM stay.
//! * Records ownership of every entry it inserts in InstallManifest v1 (`owned`, found again by the
//!   per-install `--owner <tag>` and a hash). Disconnect removes ONLY those entries and never restores a
//!   whole-file backup over a file that changed later (SPEC Revision 1). The original is kept for recovery.
//! * Always plans first: a [`Plan`] holds the exact edits and a unified diff, and writes nothing.
//!   [`Installer::apply`] refuses if a file changed since the plan was made.
//!
//! Paths come from a [`Layout`]; only [`Layout::from_env_with`] looks at environment variables
//! (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OPENCODE_CONFIG_DIR`, `XDG_CONFIG_HOME`), and it takes them as a closure
//! so tests never read the real environment. Tests use temp folders only.

pub mod diff;
pub mod fsio;
pub mod j;
pub mod ops;
pub mod span;

use busyholm_contracts::common::Version;
use busyholm_contracts::install_manifest::{After, Before as ManifestBefore, InstallAction, InstallState, InstallTarget, InstallTool, ManifestEntry, OwnedEntry};
pub use busyholm_contracts::install_manifest::InstallManifest;
use busyholm_contracts::Validate;
pub use j::canonical_json;
use j::{Style, J};
use ops::{Before, Changes};
use serde_json::Value;
pub use span::Edit;
use span::{Doc, Parsed};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum InstallError {
    InvalidJson { path: PathBuf, detail: String },
    WrongShape { path: PathBuf, detail: String },
    NotUtf8 { path: PathBuf },
    ChangedSincePreview { path: PathBuf },
    ChangedDuringApply { path: PathBuf },
    Busy { path: PathBuf },
    Symlink { path: PathBuf },
    NotRegularFile { path: PathBuf },
    TooLarge { path: PathBuf },
    Io { path: PathBuf, source: std::io::Error },
    StatusLineUnsupported { path: PathBuf, detail: String },
    BackupMissing { what: String },
    Manifest { detail: String },
    /// The part is recorded in `old`, in another folder than `now`.
    Elsewhere { old: PathBuf, now: PathBuf },
    ToolNotFound { dir: PathBuf },
    /// Windows: the hook line of Codex cannot be written safely, because of `what` in the path of the data folder.
    CodexFolder { what: String },
    PluginSource { detail: String },
    Foreign { path: PathBuf, detail: String },
    Verify { path: PathBuf, detail: String },
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use InstallError::*;
        match self {
            InvalidJson { path, detail } => write!(f, "{} is not valid JSON ({detail}); nothing was changed", path.display()),
            WrongShape { path, detail } => write!(f, "{} has an unexpected shape ({detail}); nothing was changed", path.display()),
            NotUtf8 { path } => write!(f, "{} is not valid UTF-8; nothing was changed", path.display()),
            ChangedSincePreview { path } => write!(f, "{} changed after the preview; nothing was written", path.display()),
            ChangedDuringApply { path } => write!(f, "{} changed while applying the plan. This file was left alone. Earlier changes may have been saved. Please preview again.", path.display()),
            Busy { path } => write!(f, "another Busyholm install operation is still using {}; try again when it finishes", path.display()),
            Symlink { path } => write!(f, "{} is a symbolic link, and Busyholm does not follow links here; replace the link with the real file or folder, then try again", path.display()),
            NotRegularFile { path } => write!(f, "{} is not a regular file", path.display()),
            TooLarge { path } => write!(f, "{} is unusually large; nothing was changed", path.display()),
            Io { path, source } => write!(f, "{}: {source}", path.display()),
            StatusLineUnsupported { path, detail } => write!(f, "{}: {detail}", path.display()),
            BackupMissing { what } => write!(f, "the saved copy of {what} is missing"),
            Manifest { detail } => write!(f, "install manifest: {detail}"),
            Elsewhere { old, now } => write!(f, "Busyholm is still connected in {}, so disconnect that before you connect {}.", old.display(), now.display()),
            ToolNotFound { dir } => write!(f, "{} does not exist; is the tool installed?", dir.display()),
            CodexFolder { what } => write!(f, "Codex cannot be connected on this computer, because the path of Busyholm's data folder has {what} in it and Windows would read that as part of a command."),
            PluginSource { detail } => write!(f, "plugin source: {detail}"),
            Foreign { path, detail } => write!(f, "{}: {detail}", path.display()),
            Verify { path, detail } => write!(f, "internal check failed for {} ({detail}); nothing was written", path.display()),
        }
    }
}
impl std::error::Error for InstallError {}

// ---------------------------------------------------------------------------------------------
// layout
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Layout {
    /// Busyholm's app data folder (SPEC 6.8).
    pub data_dir: PathBuf,
    pub claude_dir: PathBuf,
    pub codex_dir: PathBuf,
    pub opencode_dir: PathBuf,
}

fn absolute_env(get: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<PathBuf> {
    get(key).map(PathBuf::from).filter(|p| p.is_absolute())
}

impl Layout {
    /// Resolve the agents' folders. A relative or empty override is ignored.
    pub fn from_env_with(home: &Path, data_dir: PathBuf, get: &dyn Fn(&str) -> Option<String>) -> Layout {
        let claude_dir = absolute_env(get, "CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude"));
        let codex_dir = absolute_env(get, "CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
        let opencode_dir = absolute_env(get, "OPENCODE_CONFIG_DIR")
            .or_else(|| absolute_env(get, "XDG_CONFIG_HOME").map(|x| x.join("opencode")))
            .unwrap_or_else(|| home.join(".config").join("opencode"));
        Layout { data_dir, claude_dir, codex_dir, opencode_dir }
    }

    /// The default app data folder for this OS (SPEC 6.8).
    pub fn default_data_dir(home: &Path, get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
        if cfg!(target_os = "macos") {
            home.join("Library").join("Application Support").join("Busyholm")
        } else if cfg!(windows) {
            absolute_env(get, "APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming")).join("Busyholm")
        } else {
            absolute_env(get, "XDG_DATA_HOME").unwrap_or_else(|| home.join(".local").join("share")).join("busyholm")
        }
    }

    pub fn claude_settings(&self) -> PathBuf {
        self.claude_dir.join("settings.json")
    }
    pub fn codex_hooks(&self) -> PathBuf {
        self.codex_dir.join("hooks.json")
    }
    /// Never read or written by the installer; exposed so tests can prove that.
    pub fn codex_config(&self) -> PathBuf {
        self.codex_dir.join("config.toml")
    }
    pub fn opencode_plugin(&self) -> PathBuf {
        self.opencode_dir.join("plugins").join("busyholm.js")
    }
    /// The file an install of `c` edits now.
    pub fn path_of(&self, c: Component) -> PathBuf {
        match c {
            Component::ClaudeHooks | Component::ClaudeStatusline => self.claude_settings(),
            Component::CodexHooks => self.codex_hooks(),
            Component::OpencodePlugin => self.opencode_plugin(),
        }
    }
    /// Why `c` cannot be installed now: `m` has it in another folder than the one the agent uses.
    pub fn elsewhere(&self, c: Component, m: &InstallManifest) -> Option<InstallError> {
        let now = self.path_of(c);
        let entry = m.entries.iter().find(|e| e.target == c.target() && !same_file(&e.path, &now))?;
        Some(InstallError::Elsewhere { old: PathBuf::from(&entry.path), now })
    }
    pub fn shim_path(&self) -> PathBuf {
        self.data_dir.join("bin").join(if cfg!(windows) { "busyholm-hook.exe" } else { "busyholm-hook" })
    }
    pub fn runtime_path(&self) -> PathBuf {
        self.data_dir.join("runtime.json")
    }
    pub fn manifest_path(&self) -> PathBuf {
        self.data_dir.join("install-manifest.json")
    }
    pub fn backups_dir(&self) -> PathBuf {
        self.data_dir.join("backups").join("install")
    }
    fn backup_path(&self, sha: &str) -> PathBuf {
        self.backups_dir().join(format!("{sha}.bak"))
    }
}

/// The same file, also when a folder on the way has another name (a link to it) or the last ones do not exist yet.
fn same_file(recorded: &str, path: &Path) -> bool {
    let real = |p: &Path| p.ancestors().skip(1).find_map(|dir| Some(std::fs::canonicalize(dir).ok()?.join(p.strip_prefix(dir).ok()?)));
    let old = Path::new(recorded);
    old == path || real(old).is_some_and(|o| real(path) == Some(o))
}

// ---------------------------------------------------------------------------------------------
// public plan types
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Component {
    ClaudeHooks,
    ClaudeStatusline,
    CodexHooks,
    OpencodePlugin,
}

impl Component {
    fn target(self) -> InstallTarget {
        match self {
            Component::ClaudeHooks => InstallTarget::ClaudeHooks,
            Component::ClaudeStatusline => InstallTarget::ClaudeStatusline,
            Component::CodexHooks => InstallTarget::CodexHooks,
            Component::OpencodePlugin => InstallTarget::OpencodePlugin,
        }
    }
}

/// Files the installer copies from (the built shim, the OpenCode plugin source text).
#[derive(Debug, Clone)]
pub struct Sources {
    pub shim_binary: PathBuf,
    pub opencode_plugin: String,
}

#[derive(Debug, Clone)]
pub struct FilePlan {
    pub path: PathBuf,
    /// The first target this file serves in the plan.
    pub target: InstallTarget,
    /// The exact unified diff of what will be written.
    pub diff: String,
    /// Byte intervals of the OLD file in which edits may fall (the target span).
    pub allowed: Vec<(usize, usize)>,
    /// The edits, in old-file coordinates, sorted and disjoint. Empty for files created or deleted whole.
    pub edits: Vec<Edit>,
    /// The file after the plan; `None` means the file is deleted.
    pub new: Option<Vec<u8>>,
    /// Something worth telling the user (a file left in place, for example).
    pub note: Option<String>,
    old: Option<Vec<u8>>,
    mode: u32,
    backups: Vec<(String, Vec<u8>)>,
    manifest_after: InstallManifest,
}

type Rechecks = Vec<(PathBuf, Option<Vec<u8>>)>;

#[derive(Debug, Clone)]
pub struct Plan {
    pub files: Vec<FilePlan>,
    /// Notes that do not belong to one file.
    pub notes: Vec<String>,
    /// Install plans record ownership BEFORE touching a file; disconnect plans drop it AFTER.
    install: bool,
    /// Files left alone whose contents the plan still depends on.
    recheck: Rechecks,
    manifest_before: InstallManifest,
    pub manifest_final: InstallManifest,
}

impl Plan {
    /// The whole preview: every file's diff, in order.
    pub fn diff_text(&self) -> String {
        let mut out = String::new();
        for f in &self.files {
            out.push_str(&format!("# {}\n", f.path.display()));
            if let Some(n) = &f.note {
                out.push_str(&format!("# note: {n}\n"));
            }
            out.push_str(&f.diff);
            if !f.diff.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
        }
        for n in &self.notes {
            out.push_str(&format!("# note: {n}\n"));
        }
        out
    }
    /// Nothing to write and nothing to record.
    pub fn is_noop(&self) -> bool {
        self.files.is_empty() && self.manifest_before == self.manifest_final
    }
}

// ---------------------------------------------------------------------------------------------
// the installer
// ---------------------------------------------------------------------------------------------

/// What runs the command lines we write (a status line, a Codex hook).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    /// `sh`: macOS and Linux.
    Posix,
    /// Windows with Git Bash, which Claude Code uses for a status line when it finds it.
    GitBash,
    /// Windows without it: Claude Code uses PowerShell.
    PowerShell,
}

impl Shell {
    /// Looks for Git Bash where Claude Code does: its own variable, beside `git` on the PATH, the usual folders.
    fn detect() -> Shell {
        if !cfg!(windows) {
            return Shell::Posix;
        }
        let dir = |k: &str| std::env::var_os(k).map(PathBuf::from);
        let beside_git = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).find(|d| d.join("git.exe").is_file()));
        let found = dir("CLAUDE_CODE_GIT_BASH_PATH").is_some_and(|p| p.is_file())
            || beside_git.and_then(|d| Some(d.parent()?.join("bin"))).is_some_and(|d| d.join("bash.exe").is_file())
            || [("ProgramFiles", "Git"), ("LOCALAPPDATA", "Programs\\Git")].iter().any(|(k, git)| dir(k).is_some_and(|d| d.join(git).join("bin").join("bash.exe").is_file()));
        if found { Shell::GitBash } else { Shell::PowerShell }
    }
}

pub struct Installer {
    pub layout: Layout,
    shell: Shell,
    clock: Box<dyn Fn() -> u64>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn random_tag() -> String {
    let mut b = [0u8; 12];
    getrandom::getrandom(&mut b).expect("system randomness");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn path_string(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

fn io_err(path: &Path, source: std::io::Error) -> InstallError {
    InstallError::Io { path: path.to_path_buf(), source }
}

struct ApplyLock {
    dir: PathBuf,
    owner: PathBuf,
    token: String,
}

impl Drop for ApplyLock {
    fn drop(&mut self) {
        if std::fs::read(&self.owner).ok().as_deref() == Some(self.token.as_bytes()) {
            let _ = std::fs::remove_file(&self.owner);
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

fn clear_stale_apply_lock(dir: &Path) -> Result<(), InstallError> {
    let meta = match std::fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_err(dir, e)),
    };
    if meta.file_type().is_symlink() {
        return Err(InstallError::Symlink { path: dir.to_path_buf() });
    }
    if !meta.file_type().is_dir() {
        return Err(InstallError::Foreign { path: dir.to_path_buf(), detail: "this is not Busyholm's install lock".into() });
    }
    let stale = meta.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d >= std::time::Duration::from_secs(120));
    if !stale {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir).map_err(|e| io_err(dir, e))? {
        let path = entry.map_err(|e| io_err(dir, e))?.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| io_err(&path, e))?;
        if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
            return Err(InstallError::Foreign { path, detail: "unexpected folder in Busyholm's install lock".into() });
        }
        std::fs::remove_file(&path).map_err(|e| io_err(&path, e))?;
    }
    match std::fs::remove_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(dir, e)),
    }
    Ok(())
}

const CLAUDE_EVENTS: [&str; 13] = [
    "SessionStart", "SessionEnd", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PostToolUseFailure", "PermissionRequest",
    "PermissionDenied", "Notification", "Stop", "StopFailure", "SubagentStart", "SubagentStop",
];
const CODEX_EVENTS: [&str; 10] = [
    "SessionStart", "SessionEnd", "UserPromptSubmit", "PreToolUse", "PermissionRequest", "PostToolUse", "Stop", "Interrupt",
    "SubagentStart", "SubagentStop",
];

/// Every event name we may edit (Claude's 13 plus Codex's `Interrupt`): duplicate keys among these are refused.
const ALL_EVENTS: [&str; 14] = [
    "SessionStart", "SessionEnd", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PostToolUseFailure", "PermissionRequest",
    "PermissionDenied", "Notification", "Stop", "StopFailure", "SubagentStart", "SubagentStop", "Interrupt",
];

/// What one config-file component contributes.
enum Spec {
    Hooks { id: &'static str, tool: InstallTool, target: InstallTarget, state: InstallState, groups: Vec<(String, J)> },
    Status { id: &'static str },
}

impl Installer {
    pub fn new(layout: Layout) -> Installer {
        Installer { layout, shell: Shell::detect(), clock: Box::new(now_ms) }
    }
    pub fn with_shell(mut self, shell: Shell) -> Installer {
        self.shell = shell;
        self
    }
    pub fn with_clock(mut self, clock: Box<dyn Fn() -> u64>) -> Installer {
        self.clock = clock;
        self
    }

    // ----- manifest ---------------------------------------------------------------------------

    fn empty_manifest(&self) -> InstallManifest {
        InstallManifest { schema_version: Version, app_version: env!("CARGO_PKG_VERSION").to_string(), owner_tag: None, entries: Vec::new() }
    }

    /// The manifest on disk, or an empty one when there is none. A corrupt manifest is an error: it is never
    /// silently replaced.
    pub fn load_manifest(&self) -> Result<InstallManifest, InstallError> {
        let p = self.layout.manifest_path();
        match fsio::read_regular(&p)? {
            None => Ok(self.empty_manifest()),
            Some(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| InstallError::Manifest { detail: "not UTF-8".into() })?;
                busyholm_contracts::from_json::<InstallManifest>(&text).map_err(|e| InstallError::Manifest { detail: e.to_string() })
            }
        }
    }

    fn save_manifest(&self, m: &InstallManifest) -> Result<(), InstallError> {
        m.validate().map_err(|e| InstallError::Manifest { detail: format!("refusing to write an invalid manifest: {e}") })?;
        if m.entries.is_empty() && m.owner_tag.is_none() {
            return fsio::remove_file(&self.layout.manifest_path());
        }
        let mut text = serde_json::to_string_pretty(m).map_err(|e| InstallError::Manifest { detail: e.to_string() })?;
        text.push('\n');
        fsio::ensure_dir(&self.layout.data_dir)?;
        fsio::write_atomic(&self.layout.manifest_path(), text.as_bytes(), 0o600)
    }

    // ----- shared helpers ---------------------------------------------------------------------

    fn hook_args(&self, agent: &str, tag: &str) -> Vec<String> {
        vec![
            "hook".into(),
            "--agent".into(),
            agent.into(),
            "--runtime".into(),
            path_string(&self.layout.runtime_path()),
            "--owner".into(),
            tag.into(),
        ]
    }

    /// Claude Code: exec form (no shell), asynchronous so a hook can never slow or steer the agent.
    fn claude_groups(&self, tag: &str) -> Vec<(String, J)> {
        let shim = path_string(&self.layout.shim_path());
        CLAUDE_EVENTS
            .iter()
            .map(|ev| {
                let handler = J::Obj(vec![
                    ("type".into(), J::Str("command".into())),
                    ("command".into(), J::Str(shim.clone())),
                    ("args".into(), J::Arr(self.hook_args("claude", tag).into_iter().map(J::Str).collect())),
                    ("async".into(), J::Bool(true)),
                    ("timeout".into(), J::Num("2".into())),
                ]);
                (ev.to_string(), J::Obj(vec![("hooks".into(), J::Arr(vec![handler]))]))
            })
            .collect()
    }

    /// Codex: shell form (Codex has no `args` field), so every word is quoted. Codex trusts hooks by hash, so
    /// this text is deterministic for a given install.
    fn codex_command(&self, tag: &str) -> String {
        let shim = path_string(&self.layout.shim_path());
        if self.shell == Shell::Posix {
            let words = std::iter::once(shim).chain(self.hook_args("codex", tag));
            return words.map(|w| fsio::shell_quote(&w)).collect::<Vec<_>>().join(" ");
        }
        // On Windows, Codex uses PowerShell or cmd. This runs in both, also with a space or a bracket in the path, but only
        // with a single pair of quotes: so the helper finds the runtime file by itself, in the folder above its own.
        // Some folder names still break it: see `codex_refusal`.
        format!("cmd /c \"{shim}\" hook --agent codex --owner {tag}")
    }

    /// Why Codex cannot be connected here, if so. Its line has to read the same in `cmd` and in PowerShell, and no way of
    /// quoting does that for every folder name. Each rule is from `shim/tests/e2e_windows.rs` or the list in DECISIONS.md.
    pub fn codex_refusal(&self) -> Option<InstallError> {
        if self.shell == Shell::Posix {
            return None;
        }
        let shim = path_string(&self.layout.shim_path());
        let quotes = ['\u{201c}', '\u{201d}', '\u{201e}'];
        // `cmd` drops the quotes around a path without a space, and around one with a space and an `@`.
        let bare = |c: char| !shim.contains(' ') && matches!(c, '(' | ',' | ';' | '=');
        let at = |c: char| c == '@' && shim.contains(char::is_whitespace);
        let bad = shim.chars().find(|&c| matches!(c, '$' | '`' | '&' | '^') || quotes.contains(&c) || bare(c) || at(c));
        let what = match bad {
            Some('@') => "\"@\" and a space".to_string(),
            Some(c) => format!("\"{c}\""),
            // `%NAME%` is filled in, and which names exist can change at any time.
            None if shim.matches('%').count() > 1 => "two \"%\"".to_string(),
            None => return None,
        };
        Some(InstallError::CodexFolder { what })
    }

    fn codex_groups(&self, tag: &str) -> Vec<(String, J)> {
        let command = self.codex_command(tag);
        CODEX_EVENTS
            .iter()
            .map(|ev| {
                let short = matches!(*ev, "SessionEnd" | "Interrupt");
                let handler = J::Obj(vec![
                    ("type".into(), J::Str("command".into())),
                    ("command".into(), J::Str(command.clone())),
                    ("async".into(), J::Bool(true)),
                    ("timeout".into(), J::Num(if short { "3" } else { "5" }.into())),
                ]);
                (ev.to_string(), J::Obj(vec![("hooks".into(), J::Arr(vec![handler]))]))
            })
            .collect()
    }

    /// Disconnect takes out only a line with this text or with the hash in its record (`plan_config_remove`).
    fn statusline_command(&self, shell: Shell, tag: &str, replaced: Option<(&str, &str)>) -> String {
        if shell == Shell::PowerShell {
            // PowerShell ends such a word at any of its single quotes, also the curly ones. Doubled, each is itself.
            let q = |s: &str| {
                let quote = |c| matches!(c, '\'' | '\u{2018}'..='\u{201b}');
                format!("'{}'", s.chars().flat_map(|c| std::iter::repeat_n(c, if quote(c) { 2 } else { 1 })).collect::<String>())
            };
            let shim = q(&path_string(&self.layout.shim_path()));
            let runtime = q(&path_string(&self.layout.runtime_path()));
            let (prev, or_else) = match replaced {
                // `--shell` says what the saved command was written for.
                Some((sha, cmd)) => (
                    format!(" --prev-file {} --shell powershell", q(&path_string(&self.layout.backup_path(sha)))),
                    // As text, like `eval` below: a `using` line or a `param` cannot stand inside a block. A command with
                    // `$input` only runs through the helper: here the input would be gone.
                    if ["$input", "${input}"].iter().any(|v| cmd.to_ascii_lowercase().contains(v)) { String::new() } else { format!(" else {{ Invoke-Expression {} }}", q(cmd)) },
                ),
                None => (String::new(), String::new()),
            };
            return format!("if (Test-Path -LiteralPath {shim}) {{ & {shim} statusline --runtime {runtime}{prev} --owner {tag} }}{or_else}");
        }
        let shim = fsio::shell_quote(&path_string(&self.layout.shim_path()));
        let mut parts = vec![
            shim.clone(),
            "statusline".to_string(),
            "--runtime".to_string(),
            fsio::shell_quote(&path_string(&self.layout.runtime_path())),
        ];
        if let Some((sha, cmd)) = replaced {
            parts.push("--prev-file".into());
            parts.push(fsio::shell_quote(&path_string(&self.layout.backup_path(sha))));
            parts.push("--prev-cmd".into());
            parts.push(fsio::shell_quote(cmd));
        }
        parts.push("--owner".into());
        parts.push(tag.to_string());
        let call = parts.join(" ");
        match replaced {
            Some((_, cmd)) => format!("if [ -x {shim} ]; then {call}; else eval {}; fi", fsio::shell_quote(cmd)),
            None => format!("if [ -x {shim} ]; then {call}; fi"),
        }
    }

    fn make_entry(
        &self,
        id: &str,
        tool: Option<InstallTool>,
        target: InstallTarget,
        path: &Path,
        action: InstallAction,
        state: InstallState,
        before: &Option<Vec<u8>>,
        after: &[u8],
        owned: Option<Vec<OwnedEntry>>,
    ) -> ManifestEntry {
        ManifestEntry {
            id: id.to_string(),
            tool,
            target,
            path: path_string(path),
            action,
            state,
            installed_at: (self.clock)(),
            before: ManifestBefore {
                existed: before.is_some(),
                sha256: before.as_ref().map(|b| fsio::sha256_hex(b)),
                bytes: before.as_ref().map(|b| b.len() as u32),
            },
            after: After { sha256: fsio::sha256_hex(after), bytes: after.len() as u32 },
            owned,
        }
    }

    // ----- install ----------------------------------------------------------------------------

    /// Plan an install. Writes nothing.
    pub fn plan_install(&self, comps: &[Component], sources: &Sources) -> Result<Plan, InstallError> {
        self.check_installer_paths()?;
        let manifest_before = self.load_manifest()?;
        // The manifest has one entry per component: a second folder would replace the only record of the first.
        if let Some(e) = comps.iter().find_map(|c| self.layout.elsewhere(*c, &manifest_before)) {
            return Err(e);
        }
        let mut m = manifest_before.clone();
        let tag = m.owner_tag.clone().unwrap_or_else(random_tag);
        m.owner_tag = Some(tag.clone());
        let mut files: Vec<FilePlan> = Vec::new();
        let mut notes = Vec::new();

        let mut recheck = Vec::new();
        if !comps.is_empty() {
            self.plan_shim(&mut m, sources, &mut files, &mut recheck)?;
        }
        let want = |c: Component| comps.contains(&c);

        let mut claude: Vec<Spec> = Vec::new();
        if want(Component::ClaudeHooks) {
            claude.push(Spec::Hooks {
                id: "claude-hooks",
                tool: InstallTool::Claude,
                target: InstallTarget::ClaudeHooks,
                state: InstallState::Installed,
                groups: self.claude_groups(&tag),
            });
        }
        if want(Component::ClaudeStatusline) {
            claude.push(Spec::Status { id: "claude-statusline" });
        }
        if !claude.is_empty() {
            // Parts that share a file share its recorded name too.
            let now = self.layout.claude_settings();
            let path = m.entries.iter().find(|e| same_file(&e.path, &now)).map_or(now, |e| PathBuf::from(&e.path));
            self.plan_config_install(&mut m, &tag, &path, &self.layout.claude_dir, claude, &mut files, &mut recheck)?;
        }
        if want(Component::CodexHooks) {
            if let Some(e) = self.codex_refusal() {
                return Err(e);
            }
            let spec = Spec::Hooks {
                id: "codex-hooks",
                tool: InstallTool::Codex,
                target: InstallTarget::CodexHooks,
                state: InstallState::PendingReview,
                groups: self.codex_groups(&tag),
            };
            self.plan_config_install(&mut m, &tag, &self.layout.codex_hooks(), &self.layout.codex_dir, vec![spec], &mut files, &mut recheck)?;
        }
        if want(Component::OpencodePlugin) {
            self.plan_plugin_install(&mut m, sources, &mut files, &mut notes, &mut recheck)?;
        }
        if m.entries.is_empty() {
            m.owner_tag = manifest_before.owner_tag.clone();
        }
        // A later component must not fail manifest validation after earlier files were written.
        m.validate().map_err(|e| InstallError::Manifest { detail: e.to_string() })?;
        Ok(Plan { files, notes, install: true, recheck, manifest_before, manifest_final: m })
    }

    fn plan_shim(&self, m: &mut InstallManifest, sources: &Sources, files: &mut Vec<FilePlan>, recheck: &mut Rechecks) -> Result<(), InstallError> {
        let bytes = fsio::read_regular(&sources.shim_binary)?.ok_or_else(|| InstallError::Foreign { path: sources.shim_binary.clone(), detail: "the busyholm-hook binary to install does not exist".into() })?;
        let target = self.layout.shim_path();
        let old = fsio::read_regular(&target)?;
        let known = m.entries.iter().any(|e| e.target == InstallTarget::ShimBinary);
        if known && old.as_deref() == Some(bytes.as_slice()) && shim_is_executable(&target) {
            recheck.push((target, old));
            return Ok(());
        }
        let first = m.entries.iter().find(|e| e.target == InstallTarget::ShimBinary).cloned();
        let mut entry = self.make_entry("shim-binary", None, InstallTarget::ShimBinary, &target, InstallAction::CreateFile, InstallState::Installed, &None, &bytes, None);
        if let Some(f) = first {
            entry.before = f.before;
        }
        upsert(m, entry);
        let diff = format!(
            "--- /dev/null\n+++ {}\n@@ binary file: busyholm-hook ({} bytes, sha256 {}) @@\n",
            target.display(),
            bytes.len(),
            fsio::sha256_hex(&bytes)
        );
        files.push(FilePlan {
            path: target,
            target: InstallTarget::ShimBinary,
            diff,
            allowed: Vec::new(),
            edits: Vec::new(),
            new: Some(bytes),
            note: None,
            old,
            mode: 0o755,
            backups: Vec::new(),
            manifest_after: m.clone(),
        });
        Ok(())
    }

    fn plan_config_install(
        &self,
        m: &mut InstallManifest,
        tag: &str,
        path: &Path,
        parent: &Path,
        specs: Vec<Spec>,
        files: &mut Vec<FilePlan>,
        recheck: &mut Rechecks,
    ) -> Result<(), InstallError> {
        if !parent.is_dir() {
            return Err(InstallError::ToolNotFound { dir: parent.to_path_buf() });
        }
        let old = fsio::read_regular(path)?;
        let input = Input::read(path, old.as_deref())?;
        let doc = &input.doc;
        let st = input.style();
        let src = input.text.as_str();

        // each component's changes
        let mut parts: Vec<(&Spec, Changes, Option<String>)> = Vec::new();
        for spec in &specs {
            let (hooks, status) = (matches!(spec, Spec::Hooks { .. }), matches!(spec, Spec::Status { .. }));
            if let Some(detail) = ops::duplicate_keys(doc, hooks, status, &ALL_EVENTS) {
                return Err(InstallError::WrongShape { path: path.to_path_buf(), detail });
            }
            match spec {
                Spec::Hooks { groups, .. } => {
                    let ch = ops::install_hooks(src, doc, &st, tag, groups, path)?;
                    parts.push((spec, ch, None));
                }
                Spec::Status { .. } => {
                    let make = |replaced: Option<(&str, &str)>| self.statusline_command(self.shell, tag, replaced);
                    let si = ops::install_statusline(src, doc, &st, tag, &make, path)?;
                    // A wrapper without a record is a copy from another folder. Nothing here can put the user's own back.
                    let wraps = doc.root.last("statusLine").is_some_and(|(_, m)| src[m.value.start()..m.value.end()].contains("--prev-file"));
                    if si.changes.unchanged > 0 && wraps && !m.entries.iter().any(|e| e.target == InstallTarget::ClaudeStatusline) {
                        let detail = "it already has a Busyholm status line around your own that Busyholm has no record of; put your own back in this file first. Nothing was changed";
                        return Err(InstallError::StatusLineUnsupported { path: path.to_path_buf(), detail: detail.into() });
                    }
                    parts.push((spec, si.changes, si.replaced_text));
                }
            }
        }
        let changed: Vec<bool> = parts.iter().map(|(_, c, _)| !c.edits.is_empty() || !c.root_new.is_empty()).collect();
        let owned_missing: Vec<bool> = parts
            .iter()
            .map(|(s, _, _)| {
                let id = match s { Spec::Hooks { id, .. } | Spec::Status { id } => *id };
                !m.entries.iter().any(|e| e.id == id)
            })
            .collect();
        if !changed.iter().any(|c| *c) && !owned_missing.iter().any(|c| *c) {
            recheck.push((path.to_path_buf(), old));
            return Ok(()); // already installed, nothing to do
        }

        // combine
        let mut all = Changes::default();
        for (i, (_, ch, _)) in parts.iter().enumerate() {
            if changed[i] {
                all.edits.extend(ch.edits.clone());
                all.root_new.extend(ch.root_new.clone());
            }
        }
        let (edits, new_text) = input.finish_install(&all, &st, path)?;
        let new_bytes = new_text.into_bytes();

        // verify by running the removal on the result and comparing with the original
        if !edits.is_empty() {
            self.verify_install(path, &input, &new_bytes, tag, &parts)?;
        }

        let mut backups = Vec::new();
        if let Some(o) = &old {
            backups.push((fsio::sha256_hex(o), input.before_backup()));
        }
        for (_, _, replaced) in &parts {
            if let Some(t) = replaced {
                backups.push((fsio::sha256_hex(t.as_bytes()), t.clone().into_bytes()));
            }
        }

        // manifest entries
        let mut first_target = None;
        for (i, (spec, ch, _)) in parts.iter().enumerate() {
            let (id, tool, target, state) = match spec {
                Spec::Hooks { id, tool, target, state, .. } => (*id, Some(*tool), *target, *state),
                Spec::Status { id } => (*id, Some(InstallTool::Claude), InstallTarget::ClaudeStatusline, InstallState::Installed),
            };
            first_target.get_or_insert(target);
            if !changed[i] && !owned_missing[i] {
                continue;
            }
            let owned: Vec<OwnedEntry> = ch
                .owned
                .iter()
                .map(|d| OwnedEntry { event: d.event.clone(), pointer: d.pointer.clone(), sha256: d.sha256.clone(), replaced_sha256: d.replaced_sha256.clone() })
                .collect();
            let action = if old.is_some() { InstallAction::EditSpan } else { InstallAction::CreateFile };
            let mut entry = self.make_entry(id, tool, target, path, action, state, &old, &new_bytes, Some(owned));
            // Every entry on one file shares the file as the user first had it (missing, empty, or with its own
            // bytes): the first entry's `before` and `action`, so the LAST disconnect can restore it exactly even
            // when the components were installed and removed one at a time.
            let path_str = path_string(path);
            let origin = m
                .entries
                .iter()
                .filter(|e| e.path == path_str)
                .min_by_key(|e| e.installed_at)
                .map(|e| (e.before.clone(), e.action));
            if let Some((before, action)) = origin {
                entry.before = before;
                entry.action = action;
            }
            upsert(m, entry);
        }

        let allowed = input.allowed_install(&all);
        let diff = input.diff(path, &edits, &new_bytes);
        let mut summary = Vec::new();
        for (i, (spec, ch, _)) in parts.iter().enumerate() {
            if !changed[i] {
                continue;
            }
            match spec {
                Spec::Hooks { .. } => {
                    if !ch.added_events.is_empty() {
                        let events = &ch.added_events;
                        let noun = if events.len() == 1 { "event" } else { "events" };
                        summary.push(format!("adds Busyholm hooks for {} {noun} ({}), each running busyholm-hook", events.len(), events.join(", ")));
                    }
                    if !ch.replaced_events.is_empty() {
                        summary.push(format!("replaces existing Busyholm hook groups for {} and discards any edits to them", ch.replaced_events.join(", ")));
                    }
                }
                Spec::Status { .. } => summary.push(if ch.owned.iter().any(|d| d.replaced_sha256.is_some()) {
                    "wraps your status line: your own command still runs and its output is passed through unchanged".to_string()
                } else {
                    "adds a status line that only reports your usage numbers to Busyholm".to_string()
                }),
            }
        }
        files.push(FilePlan {
            path: path.to_path_buf(),
            target: first_target.unwrap_or(InstallTarget::ClaudeHooks),
            diff,
            allowed,
            edits,
            new: Some(new_bytes),
            note: Some(summary.join("; ")),
            old,
            mode: input.write_mode(path),
            backups,
            manifest_after: m.clone(),
        });
        Ok(())
    }

    fn verify_install(&self, path: &Path, input: &Input, new_bytes: &[u8], tag: &str, parts: &[(&Spec, Changes, Option<String>)]) -> Result<(), InstallError> {
        let fail = |detail: &str| InstallError::Verify { path: path.to_path_buf(), detail: detail.to_string() };
        let new_text = String::from_utf8(new_bytes.to_vec()).map_err(|_| fail("result is not UTF-8"))?;
        let Parsed::Doc(ndoc) = span::parse(&new_text).map_err(|_| fail("result is not valid JSON"))? else { return Err(fail("result is empty")) };
        // A reconnect can start with some of our hooks already present. Compare the user's
        // settings on both sides, keeping every container that existed at preview time.
        let before = input.as_before();
        let without_ours = |text: &str, doc: &Doc, installed: bool| -> Result<Option<Value>, InstallError> {
            let mut edits = Vec::new();
            let mut remove = BTreeSet::new();
            for (spec, changes, replaced) in parts {
                let c = match spec {
                    Spec::Hooks { .. } => ops::remove_hooks(text, doc, tag, &before, &|_, _| true),
                    Spec::Status { .. } if installed && changes.unchanged == 0 => {
                        ops::remove_statusline(text, doc, tag, replaced.as_deref(), None)
                    }
                    Spec::Status { .. } => continue,
                };
                edits.extend(c.edits);
                remove.extend(c.root_remove);
            }
            if !remove.is_empty() {
                edits.extend(span::remove_spans(&span::member_spans(&doc.root), &remove, doc.root.interior(), before.root_interior()));
            }
            if edits.is_empty() {
                return Ok(parse_value(text));
            }
            span::sort_and_check(&mut edits).map_err(|e| fail(&e))?;
            Ok(parse_value(&span::apply(text, &edits)))
        };
        let a = without_ours(&new_text, &ndoc, true)?;
        let b = without_ours(&input.text, &input.doc, false)?;
        if a.is_none() || a != b {
            return Err(fail("removing our entries from the result does not give back the original document"));
        }
        Ok(())
    }

    fn plan_plugin_install(&self, m: &mut InstallManifest, sources: &Sources, files: &mut Vec<FilePlan>, notes: &mut Vec<String>, recheck: &mut Rechecks) -> Result<(), InstallError> {
        let path = self.layout.opencode_plugin();
        if !self.layout.opencode_dir.is_dir() {
            return Err(InstallError::ToolNotFound { dir: self.layout.opencode_dir.clone() });
        }
        let needle = "const RUNTIME_FILE_OVERRIDE = null;";
        if sources.opencode_plugin.matches(needle).count() != 1 {
            return Err(InstallError::PluginSource { detail: format!("expected exactly one `{needle}` line to set the runtime file path") });
        }
        let runtime = serde_json::to_string(&path_string(&self.layout.runtime_path())).expect("string");
        let text = sources.opencode_plugin.replacen(needle, &format!("const RUNTIME_FILE_OVERRIDE = {runtime};"), 1);
        let bytes = text.into_bytes();
        let old = fsio::read_regular(&path)?;
        let entry = m.entries.iter().find(|e| e.target == InstallTarget::OpencodePlugin).cloned();
        match (&old, &entry) {
            (Some(o), _) if *o == bytes && entry.is_some() => {
                recheck.push((path, old));
                return Ok(());
            }
            (Some(o), Some(e)) if fsio::sha256_hex(o) != e.after.sha256 => {
                notes.push(format!("{} was edited after install and is left as it is", path.display()));
                recheck.push((path, old));
                return Ok(());
            }
            (Some(_), None) => {
                return Err(InstallError::Foreign { path, detail: "a file that Busyholm did not write is already here; it is left alone".into() });
            }
            _ => {}
        }
        let mut new_entry = self.make_entry("opencode-plugin", Some(InstallTool::Opencode), InstallTarget::OpencodePlugin, &path, InstallAction::CreateFile, InstallState::Installed, &None, &bytes, None);
        if let Some(e) = entry {
            new_entry.before = e.before;
        }
        upsert(m, new_entry);
        let diff = diff::whole(&path_string(&path), old.as_deref().map(|b| String::from_utf8_lossy(b)).as_deref(), Some(&String::from_utf8_lossy(&bytes)));
        files.push(FilePlan {
            path,
            target: InstallTarget::OpencodePlugin,
            diff,
            allowed: Vec::new(),
            edits: Vec::new(),
            new: Some(bytes),
            note: None,
            old,
            mode: 0o644,
            backups: Vec::new(),
            manifest_after: m.clone(),
        });
        Ok(())
    }

    // ----- disconnect -------------------------------------------------------------------------

    /// Plan a disconnect of `comps` (empty means everything in the manifest). Removes only entries we own.
    pub fn plan_disconnect(&self, comps: &[Component]) -> Result<Plan, InstallError> {
        self.plan_disconnect_inner(comps, false)
    }

    pub fn plan_disconnect_after_warning(&self, comps: &[Component]) -> Result<Plan, InstallError> {
        self.plan_disconnect_inner(comps, true)
    }

    fn plan_disconnect_inner(&self, comps: &[Component], allow_edits: bool) -> Result<Plan, InstallError> {
        self.check_installer_paths()?;
        let manifest_before = self.load_manifest()?;
        let mut m = manifest_before.clone();
        let mut files: Vec<FilePlan> = Vec::new();
        let mut notes = Vec::new();
        let tag = m.owner_tag.clone().unwrap_or_default();
        let selected = |e: &ManifestEntry| {
            e.target != InstallTarget::ShimBinary && (comps.is_empty() || comps.iter().any(|c| c.target() == e.target))
        };

        let mut recheck = Vec::new();
        // config files, grouped by path
        let mut paths: Vec<String> = Vec::new();
        for e in m.entries.iter().filter(|e| selected(e) && matches!(e.target, InstallTarget::ClaudeHooks | InstallTarget::ClaudeStatusline | InstallTarget::CodexHooks)) {
            if !paths.contains(&e.path) {
                paths.push(e.path.clone());
            }
        }
        for p in paths {
            let all_here: Vec<ManifestEntry> = m.entries.iter().filter(|e| e.path == p).cloned().collect();
            let sel_here: Vec<ManifestEntry> = all_here.iter().filter(|e| selected(e)).cloned().collect();
            let all_selected = all_here.len() == sel_here.len();
            let outcome = self.plan_config_remove(Path::new(&p), &tag, &sel_here, all_selected, allow_edits, &mut notes)?;
            match outcome {
                Outcome::Skipped(note) => notes.push(note),
                Outcome::Dropped(note, old) => {
                    recheck.push((PathBuf::from(&p), old));
                    notes.push(note);
                    m.entries.retain(|e| !(e.path == p && selected(e)));
                }
                Outcome::Plan(mut fp, kept) => {
                    m.entries.retain(|e| !(e.path == p && selected(e)) || kept.contains(&e.id));
                    fp.manifest_after = m.clone();
                    files.push(fp);
                }
            }
        }

        // the OpenCode plugin
        for e in m.entries.clone().iter().filter(|e| selected(e) && e.target == InstallTarget::OpencodePlugin) {
            let path = PathBuf::from(&e.path);
            let old = fsio::read_regular(&path)?;
            match &old {
                None => {}
                Some(bytes) if fsio::sha256_hex(bytes) == e.after.sha256 => {
                    let diff = diff::whole(&e.path, Some(&String::from_utf8_lossy(bytes)), None);
                    m.entries.retain(|x| x.id != e.id);
                    files.push(FilePlan { path, target: InstallTarget::OpencodePlugin, diff, allowed: vec![], edits: vec![], new: None, note: None, old, mode: 0o644, backups: vec![], manifest_after: m.clone() });
                    continue;
                }
                Some(_) => notes.push(format!("{} was edited after install; it is left in place", e.path)),
            }
            recheck.push((path, old));
            m.entries.retain(|x| x.id != e.id);
        }

        // the shim goes when nothing else needs it
        if m.entries.iter().all(|e| e.target == InstallTarget::ShimBinary) {
            if let Some(e) = m.entries.first().cloned() {
                if is_symlink_entry(&self.layout.data_dir.join("bin")) {
                    return Err(InstallError::Symlink { path: self.layout.data_dir.join("bin") });
                }
                let path = PathBuf::from(&e.path);
                if let Some(bytes) = fsio::read_regular(&path)? {
                    if fsio::sha256_hex(&bytes) == e.after.sha256 {
                        m.entries.clear();
                        let diff = format!("--- {}\n+++ /dev/null\n@@ binary file removed @@\n", e.path);
                        files.push(FilePlan { path, target: InstallTarget::ShimBinary, diff, allowed: vec![], edits: vec![], new: None, note: None, old: Some(bytes), mode: 0o755, backups: vec![], manifest_after: m.clone() });
                    } else {
                        notes.push(format!("{} was replaced after install; it is left in place", e.path));
                        recheck.push((path, Some(bytes)));
                        m.entries.clear();
                    }
                } else {
                    recheck.push((path, None));
                    m.entries.clear();
                }
            }
        }
        if m.entries.is_empty() {
            m.owner_tag = None;
        }
        Ok(Plan { files, notes, install: false, recheck, manifest_before, manifest_final: m })
    }

    fn plan_config_remove(&self, path: &Path, tag: &str, entries: &[ManifestEntry], all_selected: bool, allow_edits: bool, notes: &mut Vec<String>) -> Result<Outcome, InstallError> {
        let Some(old) = fsio::read_regular(path)? else {
            let away = !path.parent().is_some_and(Path::is_dir);
            let why = if away { "was not found; if its folder is on a disk that is away, the Busyholm entries are still in it" } else { "is already gone" };
            return Ok(Outcome::Dropped(format!("{} {why}", path.display()), None));
        };
        // the entry that came first describes the file as the user had it
        let mut ordered: Vec<&ManifestEntry> = entries.iter().collect();
        ordered.sort_by_key(|e| e.installed_at);
        let earliest = ordered[0];
        // A file we created is deleted only when removing our entries leaves it empty (below): a later entry's
        // recorded hash can already include keys the user added between two consents.
        let created_by_us = earliest.action == InstallAction::CreateFile;

        let text = match String::from_utf8(old.clone()) {
            Ok(t) => t,
            Err(_) => return Ok(Outcome::Skipped(format!("{} is not UTF-8 now; left alone, nothing was removed", path.display()))),
        };
        let doc = match span::parse(&text) {
            Ok(Parsed::Doc(d)) => d,
            Ok(Parsed::Empty { .. }) => return Ok(Outcome::Dropped(format!("{} is empty now; nothing of ours is in it", path.display()), Some(old))),
            Err(_) => return Ok(Outcome::Skipped(format!("{} is not valid JSON now; left alone, nothing was removed", path.display()))),
        };
        let wants_hooks = entries.iter().any(|e| matches!(e.target, InstallTarget::ClaudeHooks | InstallTarget::CodexHooks));
        let wants_status = entries.iter().any(|e| e.target == InstallTarget::ClaudeStatusline);
        if let Some(detail) = ops::duplicate_keys(&doc, wants_hooks, wants_status, &ALL_EVENTS) {
            return Ok(Outcome::Skipped(format!("{}: {detail}. Nothing was removed and nothing was forgotten; run disconnect again afterwards.", path.display())));
        }

        // the file before the first install, from the kept copy (for "did we create this container")
        let before_text: Option<String>;
        let before_doc: Option<Doc>;
        let mut before_blank: Option<Vec<u8>> = None;
        let before = if !earliest.before.existed {
            before_text = None;
            before_doc = None;
            Before::Missing
        } else {
            let bak = earliest.before.sha256.as_deref().and_then(|s| fsio::read_regular(&self.layout.backup_path(s)).ok().flatten());
            match bak.as_ref().and_then(|b| String::from_utf8(b.clone()).ok()) {
                Some(t) => match span::parse(&t) {
                    Ok(Parsed::Doc(d)) => {
                        before_text = Some(t);
                        before_doc = Some(d);
                        Before::Doc(before_text.as_deref().unwrap(), before_doc.as_ref().unwrap())
                    }
                    Ok(Parsed::Empty { .. }) => {
                        before_blank = bak;
                        before_text = None;
                        before_doc = None;
                        Before::Missing
                    }
                    Err(_) => {
                        before_text = None;
                        before_doc = None;
                        Before::Unknown
                    }
                },
                None => {
                    before_text = None;
                    before_doc = None;
                    Before::Unknown
                }
            }
        };
        let _ = (&before_text, &before_doc);

        // Only what we wrote is ours to take: a hook of ours can hold a command of the user as well.
        let hooks_of = entries.iter().find(|e| matches!(e.target, InstallTarget::ClaudeHooks | InstallTarget::CodexHooks));
        let written = if hooks_of.is_some_and(|e| e.target == InstallTarget::CodexHooks) { self.codex_groups(tag) } else { self.claude_groups(tag) };
        let recorded = hooks_of.and_then(|e| e.owned.as_deref()).unwrap_or_default();
        let mut blocked_events: Vec<String> = Vec::new();
        if !allow_edits {
            for e in entries.iter().filter(|e| matches!(e.target, InstallTarget::ClaudeHooks | InstallTarget::CodexHooks)) {
                for ev in ops::edited_hook_events(&text, &doc, tag, e.owned.as_deref().unwrap_or_default(), &written[0].1, recorded) {
                    if !blocked_events.iter().any(|x| x.as_str() == ev) {
                        blocked_events.push(ev.to_string());
                    }
                }
            }
        }
        let take_hook = |event: &str, handler: &Value| {
            ops::has_only_our_words(handler, &written[0].1, recorded) && (allow_edits || !blocked_events.iter().any(|ev| ev.as_str() == event))
        };
        let mut all = Changes::default();
        let (mut hooks_sel, mut status_sel) = (false, false);
        let mut kept: Vec<String> = Vec::new();
        let mut kept_notes: Vec<String> = Vec::new();
        for e in entries {
            match e.target {
                InstallTarget::ClaudeHooks | InstallTarget::CodexHooks => {
                    hooks_sel = true;
                    let edited = ops::edited_hook_events(&text, &doc, tag, e.owned.as_deref().unwrap_or_default(), &written[0].1, recorded);
                    let c = ops::remove_hooks(&text, &doc, tag, &before, &take_hook);
                    let mut command_left = c.left_events.clone();
                    command_left.retain(|ev| !edited.iter().any(|e| *e == ev.as_str()));
                    if !edited.is_empty() {
                        if allow_edits {
                            // Disconnect all displays the plan notes without the individual file diffs.
                            notes.push(format!("Disconnect will remove the edited Busyholm hooks for {} in {}, including the changes made to them after they were connected.", edited.join(", "), path.display()));
                        } else {
                            kept.push(e.id.clone());
                            kept_notes.push(format!("the Busyholm hooks for {} in {} were edited after they were connected, so they were left in place. Busyholm shows this warning before a confirmed disconnect removes them.", edited.join(", "), path.display()));
                        }
                    }
                    if !command_left.is_empty() {
                        if !kept.iter().any(|id| id == &e.id) {
                            kept.push(e.id.clone());
                        }
                        // Claude hooks carry Busyholm's args beside the command, so a wrapper that keeps them
                        // has not finished what the sentence asks; Codex hooks are one shell line (no args).
                        let args = if e.target == InstallTarget::ClaudeHooks { " with none of Busyholm's args" } else { "" };
                        kept_notes.push(format!("the command of the Busyholm hooks for {} differs from what Busyholm would write now, because it was edited, an older copy came back or Busyholm's folder moved, so they were left in place. Your own command may be inside: put only your own command there{args}, or remove the hook if nothing in it is yours, then disconnect again.", command_left.join(", ")));
                    }
                    all.removed += c.removed;
                    all.edits.extend(c.edits);
                    all.root_remove.extend(c.root_remove);
                }
                InstallTarget::ClaudeStatusline => {
                    // A user who already removed or replaced the wrapper needs no backup to disconnect.
                    if !ops::has_our_statusline(&text, &doc, tag) {
                        continue;
                    }
                    let owned = e.owned.as_ref().and_then(|o| o.first());
                    let sha = owned.and_then(|o| o.replaced_sha256.clone());
                    let replaced = match &sha {
                        Some(sha) => match fsio::read_regular(&self.layout.backup_path(sha))?
                            .filter(|b| fsio::sha256_hex(b) == *sha)
                            .and_then(|b| String::from_utf8(b).ok()) {
                            Some(t) => Some(t),
                            None => {
                                // never block the other disconnects on a lost copy: leave this one in place and say so
                                kept.push(e.id.clone());
                                kept_notes.push("the saved copy of your previous status line is missing or damaged, so the Busyholm status line was left in place and its entry kept".to_string());
                                continue;
                            }
                        },
                        None => None,
                    };
                    // A line from a restored file can hold another line of the user, and an edited one their own text.
                    // A record with a replaced line was made when we wrote ours: its hash is enough, also when the data
                    // folder has moved since. One without may have been made from a line that was there already.
                    let prev = replaced.as_deref().and_then(ops::statusline_command);
                    // On Windows it may have been written for the other shell: Git came or went since.
                    let ours = [self.shell, Shell::GitBash, Shell::PowerShell].map(|shell| self.statusline_command(shell, tag, sha.as_deref().zip(prev.as_deref())));
                    let now = doc.root.last("statusLine").and_then(|(_, m)| ops::statusline_command(&text[m.value.start()..m.value.end()]));
                    let known = now.is_some_and(|now| ours.contains(&now));
                    let exact = ops::statusline_hash(&text, &doc) == owned.map(|o| o.sha256.clone());
                    if !known && !(sha.is_some() && exact) {
                        kept.push(e.id.clone());
                        let saved = sha.as_deref().map(|s| format!(" What you had there when you connected is saved until then in {}.", self.layout.backup_path(s).display()));
                        kept_notes.push(format!("the status line there differs from what Busyholm would write now, because it was edited, an older copy came back or Busyholm's folder moved, so it was left in place. Your own command may be inside it: put only your own command there, or remove the status line if nothing in it is yours, then disconnect again.{}", saved.unwrap_or_default()));
                        continue;
                    }
                    if sha.is_none() && !exact {
                        if allow_edits {
                            notes.push(format!("Disconnect will remove the edited Busyholm status line in {}, including the changes made to it after it was connected.", path.display()));
                        } else {
                            kept.push(e.id.clone());
                            kept_notes.push(format!("the Busyholm status line in {} was edited after it was connected, so it was left in place. Busyholm shows this warning before a confirmed disconnect removes it.", path.display()));
                            continue;
                        }
                    }
                    status_sel = true;
                    let c = ops::remove_statusline(&text, &doc, tag, replaced.as_deref(), owned.map(|o| o.sha256.as_str()));
                    all.removed += c.removed;
                    all.edits.extend(c.edits);
                    all.root_remove.extend(c.root_remove);
                }
                _ => {}
            }
        }
        if all.removed == 0 && !kept.is_empty() {
            return Ok(Outcome::Skipped(format!("{}: {}", path.display(), kept_notes.join("; "))));
        }
        if all.removed == 0 {
            return Ok(Outcome::Dropped(format!("nothing of ours was found in {}; it was not touched", path.display()), Some(old)));
        }
        let mut edits = all.edits.clone();
        if !all.root_remove.is_empty() {
            let restore = if all.root_remove.len() == doc.root.members.len() { before.root_interior() } else { None };
            edits.extend(span::remove_spans(&span::member_spans(&doc.root), &all.root_remove, doc.root.interior(), restore));
        }
        span::sort_and_check(&mut edits).map_err(|e| InstallError::Verify { path: path.to_path_buf(), detail: e })?;
        let mut new_text = span::apply(&text, &edits);

        // the root may now be empty
        let root_empty = matches!(span::parse(&new_text), Ok(Parsed::Doc(ref d)) if d.root.members.is_empty());
        let mut note = None;
        if root_empty && all_selected {
            if created_by_us {
                let diff = diff::whole(&path_string(path), Some(&text), None);
                return Ok(Outcome::Plan(FilePlan { path: path.to_path_buf(), target: earliest.target, diff, allowed: vec![], edits: vec![], new: None, note: Some("created by Busyholm and nothing else is in it now: deleted".into()), old: Some(old), mode: 0o644, backups: vec![], manifest_after: self.empty_manifest() }, Vec::new()));
            }
            if let Some(blank) = before_blank {
                // the file was empty before the install: put the same empty bytes back
                new_text = String::from_utf8_lossy(&blank).to_string();
                edits = vec![Edit { start: 0, end: text.len(), text: new_text.clone() }];
                note = Some("the file was empty before Busyholm and is empty again".into());
            }
        }

        // check: only the selected parts changed, and everything else is as the file has it now
        verify_removal(path, &text, &new_text, tag, hooks_sel, status_sel, &take_hook)?;

        let new_bytes = new_text.into_bytes();
        let allowed: Vec<(usize, usize)> = {
            let mut a = Vec::new();
            if let Some((_, m)) = doc.root.last("hooks") {
                a.push((m.key_start, m.value.end()));
            }
            if let Some((_, m)) = doc.root.last("statusLine") {
                a.push((m.key_start, m.value.end()));
            }
            // removing a root member also removes the separator before it
            a.push((0, text.len()));
            a
        };
        let diff = diff::unified(&path_string(path), &text, &String::from_utf8_lossy(&new_bytes), &edits);
        let mode = fsio::mode_of(path).unwrap_or(0o644);
        // Disconnect all and Delete everything only show the plan notes.
        for reason in kept_notes {
            notes.push(format!("{}: {reason}", path.display()));
        }
        Ok(Outcome::Plan(FilePlan { path: path.to_path_buf(), target: earliest.target, diff, allowed, edits, new: Some(new_bytes), note, old: Some(old), mode, backups: vec![], manifest_after: self.empty_manifest() }, kept))
    }

    // ----- apply ------------------------------------------------------------------------------

    /// Write a plan. Every file is re-read first and must still be exactly what the plan saw.
    pub fn apply(&self, plan: &Plan) -> Result<InstallManifest, InstallError> {
        if plan.is_noop() {
            self.prepare(plan)?;
            return self.write_files(plan);
        }
        let _lock = self.apply_lock()?;
        self.prepare(plan)?;
        self.write_files(plan)
    }

    fn apply_lock(&self) -> Result<ApplyLock, InstallError> {
        self.check_installer_paths()?;
        fsio::ensure_dir(&self.layout.data_dir)?;
        let dir = self.layout.data_dir.join("install.lock");
        let owner = dir.join("owner");
        let token = random_tag();
        let start = std::time::Instant::now();
        loop {
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    if let Err(e) = fsio::write_atomic(&owner, token.as_bytes(), 0o600) {
                        let _ = std::fs::remove_dir(&dir);
                        return Err(e);
                    }
                    return Ok(ApplyLock { dir, owner, token });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    clear_stale_apply_lock(&dir)?;
                    if start.elapsed() >= std::time::Duration::from_secs(30) {
                        return Err(InstallError::Busy { path: dir });
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => fsio::ensure_dir(&self.layout.data_dir)?,
                Err(e) => return Err(io_err(&dir, e)),
            }
        }
    }

    fn prepare(&self, plan: &Plan) -> Result<(), InstallError> {
        self.check_installer_paths()?;
        if self.load_manifest()? != plan.manifest_before {
            return Err(InstallError::ChangedSincePreview { path: self.layout.manifest_path() });
        }
        let edits = plan.files.iter().map(|f| (&f.path, &f.old));
        for (path, old) in edits.chain(plan.recheck.iter().map(|(path, old)| (path, old))) {
            if fsio::read_regular(path)? != *old {
                return Err(InstallError::ChangedSincePreview { path: path.clone() });
            }
        }
        for f in &plan.files {
            if f.old.is_some() && f.target != InstallTarget::ShimBinary {
                let permissions = std::fs::metadata(&f.path).map_err(|e| io_err(&f.path, e))?.permissions();
                if permissions.readonly() {
                    return Err(io_err(&f.path, std::io::Error::new(std::io::ErrorKind::PermissionDenied, "file is read-only")));
                }
                #[cfg(unix)]
                if f.new.is_some() && f.target != InstallTarget::OpencodePlugin {
                    use std::os::unix::fs::PermissionsExt;
                    if permissions.mode() & 0o7777 != f.mode {
                        return Err(InstallError::ChangedSincePreview { path: f.path.clone() });
                    }
                }
            }
        }
        for f in &plan.files {
            for (sha, bytes) in &f.backups {
                let p = self.layout.backup_path(sha);
                if fsio::read_regular(&p)?.as_deref() != Some(bytes.as_slice()) {
                    if let Some(dir) = p.parent() {
                        fsio::ensure_dir(&self.layout.data_dir)?;
                        std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
                    }
                    fsio::write_atomic(&p, bytes, 0o600)?;
                }
            }
        }
        Ok(())
    }

    fn write_files(&self, plan: &Plan) -> Result<InstallManifest, InstallError> {
        let mut recorded = &plan.manifest_before;
        for f in &plan.files {
            if let (Some(_), Some(dir)) = (&f.new, f.path.parent()) {
                if f.target == InstallTarget::ShimBinary {
                    fsio::ensure_dir(&self.layout.data_dir)?;
                    std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
                } else if f.target == InstallTarget::OpencodePlugin {
                    std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
                }
            }
            if plan.install {
                // ownership is recorded first: a crash can leave a record without an edit (harmless),
                // never an edit without a record
                self.save_manifest(&f.manifest_after)?;
            }
            // Another program can save during backups, earlier files or the temporary write.
            // Recheck right before every try to rename or remove. There is no shared lock with the agent.
            let recheck = || {
                if fsio::read_regular(&f.path)? != f.old {
                    return Err(InstallError::ChangedDuringApply { path: f.path.clone() });
                }
                Ok(())
            };
            match &f.new {
                Some(bytes) => {
                    if let Err(e) = fsio::write_atomic_checked(&f.path, bytes, f.mode, recheck) {
                        if plan.install && self.load_manifest().is_ok_and(|m| m == f.manifest_after) {
                            // the file is as it was, so what was just recorded for it is not there
                            let _ = self.save_manifest(recorded);
                        }
                        return Err(e);
                    }
                }
                None => {
                    fsio::remove_file_checked(&f.path, recheck)?;
                    if f.target == InstallTarget::ShimBinary {
                        if let Some(dir) = f.path.parent() {
                            let _ = std::fs::remove_dir(dir);
                        }
                    }
                }
            }
            if !plan.install {
                self.save_manifest(&f.manifest_after)?;
            }
            recorded = &f.manifest_after;
        }
        if plan.manifest_final != plan.manifest_before || !plan.files.is_empty() {
            self.save_manifest(&plan.manifest_final)?;
        }
        self.prune_backups(&plan.manifest_final)?;
        Ok(plan.manifest_final.clone())
    }

    fn prune_backups(&self, m: &InstallManifest) -> Result<(), InstallError> {
        if !is_real_dir(&self.layout.data_dir) || !is_real_dir(&self.layout.data_dir.join("backups")) {
            return Ok(());
        }
        let bdir = self.layout.backups_dir();
        if !is_real_dir(&bdir) {
            return Ok(());
        }
        let Ok(rd) = std::fs::read_dir(&bdir) else { return Ok(()) };
        let mut keep = BTreeSet::new();
        for e in &m.entries {
            if let Some(sha) = &e.before.sha256 {
                keep.insert(format!("{sha}.bak"));
            }
            if let Some(owned) = &e.owned {
                for o in owned {
                    if let Some(sha) = &o.replaced_sha256 {
                        keep.insert(format!("{sha}.bak"));
                    }
                }
            }
        }
        for entry in rd.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if is_known_install_backup_file(&name) && !keep.contains(&name) {
                fsio::remove_file(&p)?;
            }
        }
        if keep.is_empty() {
            let _ = std::fs::remove_dir(&bdir);
            if let Some(parent) = bdir.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
        Ok(())
    }

    /// Check that `self.layout.data_dir`, if present, is a real directory and that none of its known
    /// subdirectories (`bin`, `backups`, `backups/install`, `logs`) or `install-manifest.json` is a symlink.
    pub fn check_data_dir(&self) -> Result<bool, InstallError> {
        let exists = self.check_installer_paths()?;
        let logs = self.layout.data_dir.join("logs");
        if exists && is_symlink_entry(&logs) {
            return Err(InstallError::Symlink { path: logs });
        }
        Ok(exists)
    }

    // Only Delete everything touches logs. A linked log directory must not block hook changes.
    fn check_installer_paths(&self) -> Result<bool, InstallError> {
        match std::fs::symlink_metadata(&self.layout.data_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(InstallError::Symlink { path: self.layout.data_dir.clone() });
                }
                if !meta.file_type().is_dir() {
                    return Err(InstallError::NotRegularFile { path: self.layout.data_dir.clone() });
                }
                for p in [
                    self.layout.manifest_path(),
                    self.layout.data_dir.join("bin"),
                    self.layout.data_dir.join("backups"),
                    self.layout.backups_dir(),
                ] {
                    if is_symlink_entry(&p) {
                        return Err(InstallError::Symlink { path: p });
                    }
                }
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_err(&self.layout.data_dir, e)),
        }
    }

    /// Disconnect everything Busyholm installed first, then remove only Busyholm's own known files and folders
    /// inside `self.layout.data_dir`, remove `self.layout.data_dir` only if it is empty (`std::fs::remove_dir`),
    /// and return (and report) any foreign files left behind. Refuses when `data_dir` or any of its known
    /// subdirectories (`bin`, `backups`, `backups/install`, `logs`) is a symlink or not a directory, and never
    /// follows a symlink anywhere in this path.
    pub fn delete_everything(&self) -> Result<Vec<PathBuf>, InstallError> {
        self.check_data_dir()?;
        let plan = self.plan_disconnect(&[])?;
        if !plan.manifest_final.entries.is_empty() {
            return Err(InstallError::Manifest {
                detail: if plan.notes.is_empty() {
                    "some connected entries could not be removed; the data folder was kept".into()
                } else {
                    plan.notes.join("; ")
                },
            });
        }
        self.apply(&plan)?;
        if !self.check_data_dir()? {
            return Ok(Vec::new());
        }

        let mut foreign = Vec::new();
        let data_dir = &self.layout.data_dir;

        // 1. Clean `bin/` (`installer/src/lib.rs:130`, `installer/src/fsio.rs:49`).
        clean_known_subdir(&data_dir.join("bin"), is_known_bin_file, &[], &mut foreign)?;

        // 2. Clean `backups/` and `backups/install/` (`installer/src/lib.rs:139,142`, `collector/src/service.rs:39-63`).
        let backups_dir = data_dir.join("backups");
        match std::fs::symlink_metadata(&backups_dir) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(InstallError::Symlink { path: backups_dir });
            }
            Ok(meta) if meta.file_type().is_dir() => {
                clean_known_subdir(&backups_dir.join("install"), |name| {
                    is_known_install_backup_file(name) || is_install_backup_temp(name)
                }, &[], &mut foreign)?;
                clean_known_subdir(&backups_dir, is_known_rolling_backup_file, &["install"], &mut foreign)?;
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(&backups_dir, e)),
        }

        // 3. Clean `logs/` (`app.log`).
        clean_known_subdir(&data_dir.join("logs"), is_known_log_file, &[], &mut foreign)?;

        // 4. Clean `data_dir` top-level files and symlinks (`SPEC.md` 6.8, `collector/src/service.rs`, `collector/src/receiver.rs`,
        // `collector/src/private_io.rs`, `installer/src/lib.rs`, `app/src-tauri/src/settings.rs`, `app/src-tauri/src/onboarding.rs`,
        // `app/src-tauri/src/world_inputs.rs`).
        let rd = std::fs::read_dir(data_dir).map_err(|e| io_err(data_dir, e))?;
        for entry in rd {
            let entry = entry.map_err(|e| io_err(data_dir, e))?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| io_err(&path, e))?;
            let ft = meta.file_type();
            if (ft.is_file() || ft.is_symlink()) && is_known_top_file(&name) {
                fsio::remove_file(&path)?;
            } else if ft.is_dir() && matches!(name.as_str(), "bin" | "backups" | "logs") {
                let _ = std::fs::remove_dir(&path);
            } else {
                foreign.push(path);
            }
        }

        foreign.sort();
        match std::fs::remove_dir(data_dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) if !foreign.is_empty() => {}
            Err(_) => foreign.push(data_dir.to_path_buf()),
        }
        if !foreign.is_empty() {
            let list: Vec<String> = foreign.iter().map(|p| p.display().to_string()).collect();
            eprintln!("installer: left {} foreign file(s) in {}: {}", foreign.len(), data_dir.display(), list.join(", "));
        }
        Ok(foreign)
    }

    /// Refresh the installed `busyholm-hook` binary in the app's data folder when at least one
    /// component is connected and the bundled binary differs from the installed copy (P2-8).
    pub fn refresh_shim(&self, sources: &Sources) -> Result<bool, InstallError> {
        self.check_installer_paths()?;
        let mut m = self.load_manifest()?;
        if !m.entries.iter().any(|e| e.target != InstallTarget::ShimBinary) {
            return Ok(false);
        }
        let bytes = fsio::read_regular(&sources.shim_binary)?.ok_or_else(|| InstallError::Foreign {
            path: sources.shim_binary.clone(),
            detail: "the busyholm-hook binary to install does not exist".into(),
        })?;
        let target = self.layout.shim_path();
        let old = fsio::read_regular(&target)?;
        let known = m.entries.iter().any(|e| e.target == InstallTarget::ShimBinary);
        if known && old.as_deref() == Some(bytes.as_slice()) && shim_is_executable(&target) {
            return Ok(false);
        }
        let first = m.entries.iter().find(|e| e.target == InstallTarget::ShimBinary).cloned();
        let mut entry = self.make_entry(
            "shim-binary",
            None,
            InstallTarget::ShimBinary,
            &target,
            InstallAction::CreateFile,
            InstallState::Installed,
            &None,
            &bytes,
            None,
        );
        if let Some(f) = first {
            entry.before = f.before;
        }
        upsert(&mut m, entry);
        if let Some(dir) = target.parent() {
            fsio::ensure_dir(&self.layout.data_dir)?;
            std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
        }
        self.save_manifest(&m)?;
        fsio::write_atomic(&target, &bytes, 0o755)?;
        Ok(true)
    }
}

enum Outcome {
    /// Nothing is written; the entries stay in the manifest (the file could not be handled safely).
    Skipped(String),
    /// Nothing to write; the entries are dropped from the manifest.
    Dropped(String, Option<Vec<u8>>),
    /// A file plan, plus the ids of selected entries that stay in the manifest.
    Plan(FilePlan, Vec<String>),
}

fn upsert(m: &mut InstallManifest, entry: ManifestEntry) {
    match m.entries.iter().position(|e| e.id == entry.id) {
        Some(i) => m.entries[i] = entry,
        None => m.entries.push(entry),
    }
}

fn parse_value(text: &str) -> Option<Value> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    if body.trim().is_empty() {
        return Some(serde_json::json!({}));
    }
    serde_json::from_str(body).ok()
}

/// The file as the installer sees it: real text, a document to edit, and how to turn edits into bytes.
struct Input {
    path: PathBuf,
    /// The text edits are expressed against (the real text, or `{}` for a missing or blank file).
    text: String,
    doc: Doc,
    blank: bool,
    existed: bool,
    bom: usize,
    old_len: usize,
    nl: &'static str,
    real: Option<String>,
}

impl Input {
    fn read(path: &Path, old: Option<&[u8]>) -> Result<Input, InstallError> {
        let Some(bytes) = old else {
            let Parsed::Doc(doc) = span::parse("{}").expect("literal") else { unreachable!() };
            return Ok(Input { path: path.to_path_buf(), text: "{}".into(), doc, blank: true, existed: false, bom: 0, old_len: 0, nl: "\n", real: None });
        };
        let text = std::str::from_utf8(bytes).map_err(|_| InstallError::NotUtf8 { path: path.to_path_buf() })?.to_string();
        match span::parse(&text) {
            Ok(Parsed::Doc(doc)) => {
                let bom = doc.bom;
                Ok(Input { path: path.to_path_buf(), real: Some(text.clone()), text, doc, blank: false, existed: true, bom, old_len: bytes.len(), nl: "\n" })
            }
            Ok(Parsed::Empty { bom }) => {
                let Parsed::Doc(doc) = span::parse("{}").expect("literal") else { unreachable!() };
                let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
                Ok(Input { path: path.to_path_buf(), text: "{}".into(), doc, blank: true, existed: true, bom, old_len: bytes.len(), nl, real: Some(text) })
            }
            Err(span::SpanError::Invalid(detail)) => Err(InstallError::InvalidJson { path: path.to_path_buf(), detail }),
            Err(span::SpanError::NotObject) => Err(InstallError::WrongShape { path: path.to_path_buf(), detail: "the top level is not a JSON object".into() }),
        }
    }

    fn style(&self) -> Style {
        if self.blank {
            Style { nl: self.nl, unit: "  ".into(), compact: false }
        } else {
            span::detect_style(&self.text, Some(&self.doc.root))
        }
    }

    fn as_before(&self) -> Before<'_> {
        match &self.real {
            Some(t) if !self.blank => Before::Doc(t.as_str(), &self.doc),
            _ => Before::Missing,
        }
    }

    /// The scrubbed container state needed by `Before` on disconnect: only whether root, `hooks` and our event
    /// keys existed before the install and any empty-container whitespace inside `{}` or `[]`. Never holds user
    /// settings keys, values, secrets, paths or hook commands.
    fn before_backup(&self) -> Vec<u8> {
        if self.blank {
            return self.real.as_deref().unwrap_or("").as_bytes().to_vec();
        }
        if self.doc.root.members.is_empty() {
            return self.text.as_bytes().to_vec();
        }
        let Some((_, hooks_mem)) = self.doc.root.last("hooks") else {
            return b"{\"_\":0}".to_vec();
        };
        match &hooks_mem.value {
            span::Node::Obj(h) if h.members.is_empty() => {
                let (a, b) = h.interior();
                format!("{{\"hooks\":{{{}}}}}", &self.text[a..b]).into_bytes()
            }
            span::Node::Obj(h) => {
                let mut parts = Vec::new();
                for m in &h.members {
                    if ALL_EVENTS.contains(&m.key.as_str()) {
                        let val = match &m.value {
                            span::Node::Arr(arr) if arr.items.is_empty() => {
                                let (a, b) = arr.interior();
                                format!("[{}]", &self.text[a..b])
                            }
                            span::Node::Obj(obj) if obj.members.is_empty() => {
                                let (a, b) = obj.interior();
                                format!("{{{}}}", &self.text[a..b])
                            }
                            _ => "[0]".to_string(),
                        };
                        parts.push(format!("{}:{val}", j::quote(&m.key)));
                    }
                }
                if parts.is_empty() {
                    parts.push("\"_\":0".to_string());
                }
                format!("{{\"hooks\":{{{}}}}}", parts.join(",")).into_bytes()
            }
            _ => b"{\"hooks\":0}".to_vec(),
        }
    }

    /// Turn the combined changes into edits against the real bytes and the resulting text.
    fn finish_install(&self, all: &Changes, st: &Style, _path: &Path) -> Result<(Vec<Edit>, String), InstallError> {
        let mut edits = all.edits.clone();
        if !all.root_new.is_empty() {
            edits.push(span::insert_members(&self.text, &self.doc.root, st, &all.root_new));
        }
        span::sort_and_check(&mut edits).map_err(|e| InstallError::Verify { path: self.path.clone(), detail: e })?;
        let result = span::apply(&self.text, &edits);
        if self.blank {
            let bom_text = if self.bom == 3 { "\u{feff}" } else { "" };
            let full = format!("{bom_text}{result}{}", self.nl);
            let real_edit = Edit { start: if self.existed { self.bom } else { 0 }, end: self.old_len, text: format!("{result}{}", self.nl) };
            return Ok((vec![real_edit], full));
        }
        Ok((edits, result))
    }

    fn allowed_install(&self, all: &Changes) -> Vec<(usize, usize)> {
        if self.blank {
            return vec![(0, self.old_len)];
        }
        let mut a = Vec::new();
        if let Some((_, m)) = self.doc.root.last("hooks") {
            a.push((m.key_start, m.value.end()));
        }
        if let Some((_, m)) = self.doc.root.last("statusLine") {
            a.push((m.key_start, m.value.end()));
        }
        if !all.root_new.is_empty() {
            match self.doc.root.members.last() {
                Some(l) => a.push((l.value.end(), l.value.end())),
                None => a.push(self.doc.root.interior()),
            }
        }
        a
    }

    fn diff(&self, path: &Path, edits: &[Edit], new_bytes: &[u8]) -> String {
        let new_text = String::from_utf8_lossy(new_bytes);
        if !self.existed {
            return diff::whole(&path_string(path), None, Some(&new_text));
        }
        if self.blank {
            return diff::whole(&path_string(path), self.real.as_deref(), Some(&new_text));
        }
        diff::unified(&path_string(path), &self.text, &new_text, edits)
    }

    fn write_mode(&self, path: &Path) -> u32 {
        fsio::mode_of(path).unwrap_or(0o644)
    }
}

/// After a removal: other top-level keys unchanged, none of our entries left, and every event array equals
/// the old one minus our handlers.
fn verify_removal(path: &Path, old_text: &str, new_text: &str, tag: &str, hooks_sel: bool, status_sel: bool, take: &dyn Fn(&str, &Value) -> bool) -> Result<(), InstallError> {
    let fail = |d: &str| InstallError::Verify { path: path.to_path_buf(), detail: d.to_string() };
    let (Some(old), Some(new)) = (parse_value(old_text), parse_value(new_text)) else { return Err(fail("a document could not be read back")) };
    if !matches!(span::parse(new_text), Ok(Parsed::Doc(_)) | Ok(Parsed::Empty { .. })) {
        return Err(fail("the result is not valid JSON"));
    }
    let (Some(o), Some(n)) = (old.as_object(), new.as_object()) else { return Err(fail("not an object")) };
    for (k, v) in o {
        let ours_key = (k == "hooks" && hooks_sel) || (k == "statusLine" && status_sel);
        if !ours_key && n.get(k) != Some(v) {
            return Err(fail(&format!("key {k} changed")));
        }
    }
    if n.keys().any(|k| !o.contains_key(k)) {
        return Err(fail("a new key appeared"));
    }
    if status_sel {
        if let Some(sl) = n.get("statusLine") {
            if ops::value_is_ours(sl, tag) {
                return Err(fail("our status line is still there"));
            }
        }
    }
    if hooks_sel {
        let empty = serde_json::Map::new();
        let old_h = o.get("hooks").and_then(Value::as_object).unwrap_or(&empty);
        let new_h = n.get("hooks").and_then(Value::as_object).unwrap_or(&empty);
        if new_h.keys().any(|k| !old_h.contains_key(k)) {
            return Err(fail("a hooks event appeared"));
        }
        for (ev, groups) in old_h {
            let Some(groups) = groups.as_array() else {
                if new_h.get(ev) != Some(groups) {
                    return Err(fail("a non-array event changed"));
                }
                continue;
            };
            let mut expected: Vec<Value> = Vec::new();
            for g in groups {
                match g.get("hooks").and_then(Value::as_array) {
                    Some(hs) => {
                        let kept: Vec<Value> = hs.iter().filter(|h| !(ops::value_is_ours(h, tag) && take(ev, h))).cloned().collect();
                        if kept.len() == hs.len() {
                            expected.push(g.clone());
                        } else if !kept.is_empty() {
                            let mut g2 = g.clone();
                            g2["hooks"] = Value::Array(kept);
                            expected.push(g2);
                        }
                    }
                    None => expected.push(g.clone()),
                }
            }
            let got: Vec<Value> = new_h.get(ev).and_then(Value::as_array).cloned().unwrap_or_default();
            if got != expected {
                return Err(fail(&format!("event {ev} is not the old list minus our handlers")));
            }
        }
    }
    Ok(())
}

// A restored helper may have the right bytes but no longer run for its owner.
fn shim_is_executable(path: &Path) -> bool {
    fsio::mode_of(path).is_none_or(|mode| mode & 0o100 != 0)
}

fn is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

fn is_symlink_entry(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// Known top-level files written inside `data_dir`:
/// - `collector/src/service.rs`: `ledger.json`, `ledger.json.corrupt`, `pending-alerts.json`,
///   `pending-alerts.json.corrupt`, `coverage.json`, `coverage.json.corrupt`, `codex-resumed.json`,
///   `codex-resumed.json.corrupt`, `runtime.json`
/// - `collector/src/receiver.rs`: `receiver-keys.json`
/// - `collector/src/usage_runout.rs`: `usage-runout.json`
/// - `collector/src/private_io.rs`: `salt`, `.busyholm-<pid>-<hex>.tmp`
/// - `installer/src/lib.rs` & `fsio.rs`: `install-manifest.json`, `.<name>.busyholm-<hex>.tmp`
/// - `app/src-tauri/src/settings.rs`: `settings.json`, `settings.json.corrupt-<ts>`, `.settings.json.tmp-<pid>`,
///   `.sound-bell-migrated-v1`
/// - `app/src-tauri/src/sound.rs`: `bell.wav`
/// - `app/src-tauri/src/statusline.rs`: `statusline-setting.json`
/// - `app/src-tauri/src/onboarding.rs`: `onboarding.json`, `.onboarding.json.tmp-<pid>`
/// - `app/src-tauri/src/world_inputs.rs` & `SPEC.md` 6.8: `choices.json`, `choices.json.corrupt`,
///   `demo-ledger.json`, `demo-ledger.json.corrupt`
const KNOWN_TOP_FILES: &[&str] = &[
    "ledger.json",
    "ledger.json.corrupt",
    "pending-alerts.json",
    "pending-alerts.json.corrupt",
    "pending-open.json",
    "pending-open.json.corrupt",
    "coverage.json",
    "coverage.json.corrupt",
    "codex-resumed.json",
    "codex-resumed.json.corrupt",
    "runtime.json",
    "receiver-keys.json",
    "usage-runout.json",
    "statusline-setting.json",
    "salt",
    "install-manifest.json",
    "settings.json",
    ".sound-bell-migrated-v1",
    "bell.wav",
    "onboarding.json",
    "choices.json",
    "choices.json.corrupt",
    "demo-ledger.json",
    "demo-ledger.json.corrupt",
];

fn is_known_top_file(name: &str) -> bool {
    if KNOWN_TOP_FILES.contains(&name) {
        return true;
    }
    if let Some(rest) = name.strip_prefix("settings.json.corrupt-") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(rest) = name
        .strip_prefix(".settings.json.tmp-")
        .or_else(|| name.strip_prefix(".onboarding.json.tmp-"))
        .or_else(|| name.strip_prefix(".bell.wav.tmp-"))
        .or_else(|| name.strip_prefix("..sound-bell-migrated-v1.tmp-"))
    {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    is_collector_temp(name) || is_installer_temp(name)
}

fn is_collector_temp(name: &str) -> bool {
    name.starts_with(".busyholm-") && name.ends_with(".tmp")
}

fn is_installer_temp(name: &str) -> bool {
    name.starts_with('.') && name.contains(".busyholm-") && name.ends_with(".tmp")
}

fn is_known_bin_file(name: &str) -> bool {
    matches!(name, "busyholm-hook" | "busyholm-hook.exe") || is_installer_temp(name)
}

fn is_known_install_backup_file(name: &str) -> bool {
    name.strip_suffix(".bak")
        .is_some_and(|sha| sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
}

// Only Delete everything removes these. Normal backup pruning must leave live writes alone.
fn is_install_backup_temp(name: &str) -> bool {
    let Some((target, suffix)) = name.strip_prefix('.')
        .and_then(|s| s.strip_suffix(".tmp"))
        .and_then(|s| s.rsplit_once(".busyholm-")) else { return false };
    is_known_install_backup_file(target) && suffix.len() == 12 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_dated_json(name: &str, prefix: &str) -> bool {
    let Some(rest) = name.strip_prefix(prefix).and_then(|s| s.strip_suffix(".json")) else {
        return false;
    };
    let b = rest.as_bytes();
    b.len() == 10 && [0, 1, 2, 3, 5, 6, 8, 9].iter().all(|&i| b[i].is_ascii_digit()) && b[4] == b'-' && b[7] == b'-'
}

fn is_known_rolling_backup_file(name: &str) -> bool {
    is_dated_json(name, "ledger-")
        || is_dated_json(name, "choices-")
        || is_dated_json(name, "settings-")
        || is_collector_temp(name)
        || is_installer_temp(name)
}

fn is_known_log_file(name: &str) -> bool {
    name == "app.log"
}

fn clean_known_subdir(
    dir: &Path,
    is_known_file: fn(&str) -> bool,
    known_subdirs: &[&str],
    foreign: &mut Vec<PathBuf>,
) -> Result<(), InstallError> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(InstallError::Symlink { path: dir.to_path_buf() });
            }
            if !meta.file_type().is_dir() {
                return Ok(());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_err(dir, e)),
    }
    let rd = std::fs::read_dir(dir).map_err(|e| io_err(dir, e))?;
    for entry in rd {
        let entry = entry.map_err(|e| io_err(dir, e))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| io_err(&path, e))?;
        let ft = meta.file_type();
        if (ft.is_file() || ft.is_symlink()) && is_known_file(&name) {
            fsio::remove_file(&path)?;
        } else if ft.is_dir() && known_subdirs.contains(&name.as_str()) {
            let _ = std::fs::remove_dir(&path);
        } else {
            foreign.push(path);
        }
    }
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn every_try_checks_the_file_first() {
        use std::cell::Cell;
        let path = Path::new("x");
        let busy = |code| std::io::Error::from_raw_os_error(code);
        // The check itself may meet the lock; and a change that shows up between two tries ends them.
        let (checks, tries) = (Cell::new(0), Cell::new(0));
        let check = || {
            checks.set(checks.get() + 1);
            match checks.get() {
                1 => Err(io_err(path, busy(32))),
                2 | 3 => Ok(()),
                _ => Err(InstallError::ChangedDuringApply { path: path.into() }),
            }
        };
        let refused = fsio::patient(path, check, || {
            tries.set(tries.get() + 1);
            Err(busy(5))
        });
        assert!(matches!(refused, Err(InstallError::ChangedDuringApply { .. })), "{refused:?}");
        assert_eq!((checks.get(), tries.get()), (4, 2));
    }

    #[test]
    fn an_agent_save_after_backup_survives_the_install() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::from_env_with(tmp.path(), tmp.path().join("data"), &|_| None);
        std::fs::create_dir(&layout.claude_dir).unwrap();
        let settings = layout.claude_settings();
        std::fs::write(&settings, b"{}").unwrap();
        let sources = Sources { shim_binary: tmp.path().join("helper"), opencode_plugin: String::new() };
        std::fs::write(&sources.shim_binary, b"helper").unwrap();
        let inst = Installer::new(layout);
        let plan = inst.plan_install(&[Component::ClaudeHooks], &sources).unwrap();

        // Run the two phases of apply in order, with an agent save between them.
        inst.prepare(&plan).unwrap();
        let saved = r#"{"model":"large"}"#;
        std::fs::write(&settings, saved).unwrap();
        let result = inst.write_files(&plan);
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), saved);
        assert!(matches!(result, Err(InstallError::ChangedDuringApply { path }) if path == settings));
        assert_eq!(std::fs::read_dir(&inst.layout.claude_dir).unwrap().count(), 1);
        assert!(!inst.load_manifest().unwrap().entries.iter().any(|e| e.target == InstallTarget::ClaudeHooks));
    }

    #[test]
    fn disconnect_does_not_delete_a_file_the_agent_just_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::from_env_with(tmp.path(), tmp.path().join("data"), &|_| None);
        std::fs::create_dir(&layout.codex_dir).unwrap();
        let hooks = layout.codex_hooks();
        let sources = Sources { shim_binary: tmp.path().join("helper"), opencode_plugin: String::new() };
        std::fs::write(&sources.shim_binary, b"helper").unwrap();
        let inst = Installer::new(layout);
        let install = inst.plan_install(&[Component::CodexHooks], &sources).unwrap();
        let connected = inst.apply(&install).unwrap();
        let plan = inst.plan_disconnect(&[]).unwrap();
        inst.prepare(&plan).unwrap();
        std::fs::write(&hooks, b"{}").unwrap();
        assert!(matches!(inst.write_files(&plan), Err(InstallError::ChangedDuringApply { path }) if path == hooks));
        assert_eq!(std::fs::read(hooks).unwrap(), b"{}");
        assert_eq!(inst.load_manifest().unwrap(), connected);
    }
}
