# Paragma field guide

[Overview](README.md) · [Agent setup](INSTALL.md) · [Hooks](#hooks) · [MCP](#mcp) · [Terminal](#terminal) · [Bridges](#bridges-between-projects) · [Skills](#project-skills) · [Commands](#commands) · [Data controls](#data-controls) · [Sync](#sync-and-backups) · [Internals](#internals) · [Build](#building-from-source)

## Connect your agent

Run `pg setup` in a terminal. Choose an agent, then choose **every conversation**, **this folder**, or a conversation from the agent's history. Selecting a past conversation sets up its working folder. Other chats in that folder can read the same instructions.

| Agent | Global instructions | Folder instructions |
| --- | --- | --- |
| Claude Code | `~/.claude/CLAUDE.md` | `CLAUDE.md` |
| Codex | `~/.codex/AGENTS.md` | `AGENTS.md` |
| Antigravity | `~/.gemini/AGENTS.md` | `AGENTS.md` |
| OpenCode | `~/.config/opencode/AGENTS.md` | `AGENTS.md` |

For scripts, `pg setup codex --global` and `pg setup claude --dir .` select a scope explicitly. `pg setup all --global` applies to all supported agents. Review the path printed by setup. Start a new chat to load the instructions.

- **Inspect first.** `pg setup --list` shows global connections. `pg setup guide` prints a guide, as does `pg setup` without a terminal. Older releases may require `pg setup --help`.
- **Explore a topic.** `pg setup hooks`, `pg setup mcp`, `pg setup import` and `pg setup sync` print help without changing settings.
- **Upgrade.** The first CLI command after an update refreshes managed instructions, hooks and MCP entries while preserving user additions. `pg setup --update` runs the refresh explicitly. Check the project with `pg doctor`.
- **Install without npm.** Download the executable for your platform from [Releases](https://github.com/Utku4836/Paragma/releases), check it against `SHA256SUMS`, put it on your `PATH` and run `pg setup`. The npm installer checks the executable too. If npm skips its install script, the first `pg` invocation can fetch the binary.

## Hooks

With hooks, Claude Code, Codex, Antigravity and OpenCode get from memory what the moment calls for, without asking for it:

| When | What the agent gets |
| --- | --- |
| A conversation starts, or was compacted | The project's brief |
| You send a message | Up to two notes close to it in meaning, in any language; nothing when none is close |
| A file is about to change | Rules, decisions and errors recorded about that file or function |
| A command fails | The recorded fix of that error |
| A subagent starts | The project's rules |

A note comes once in a conversation, as a short line with the ID to read the rest by. Hooks never block an edit or ask a question, call no model, and stay silent when memory does not answer within 0.75 seconds. Antigravity takes context only before a model call, so notes about a changed file arrive with the next one.

How much comes is one setting, in `pg setup --mode` or on the Settings tab: `normal`, `economical` (a shorter brief, one note at a time) or `manual` (nothing unasked; the agent asks).

`pg ls --given` lists what the hooks gave lately and why. When a note does not belong, `pg write --mute <id>` stops it from coming unasked on every computer; it stays in memory and `pg find` still finds it. `--unmute` lets it speak again. Claude Code and Codex also show you a line with the IDs that came; `show = "off"` under `[memory]` in `~/.paragma/config.toml` hides it.

Choose a folder or global scope in `pg setup`. Use `pg setup hooks` to see the commands for both scopes. In Codex, review the hooks with `/hooks`. If a folder belongs to multiple projects, the hook stays silent rather than guessing; run `pg -p <project> open` for the one you intend. Native hooks also stay silent when the profile has more than 256 linked folder entries; explicit commands still work. `pg doctor --hooks` shows the last observed client event and local timing, not prompt text or file contents. Hooks and the MCP server work independently.

## MCP

A client that can start a local stdio server can run `pg mcp`. To register it, use the MCP screen in `pg setup` or run `pg setup codex --mcp`. Substitute the app ID from the guide. Use `--no-mcp` to remove a registration. Choose a single server per app if you also use a [bundled plugin](INSTALL.md#install-a-bundled-server).

Start the server in a linked folder or use `pg --project shop mcp`. Restart the client and check for `pg_open`. If hooks already supply the brief, the server omits the duplicate. All tools accept `project` and `budget`. A call can target another project, while the prompt list stays with the project selected at startup.

| Task | Tool | Example arguments |
| --- | --- | --- |
| Get a brief | `pg_open` | `{"project":"shop"}` |
| Look for a past failure | `pg_find` | `{"query":"refund window","budget":500}` |
| Reopen a result by ID | `pg_read` | `{"target":"e1"}` |
| Get setup help | `pg` | `{"args":["setup","guide"]}` |

The server also offers project skills through `prompts/list` and `prompts/get`. `pg_find` returns text and, for compatible clients, `structuredContent.matches` for records visible within the text budget. Independent requests can run in parallel. Put calls that depend on each other in one `pg_batch`, in order.

## Terminal

Run `pg` on its own. You and your agents share the same project files. Changes from active agents appear while you work.

| Tab | What to do |
| --- | --- |
| Home (**1**) | Review the goal, version progress, upcoming notes, active agents, sync state and handoff. Its pages: **Projects** to switch, **Agents** to see who took a step and leave a message, **Activity** for the full entry of a change. In Activity, **w** summarizes agent writes from the past 14 days, **r** drafts release notes from completed steps and **c** copies the text; neither publishes anything. |
| Notes (**2**) | Follow backlinks, drag a note to another folder or drop a file into the window to attach it. Drag the divider to resize the panes. If a file has changed, keep the draft and merge the edits or choose a version. Its page **Files** lists every attachment: **Enter** opens it, **d** says what it is, **g** goes to its note. |
| Plan (**3**) | Track open, deferred and completed steps. Prefix a step with a version such as `0.8.0` to group it under that version. |
| Memory (**4**) | Your own notes, apart from every project. |
| Settings (**5**) | Agent connections, hooks and servers. Its page **Sync** manages the destination, backups and conflicts. |

Press a tab's number again, or click a page's name, to go through its pages.
**←** and **→** go along all of them. The page header shows actions for the
current view, all available without an icon font.

**Ctrl+K** opens the command and note picker. **/** searches memory. In the editor use **Ctrl+D** for today's date, **Ctrl+T** for a table, **Tab** to move between cells, **Ctrl+Enter** for a to-do and `[[` for note links. The editor supports tabs, clipboard operations, selection, undo and find.

Set `theme` in `~/.paragma/config.toml` for a light or dark terminal. Use `icons = "nerd"` if your font supports Nerd Font glyphs and the terminal shows fallback shapes.

### Notes and files across projects

Each project has its own notes, plan, attachments and skills. Switch projects in **Projects** or use `pg --project <name> find "<topic>"`. To look across projects, use `pg find "<topic>" --all`.

In **Notes** (**2**), press **n** to write a new note or **N** to create a folder. **Enter** edits a note and **→** reads it. **Ctrl+P** switches between writing and reading. Use **Ctrl+G** to browse without losing the current draft, **Ctrl+PgUp/PgDn** to change tabs, and **Ctrl+S** to save. The library stays beside the editor on wide terminals; **Ctrl+B** hides or shows it. On smaller screens, opening a note uses the whole width.

Press **l** on a note to follow outgoing links or backlinks. Markdown remains on disk: Obsidian-style `[[path#heading|label]]` displays the label and opens the linked note. The picker recognizes YAML `aliases` too. Attach PDFs, images and Office files to keep the originals alongside the note. Paragma can read a Word section, an Excel range or a PowerPoint slide individually. [File and task commands](#write-and-maintain-memory)

### Local attachment previews

Use `pg read --attachment <file>` for an explicitly selected file in the
current working directory or the current project's notes. `#8-20` selects
lines of UTF-8 source text; Paragma displays it without executing it. PDF text
uses an installed local `pdftotext` executable (`#2-4` selects pages).
PNG and JPEG previews give the dimensions, audio previews the length; to see
or hear one, open the file itself, whose path the preview shows. Paragma does
not download tools or upload the attachment. Inputs and tool output are
bounded. A preview leaves the original unchanged.

### User

Press **4** to open its private terminal view. Use **/** to
find a note, **Enter** to open it, **n** to add, and **r** to set its display
name. The default is User; the display name never changes the scope or folder.
For scripted use, `pg personal name "My notes"` changes the same label.

Use the owner-local User scope when the task calls for a particular fact or
preference. User is one private folder, separate from your projects, with
individual Markdown notes and category folders. It is available from any
working directory. A project may still have its own note named `user`.

```sh
pg write --user "Prefer concise headings" --source "Owner feedback" --category "Writing/Reviews"
pg find --user "headings"
pg read --user p1
pg ls --user
pg write --user --file feedback.md --title "Writing notes" --source "Owner-selected note"
pg write --user p1 "Prefer descriptive headings" --source "Owner correction"
pg mv --user p1 "Writing/Guides"
pg rm --user p1
```

Look up only the relevant current information and change it only at the
owner's request. User is not added to project briefs, indexes,
project sync, project backups or project MCP. An agent that
reads it explicitly must still honor its existing outbound permissions.
This is a Paragma scope boundary, not an OS permission boundary for clients
that already have local filesystem or shell access. For a private backup,
include the whole `user/` folder and keep its manifest and notes together.
Remove an entry with `pg rm --user`; this does not remove old copies you
made or the detached legacy file. Treat note IDs as stable, not the
underlying storage filenames. Optional titles make notes easier to scan.
Keep credentials out of User. Use `pg personal category` and
`pg personal tag` for the existing label-management commands. User file
imports read a chosen Markdown or plain-text file below the working folder,
without attaching, copying or uploading the original file.

The first explicit User edit imports the existing `preferences.md` once.
Opening or searching User before that is read-only. The original file is
left byte-for-byte unchanged. It is a detached rollback copy, not a second
source of current records. `pg personal` remains a compatibility alias to
the same current store, including its label and legacy-note commands.
Older binaries cannot read updates in `user/` and may still show the old
short cue from their legacy file. For a mixed-version setup, use separate
data homes rather than editing both stores. New briefs never show the
legacy note; use `pg personal cue` to read it explicitly.

Checkout-based code and document search excludes the active Paragma data
tree, even when a custom data home sits inside a checkout. Project notes
otherwise continue to work in their own scope.

`pg find --contains refund_` adds up to three literal matches in qualified
symbol names in one project. It does not change the default query policy.

`pg find --why "<topic>"` names the project, record date when present,
origin, status and observed ranking signals for the results it shows.
Word matches and meaning matches are search evidence, not
proof a record is true. A replaced decision is history; open its source
with `pg read <id>`. Possible conflicts are two nearby decisions in the
same project that appear to differ, not a ruling about which to apply.
Project scope stays explicit and User remains a separate local
lookup.

### Bridges between projects

A bridge lets one project hear another. In `shop`:

```sh
pg link --with api            # shop hears api's notes, fixes and skills
pg link --with api --both     # and api hears shop
pg link --without api
```

Searches and hooks in `shop` then also bring what `api` knows, named `api:n3`, always as it is now and after shop's own. Nothing is copied. A bridge does not lead on to the other project's bridges, and neither `.env` files nor your personal notes cross one. `pg link` lists the bridges of a project; they are kept in its project note, so every computer has them.

### Project skills

A skill says how a recurring task is done in this project, such as publishing a release. Each project keeps its own in `<project>-skills/`, one procedure per file, grouped by topic. Start it with the lines `When:` and `Not when:`, then the steps, the pitfalls and how to check the result.

**Agents find them by themselves.** Paragma keeps a copy of each skill in the project's code folders, in `.claude/skills/` for Claude Code and `.agents/skills/` for Codex, Antigravity and OpenCode. The copies follow the skills in memory, stay out of Git through `.git/info/exclude` and never touch a skill you put there yourself. Edit the one in memory. `skills = "off"` under `[memory]` in `~/.paragma/config.toml` takes the copies out.

**The right one comes with your message.** With hooks, "let's publish the new version" names the release skill before the agent starts. A failed test or build in `pg run` names the skill for that error.

**They stay current.** `pg skill` lists them and points out one that names a file no longer in the code. When the same kind of work is handed off for the third time without a skill, `pg finish` says so, and the agent asks you whether to keep how it is done.

## Commands

Run `pg <command> --help` for every option and how to use the command well.

### Start and hand off work

```sh
pg open shop --goal "Move refunds" --step "Add the client" --step "Migrate refunds"
pg steps
pg steps --take 1
pg write --tell "I am changing refund.go"
pg finish "Client tests pass; migrate refunds next" --done 1
```

Later chats run `pg open`. Use `pg steps --edit 2 "Migrate refunds and verify totals"` to clarify a step. Use `--defer` to postpone, `--resume` to bring it back or `--drop` for work you no longer plan to do. Each conversation has its own handoff. A second `pg finish` in the same conversation updates it.

### Inspect a change

```sh
pg find "refund window"
pg read payments/refund.go#Refund
pg read Refund
pg ls --code
pg ls --changed
pg run -- go test ./...
```

`pg run` compares failures against previous runs, flags flaky tests and brings up recorded fixes. `pg run --json -- go test ./...` gives scripts a structured result. Supported output formats include Cargo, pytest, unittest, Node, Jest, Vitest, Mocha and .NET. Counts depend on what each runner reports.

To report skill use, open the full current project skill in this conversation, then run `pg run --used-skill <full-skill-path> -- <check>` after applying the relevant steps. Activity distinguishes a suggestion, an observed full open, and caller-reported use linked to a recorded command-reported pass. A changed checkout or skill revision, a generic command exit with no passing output, or an open in another conversation does not qualify. This records the caller's report and the command's output; it is not proof that tests ran, the skill was applied, or it caused the result.

`pg finish` writes a handoff in the agent's own words. When a conversation
changed the project and went quiet without one, the next `pg open` writes it
from what is on record: the notes, files and runs of that conversation and
the commits made meanwhile, marked "(written by pg)". It never replaces one an
agent wrote, gives way when that conversation writes its own, and `pg undo`
takes it back. In `manual` mode pg writes none.

Hooks read the message you send only to compare it with your notes, on your
computer; it is neither kept nor sent anywhere. They do not read raw
conversation files. For a transcript or memory export you intentionally
choose, use the explicit `pg doctor --facts-from <file>` preview.

For a stricter handoff, tag a step with `[branch:feature/refund]` and use `pg steps --branch` (or supply a name). Untagged steps stay visible with their original numbers. `pg finish "verified" --done 2 --check` requires passing tests from this conversation since the last handoff, unchanged Git snapshots and matching branch tags. A checked handoff needs a fresh `pg run`; old results and observations collected only after a shell command do not count. The Git-visible files, index, branch and commit are sampled before and after testing and checked again at handoff. Testing and handoff must start in the same linked Git worktree (its subdirectories are fine). This does not make the checkout immutable or cover ignored files. Keep generated reports in a Git-ignored location. `pg run --report results.xml -- pytest --junitxml=results.xml` requires a fresh JUnit XML or SARIF 2.1.0 file below the working directory (16 MiB max). Missing, stale or invalid reports, failed cases or active SARIF errors turn exit 0 into 1. Diagnostics alone do not count as tests. Large slowdowns versus at least three comparable runs are hints, not failures. `pg ls --changed` shows structural edits and moves; historical failures are suggestions, not coverage.

### Write and maintain memory

`pg write --help` groups options by task. For notes, writing the path and body again replaces the body. Use `--append` to add text.

```sh
pg write payments/provider "Use the sandbox for local tests."
pg write payments/provider --append "Use the mock on CI."
pg write payments/checklist --file notes.md
pg write --rule "Store money as integer cents." --group Money
pg write --decision "Count from delivery" --why "The return period starts on receipt"
pg write --error "Refund one day short" --cause "Used the order date" --fix "Count from delivery"
pg ls --due
pg ls --todo
```

- **Decisions and rules.** `--alternatives` captures options considered for a decision. `--supersedes d1` keeps a previous decision's history. `pg write --confirm e1` marks an older record as checked against current code. Substitute your IDs throughout.
- **Files and dates.** `pg write money/budget --file budget.xlsx --attach` keeps the file. Read a range with `pg read 'budget.xlsx#Sheet1!A1:D9'`. Set a reminder with `pg write money/budget --due +7d` or clear it with `--due none`.
- **Descriptions.** `pg write money/budget --description "Yearly plan, approved in May"` says what a note is about. The same works for a stored file by its reference from `pg ls --files`. Search and lists show it.
- **Tasks and questions.** Check a task with `pg write --check n4.2`. `pg write --ask "Which address goes on invoices?"` keeps the question in the brief until `pg write --answer 1 "The registered office"`.
- **Housekeeping.** `pg ls` lists projects or notes. `pg mv` moves and renames. `pg rm` archives by default in `.archive/`. `pg undo` lists actions Paragma took on its own. Use the listed action number to reverse one.

### Several commands at once

`pg batch` runs commands in one call. Those that only look run side by side; one that changes memory or runs something waits for the ones before it, so a later command sees what an earlier one wrote.

```sh
pg batch '[["write","plan/check","Verified"],["read","plan/check"]]'
```

## Data controls

**Local memory.** By default projects live in `~/.paragma/projects/` outside your source tree. Each contains Markdown and local state. The agent can share retrieved text with its own provider according to that client's settings. Local search needs no model account.

**Import.** `pg setup --import` lists what instruction files such as `CLAUDE.md` say and the project does not, for you or your agent to sort. Nothing is sent or changed. `pg doctor` reports invalid settings in `~/.paragma/config.toml`.

**Recovery suggestions.** Recent results and repeated failures may suggest checking a flaky test or saving a fix. These hints do not create notes. Use `pg write` to save a chosen fix. `pg doctor --experts` shows local evidence and the actions agents actually reported.

**Local maintenance.** Run `pg doctor --maintenance` to review failed and recovered runs, repeated error signatures, unread notes, code drift, likely duplicates and conflicts. The scores prioritise review; they do not change retrieval. The first interval covers 30 days. After reviewing, add `--checkpoint` to start a new interval and track folder growth. Neither command edits notes.

Optional: in `pg setup` select **Local facts**, or run `pg setup --local-facts on` in a linked project. This permits `pg doctor --maintenance --facts-from FILE` (repeat for more files) to count Codex command exits and Claude Code tool results in selected JSONL exports, or checkboxes in Markdown memory exports, up to 16 MiB each. No automatic collection, model calls or transcript storage. It is off by default per project and computer. Check or revoke with `pg setup --local-facts status` or `pg setup --local-facts off`.

**Keys.** An agent that needs an API key runs `pg write --secret "Build Key"`. A terminal window opens with the project's env file and the name the key is kept under, you paste it, and the agent hears only that it was kept. The value is never shown, just its length. Over SSH or without a screen the agent gets a command for you to run yourself. `pg write --secret "Build Key" -` reads a value from stdin.

- *Where they are.* In the project's own `<project>.env`, outside the source tree. A `.env` or `.env.local` in the code folder is recognised too: its names are listed, a key changed there stays there, and nothing is copied.
- *Who gets them.* `pg run -- <command>` gives a command the keys its line names (`$BUILD_KEY`), and no others. A program that reads a key by itself gets it with `pg run --keys BUILD_KEY -- <command>`, remembered for that command. Values in the output are shown as `$BUILD_KEY`.
- *Where they may not go.* With hooks, an edit or a commit that would put a key's value into the code is stopped, naming the key and the place. `pg doctor` looks for values already in the code and for env files Git would take in.

Paragma has no general env file: each project keeps its own keys, and none cross a bridge.

Project env files have a separate opt-in setting for sync. Keep local memory and its backups private.

Paragma coordinates its own configuration writes. If you use a separate
editor, reload `config.toml` before saving changes made alongside setup or
the terminal interface.

## Sync and backups

`pg sync` shows the destination and last sync status. Use **Sync** under Settings in `pg` to browse folders, review the files and size, and check the cloud client. You can also connect from the CLI. Pick one destination.

```sh
pg sync connect
pg sync connect git https://gitlab.com/me/notes.git
pg sync connect onedrive
pg sync connect folder "D:\Sync\Paragma"
pg sync connect webdav https://cloud.example.com/remote.php/dav/files/me/Paragma --user me
```

The first command connects to GitHub. Use `--new` for a new private memory repository. Cloud shortcuts include `onedrive`, `gdrive`, `dropbox` and `icloud`. Background sync transfers changes in both directions. Use `pg sync now`, `pg sync pause`, `pg sync resume` or `pg sync disconnect` to control it. `pg sync history` lists earlier activity.

| Situation | What to check |
| --- | --- |
| Keep work local | `pg sync projects --skip <names>` excludes projects. `pg sync files on --limit <MB>` controls attachments. Project env files require `pg sync env on` and are excluded from public repositories. Local `.pg/` indexes stay on the machine. |
| Two machines edit the same lines | Folder and WebDAV sync preserve conflicting text in `name.conflict.md`. Resolve it under Settings, Sync. Git sync keeps both sets of lines in the note. |
| A cloud file has only partly arrived | Sync waits for the next pass. A suddenly empty folder does not trigger mass deletion. |
| Change destination | `pg sync move onedrive` or `pg sync move git <address>` copies memory, tests the connection and verifies file contents before leaving a pointer for the other computers. |
| Memory already exists there | Check which copy is current. `--there join` combines them, `--there update` refreshes an older copy, `--there replace` overwrites the destination and `--there take` adopts the remote copy locally. Review the backup first. |

To make a backup, run `pg sync backup`. Find local copies with `pg sync backups`. A ZIP contains a file list and hashes. `pg sync restore <zip> --check` previews the restore. Restoring merges by default, and `--replace` replaces the current memory. `pg sync backup --daily on --to <folder>` runs on the first command of each day and keeps the last seven daily copies.

## Internals

1. **Index the project.** Markdown holds the plan, handoffs, decisions and notes. A write updates the note atomically. Repeated structured records can update an existing entry. Local indexes can be rebuilt from the files. `pg doctor` checks their integrity.
2. **Retrieve by meaning and text.** Paragma runs an embedded copy of [bekko-embedding-v1-a25m](https://huggingface.co/hotchpotch/bekko-embedding-v1-a25m) (MIT) on the processor, offline and without a separate service. A question in one language finds a note in another. The query's own words support the match, and lead it for error lines and code names. New and changed text is read for meaning by a short background run at low priority; until then it is found by its words, and `pg doctor` says how much is left.
3. **Connect notes to code.** Parsers map symbols and calls across languages. They also cover shaders, SQL, GraphQL, Protobuf, Dockerfiles, CI and Compose files, Vue, Svelte, embedded queries and Markdown sections. A note can point to a path and symbol and retain the code state it described. Renames and edits can prompt a review.
4. **Check the impact.** `pg ls --changed` compares the checkout with the latest commit. It distinguishes known callers from name matches and includes affected tests. Changes to schema fields and references outside function bodies can surface too. For dependency questions, `pg find "serde_json Value get"` can consult locally available source at the project's locked version.
5. **Choose hints.** The kernel uses recorded facts about commands, edits and earlier suggestions. It weighs hints by past responses and fits them into the available context. Heavier checks can run in the background after `pg finish`.

## Building from source

From a checkout with Rust, Bash and curl installed, fetch the source model once (about 500 MB). The build embeds the processed model in `pg`.

```sh
bash tools/build-model/fetch.sh
cargo build --release --locked
cargo test --release --locked
```

The executable is in `target/release/`. See [package builds](INSTALL.md#build-packages-locally) for the optional client bundles.

## Credits

Paragma uses the [MIT license](LICENSE). Minish Lab's potion-multilingual-128M model and the tree-sitter grammars use MIT licenses. SQLite is in the public domain.

[Return to the README](README.md)
