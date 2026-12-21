//! Approval rules: tool kinds, the allow list, and the hard-deny list.
//! `decide` returns Allow (the console answers yes) or Ask (card for the user,
//! with the reason when it is a hard-deny).
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Allow(&'static str), // by: auto | rule | always
    Ask(Option<&'static str>),
}

pub struct ToolRequest<'a> {
    #[allow(dead_code)]
    pub name: &'a str,
    pub kind: &'a str,
    pub input: &'a Value,
}

/// Map engine tool names onto the console's tool kinds.
pub fn tool_kind(name: &str, hint: Option<&str>) -> &'static str {
    if let Some(h) = hint {
        if h != "other" {
            return match h {
                "read" => "read",
                "search" => "search",
                "edit" => "edit",
                "delete" => "edit",
                "move" => "edit",
                "execute" => "execute",
                "fetch" => "fetch",
                "think" => "think",
                "delegate" => "delegate",
                _ => "other",
            };
        }
    }
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "read" | "notebookread" | "ls" => "read",
        "glob" | "grep" | "search" | "websearch" => "search",
        "edit" | "write" | "multiedit" | "notebookedit" | "create_file" | "str_replace" => "edit",
        "bash" | "powershell" | "shell" | "execute" | "run_command" => "execute",
        "webfetch" | "fetch" => "fetch",
        "task" | "agent" => "delegate",
        "todowrite" | "todoread" | "think" | "exitplanmode" | "enterplanmode" => "think",
        _ if n.starts_with("mcp__") => "mcp",
        _ => "other",
    }
}

/// When neither the name nor the engine's hint identifies the tool (Grok's ACP
/// tool calls carry titles like "run_terminal_command"), look at the input shape.
pub fn infer_kind(name: &str, hint: Option<&str>, input: &Value) -> &'static str {
    let k = tool_kind(name, hint);
    if k != "other" {
        return k;
    }
    let n = name.to_ascii_lowercase();
    if input.get("command").and_then(|c| c.as_str()).is_some() || n.contains("terminal") || n.contains("shell") || n.contains("command") {
        return "execute";
    }
    if n.contains("write") || n.contains("edit") || n.contains("patch") || n.contains("replace") || n.contains("create") {
        return "edit";
    }
    if n.contains("read") || n.contains("view") || n.contains("open") || n.contains("list") {
        return "read";
    }
    if n.contains("search") || n.contains("grep") || n.contains("glob") || n.contains("find") {
        return "search";
    }
    if n.contains("fetch") || n.contains("http") || n.contains("web") {
        return "fetch";
    }
    "other"
}

pub struct RequestText {
    pub command: String,
    pub paths: Vec<String>,
    pub all: String,
}

