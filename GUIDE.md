# Paragma field guide

[Overview](README.md) · [Agent setup](INSTALL.md) · [Hooks](#hooks) · [MCP](#mcp) · [Terminal](#terminal) · [Bridges](#bridges-between-projects) · [Skills](#project-skills) · [Commands](#commands) · [Data controls](#data-controls) · [Sync](#sync-and-backups) · [Internals](#internals) · [Build](#building-from-source)

## Connect your agent

Tell your agent "set up Paragma" and it follows [INSTALL.md](INSTALL.md), or run `pg setup` in a terminal: choose an agent, then **every conversation**, **this folder**, or a conversation from the agent's history (its folder is set up).

| Agent | Global instructions | Folder instructions |
| --- | --- | --- |
| Claude Code | `~/.claude/CLAUDE.md` | `CLAUDE.md` |
| Codex | `~/.codex/AGENTS.md` | `AGENTS.md` |
| Antigravity | `~/.gemini/AGENTS.md` | `AGENTS.md` |
| OpenCode | `~/.config/opencode/AGENTS.md` | `AGENTS.md` |

| To | Run |
| --- | --- |
| See what would change | `pg setup all --global --hooks --preview` |
| Set up all agents found, or one | `pg setup all --global --hooks`, `pg setup claude --dir .` |
| Try what is set up | `pg setup --check` |
| See or change settings | `pg setup settings`, `pg setup --set memory.mode=economical` |
| Repair, or refresh after an update | `pg setup --update` |
| Take it out, notes stay | `pg setup --remove` |

Paragma writes only its own section, hooks and server entry; your lines stay. `--check` runs each hook as the agent does, on a memory made for the trial, and starts each MCP server. `--list`, `--check` and `settings` take `--json` for scripts. Start a new conversation to load the instructions.

- **Upgrade.** The first command after an update refreshes what Paragma set up. `pg doctor` checks the project.
- **The program hooks run.** With npm, hooks and apps run Paragma's own copy in `~/.local/share/paragma` (Windows: `%LOCALAPPDATA%\paragma`), so an update or a blocked install script does not stop them. The version before is kept: `pg setup --back` returns to it.
- **Another `pg`.** PostgreSQL and some systems have a program of that name. `paragma` runs the same commands, and `pg setup --check` says when a terminal finds the other one first.
- **Install without npm.** The one-line scripts in [INSTALL.md](INSTALL.md#1-find-or-install-pg) take the program from the latest release and check it. By hand: download it from [Releases](https://github.com/Utku4836/Paragma/releases), check it against `SHA256SUMS` and put it on your `PATH`. If npm skips its install script, the first `pg` fetches the program.

## Hooks

With hooks, Claude Code, Codex, Antigravity and OpenCode get from memory what the moment calls for, without asking for it:

| When | What the agent gets |
| --- | --- |
| A conversation starts, or was compacted | The project's brief |
| You send a message | Up to three notes close to it in meaning, in any language, each with the reason for a decision or the fix of an error; nothing when none is close. In a folder of no project: those of the project this conversation opened |
| A file is about to change | Rules, decisions and errors recorded about that file or function |
| A command fails | The recorded fix of that error |
| A subagent starts | The project's rules |

A note comes once in a conversation, as a short line with the ID to read the rest by. Hooks ask no question, call no outside model unless you turn on the [advisor](#the-right-note-for-a-message), and stay silent when memory does not answer within 0.75 seconds. Antigravity takes context only before a model call, so notes about a changed file arrive with the next one.

How much comes is one setting, `memory.mode`, in `pg setup --set` or on the Settings tab: `normal`, `economical` (a shorter brief, one note at a time) or `manual` (nothing unasked; the agent asks).

`pg ls --given` lists what the hooks gave lately and why. When a note does not belong, `pg write --mute <id>` stops it from coming unasked on every computer; it stays in memory and `pg find` still finds it. `--unmute` lets it speak again. Claude Code and Codex also show you a line with the IDs that came; `show = "off"` under `[memory]` in `~/.paragma/config.toml` hides it.

### The right note for a message

You write "the disk is full", the rule says "remove target/*/incremental". So each record also keeps how you would bring it up:

```sh
pg write --rule "Remove target/*/incremental when space runs out" --asked "the disk is full" --asked "builds take too much room"
pg write d5 --asked "what colour was it"      # for a record that is there
pg ls --unasked                               # records that still lack it, 25 at a time
```

Your agent writes these two sentences with every record, in your language. They are searched and never shown. To catch up on older records, tell it "prepare my old records": `pg ls --unasked` lists them part by part, and it can stop and go on later. A note about you takes them too: `pg write --user p3 --asked "..."`.

`pg write r4 --only-on windows` gives a note or rule on one system only; a search finds it on all.

**The advisor** is optional and off. A decision model reads your message and the start of up to ten notes near it, and says which of them the agent needs. It also tells when you state something lasting, such as "from now on, short answers", so that your agent keeps it at once. That means fewer wrong notes, at the price of a short wait, 1.2 seconds at most, and of sending those texts to the provider you choose. Personal notes and keys are never sent. Without a network or an answer in time, the search on your computer decides alone. After three late answers in a row it is not asked for ten minutes; `pg doctor` says how fast it answers.

To choose, press Enter on *Advisor* in the Settings tab of `pg`: first the provider, then one of the decision models it offers your key right now. Or in a terminal:

| Provider | `pg setup --set` | Key in the project |
|---|---|---|
| Google Gemini | `memory.advisor=google` | `GEMINI_API_KEY` |
| OpenRouter, with the models of many makers | `memory.advisor=openrouter` | `OPENROUTER_API_KEY` |
| Jev, from TypeSafe | `memory.advisor=jev` | `TYPESAFE_API_KEY` |
| OpenAI | `memory.advisor=openai` | `OPENAI_API_KEY` |

`pg setup --set memory.advisor_model=<name>` names the model. OpenRouter needs that choice; from the others the newest is taken until you choose. Each project needs the key in its own env file. `pg setup --check` tells whether the advisor answers there, and how fast.

Choose a folder or global scope in `pg setup`; `pg setup hooks` shows the commands of both. In Codex, review the hooks with `/hooks`. A folder that belongs to several projects gets nothing unasked: run `pg -p <project> open` for the one you mean. `pg doctor --hooks` shows the last event and its timing.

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
| Home (**1**) | The goal; whether your agents are connected; what waits for you; the next steps; what your agents learned and what they got from memory. Several decisions on one subject are settled in a window, each kept or archived by itself. **u** takes back a change of the last 30 days. Its pages: **Projects** to switch, **Agents** to see who took a step and leave a message, **Activity** for the full entry of a change. In Activity, **w** summarizes agent writes from the past 14 days, **r** drafts release notes from completed steps and **c** copies the text; neither publishes anything. |
| Notes (**2**) | Follow backlinks, drag a note to another folder or drop a file into the window to attach it. Drag the divider to resize the panes. If a file has changed, keep the draft and merge the edits or choose a version. Its page **Files** lists every attachment: **Enter** opens it, **d** says what it is, **g** goes to its note. |
| Plan (**3**) | Track open, deferred and completed steps. Prefix a step with a version such as `0.8.0` to group it under that version. |
| Memory (**4**) | Your own notes, in every project: read, correct, confirm or forget them. |
| Settings (**5**) | Agent connections, hooks and servers. Its page **Sync** manages the destination, backups and conflicts. |

Press a tab's number again, or click a page's name, to go through its pages. The page header shows the actions of the current view.

**Ctrl+K** opens the command and note picker. **/** searches memory. In the editor use **Ctrl+D** for today's date, **Ctrl+T** for a table, **Tab** to move between cells, **Ctrl+Enter** for a to-do and `[[` for note links. The editor supports tabs, clipboard operations, selection, undo and find.

`pg setup --set screen.theme=light` (or `dark`) sets the colours, `screen.icons=nerd` the icons for a Nerd Font.

### Notes and files across projects

Each project has its own notes, plan, attachments and skills. Switch projects in **Projects** or use `pg --project <name> find "<topic>"`. To look across projects, use `pg find "<topic>" --all`.

In **Notes** (**2**), press **n** to write a new note or **N** to create a folder. **Enter** edits a note and **→** reads it. **Ctrl+P** switches between writing and reading. Use **Ctrl+G** to browse without losing the current draft, **Ctrl+PgUp/PgDn** to change tabs, and **Ctrl+S** to save. The library stays beside the editor on wide terminals; **Ctrl+B** hides or shows it. On smaller screens, opening a note uses the whole width.

Press **l** on a note to follow its links and backlinks. Obsidian-style `[[path#heading|label]]` links and YAML `aliases` work. PDFs, images and Office files are kept as they are beside the note; one Word section, Excel range or slide can be read by itself. [File commands](#write-and-maintain-memory)

### Local attachment previews

`pg read --attachment <file>` previews a file of the working directory or the project's notes: lines of a text file (`#8-20`), pages of a PDF when `pdftotext` is installed (`#2-4`), the size of a PNG or JPEG, the length of a sound. To see or hear it, open the file, whose path is shown. Nothing is run, downloaded, uploaded or changed.

### Personal memory

What is true of you holds in every project: how you like to work, your rules, what you have open. It lives in `~/.paragma/user/`, apart from every project, and your agents get it when it matters:

| When | What the agent gets |
| --- | --- |
| A conversation starts, in any folder | A card with your rules, what you prefer, who you are and what is open: about forty short notes, the rest named by category. While nothing is kept yet, a line that says there is a place for it |
| You send a message | The one note of yours closest to it, if any is close |
| Right before a command | Your rule for that command, such as one about commits |
| It searches a project | Your notes on the same subject, under the results |
| Many messages went by and nothing was kept, or the conversation was just summed up | A short question whether you said something worth keeping |

**The agent keeps it.** When you say "from now on, short answers" or correct how it works, it saves one sentence and tells you so. What it only concludes is kept as a guess: never followed as a rule, and shown to you to confirm. The same thing said again is kept once. A rule that another project has too is pointed out: it is probably yours, not the project's. "Don't keep that" is enough to keep something out. Keys and passwords are refused.

**You decide.** The Memory tab (**4**) lists everything: **e** edits a note, **c** confirms a guess, **d** forgets one, **n** adds one, **/** finds. `pg ls --user --review` lists guesses and doubles to settle. Notes under the category `Private` are never given unasked, and `pg setup --personal off` stops all of it.

```sh
pg write --user "Short answers, no filler" --why "said it twice"
pg write --user "Commits carry no tool names" --before "git commit"
pg write --user "Ask before publishing" --before "npm publish,git push" --ask-first
pg write --user "Prefers dark themes" --guess
pg write --confirm p4
pg write --user p1 "Short answers, with the reason"
pg write --user --file feedback.md --title "Writing notes"
pg find --user "how long should answers be"   # by words and meaning; nothing close: all of them
pg read p1
pg ls --user
pg mv --user p1 "Preferences/Writing"
pg rm --user p1
```

A rule with `--before` comes once in a conversation, right before that command, however the line is written: `git -C shop push`, `bash -c "git push"` and a Git alias are `git push`; `grep push` is not. With `--must` the command stops the first time, so the agent reads the rule and runs it again. With `--ask-first` it stops until you have answered. Both also work in folders of no project and in manual mode. Paragma reads the command line, not what a script does when it runs: this is a reminder, not a firewall.

Your agent sends what it gets to its own provider, like anything it reads. Personal notes are not in project sync, backups, bridges or the MCP server. For a private backup, copy the whole `user/` folder. If you kept personal notes before 1.6, agents do not get them unasked until you run `pg setup --personal on`.

`pg personal` has the same commands under one name, with categories and tags to rename or merge. An older `preferences.md` is read into this store at the first change and left as it was.

### More about searching

- `pg find --contains refund_` adds up to three names in the code that hold these letters.
- `pg find --why "<topic>"` says why each result came: its project, date, status and what matched. A match is a lead, not proof that a record is true. A replaced decision is history; two nearby decisions that differ are pointed out, not settled.
- Code search leaves Paragma's own data folder out, also when it lies inside a checkout.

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

**Agents find them by themselves.** The skills live in Paragma. Agents only look in folders of their own, so Paragma also puts a copy there, in the project's code folders: `.claude/skills/` for Claude Code, `.agents/skills/` for Codex, Antigravity and OpenCode. The copies follow the skills in memory, stay out of Git through `.git/info/exclude` and never touch a skill you put there yourself. Edit the one in memory. A copy corrected in place is taken into its skill by the next `pg` command there and the next `pg open` says so; when the skill changed too, neither is touched. `skills = "off"` under `[memory]` in `~/.paragma/config.toml` takes the copies out.

**The right one comes with your message.** With hooks, "let's publish the new version" names the release skill before the agent starts. A failed test or build in `pg run` names the skill for that error.

**They stay current.** `pg skill` lists them and points out one that names a file no longer in the code.

**Your agent writes them.** Work done for the third time, an error that came back in a third conversation, or several rules about one piece of work become a skill, without a question; the agent tells you in one line. `pg rm <skill>` takes one out again.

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

**The order is yours.** `pg steps --move 4 --after 7` puts step 4 behind step 7, `--after end` behind every other, `--after none` back to its number. No step's number changes. `pg steps --ask-first 5` marks a step the agent asks you about before it starts. A to-do in a note that names a step, `- [ ] Print receipts [step:3]`, is ticked when that step is done.

### Inspect a change

```sh
pg find "refund window"
pg read payments/refund.go#Refund
pg read Refund
pg ls --code
pg ls --changed
pg run -- go test ./...
```

`pg run` tells new failures from old ones, names flaky tests and brings recorded fixes. It counts the tests of Cargo, pytest, unittest, Node, Jest, Vitest, Mocha and .NET. For scripts: `pg run --json -- go test ./...`. After following a project skill, `pg run --used-skill <skill path> -- <check>` links the skill to a passing check; it records what the caller says, not a proof.

`pg finish` writes a handoff in the agent's own words. When a conversation went quiet without one, the next `pg open` writes it from what is on record, marked "(written by pg)": the notes, files, runs and commits, the step the work was at, the check that failed last and the files left uncommitted. It never replaces an agent's own, and `pg undo <number>` takes it back.

Hooks read your message only to compare it with your notes, on your computer. It is not kept, and not sent anywhere unless the advisor is on.

**A checked handoff.** `pg finish "verified" --done 2 --check` closes a step only when tests passed in this conversation, after the last handoff, on the code as it is now. Run them with `pg run` in the same Git worktree; files Git ignores are not compared, so keep generated reports among them. A step tagged `[branch:feature/refund]` belongs to that branch: `pg steps --branch` lists its steps and the untagged ones.

**Measurements.** `pg run --measure "frame time" -- ./bench` keeps the numbers a command prints, such as `12.3 ms` or `frames: 60`, in the note `measurements/frame-time` and tells what changed since the last run.

**Reports.** `pg run --report results.xml -- pytest --junitxml=results.xml` reads a JUnit XML or SARIF 2.1.0 file the command has just written (up to 16 MiB). A missing or old report, a failed case or a SARIF error makes the run fail.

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
- **Titles.** `pg write d5 --title "Refund window"` gives a record a short title later. Its text and number stay.
- **Where a topic stands.** `pg find "refunds" --summary` puts what holds on one page: decisions, rules, open steps and questions, known errors and notes. What was replaced is left out.
- **Files and dates.** `pg write money/budget --file budget.xlsx --attach` keeps the file. Read a range with `pg read 'budget.xlsx#Sheet1!A1:D9'`. Set a reminder with `pg write money/budget --due +7d` or clear it with `--due none`.
- **Code.** A rule, a decision or an error is about the files its text names by path (`src/pay.rs`, `src/pay.rs#refund`). Your agent hears of it before it changes them.
- **Descriptions.** `pg write money/budget --description "Yearly plan, approved in May"` says what a note is about. The same works for a stored file by its reference from `pg ls --files`. Search and lists show it.
- **Tasks and questions.** Check a task with `pg write --check n4.2`. `pg write --ask "Which address goes on invoices?"` keeps the question in the brief until `pg write --answer 1 "The registered office"`.
- **Housekeeping.** `pg ls` lists projects or notes. `pg mv` moves and renames. `pg rm` archives by default in `.archive/`; `pg read .archive/<note>` still opens it, and a search says when an archived note fits better. Nothing is lost: what a command overwrote, removed or moved is kept for 30 days (200 MB at most; `memory.trash_days`, `memory.trash_mb`). `pg undo` takes back the last change, `pg undo --list` shows them with their numbers, what Paragma did by itself among them, and `pg undo <number>` takes one back. `pg trash empty` deletes the kept copies for good; it, and removing a whole project, only work from your own terminal.

### What is out of date

`pg open` compares memory with the code and shows what the project has moved past. Nothing changes by itself: the agent asks you.

- **The goal or a step** names a version that has a release tag. A goal written after that release may name it.
- **A rule** names a file in backticks that is no longer there.

`pg ls --review` adds decisions that are on one subject, so that one can say what holds now, and decisions too long to be found well.

```sh
pg ls --review
pg write --confirm goal             # still right: not asked again while it reads the same
pg write --confirm step:4
pg write --decision "Invoices go out by email, monthly" --supersedes d2,d9
```

### Keys

An agent that needs an API key runs `pg write --secret "Build Key"`. A terminal window opens with the project's env file and the name the key is kept under, you paste it, and the agent hears only that it was kept. The value is never shown, just its length. Over SSH or without a screen the agent gets a command for you to run yourself. `pg write --secret "Build Key" -` reads a value from stdin.

- *Where they are.* In the project's own `<project>.env`, outside the source tree. A `.env` or `.env.local` in the code folder is recognised too: its names are listed, a key changed there stays there, and nothing is copied.
- *Who gets them.* `pg run -- <command>` gives a command the keys its line names (`$BUILD_KEY`), and no others. A program that reads a key by itself gets it with `pg run --keys BUILD_KEY -- <command>`, remembered for that command. Values in the output are shown as `$BUILD_KEY`.
- *Where they may not go.* With hooks, an edit or a commit that would put a key's value into the code is stopped, naming the key and the place. `pg doctor` looks for values already in the code and for env files Git would take in.

Paragma has no general env file: each project keeps its own keys, and none cross a bridge.

Project env files have a separate opt-in setting for sync. Keep local memory and its backups private.

### Several commands at once

`pg batch` runs commands in one call. Those that only look run side by side; one that changes memory or runs something waits for the ones before it, so a later command sees what an earlier one wrote.

```sh
pg batch '[["write","plan/check","Verified"],["read","plan/check"]]'
```

## Data controls

**Local memory.** By default projects live in `~/.paragma/projects/` outside your source tree. Each contains Markdown and local state. The agent can share retrieved text with its own provider according to that client's settings. Local search needs no model account.

**Import.** `pg setup --import` lists what instruction files such as `CLAUDE.md` say and the project does not, for you or your agent to sort. Nothing is sent or changed. `pg doctor` reports invalid settings in `~/.paragma/config.toml`.

**Local maintenance.** `pg doctor --maintenance` lists failed runs, repeated errors, unread notes, code drift, likely doubles and conflicts of the last 30 days; `--checkpoint` starts a new interval. It edits nothing. `pg doctor --experts` shows what its hints rest on.

**Numbers from conversation files.** After `pg setup --local-facts on` in a linked project, `pg doctor --maintenance --facts-from FILE` counts command results in Codex and Claude Code exports or checkboxes in Markdown exports that you name. Off by default; `--local-facts off` revokes it.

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

**A sync does not take much out by itself.** When more than half of a memory of over ten files is gone from one side at once, it stops, names them and changes nothing. You go on from your own terminal with `pg sync now --remove` (they are gone on purpose: out on the other side too) or `pg sync now --bring-back` (copied back). A project env file that was deleted or left without keys is never taken from the other side, not even one: it stays there and pg says so once. What a sync brings in over your notes is kept like any change: `pg undo --list`, then `pg undo <number>`. For Git, Paragma keeps its clone outside memory, in `~/.local/state/paragma`, and runs no hooks there.

The sync belongs to the folder it was set up in. A copy of the memory does not sync until you connect it (`pg sync connect`), and a memory you moved on purpose goes on after `pg sync here` in your own terminal.

| Situation | What to check |
| --- | --- |
| Keep work local | `pg sync projects --skip <names>` excludes projects. `pg sync files on --limit <MB>` controls attachments. Project env files require `pg sync env on` and are excluded from public repositories. Local `.pg/` indexes stay on the machine. |
| Two computers change one note | Both changes are in it: properties, sections and list lines are joined one by one. Where both rewrote the same line, folder and WebDAV sync keep the other version in `name.conflict.md` (resolve it under Settings, Sync) and Git sync keeps both lines. A property or a key both changed is kept beside in the same way. New records with the same number get separate ones. |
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

The executable is in `target/release/`. See [package builds](INSTALL.md#install-a-bundled-server) for the optional client bundles.

## Credits

Paragma uses the [MIT license](LICENSE). Minish Lab's potion-multilingual-128M model and the tree-sitter grammars use MIT licenses. SQLite is in the public domain.

[Return to the README](README.md)
