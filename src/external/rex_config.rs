//! The Ctrl+q "back to the board" binding in Rex's `init.lua`.
//!
//! Under tmux, bork binds Ctrl+q itself (`bind-key -n C-q`). Rex reads key
//! bindings only from its own config file, so `bork install` writes a
//! `bork_board` action there instead, inside a marked block that `bork
//! uninstall` removes again. A `bork_board` the user wrote by hand outside
//! the block is left alone.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const BEGIN: &str = "-- >>> bork (managed by `bork install`, edits are overwritten) >>>";
const END: &str = "-- <<< bork <<<";

/// Ctrl+q in an agent session switches back to the board session that bork
/// records in `rex-board-session`; on the board it passes Ctrl+q through so
/// bork can close its modals.
const BINDING: &str = r#"local bork_board_file = (os.getenv("XDG_CONFIG_HOME") or (os.getenv("HOME") .. "/.config")) .. "/bork/rex-board-session"

rex.action{
  name  = "bork_board",
  title = "Back to bork Board",
  run   = function(ctx, args)
    local f = io.open(bork_board_file, "r")
    local board = f and f:read("*l")
    if f then f:close() end
    if board and board ~= "" and ctx.session_id and ctx.session_id ~= board then
      rex.client.queue("session.select", { session_id = board })
      return
    end
    -- On the board, pass Ctrl+q (0x11) through to bork.
    if ctx.block_id then
      rex.block.call("com.superlogical.terminal", "write", { block_id = ctx.block_id, data = "\17" })
    end
  end,
}

rex.bind("ctrl+q", "bork_board")

local function bork_exe()
  for _, path in ipairs({ "/opt/homebrew/bin/bork", "/usr/local/bin/bork" }) do
    local f = io.open(path, "r")
    if f then f:close(); return path end
  end
  return "bork"
end

local function bork_projects(bork)
  local listed = rex.exec({ bork, "project", "list" })
  local projects = {}
  if listed and listed.ok then
    for name, path in listed.stdout:gmatch("(%S+) %((.-)%)") do
      table.insert(projects, { name = name, path = path })
    end
  end
  return projects
end

rex.action{
  name  = "bork_new_card",
  title = "New bork Card…",
  run   = function(ctx, args)
    local bork = bork_exe()
    local items = {}
    for _, project in ipairs(bork_projects(bork)) do
      table.insert(items, { id = project.path, title = project.name, subtitle = project.path })
    end
    if #items == 0 then return end
    local root = rex.ui.pick{ title = "Project", items = items }
    if not root then return end
    local title = rex.ui.input{ title = "New card" }
    if not title or title == "" then return end
    rex.exec({ bork, "issue", "create", title }, { cwd = root })
  end,
}

local function bork_columns()
  return {
    { key = "todo", title = "To Do" },
    { key = "in-progress", title = "In Progress" },
    { key = "code-review", title = "Code Review" },
    { key = "done", title = "Done" },
  }
end

-- The card whose agent session `session_id` is. Sessions are named after the
-- card id, with the project name in front under older versions.
local function bork_card_of(bork, session_id)
  local label
  for _, s in ipairs(rex.call("session.list").sessions or {}) do
    if s.session_id == session_id then label = s.label end
  end
  if not label then return nil end
  for _, project in ipairs(bork_projects(bork)) do
    local listed = rex.exec({ bork, "issue", "list", "--json" }, { cwd = project.path })
    if listed and listed.ok then
      for _, issue in ipairs(rex.json.decode(listed.stdout) or {}) do
        local id = issue.id:lower()
        if label == id or label == project.name:lower() .. "-" .. id then
          return issue, project
        end
      end
    end
  end
  return nil
end

rex.action{
  name  = "bork_card",
  title = "bork Card Actions…",
  run   = function(ctx, args)
    local bork = bork_exe()
    local card, project = bork_card_of(bork, ctx.session_id)
    if not card then return end
    local here = card.column:lower():gsub("[^a-z]", "")
    local items = {}
    for _, link in ipairs(card.github_pr_links or {}) do
      table.insert(items, { id = "pr:" .. link.number, title = "Open PR #" .. link.number, icon = "link" })
    end
    for _, column in ipairs(bork_columns()) do
      if column.key:gsub("[^a-z]", "") ~= here then
        table.insert(items, { id = "move:" .. column.key, title = "Move to " .. column.title })
      end
    end
    local choice = rex.ui.pick{ title = card.id .. " " .. card.title, items = items }
    if not choice then return end
    local kind, value = choice:match("^(%a+):(.+)$")
    if kind == "move" then
      rex.exec({ bork, "issue", "move", card.id, "--to", value }, { cwd = project.path })
    elseif kind == "pr" then
      local url = rex.exec({ "gh", "pr", "view", value, "--json", "url", "-q", ".url" }, { cwd = project.path .. "/main" })
      if url and url.ok then
        rex.client.queue("client.url.open", { url = (url.stdout:gsub("%s+$", "")) })
      end
    end
  end,
}"#;