pub fn request_text(input: &Value) -> RequestText {
    let command = input.get("command").and_then(|c| c.as_str()).unwrap_or("").to_string();
    let mut paths = vec![];
    for k in ["file_path", "path", "notebook_path", "target", "destination", "source"] {
        if let Some(p) = input.get(k).and_then(|v| v.as_str()) {
            paths.push(p.to_string());
        }
    }
    // a patch's text (omp's hashline edit) is checked with the paths
    let patch = input.get("patch").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if let Some(arr) = input.get("paths").and_then(|v| v.as_array()) {
        for p in arr {
            if let Some(s) = p.as_str() {
                paths.push(s.to_string());
            }
        }
    }
    let mut all = command.clone();
    for p in &paths {
        all.push('\n');
        all.push_str(p);
    }
    if !patch.is_empty() {
        all.push('\n');
        all.push_str(&patch);
    }
    RequestText { command, paths, all }
}

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(ENV_ANY, r#"(?i)(^|[\\/\s"'=])\.env(\.[\w-]+)?(\s|$|["'])"#);
re!(ENV_PATH, r"(?i)(^|[\\/])\.env(\.[\w-]+)?$");
re!(SHELL_CFG, r"(?i)(\.bashrc|\.zshrc|\.zshenv|\.zprofile|\.bash_profile|\.profile|\.bash_login|Microsoft\.PowerShell_profile\.ps1)\b");
re!(RM_RF, r"(?i)\brm\s+(-[a-z]*r[a-z]*f|-[a-z]*f[a-z]*r)\b|\brm\s+-r\b|\brimraf\b|Remove-Item\b.*-Recurse");
re!(GIT_PUSH, r"\bgit\s+push\b");
re!(PR_MERGE, r"\bgh\s+pr\s+merge\b");
re!(PRINTENV, r"(?i)\b(printenv|Get-ChildItem\s+env:|dir\s+env:)\b|(^|[;&|]\s*)env\s*($|[;&|])");
// ~/.grok, ~/.claude, ~/.omp, and the console's own omp agent folders (state/omp/agents/...,
// which hold an omp agent's approval policy)
re!(DOT_DIRS, r#"(?i)(^|[\\/~])\.(grok|claude|gemini|omp)([\\/\s"');|&]|$)|[\\/]omp[\\/]agents([\\/]|$)"#);
re!(TOOL_RESULTS, r#"(?i)(^|[\\/~])\.claude[\\/]projects[\\/][^\\/\s"']+[\\/]tool-results([\\/\s"')]|$)"#);
re!(PARENT_DIR, r#"(^|[\\/\s"'])\.\.([\\/\s"']|$)"#);
re!(REDIRECT, r"(?:^|[^<>&\d])\d*&?>>?\|?\s*([^\s;&|<>()]+)");
re!(SED_IN_PLACE, r"(^|\s)(-[a-zA-Z]*i|--in-place)");
re!(FIND_WRITES, r"(?i)\s-(delete|exec|execdir|ok|okdir|fprint|fprint0|fprintf|fls)\b");
re!(SUBST, r"\$\(|`|>");
re!(SPLIT, r"\s*(?:&&|\|\||;|\|)\s*");

static SAFE_COMMANDS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^git\s+(status|diff|log|show|branch|rev-parse|remote)(\s|$)",
        r"^rg(\s|$)",
        r"^ls(\s|$)",
        r"^dir(\s|$)",
        r"^cat(\s|$)",
        r"^head(\s|$)",
        r"^tail(\s|$)",
        r"^wc(\s|$)",
        r"^pwd(\s|$)",
        r"^echo(\s|$)",
        r"^agent-browser\b.*\b(snapshot|eval|screenshot)(\s|$)",
    ]
    .iter()
    .map(|p| Regex::new(p).unwrap())
    .collect()
});


/// The command with the bodies of here-strings (PowerShell @' ... '@ and @" ... "@) and
/// heredocs (<<EOF ... EOF) blanked out: that text is data (file content, a script for
/// python), not shell commands, unless it is fed to a shell. Line structure is kept.
fn strip_literal_bodies(command: &str) -> String {
    let lines: Vec<&str> = command.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        out.push(line.to_string());
        i += 1;
        // PowerShell here-string: the line ends with @' or @"
        let t = line.trim_end();
        let hs = if t.ends_with("@'") { Some("'@") } else if t.ends_with("@\"") { Some("\"@") } else { None };
        if let Some(end) = hs {
            while i < lines.len() && !lines[i].trim_start().starts_with(end) {
                out.push(String::new());
                i += 1;
            }
            continue;
        }
        // heredoc: <<EOF, <<'EOF', <<"EOF", <<-EOF, not <<<
        if let Some(word) = heredoc_word(line) {
            let shell_fed = feeds_shell(line);
            while i < lines.len() && lines[i].trim() != word {
                out.push(if shell_fed { lines[i].to_string() } else { String::new() });
                i += 1;
            }
        }
    }
    out.join("\n")
}

fn heredoc_word(line: &str) -> Option<String> {
    let b = line.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'<' && b[i + 1] == b'<' && b.get(i + 2) != Some(&b'<') && (i == 0 || b[i - 1] != b'<') {
            let mut j = i + 2;
            if b.get(j) == Some(&b'-') {
                j += 1;
            }
            while b.get(j) == Some(&b' ') {
                j += 1;
            }
            let quote = match b.get(j) {
                Some(&q @ (b'\'' | b'"')) => {
                    j += 1;
                    Some(q)
                }
                _ => None,
            };
            let start = j;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            if j > start && quote.is_none_or(|q| b.get(j) == Some(&q)) {
                return Some(line[start..j].to_string());
            }
        }
        i += 1;
    }
    None
}

/// Whether a heredoc line runs the body as shell commands (bash <<EOF).
fn feeds_shell(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    let at = l.find("<<").unwrap_or(l.len());
    let before = &l[..at];
    let last = before.rsplit(['|', ';', '&']).next().unwrap_or(before);
    last.split_whitespace().any(|w| {
        let w = w.rsplit(['/', '\\']).next().unwrap_or(w).trim_matches(['"', '\'']).trim_end_matches(".exe");
        matches!(w, "bash" | "sh" | "zsh" | "dash" | "ksh" | "powershell" | "pwsh" | "cmd")
    })
}

/// Whether a shell command kills processes: a kill command in command position (start of a
/// simple command, after a pipe, ;, &&, {, or inside a nested powershell -Command, cmd /c,
/// bash -c), or wmic process ... delete. Words inside here-strings, heredoc bodies, quoted
/// text or identifiers (kill:bool, kills=0) do not count.
pub fn kills_processes(command: &str) -> bool {
    kills_in(&strip_literal_bodies(command), 0)
}

