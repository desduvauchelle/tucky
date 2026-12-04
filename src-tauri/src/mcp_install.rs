//! One-click MCP registration for coding agents ("Install" buttons in
//! Settings → Coding Agents).
//!
//! We deliberately drive each agent's own CLI (`claude mcp add`,
//! `codex mcp add`) instead of editing `~/.claude.json` / `~/.codex/config.toml`
//! by hand — the CLIs own those files and handle merging/locking. The only
//! tricky part is *finding* the CLI: a GUI app doesn't inherit the user's
//! terminal PATH, so we ask a login shell first and then probe the usual
//! install locations.

use std::path::PathBuf;
use tracing::{error, info, warn};

/// Supported one-click targets. Codex's server name uses an underscore so the
/// generated TOML table needs no quoting (matches the copy-paste snippet).
pub fn agent_spec(agent: &str) -> Option<(&'static str, &'static str)> {
    match agent {
        "claude-code" => Some(("claude", "tucky")),
        "codex" => Some(("codex", "tucky")),
        // Not CLI-driven: we edit Claude Desktop's JSON config directly. The
        // first element is unused for this agent.
        "claude-desktop" => Some(("", "tucky")),
        _ => None,
    }
}

/// `claude mcp add --scope user tucky -- <exe> --mcp` (user scope so it
/// applies in every project) / `codex mcp add tucky -- <exe> --mcp`.
pub fn add_args(agent: &str, server_name: &str, exe: &str) -> Vec<String> {
    let mut args: Vec<String> = vec!["mcp".into(), "add".into()];
    if agent == "claude-code" {
        args.extend(["--scope".into(), "user".into()]);
    }
    args.extend([
        server_name.to_string(),
        "--".into(),
        exe.to_string(),
        "--mcp".into(),
    ]);
    args
}

pub fn remove_args(agent: &str, server_name: &str) -> Vec<String> {
    let mut args: Vec<String> = vec!["mcp".into(), "remove".into()];
    if agent == "claude-code" {
        args.extend(["--scope".into(), "user".into()]);
    }
    args.push(server_name.to_string());
    args
}

/// Fallback locations probed when the login shell doesn't know the CLI
/// (e.g. an alias-only install, or PATH set in .zshrc which non-interactive
/// shells skip).
pub fn cli_candidates(home: &std::path::Path, cli: &str) -> Vec<PathBuf> {
    let mut candidates = vec![
        home.join(".claude/local").join(cli),
        home.join(".local/bin").join(cli),
        home.join(".bun/bin").join(cli),
        home.join(".codex/bin").join(cli),
        PathBuf::from("/opt/homebrew/bin").join(cli),
        PathBuf::from("/usr/local/bin").join(cli),
    ];
    // Node version managers bury binaries one directory per version.
    if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
        for entry in entries.flatten() {
            candidates.push(entry.path().join("bin").join(cli));
        }
    }
    candidates
}

#[cfg(target_os = "macos")]
async fn run(cmd: &std::path::Path, args: &[String]) -> Result<(bool, String), String> {
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        tokio::process::Command::new(cmd).args(args).output(),
    )
    .await
    .map_err(|_| format!("{} timed out", cmd.display()))?
    .map_err(|e| format!("{} failed to launch: {e}", cmd.display()))?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.success(), combined))
}

/// Find the agent CLI: login shell first (`/bin/zsh -lc "command -v …"`),
/// then the known install locations.
#[cfg(target_os = "macos")]
async fn resolve_cli(cli: &str) -> Option<PathBuf> {
    if let Ok((true, out)) = run(
        std::path::Path::new("/bin/zsh"),
        &["-lc".into(), format!("command -v {cli}")],
    )
    .await
    {
        let path = out.trim().lines().last().unwrap_or("").trim().to_string();
        if !path.is_empty() && std::path::Path::new(&path).is_file() {
            return Some(PathBuf::from(path));
        }
    }
    let home = dirs::home_dir()?;
    cli_candidates(&home, cli).into_iter().find(|p| p.is_file())
}

