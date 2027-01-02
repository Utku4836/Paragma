//! The setup guide for an agent without a terminal. Each topic stands alone.

pub(super) fn topic(name: &str) -> Option<&'static str> {
    Some(match name {
        "guide" => OVERVIEW,
        "hooks" | "hook" => HOOKS,
        "mcp" => MCP,
        "sync" => SYNC,
        "import" => IMPORT,
        _ => return None,
    })
}

pub(super) const OVERVIEW: &str = "Paragma setup · pg setup guide · for the agent setting it up with the user

1. Ask: which agents (IDs below), every conversation (--global) or this folder
   (--dir .), and how much should come by itself (normal, economical, manual).
2. Show what would be written, and do it once the user agrees:
   pg setup all --global --hooks --preview
   pg setup all --global --hooks              or: pg setup codex --dir . --hooks
   pg setup --set memory.mode=economical      only when not normal
3. Prove it: each hook has to bring a trial note back.
   pg setup --check                           repair: pg setup --update
   In Codex the user allows the hooks once in /hooks.
   An agent that asks before each pg command: pg setup claude --allow, pg setup
   codex --allow, only when the user wants it (--no-allow takes it back).
4. pg open <name> --goal \"...\" in the project's folder, then a new conversation.
   pg doctor checks a linked project.

When the user asks for it:
\"prepare my old records\"        pg ls --unasked, part by part, until none is left
\"learn from what I said before\" pg setup --import conversations; keep what they choose
\"what do you know about me?\"    pg ls --user
\"tidy this memory\"              pg ls --review; each one is theirs to decide

Topics, help only       pg setup hooks    pg setup mcp    pg setup sync    pg setup import
Every setting           pg setup settings     change: pg setup --set <key>=<value>
How everything stands   pg setup --list --json
Take it out again       pg setup --remove --preview, then without --preview

No key or sync is needed. Keep keys out of chat. The whole path: INSTALL.md.

Apps and instruction files on this computer";

const HOOKS: &str = "Hooks · Claude Code (claude), Codex (codex), Antigravity (antigravity), OpenCode (opencode)
Ask which agent and whether hooks should run here or in every conversation.
--hooks installs the instructions too. --no-hooks leaves the instructions in place.

  pg setup codex --dir . --hooks
  pg setup codex --dir . --no-hooks
  pg setup claude --global --hooks
  pg setup claude --global --no-hooks

Every agent supports both scopes. In Codex, ask the user to review and trust
the new hooks in /hooks. A hook file does not prove that the client ran it.
Start a new conversation in the linked folder and check the project brief.
Later the hooks give notes close to a message, what is recorded about a file
being changed and known fixes, each once. Nothing close: nothing said.

  pg setup --check              try them: a trial note has to come back
  pg setup --mode economical    less of it; manual: nothing unasked; normal
  pg ls --given                 what was given and why
  pg write --mute <id>          a note that should not come again
  pg doctor --hooks             when they last ran, and how long it took";

const MCP: &str = "MCP · pg tools and the project brief
Ask which app should start pg in every conversation. MCP is global.
Use claude, claude-desktop, codex, antigravity, cursor or all (apps found).

  pg setup claude-desktop --mcp
  pg setup codex --mcp
  pg setup all --mcp
  pg setup --list
  pg setup codex --no-mcp

Run hook setup separately. Restart the app and check for pg_open in its tools.";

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
Lists the lines of existing instruction or memory files that the project does
not hold yet. Nothing is changed and nothing leaves this computer.

  pg setup --import              project instructions and Claude Code memory
  pg setup --import notes.md     one file or a folder of Markdown files
  pg setup --import -            read the text from stdin

Sort the lines yourself: drop what is not about the project, show the rest to
the user, and with approval keep each one with pg write --rule, --decision or
as a note.";