/// Rex's config file: `REX_CONFIG`, else `rex/init.lua` in the config dir.
fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("REX_CONFIG") {
        return PathBuf::from(path);
    }
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into())).join(".config")
        });
    config_dir.join("rex").join("init.lua")
}

/// Write the binding block when Rex is installed. Skips without Rex.
pub fn install_board_binding() -> anyhow::Result<()> {
    if !crate::agent_config::command_exists("rex") {
        return Ok(());
    }
    let path = config_path();
    let existing = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let Some(updated) = with_block(&existing) else {
        println!(
            "  Rex Ctrl+q binding: {} already defines bork_board (skipped)",
            path.display()
        );
        return Ok(());
    };
    if updated == existing {
        println!("  Rex Ctrl+q binding already installed (skipped)");
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, updated)?;
    reload();
    println!("  Rex Ctrl+q binding installed in {}", path.display());
    Ok(())
}

/// Remove the binding block, if bork wrote one.
pub fn uninstall_board_binding() -> anyhow::Result<()> {
    let path = config_path();
    let Ok(existing) = fs::read_to_string(&path) else {
        return Ok(());
    };
    let updated = without_block(&existing);
    if updated != existing {
        fs::write(&path, updated)?;
        reload();
        println!("  Rex Ctrl+q binding removed from {}", path.display());
    }
    Ok(())
}

/// Have a running Rex server pick up the change. Best effort: without a
/// server, Rex reads the file when it starts.
fn reload() {
    let _ = Command::new("rex")
        .args(["--autostart=false", "config", "reload"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// `config` with bork's block in it (replacing an older one), or `None`
/// when a hand-written `bork_board` outside the block would clash with it.
fn with_block(config: &str) -> Option<String> {
    let rest = without_block(config);
    if rest.contains("\"bork_board\"") {
        return None;
    }
    let mut updated = rest.trim_end().to_string();
    if !updated.is_empty() {
        updated.push_str("\n\n");
    }
    updated.push_str(&format!("{BEGIN}\n{BINDING}\n{END}\n"));
    Some(updated)
}

/// `config` without bork's block and the blank line that separated it.
fn without_block(config: &str) -> String {
    let (Some(start), Some(end)) = (config.find(BEGIN), config.find(END)) else {
        return config.to_string();
    };
    if end < start {
        return config.to_string();
    }
    let before = config[..start].trim_end();
    let after = config[end + END.len()..].trim_start_matches('\n');
    match (before.is_empty(), after.is_empty()) {
        (true, _) => after.to_string(),
        (false, true) => format!("{before}\n"),
        (false, false) => format!("{before}\n\n{after}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_block_to_empty_config() {
        let updated = with_block("").unwrap();
        assert!(updated.starts_with(BEGIN));
        assert!(updated.ends_with(&format!("{END}\n")));
        assert!(updated.contains("rex.bind(\"ctrl+q\", \"bork_board\")"));
    }

    #[test]
    fn appends_after_user_config_and_is_idempotent() {
        let user = "rex.bind(\"ctrl+t\", \"tab.new\")\n";
        let once = with_block(user).unwrap();
        assert!(once.starts_with(user));
        assert_eq!(with_block(&once).unwrap(), once);
    }

    #[test]
    fn replaces_an_older_block_in_place_of_appending() {
        let old = format!("a = 1\n\n{BEGIN}\nold\n{END}\nb = 2\n");
        let updated = with_block(&old).unwrap();
        assert!(!updated.contains("\nold\n"));
        assert_eq!(updated.matches(BEGIN).count(), 1);
        assert!(updated.starts_with("a = 1\n\nb = 2\n\n"));
    }

    #[test]
    fn readme_shows_the_installed_binding() {
        assert!(include_str!("../../README.md").contains(BINDING));
    }

    #[test]
    fn leaves_a_hand_written_binding_alone() {
        assert_eq!(with_block(&format!("{BINDING}\n")), None);
    }

    #[test]
    fn uninstall_restores_the_user_config() {
        let user = "rex.bind(\"ctrl+t\", \"tab.new\")\n";
        assert_eq!(without_block(&with_block(user).unwrap()), user);
        assert_eq!(without_block(&with_block("").unwrap()), "");
        assert_eq!(without_block(user), user);
    }
}