const CLAUDE_DESKTOP_DONE: &str =
    "Connected to Claude Desktop. Quit and reopen Claude to start using Tucky.";
const CLAUDE_DESKTOP_MISSING: &str = "Claude Desktop doesn't seem to be installed on this Mac. \
Get it from claude.ai/download, then click Install again.";
const CLAUDE_DESKTOP_BAD_JSON: &str = "Couldn't update Claude Desktop's settings file because it isn't valid JSON. \
See Settings → Diagnostics → logs for details.";
const CLAUDE_DESKTOP_IO: &str =
    "Couldn't update Claude Desktop's settings. See Settings → Diagnostics → logs for details.";

/// Add/replace `mcpServers.tucky` in Claude Desktop's config under `dir`
/// (`~/Library/Application Support/Claude`). Pure of any home lookup so tests
/// can point it at a temp dir. Never overwrites a file it can't parse.
/// Note: serde_json's `preserve_order` feature is not enabled, so rewriting
/// sorts object keys alphabetically; contents are otherwise preserved.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn install_claude_desktop_in(dir: &std::path::Path, exe: &str) -> Result<String, String> {
    use serde_json::{json, Map, Value};

    if !dir.is_dir() {
        warn!(target: "mcp", dir = %dir.display(), "Claude Desktop support dir not found");
        return Err(CLAUDE_DESKTOP_MISSING.to_string());
    }
    let path = dir.join("claude_desktop_config.json");
    let io_err = |what: &str, e: std::io::Error| {
        error!(target: "mcp", path = %path.display(), %e, "Claude Desktop config {what} failed");
        CLAUDE_DESKTOP_IO.to_string()
    };
    let bad_json = |why: &str| {
        error!(target: "mcp", path = %path.display(), "Claude Desktop config not usable: {why}");
        CLAUDE_DESKTOP_BAD_JSON.to_string()
    };

    let existed = path.is_file();
    let mut root: Value = if existed {
        let raw = std::fs::read_to_string(&path).map_err(|e| io_err("read", e))?;
        if raw.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&raw).map_err(|e| bad_json(&format!("parse error: {e}")))?
        }
    } else {
        json!({})
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| bad_json("root is not an object"))?;
    let servers = obj
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| bad_json("mcpServers is not an object"))?;
    let replaced = servers
        .insert("tucky".into(), json!({ "command": exe, "args": ["--mcp"] }))
        .is_some();

    if existed {
        let backup = dir.join("claude_desktop_config.json.tucky-backup");
        std::fs::copy(&path, &backup).map_err(|e| io_err("backup", e))?;
    }
    let mut text = serde_json::to_string_pretty(&root).map_err(|e| {
        error!(target: "mcp", %e, "Claude Desktop config serialize failed");
        CLAUDE_DESKTOP_IO.to_string()
    })?;
    text.push('\n');
    let tmp = dir.join("claude_desktop_config.json.tucky-tmp");
    std::fs::write(&tmp, text).map_err(|e| io_err("write temp", e))?;
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_err("rename", e));
    }
    info!(target: "mcp", path = %path.display(), replaced, "Claude Desktop config updated");
    Ok(CLAUDE_DESKTOP_DONE.to_string())
}

fn cli_missing_message(agent: &str) -> String {
    match agent {
        "claude-code" => "Claude Code isn't installed on this Mac, so there's no \"claude\" command to run. \
Install Claude Code from claude.com/claude-code — or, if you use the Claude desktop app, \
click Install on the Claude Desktop row instead."
            .to_string(),
        _ => "Codex CLI isn't installed on this Mac, so there's no \"codex\" command to run. \
Install it first, then click Install again."
            .to_string(),
    }
}