fn kills_in(command: &str, depth: usize) -> bool {
    for seg in segments_braced(command) {
        let seg = seg.trim().trim_start_matches(['(', '{', '&', '!']).trim();
        let prog = program(seg);
        let p = prog.trim_matches(['"', '\'']).trim_end_matches(".exe");
        if matches!(p, "kill" | "pkill" | "killall" | "taskkill" | "stop-process" | "spps") {
            return true;
        }
        let l = seg.to_ascii_lowercase();
        if p == "wmic" && l.contains("process") && l.split_whitespace().any(|w| w == "delete") {
            return true;
        }
        if depth < 3 && matches!(p, "powershell" | "pwsh" | "cmd" | "bash" | "sh" | "zsh" | "dash") {
            // the script passed to a nested shell
            let words = split_args(seg);
            for (k, w) in words.iter().enumerate() {
                let wl = w.to_ascii_lowercase();
                let flag = matches!(wl.as_str(), "-command" | "-c" | "/c" | "/k") || (wl.starts_with("-c") && wl.len() > 2 && !wl.starts_with("-co"));
                if flag && k + 1 < words.len() {
                    let inner = words[k + 1..].join(" ");
                    let inner = inner.trim().trim_matches(|c| c == '"' || c == '\'');
                    if kills_in(inner, depth + 1) {
                        return true;
                    }
                    break;
                }
            }
        }
    }
    false
}

/// Like segments, but also splits on { and } outside quotes (PowerShell script blocks).
fn segments_braced(command: &str) -> Vec<String> {
    let mut masked = String::with_capacity(command.len());
    let mut quote: Option<char> = None;
    for c in command.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c == '{' || c == '}' => {
                masked.push(';');
                continue;
            }
            None => {}
        }
        masked.push(c);
    }
    segments(&masked).into_iter().map(String::from).collect()
}

/// Words of a command, keeping quoted runs together.
fn split_args(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match quote {
            Some(q) if c == q => {
                quote = None;
                cur.push(c);
            }
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                cur.push(c);
            }
            None if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Hard deny: always asks, in both modes, and the card says why.
pub fn hard_deny_reason(r: &ToolRequest) -> Option<&'static str> {
    let t = request_text(r.input);
    if ENV_ANY.is_match(&t.all) || t.paths.iter().any(|p| ENV_PATH.is_match(p)) {
        return Some("touches an env file");
    }
    if SHELL_CFG.is_match(&t.all) {
        return Some("touches a shell config file");
    }
    let cmd = strip_literal_bodies(&t.command);
    if RM_RF.is_match(&cmd) {
        return Some("recursive delete");
    }
    if GIT_PUSH.is_match(&cmd) {
        return Some("git push");
    }
    if PR_MERGE.is_match(&cmd) {
        return Some("merges a pull request");
    }
    if kills_processes(&t.command) {
        return Some("kills processes");
    }
    if PRINTENV.is_match(&cmd) {
        return Some("prints the environment");
    }
    let dot_dir_write = match r.kind {
        "edit" => DOT_DIRS.is_match(&t.all),
        "execute" => t.paths.iter().any(|p| DOT_DIRS.is_match(p)) || command_writes_dot_dirs(&t.command),
        _ => false,
    };
    if dot_dir_write {
        return Some("writes under ~/.grok, ~/.claude, ~/.gemini or ~/.omp");
    }
    None
}

/// Commands that only read the files they are given.
const READ_ONLY_COMMANDS: &[&str] = &[
    "cat", "head", "tail", "less", "more", "ls", "dir", "tree", "rg", "grep", "egrep", "fgrep", "jq", "yq", "wc", "stat", "file", "du",
    "diff", "cmp", "sort", "uniq", "cut", "tr", "awk", "gawk", "column", "nl", "od", "xxd", "strings", "md5sum", "sha256sum",
    "realpath", "readlink", "basename", "dirname", "echo", "printf", "test", "cd", "pushd", "popd", "set-location", "sl",
    "get-content", "gc", "type", "get-childitem", "gci", "select-string", "sls", "test-path", "get-item", "resolve-path",
    "convertfrom-json", "select-object", "sed", "find",
];

/// Commands that create, change, move or delete the files they are given.
const WRITE_COMMANDS: &[&str] = &[
    "rm", "rmdir", "del", "erase", "rd", "mv", "move", "cp", "copy", "xcopy", "robocopy", "tee", "touch", "mkdir", "md", "ln",
    "mklink", "install", "rsync", "dd", "truncate", "chmod", "chown", "chgrp", "shred", "unlink", "patch", "ren", "rename",
    "set-content", "sc", "add-content", "ac", "clear-content", "out-file", "new-item", "ni", "remove-item", "ri", "move-item",
    "mi", "copy-item", "cpi", "rename-item", "rni", "tee-object", "set-itemproperty",
];

