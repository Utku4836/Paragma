//! The setup guide for an agent without a terminal. Each topic stands alone.

pub(super) fn topic(name: &str) -> Option<&'static str> {
    Some(match name {
        "guide" => OVERVIEW,
        "hooks" | "hook" => HOOKS,
        "mcp" => MCP,
        "autonomy" => AUTONOMY,
        "sync" => SYNC,
        "import" => IMPORT,
        _ => return None,
    })
}

pub(super) const OVERVIEW: &str = "Paragma setup · pg setup guide

1. Ask which agent and where it should read Paragma's instructions.
   Use an ID below. Choose one scope, starting in the user's project folder.
   pg setup codex --dir .          this folder
   pg setup claude --global        every conversation
   pg setup all --global           every agent found

2. Ask which extras the user wants. Read a topic before making changes.
   Help only           Example after approval
   pg setup hooks      pg setup codex --dir . --hooks
   pg setup mcp        pg setup claude-desktop --mcp
   pg setup autonomy   pg setup --autonomy status
   pg setup sync       pg sync
   pg setup import     pg setup --import notes.md  (sends text to the model)
   Ask whether local maintenance may count facts in explicitly chosen
   Claude/Codex exports for this project. Off by default, no model:
   pg setup --local-facts on    (or off; pg skill maintenance)
   Basic setup needs no API key or sync. Keep keys out of chat.

3. Check the result and start a new conversation to load the instructions.
   pg setup --list     inspect global instructions, hooks and MCP
   pg setup --help     all flags
   In a linked project, run pg doctor. To link a folder first, run pg open
   with the user's project name, for example pg open shop.
   To refresh previous installations, use pg setup --update.

Apps and instruction files on this computer";

const HOOKS: &str = "Hooks · Claude Code (claude) and Codex (codex)
Ask which agent and whether hooks should run here or in every conversation.
--hooks installs the instructions too. --no-hooks leaves the instructions in place.

  pg setup codex --dir . --hooks
  pg setup codex --dir . --no-hooks
  pg setup claude --global --hooks
  pg setup claude --global --no-hooks

Either agent supports both scopes. In Codex, ask the user to review and trust
the new hooks in /hooks. A hook file does not prove that the client ran it.
Start a new conversation in the linked folder and check the project brief.
Later hook events stay silent. For local timing use pg doctor --hooks.
Handoffs are only saved on explicit request.";

const MCP: &str = "MCP · pg tools and the project brief
Ask which app should start pg in every conversation. MCP is global.
Use claude, claude-desktop, codex, antigravity, cursor or all (apps found).

  pg setup claude-desktop --mcp
  pg setup codex --mcp
  pg setup all --mcp
  pg setup --list
  pg setup codex --no-mcp

Run hook setup separately. Restart the app and check for pg_open in its tools.";

const AUTONOMY: &str = "Autonomous mode · optional
Check the current settings first. Ask which provider (gemini or openrouter)
and which sources (writes or code) the model may receive. Raw conversations
and User notes are not model sources for Decision. Have the user enter
the key in the local setup screen or on stdin. The key check uses neutral
input and does not turn autonomy on. Never ask for a key in chat.

  pg setup --autonomy status
  pg setup --provider gemini
  pg setup --model auto                      refresh; a specific ID pins it
  pg setup --autonomy-key -                  user supplies stdin in a terminal
  pg setup --allow none --allow writes       only writes (--allow adds sources)
  pg setup --autonomy dry                    sends data and logs decisions
  pg setup --autonomy on                     applies decisions
  pg setup --autonomy off
  pg setup --autonomy off --allow none       reset sharing after an interrupted key update
  pg setup --autonomy off --this-project     exclude this project
  pg setup --autonomy on --this-project      remove the exclusion
  pg setup --job-off tidy                    sort, scan, listen, context, code, tidy
  pg setup --job-on tidy
  pg setup --orchestration on                review on the chosen provider
  pg setup --token-cap 10000                 per project per day (off removes cap)
  pg setup --commits-file on                 log commits (on or off)";

const SYNC: &str = "Sync · optional
Run pg sync first. Ask whether memory should stay local or go to a private
destination the user chooses. Check which projects and files may leave this
computer before connecting. Choose one destination, replacing example paths.

  pg sync connect                            GitHub, existing memory
  pg sync connect --new                      GitHub, new private repository
  pg sync connect git https://example.org/me/memory.git
  pg sync connect onedrive                   also gdrive, dropbox or icloud
  pg sync connect folder /path/to/private/Paragma
  pg sync connect webdav https://example.org/dav/Paragma --user me
  pg sync connect --help

Use a dedicated folder. Leave .env files out (the default). If a memory
already exists there, show the choices to the user before merging or replacing
anything. After connecting, check pg sync and pg sync projects.";

const IMPORT: &str = "Import · in a linked project
Ask which files may be sent to the decision model. The import needs autonomous
mode with a key, writes allowed and the sort job enabled (pg setup autonomy).

  pg setup --import              project instructions and Claude Code memory
  pg setup --import notes.md     one file or a folder of Markdown files
  pg setup --import prompt       print a prompt for a web chat
  pg setup --import -            read the answer from stdin

Show the proposed entries to the user. Only with approval, repeat the same
import with --yes to take the confident matches, e.g. pg setup --import notes.md --yes.";