#[cfg(target_os = "macos")]
pub async fn install(agent: &str) -> Result<String, String> {
    let (cli_name, server_name) =
        agent_spec(agent).ok_or_else(|| format!("unknown agent: {agent}"))?;
    let exe = std::env::current_exe()
        .map_err(|e| {
            warn!(target: "mcp", %e, "current_exe lookup failed");
            "Couldn't resolve the app's install path.".to_string()
        })?
        .to_string_lossy()
        .into_owned();
    if agent == "claude-desktop" {
        let dir = dirs::home_dir()
            .map(|h| h.join("Library/Application Support/Claude"))
            .ok_or_else(|| {
                warn!(target: "mcp", "home dir lookup failed for Claude Desktop install");
                CLAUDE_DESKTOP_IO.to_string()
            })?;
        return install_claude_desktop_in(&dir, &exe);
    }
    let cli = resolve_cli(cli_name).await.ok_or_else(|| {
        warn!(target: "mcp", agent, cli = cli_name, "agent CLI not found for one-click install");
        cli_missing_message(agent)
    })?;
    info!(target: "mcp", agent, cli = %cli.display(), "one-click MCP install starting");

    let (ok, output) = run(&cli, &add_args(agent, server_name, &exe)).await?;
    if ok {
        info!(target: "mcp", agent, "one-click MCP install succeeded");
        return Ok(done_message(agent));
    }
    // Typical failure when the server is registered from an earlier install
    // path: remove ours and re-add so the entry points at the current binary.
    if output.contains("already exists") {
        info!(target: "mcp", agent, "server already registered; refreshing entry");
        let _ = run(&cli, &remove_args(agent, server_name)).await;
        let (ok, output) = run(&cli, &add_args(agent, server_name, &exe)).await?;
        if ok {
            info!(target: "mcp", agent, "one-click MCP refresh succeeded");
            return Ok(done_message(agent));
        }
        warn!(target: "mcp", agent, output = %output.trim(), "one-click MCP refresh failed");
        return Err(install_failed(cli_name));
    }
    warn!(target: "mcp", agent, output = %output.trim(), "one-click MCP install failed");
    Err(install_failed(cli_name))
}

fn done_message(agent: &str) -> String {
    match agent {
        "claude-desktop" => CLAUDE_DESKTOP_DONE,
        "claude-code" => {
            "Connected to Claude Code. New Claude Code sessions will have the tucky tools."
        }
        _ => "Connected to Codex. New Codex sessions will have the tucky tools.",
    }
    .to_string()
}

fn install_failed(cli_name: &str) -> String {
    format!(
        "The {cli_name} command didn't accept the registration. \
         See Settings → Diagnostics → logs for details, or use the copy button instead."
    )
}