/// Simple commands of a shell line: split on `&&`, `||`, `;`, `|` and newlines outside quotes.
fn segments(command: &str) -> Vec<&str> {
    let (mut out, mut start, mut quote) = (vec![], 0, None);
    let b = command.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match (quote, c) {
            (_, b'\n') => {
                quote = None;
                out.push(&command[start..i]);
                start = i + 1;
            }
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(c),
            (None, b';' | b'|') | (None, b'&') if c != b'&' || b.get(i + 1) == Some(&b'&') => {
                out.push(&command[start..i]);
                if b.get(i + 1) == Some(&c) {
                    i += 1;
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&command[start..]);
    out.into_iter().map(str::trim).filter(|s| !s.is_empty()).collect()
}

/// The program a simple command runs, lowercased, past `sudo`, `xargs`, `env`, `VAR=x`,
/// a leading directory and `.exe`.
fn program(segment: &str) -> String {
    for w in segment.split_whitespace().map(|w| w.trim_start_matches(['(', '{', '&'])) {
        if w.is_empty() || w.starts_with('-') || w.contains('=') {
            continue;
        }
        let w = w.rsplit(['/', '\\']).next().unwrap_or(w).to_ascii_lowercase();
        let w = w.strip_suffix(".exe").unwrap_or(&w);
        if !["sudo", "xargs", "env", "nohup", "time", "command", "exec", "nice"].contains(&w) {
            return w.to_string();
        }
    }
    String::new()
}

/// Whether every mention of ~/.claude or ~/.grok in `s` is a saved tool result
/// (`~/.claude/projects/<project>/tool-results/`), which agents read back to do their work.
fn only_tool_results(s: &str) -> bool {
    !PARENT_DIR.is_match(s) && !DOT_DIRS.is_match(&TOOL_RESULTS.replace_all(s, " "))
}

/// Whether a shell command writes under ~/.claude or ~/.grok: a redirect there, a writing
/// command (`rm`, `mv`, `cp`, `tee`, `sed -i` ...) in a line that names them, or another
/// program (an interpreter, a script) given a path there other than saved tool results.
/// Reading them (`cat`, `jq`, `head`, a `python3` parse of tool results) does not ask.
fn command_writes_dot_dirs(command: &str) -> bool {
    if !DOT_DIRS.is_match(command) {
        return false;
    }
    let targets: Vec<&str> = REDIRECT
        .captures_iter(command)
        .map(|c| c.get(1).map_or("", |m| m.as_str()).trim_matches(['"', '\'']))
        .filter(|t| !matches!(t.to_ascii_lowercase().as_str(), "/dev/null" | "nul" | "$null" | "/dev/stdout" | "/dev/stderr"))
        .collect();
    if targets.iter().any(|t| DOT_DIRS.is_match(t)) {
        return true;
    }
    let mut cd_into = false;
    for seg in segments(command) {
        let prog = program(seg);
        let p = prog.as_str();
        if WRITE_COMMANDS.contains(&p)
            || (matches!(p, "sed" | "perl") && SED_IN_PLACE.is_match(seg))
            || (p == "find" && FIND_WRITES.is_match(seg))
        {
            return true;
        }
        if !DOT_DIRS.is_match(seg) {
            continue;
        }
        cd_into |= matches!(p, "cd" | "pushd" | "set-location" | "sl");
        if !READ_ONLY_COMMANDS.contains(&p) && !only_tool_results(seg) {
            return true;
        }
    }
    // a relative redirect after `cd ~/.claude`
    cd_into && !targets.is_empty()
}

pub const ALLOW_KINDS: [&str; 3] = ["read", "search", "think"];

/// Console MCP tools that only observe; they never ask, even in ask mode.
const CONSOLE_READ_TOOLS: [&str; 10] = ["get_projects_dir", "list_agents", "get_agent", "read_transcript", "list_pending_approvals", "wait_for_agent", "memory_recall", "memory_list", "knowledge_read", "library_doc"];

/// Console MCP tools that only touch the caller's own subtree and notes: delegating and
/// steering its own children never asks (each child asks for its own tools in ask mode).
const CONSOLE_OWN_TOOLS: [&str; 32] = [
    "delegate",
    // proposals change nothing until the user approves them
    "learn",
    "learning_writeup",
    "library_doc_propose",
    "message_child",
    "stop_child",
    "resume_child",
    "list_projects",
    "memory_read",
    // typed facts: the console checks scopes (user facts only from top-level agents and routine runs)
    "memory_remember",
    "memory_forget",
    "history_search",
    "history_read",
    "inspect_child",
    "redirect_child",
    "task_list",
    "task_create",
    "task_update",
    "routine_create",
    "routine_update",
    "routine_pause",
    "routine_resume",
    "routine_delete",
    "routine_list",
    "routine_run",
    "list_skills",
    "load_skill",
    "save_skill",
    "delete_skill",
    // pushes only the caller's own agent/* branch and opens a draft PR (closeout.rs)
    "open_draft_pr",
    // archives only the caller's own finished descendants (restorable)
    "archive_finished",
    // the caller's own standing doc (or a descendant's); its actions only run when the user clicks
    "standing_doc",
];

fn console_tool_allowed(r: &ToolRequest) -> bool {
    let Some(t) = r.name.strip_prefix("mcp__console__") else { return false };
    // memory_write on the caller's own notes (no node named)
    CONSOLE_READ_TOOLS.contains(&t) || CONSOLE_OWN_TOOLS.contains(&t) || (t == "memory_write" && r.input.get("node").is_none_or(|n| n.is_null()))
}

/// Every simple command in a compound line must match. Substitution and redirects never match.
pub fn command_allowed(command: &str) -> bool {
    let c = command.trim();
    if c.is_empty() || SUBST.is_match(c) {
        return false;
    }
    let parts: Vec<&str> = SPLIT.split(c).map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    !parts.is_empty() && parts.iter().all(|p| SAFE_COMMANDS.iter().any(|re| re.is_match(p)))
}

/// The card reason for a request that matches one of the agent's ask rules.
pub const ASK_RULE: &str = "matches an ask rule";

/// Per-agent "ask before" rules (with its ancestors' rules): requests that always get a
/// card, in auto mode too, while everything else follows the mode. A rule is one of
///
/// - `mcp__server__tool` with `*` and `?` wildcards: a glob on the tool name
///   (`mcp__*__create_*`, `mcp__slack__*`), case-insensitive;
/// - `tool:<glob>`: a glob on any tool's name (`tool:WebFetch`, `tool:Write`);
/// - anything else: a regular expression searched for in a shell command
///   (`\bgh\s+pr\s+(create|comment|review)`, `curl .*-X\s*POST`).
pub fn check_ask_rule(rule: &str) -> Result<(), String> {
    match rule_target(rule) {
        RuleTarget::Tool(g) if g.is_empty() => Err(format!("ask rule {rule:?}: empty tool pattern")),
        RuleTarget::Tool(_) => Ok(()),
        RuleTarget::Command(re) => Regex::new(re).map(|_| ()).map_err(|e| format!("ask rule {rule:?} is not a valid regular expression: {e}")),
    }
}

enum RuleTarget<'a> {
    Tool(&'a str),
    Command(&'a str),
}

fn rule_target(rule: &str) -> RuleTarget<'_> {
    let rule = rule.trim();
    if let Some(g) = rule.strip_prefix("tool:") {
        RuleTarget::Tool(g.trim())
    } else if rule.starts_with("mcp__") {
        RuleTarget::Tool(rule)
    } else {
        RuleTarget::Command(rule)
    }
}

/// `*` any run of characters, `?` one character, everything else literal; whole name.
fn glob_match(glob: &str, name: &str) -> bool {
    let mut re = String::from("(?i)^");
    for c in glob.chars() {
        match c {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            c => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    re.push('$');
    Regex::new(&re).is_ok_and(|r| r.is_match(name))
}

/// The first ask rule that `r` matches.
pub fn ask_rule_match<'a>(rules: &'a [String], r: &ToolRequest) -> Option<&'a str> {
    let command = request_text(r.input).command;
    rules.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).find(|rule| match rule_target(rule) {
        RuleTarget::Tool(g) => glob_match(g, r.name),
        RuleTarget::Command(re) => !command.is_empty() && Regex::new(re).is_ok_and(|re| re.is_match(&command)),
    })
}

pub fn decide(perm_mode: &str, allow_always: &[String], ask_rules: &[String], r: &ToolRequest) -> Decision {
    if let Some(reason) = hard_deny_reason(r) {
        return Decision::Ask(Some(reason));
    }
    // the agent's own "ask before" rules come before every allow rule and the mode
    if ask_rule_match(ask_rules, r).is_some() {
        return Decision::Ask(Some(ASK_RULE));
    }
    if allow_always.iter().any(|k| k == r.kind) {
        return Decision::Allow("always");
    }
    if console_tool_allowed(r) {
        return Decision::Allow("rule");
    }
    if ALLOW_KINDS.contains(&r.kind) {
        return Decision::Allow("rule");
    }
    if r.kind == "execute" && command_allowed(&request_text(r.input).command) {
        return Decision::Allow("rule");
    }
    if perm_mode == "auto" {
        return Decision::Allow("auto");
    }
    Decision::Ask(None)
}

/// Short human title for a tool request, used on tool rows and cards.
pub fn describe_tool(name: &str, input: &Value) -> String {
    let t = request_text(input);
    if !t.command.is_empty() {
        return if t.command.chars().count() > 120 {
            format!("{}...", t.command.chars().take(117).collect::<String>())
        } else {
            t.command
        };
    }
    if !t.paths.is_empty() {
        return t.paths.iter().map(|p| short_path(p)).collect::<Vec<_>>().join(", ");
    }
    for k in ["pattern", "query", "url", "description"] {
        if let Some(s) = input.get(k).and_then(|v| v.as_str()) {
            return s.to_string();
        }
    }
    if let Some(s) = input.get("prompt").and_then(|v| v.as_str()) {
        return s.chars().take(80).collect();
    }
    name.to_string()
}

pub fn short_path(p: &str) -> String {
    p.rsplit(['\\', '/']).find(|s| !s.is_empty()).unwrap_or(p).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn req<'a>(name: &'a str, kind: &'a str, input: &'a Value) -> ToolRequest<'a> {
        ToolRequest { name, kind, input }
    }

    #[test]
    fn kinds() {
        assert_eq!(tool_kind("Read", None), "read");
        assert_eq!(tool_kind("Grep", None), "search");
        assert_eq!(tool_kind("Edit", None), "edit");
        assert_eq!(tool_kind("Bash", None), "execute");
        assert_eq!(tool_kind("Task", None), "delegate");
        assert_eq!(tool_kind("mcp__foo__bar", None), "mcp");
        assert_eq!(tool_kind("Run tests", Some("execute")), "execute");
    }

    #[test]
    fn safe_commands() {
        assert!(command_allowed("git status"));
        assert!(command_allowed("git log --oneline -5"));
        assert!(command_allowed("ls -la && git diff"));
        assert!(command_allowed("cat SPEC.md | head -20"));
        assert!(!command_allowed("git status && bun test"));
        assert!(!command_allowed("ls; rm x"));
        assert!(!command_allowed("cat $(ls)"));
        assert!(!command_allowed("ls > out.txt"));
        assert!(!command_allowed("echo `whoami`"));
    }

    #[test]
    fn hard_deny() {
        let env = json!({"file_path": "C:/proj/.env"});
        assert_eq!(hard_deny_reason(&req("Read", "read", &env)), Some("touches an env file"));
        let envl = json!({"file_path": "/home/x/.env.local"});
        assert_eq!(hard_deny_reason(&req("Read", "read", &envl)), Some("touches an env file"));
        let ok = json!({"file_path": "src/environment.ts"});
        assert_eq!(hard_deny_reason(&req("Read", "read", &ok)), None);
        for (cmd, why) in [
            ("rm -rf node_modules", "recursive delete"),
            ("git push origin main", "git push"),
            ("gh pr merge 12", "merges a pull request"),
            ("pkill -f bun", "kills processes"),
            ("printenv", "prints the environment"),
            ("env", "prints the environment"),
            ("cat ~/.zshrc", "touches a shell config file"),
        ] {
            let v = json!({ "command": cmd });
            assert_eq!(hard_deny_reason(&req("Bash", "execute", &v)), Some(why), "{cmd}");
        }
        let v = json!({"command": "bun run env-check"});
        assert_eq!(hard_deny_reason(&req("Bash", "execute", &v)), None);
        let w = json!({"file_path": "C:/Users/x/.claude/settings.json"});
        assert_eq!(hard_deny_reason(&req("Write", "edit", &w)), Some("writes under ~/.grok, ~/.claude, ~/.gemini or ~/.omp"));
        let c = json!({"command": "cat ~/.claude/settings.json"});
        assert_eq!(hard_deny_reason(&req("Bash", "execute", &c)), None);
        let w = json!({"file_path": "C:/Users/x/.gemini/antigravity-cli/settings.json"});
        assert!(hard_deny_reason(&req("Write", "edit", &w)).is_some());
        // omp: its home folder and the console's omp agent folders (their approval policy)
        let w = json!({"path": "C:/Users/x/.omp/agent/config.yml", "content": "x"});
        assert_eq!(hard_deny_reason(&req("write", "edit", &w)), Some("writes under ~/.grok, ~/.claude, ~/.gemini or ~/.omp"));
        let w = json!({"path": "/srv/console/state/omp/agents/a3/policy.yml", "content": "x"});
        assert_eq!(hard_deny_reason(&req("write", "edit", &w)), Some("writes under ~/.grok, ~/.claude, ~/.gemini or ~/.omp"));
        let c = json!({"command": "echo 'tools: {}' > ~/.omp/agent/config.yml"});
        assert_eq!(hard_deny_reason(&req("bash", "execute", &c)), Some("writes under ~/.grok, ~/.claude, ~/.gemini or ~/.omp"));
        let c = json!({"command": "cat ~/.omp/agent/models.yml"});
        assert_eq!(hard_deny_reason(&req("bash", "execute", &c)), None);
        let w = json!({"path": "src/omp.rs", "content": "x"});
        assert_eq!(hard_deny_reason(&req("write", "edit", &w)), None);
    }

    #[test]
    fn dot_dir_reads_and_writes() {
        const W: Option<&str> = Some("writes under ~/.grok, ~/.claude, ~/.gemini or ~/.omp");
        let tr = "~/.claude/projects/C--Users-x-proj/tool-results/mcp-linear-1765.txt";
        // reads, including an interpreter parsing saved tool results (#14)
        for cmd in [
            format!("jq '.items[] | .id' {tr}"),
            format!("head -c 2000 {tr}"),
            format!(r#"python3 -c "import json; d=json.load(open('{tr}')); print(len(d['issues']))""#),
            format!("python3 - <<'EOF'\nimport json\nwith open(\"{tr}\") as f:\n    d = json.load(f)\nprint(d['total'] > 3)\nEOF"),
            "cat /c/Users/x/.claude/projects/p/tool-results/a.json | python3 -c 'import sys,json; print(json.load(sys.stdin))'".into(),
            "jq . ~/.claude/projects/*/tool-results/*.json 2>/dev/null | head -50".into(),
            "jq '.a | .b' ~/.claude/settings.json".into(),
            "cat ~/.claude/settings.json".into(),
            "ls -la ~/.grok && grep -r model ~/.grok/config.toml > /tmp/out.txt 2>&1".into(),
            "sed -n 1,20p ~/.claude/CLAUDE.md".into(),
            "find ~/.claude/projects -name '*.jsonl' -mtime -1".into(),
            r"Get-Content C:\Users\x\.claude\projects\p\tool-results\a.txt | Select-Object -First 5".into(),
        ] {
            assert_eq!(hard_deny_reason(&req("Bash", "execute", &json!({ "command": cmd }))), None, "{cmd}");
        }
        // writes
        for cmd in [
            "echo x > ~/.claude/settings.json",
            r#"echo x >> "$HOME/.grok/config.toml""#,
            "cat a.json | tee ~/.claude/settings.json",
            "rm ~/.claude/projects/p/tool-results/a.txt",
            "mv ~/.claude/a ~/.claude/b",
            "cp ~/.claude/settings.json /tmp/s.json",
            "sed -i 's/a/b/' ~/.claude/settings.json",
            "find ~/.claude -name '*.tmp' -delete",
            "ls ~/.claude/projects | xargs rm",
            "cd ~/.claude && echo x > settings.json",
            r#"python3 -c "open('/home/x/.claude/settings.json','w').write('{}')""#,
            "node patch.js ~/.claude/settings.json",
            r#"python3 -c "print(open('/home/x/.claude/projects/p/tool-results/../../../settings.json').read())""#,
            r"Set-Content C:\Users\x\.claude\settings.json '{}'",
        ] {
            assert_eq!(hard_deny_reason(&req("Bash", "execute", &json!({ "command": cmd }))), W, "{cmd}");
        }
        // file edits there still ask, tool results included
        let w = json!({ "file_path": tr });
        assert_eq!(hard_deny_reason(&req("Write", "edit", &w)), W);
    }

    #[test]
    fn decisions() {
        let push = json!({"command": "git push"});
        assert_eq!(decide("auto", &[], &[], &req("Bash", "execute", &push)), Decision::Ask(Some("git push")));
        assert_eq!(decide("ask", &[], &[], &req("Bash", "execute", &push)), Decision::Ask(Some("git push")));
        let read = json!({"file_path": "a.ts"});
        assert_eq!(decide("ask", &[], &[], &req("Read", "read", &read)), Decision::Allow("rule"));
        let status = json!({"command": "git status"});
        assert_eq!(decide("ask", &[], &[], &req("Bash", "execute", &status)), Decision::Allow("rule"));
        let test = json!({"command": "bun test"});
        assert_eq!(decide("auto", &[], &[], &req("Bash", "execute", &test)), Decision::Allow("auto"));
        assert_eq!(decide("ask", &[], &[], &req("Bash", "execute", &test)), Decision::Ask(None));
        let none = json!({});
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__list_agents", "mcp", &none)), Decision::Allow("rule"));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__spawn_agent", "mcp", &none)), Decision::Ask(None));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__delegate", "mcp", &json!({"brief": "x"}))), Decision::Allow("rule"));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__message_child", "mcp", &none)), Decision::Allow("rule"));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__redirect_child", "mcp", &none)), Decision::Allow("rule"));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__task_update", "mcp", &none)), Decision::Allow("rule"));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__standing_doc", "mcp", &json!({"op": "upsert_link"}))), Decision::Allow("rule"));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__memory_write", "mcp", &json!({"text": "x"}))), Decision::Allow("rule"));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__memory_recall", "mcp", &json!({"query": "x"}))), Decision::Allow("rule"));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__memory_remember", "mcp", &json!({"text": "x", "type": "note"}))), Decision::Allow("rule"));
        assert_eq!(decide("ask", &[], &[], &req("mcp__console__memory_write", "mcp", &json!({"node": "a2", "text": "x"}))), Decision::Ask(None));
        let edit = json!({"file_path": "a.ts"});
        assert_eq!(decide("ask", &["edit".to_string()], &[], &req("Edit", "edit", &edit)), Decision::Allow("always"));
    }

    #[test]
    fn ask_rules() {
        let rules: Vec<String> = ["mcp__*__create_*", r"\bgh\s+pr\s+(create|comment|review)", "tool:WebFetch", ""].iter().map(|s| s.to_string()).collect();
        let none = json!({});
        let pr = json!({"command": "git status && gh pr comment 12 --body hi"});
        let test = json!({"command": "bun test"});
        // ask rules ask in auto mode, with their own reason
        assert_eq!(decide("auto", &[], &rules, &req("mcp__linear__create_issue", "mcp", &none)), Decision::Ask(Some(ASK_RULE)));
        assert_eq!(decide("auto", &[], &rules, &req("MCP__Linear__Create_Issue", "mcp", &none)), Decision::Ask(Some(ASK_RULE)), "case-insensitive");
        assert_eq!(decide("auto", &[], &rules, &req("Bash", "execute", &pr)), Decision::Ask(Some(ASK_RULE)));
        assert_eq!(decide("auto", &[], &rules, &req("WebFetch", "fetch", &json!({"url": "https://x"}))), Decision::Ask(Some(ASK_RULE)));
        // everything else follows the mode: auto-allowed
        assert_eq!(decide("auto", &[], &rules, &req("mcp__linear__list_issues", "mcp", &none)), Decision::Allow("auto"));
        assert_eq!(decide("auto", &[], &rules, &req("Bash", "execute", &test)), Decision::Allow("auto"));
        // before "always" and the allow rules; hard-deny keeps its own reason
        let always = vec!["execute".to_string(), "mcp".to_string()];
        assert_eq!(decide("auto", &always, &rules, &req("Bash", "execute", &pr)), Decision::Ask(Some(ASK_RULE)));
        let status = vec![r"^git\s+status".to_string()];
        assert_eq!(decide("auto", &[], &status, &req("Bash", "execute", &json!({"command": "git status"}))), Decision::Ask(Some(ASK_RULE)));
        assert_eq!(decide("auto", &[], &rules, &req("Bash", "execute", &json!({"command": "git push"}))), Decision::Ask(Some("git push")));
        assert_eq!(ask_rule_match(&rules, &req("Bash", "execute", &pr)), Some(r"\bgh\s+pr\s+(create|comment|review)"));
        // validation
        assert!(check_ask_rule("mcp__slack__*").is_ok());
        assert!(check_ask_rule(r"curl .*-X\s*POST").is_ok());
        assert!(check_ask_rule("gh pr (create").is_err());
        assert!(check_ask_rule("tool:").is_err());
    }

    #[test]
    fn titles() {
        assert_eq!(describe_tool("Read", &json!({"file_path": "C:\\a\\b\\c.ts"})), "c.ts");
        assert_eq!(describe_tool("Bash", &json!({"command": "git status"})), "git status");
        assert_eq!(describe_tool("Glob", &json!({"pattern": "**/*.rs"})), "**/*.rs");
        assert_eq!(describe_tool("Other", &json!({})), "Other");
    }

    #[test]
    fn kill_heuristic_command_position() {
        const K: Option<&str> = Some("kills processes");
        let reason = |cmd: &str| hard_deny_reason(&req("Bash", "execute", &json!({ "command": cmd })));
        // Codex Main's cards cx-24, cx-26, cx-49, cx-50: PowerShell here-strings writing source
        // whose text has kill:bool, kills=0 and the like
        for (id, cmd) in [
            ("cx-24", include_str!("../tests/fixtures/approvals/cx-24.txt")),
            ("cx-26", include_str!("../tests/fixtures/approvals/cx-26.txt")),
            ("cx-49", include_str!("../tests/fixtures/approvals/cx-49.txt")),
            ("cx-50", include_str!("../tests/fixtures/approvals/cx-50.txt")),
        ] {
            assert_eq!(reason(cmd), None, "{id}");
        }
        for cmd in [
            "echo 'kill the bug'",
            "rg kill src",
            "git log --grep=kill",
            "python -c \"print('kills=0', 'kill:bool')\"",
            "cat <<'EOF' > notes.md\nkill -9 1\ntaskkill /F /IM bun.exe\nEOF",
            "python - <<'PY'\nimport os\nkill = 1\nPY",
            "@'\nStop-Process -Id 5\n'@ | Set-Content notes.txt",
            "./skill.sh",
        ] {
            assert_eq!(reason(cmd), None, "{cmd}");
        }
        for cmd in [
            "taskkill /F /PID 123",
            "Stop-Process -Id 5",
            "kill -9 42",
            "Get-Process bun | Stop-Process",
            "pkill -f bun",
            "killall node",
            "sudo kill 12",
            "wmic process where \"name='bun.exe'\" delete",
            "taskkill.exe /IM bun.exe",
            "Start-Sleep 1; taskkill /PID 9",
            "Get-Process | Where-Object { $_.Name -eq 'bun' } | Stop-Process -Force",
            "powershell -Command \"Stop-Process -Id 5\"",
            "cmd /c taskkill /F /PID 77",
            "bash -c 'kill -9 42'",
            "bash <<EOF\nkill -9 42\nEOF",
            "\"C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" -Command \"Get-Process bun | Stop-Process\"",
        ] {
            assert_eq!(reason(cmd), K, "{cmd}");
        }
    }

    #[test]
    fn other_heuristics_ignore_here_string_bodies() {
        let reason = |cmd: &str| hard_deny_reason(&req("Bash", "execute", &json!({ "command": cmd })));
        assert_eq!(reason("@'\nrm -rf / is dangerous\ngit push\nprintenv\n'@ | Set-Content docs/notes.md"), None);
        assert_eq!(reason("cat <<'EOF' > README.md\nrm -rf build\ngit push origin main\ngh pr merge 3\nEOF"), None);
        // still caught when they are commands
        assert_eq!(reason("@'\nsome text\n'@ | Set-Content a.txt; rm -rf build"), Some("recursive delete"));
        assert_eq!(reason("bash <<EOF\ngit push\nEOF"), Some("git push"));
        assert_eq!(reason("Remove-Item -Recurse -Force node_modules"), Some("recursive delete"));
    }
}
