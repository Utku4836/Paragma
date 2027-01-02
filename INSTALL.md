# Setting up Paragma for a user

For the agent that was asked to set up Paragma. Run the commands on the
computer where the user runs their agents. Ask only what is theirs to decide,
show what will change before you change it, and prove at the end that it works.

## 1. Find or install pg

`pg --version`. If it is missing, `npm install -g paragma` (Node.js 18 or
later), or without Node.js:

```sh
curl -fsSL https://raw.githubusercontent.com/Utku4836/Paragma/main/install.sh | sh    # Linux, macOS
irm https://raw.githubusercontent.com/Utku4836/Paragma/main/install.ps1 | iex         # Windows PowerShell
```

Either way the program is checked against the release's checksums.

`pg setup --list --json` says which agents are here, what is set up already
and every setting.

## 2. Ask three things

1. **Which agents?** Claude Code, Codex, Antigravity, OpenCode, or all found.
2. **Every conversation, or only this folder?** `--global` or `--dir .`
3. **How much should come by itself?** `normal`, `economical` or `manual`.

## 3. Show, then set up

```sh
pg setup all --global --hooks --preview     # what would be written, and where
pg setup all --global --hooks               # after the user agrees
pg setup --set memory.mode=economical       # only when not normal
```

Use one agent's ID in place of `all`, such as `claude`. Paragma writes its own
section and its own hooks; the user's lines stay as they are. An app without a
shell, such as Claude Desktop or Cursor, gets the MCP server instead:
`pg setup claude-desktop --mcp`.

## 4. Prove it

```sh
pg setup --check
```

It runs each hook the way the agent does, on a memory made for the trial, and
the hook has to bring a note back. Each MCP server has to start and list its
tools. If something fails, `pg setup --update` writes it again; then check
once more. In Codex, ask the user to allow the hooks in `/hooks`.

An agent that asks before every command asks for pg too. Offer to end that, and
do it only when the user says yes:

```sh
pg setup claude --allow     # the commands that look, note and plan
pg setup codex --allow      # its sandbox may also write to ~/.paragma, and nowhere else more
```

`--no-allow` takes it back.

## 5. Start the project, and get to know the user

`pg open <name> --goal "..."` in the project's folder. If instructions or notes
exist already, `pg setup --import` lists what they say and the project does not
know yet; keep what the user approves.

Offer to ask a few questions once, so that no agent has to ask again: how they
like answers, what they work on, what they never want done without asking.
Keep each answer with `pg write --user "<one sentence>"`. If they would rather
not, leave it: agents keep such things as they come up.

They may have said all that before. `pg setup --import conversations` lists what
they typed to Claude Code and Codex on this computer, part by part. Offer it;
then show them the lasting wishes you find in it as a numbered list, and keep
only the ones they choose.

Show that it works: `pg ls --user` prints what every new conversation gets.

Then tell the user what was set up, and to start a new conversation and ask
"what do you know about me?": the answer and the project's brief should be there.

## Only when the user wants it

| What | How |
| --- | --- |
| The same memory on several computers | `pg setup sync`; choose the place and what goes there with the user |
| One project hearing another | `pg link --with <project>` |
| A key for a command | `pg write --secret "<title>"` opens a window; the user pastes it, you never see it. `--to <projects>` puts it in others too |
| Records from before come with their messages | `pg ls --unasked`, part by part, until none is left |
| Other settings | `pg setup settings`, then `pg setup --set <key>=<value>` |

Keys never go into the chat or a command.

## Take it out

```sh
pg setup --remove --preview
pg setup --remove            # or one agent: pg setup claude --remove
```

Only what Paragma added goes. The notes stay in `~/.paragma` until the user
deletes that folder. The last line says how to take out the program itself.

## Install a bundled server

Releases include a Claude Desktop bundle, `paragma-desktop-<target>.mcpb`: open
it and confirm in Claude Desktop. Choose one MCP installation per app; take out
an earlier one with `pg setup <app> --no-mcp`.

Plugin archives for Claude Code and Codex are built from source with Python
3.12, after building pg:

```sh
python tools/package-plugins.py target/release/pg.exe windows-x64
```

They appear in `target/plugins/`; targets are `windows`, `linux` or `darwin`
with `x64` or `arm64`. On Unix, keep the executable permission when extracting.

| Client | Installation |
| --- | --- |
| Claude Code | Extract into its own folder, `claude plugin validate <folder>`, then `claude --plugin-dir <folder>` for a session |
| Codex | Extract with the hidden `.agents` folder, `codex plugin marketplace add <folder>`, then `codex plugin add paragma@paragma-local`; out again with `codex plugin remove paragma@paragma-local` |

A bundled server uses the same memory as pg. When the client starts it outside
the project's folder, name the project in the tool's `project` field or set
`PARAGMA_PROJECT` for the server.