#[cfg(not(target_os = "macos"))]
pub async fn install(_agent: &str) -> Result<String, String> {
    Err("One-click install isn't supported on this platform yet — use the copy button.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_add_args_use_user_scope_and_arg_separator() {
        let args = add_args("claude-code", "tucky", "/Applications/Tucky.app/x");
        assert_eq!(
            args,
            vec![
                "mcp",
                "add",
                "--scope",
                "user",
                "tucky",
                "--",
                "/Applications/Tucky.app/x",
                "--mcp"
            ]
        );
    }

    #[test]
    fn codex_add_args_have_no_scope_and_underscore_name() {
        let (cli, name) = agent_spec("codex").unwrap();
        assert_eq!(cli, "codex");
        let args = add_args("codex", name, "/x");
        assert_eq!(args, vec!["mcp", "add", "tucky", "--", "/x", "--mcp"]);
    }

    #[test]
    fn remove_args_mirror_scope() {
        assert_eq!(
            remove_args("claude-code", "tucky"),
            vec!["mcp", "remove", "--scope", "user", "tucky"]
        );
        assert_eq!(
            remove_args("codex", "tucky"),
            vec!["mcp", "remove", "tucky"]
        );
    }

    #[test]
    fn candidates_cover_claude_local_install() {
        let home = std::path::Path::new("/Users/test");
        let candidates = cli_candidates(home, "claude");
        assert!(candidates.contains(&PathBuf::from("/Users/test/.claude/local/claude")));
        assert!(candidates.contains(&PathBuf::from("/opt/homebrew/bin/claude")));
    }

    #[test]
    fn unknown_agent_is_rejected() {
        assert!(agent_spec("cursor").is_none());
    }

    fn tmp_dir(name: &str) -> tempfile::TempDir {
        tempfile::Builder::new().prefix(name).tempdir().unwrap()
    }

    const EXE: &str = "/Applications/Tucky.app/Contents/MacOS/Tucky";

    fn read_json(p: &std::path::Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn claude_desktop_missing_dir_is_not_installed_error() {
        let t = tmp_dir("tucky-cd");
        let err = install_claude_desktop_in(&t.path().join("nope"), EXE).unwrap_err();
        assert!(err.starts_with("Claude Desktop doesn't seem to be installed"));
    }

    #[test]
    fn claude_desktop_creates_file_when_absent() {
        let t = tmp_dir("tucky-cd");
        let msg = install_claude_desktop_in(t.path(), EXE).unwrap();
        assert!(msg.starts_with("Connected to Claude Desktop."));
        let v = read_json(&t.path().join("claude_desktop_config.json"));
        assert_eq!(v["mcpServers"]["tucky"]["command"], EXE);
        assert_eq!(v["mcpServers"]["tucky"]["args"], serde_json::json!(["--mcp"]));
        assert!(!t.path().join("claude_desktop_config.json.tucky-backup").exists());
    }

    #[test]
    fn claude_desktop_preserves_other_keys_and_backs_up() {
        let t = tmp_dir("tucky-cd");
        let p = t.path().join("claude_desktop_config.json");
        let original = r#"{"theme":"dark","mcpServers":{"other":{"command":"x"}}}"#;
        std::fs::write(&p, original).unwrap();
        install_claude_desktop_in(t.path(), EXE).unwrap();
        let v = read_json(&p);
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["mcpServers"]["tucky"]["command"], EXE);
        let backup = std::fs::read_to_string(t.path().join("claude_desktop_config.json.tucky-backup")).unwrap();
        assert_eq!(backup, original);
    }

    #[test]
    fn claude_desktop_replaces_existing_tucky_entry() {
        let t = tmp_dir("tucky-cd");
        let p = t.path().join("claude_desktop_config.json");
        std::fs::write(&p, r#"{"mcpServers":{"tucky":{"command":"/old","args":["x"]}}}"#).unwrap();
        install_claude_desktop_in(t.path(), EXE).unwrap();
        let v = read_json(&p);
        assert_eq!(v["mcpServers"]["tucky"]["command"], EXE);
        assert_eq!(v["mcpServers"]["tucky"]["args"], serde_json::json!(["--mcp"]));
    }

    #[test]
    fn claude_desktop_invalid_json_is_left_untouched() {
        for bad in ["{ not json", "[1,2]", r#"{"mcpServers":[]}"#] {
            let t = tmp_dir("tucky-cd");
            let p = t.path().join("claude_desktop_config.json");
            std::fs::write(&p, bad).unwrap();
            let err = install_claude_desktop_in(t.path(), EXE).unwrap_err();
            assert!(err.contains("isn't valid JSON"));
            assert_eq!(std::fs::read_to_string(&p).unwrap(), bad);
            assert!(!t.path().join("claude_desktop_config.json.tucky-backup").exists());
        }
    }

    #[test]
    fn cli_missing_messages_are_specific() {
        assert!(cli_missing_message("claude-code").contains("Claude Desktop row"));
        assert!(cli_missing_message("codex").starts_with("Codex CLI isn't installed"));
    }
}
