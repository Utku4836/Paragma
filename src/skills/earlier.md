- A question about the project: `pg find "<topic, error line or code name>"` before searching files.
- Before your final answer on real work: `pg finish "<what was done; what is next>" --done <numbers of the steps you finished>`.
- Before your final answer on real work: `pg finish "<what was done; what is next>"`.
- Exit code 1 means memory has nothing on it. More: `pg skill coding`, `pg skill projects`, `pg skill knowledge`.
- Keys and passwords never go into notes: `pg write --secret "<title>" <value>`, then `$NAME` in `pg run`.
- Learned something the next conversation needs: `pg write --rule "..."`, `--decision "..." --why "..."`, `--error "<error line>" --cause "..." --fix "..."`.
- Learned something the next conversation needs: `pg write --rule "..."`, `pg write --decision "..." --why "..."`, `pg write --error "<error line>" --cause "..." --fix "..."`.
- Real work (a feature, a fix, a refactor): `pg open <project> --goal "..." --step "..." --decision "..."` first, in the code's folder. It continues the project if it exists; in a new conversation on earlier work run `pg open` alone. Work from the brief it prints.
- Real work (a feature, a fix, a refactor): `pg open <project> --goal "..." --step "..."` first, in the code's folder. It continues the project if it exists; in a new conversation on earlier work run `pg open` alone. Give each step of the user's plan in their words. Work from the brief it prints.
- Record one `--step` per step of the user's plan, also the steps for later conversations ("only (a) now" still records (a), (b), (c)), and one `--decision` per decision, in the user's words with the names and signatures they gave: the next conversation knows only what was recorded.
- Tests, builds, and commands that need a key: `pg run -- <command>`. It says what is new, already failing or flaky, and gives the fix memory knows.
Memory lives in `pg` (Paragma): this project's rules, decisions, past errors with their fixes, its plan and handoffs between conversations, and a map of its code.
- pg commands are safe together: send independent ones (several `pg find`, `pg read`) at once, as parallel tool calls.
- Learned something the next conversation needs (into `pg`, not your own memory): `pg write --rule "..."`, `--decision "..." --why "..."`, `--error "<error line>" --cause "..." --fix "..."`.
- What pg did by itself (a handoff, a draft error record): `pg undo` lists and takes it back.
- Independent lookups (`pg find`, `pg read`) go together: parallel tool calls, or one `pg batch` (`pg skill coding`).
Memory lives in `pg` (Paragma): this project's rules, decisions, past errors with their fixes, its plan and handoffs, a map of its code and the real API of its libraries.
- Record every step of the user's plan, also those for later ("only (a) now" still records (a), (b), (c)), and every decision, in the user's words: the next conversation knows only what was recorded.
- A question, an error line or a code name: `pg find "..."` before searching files. How a library is called at this version: `pg find "<library> <names>"`.
- Other conversations on the project: `pg steps --take N` for the step you work on; `pg tell "..."` what they must know.
- Independent lookups (`pg find`, `pg read`) go together: parallel tool calls, or one `pg batch`.
- What pg wrote by itself (handoffs, drafts): `pg undo` lists and takes it back.
- Tests, builds, commands that need a key: `pg run -- <command>`. Act on what it adds: `known:` a fix memory has, `library:` the name the library has, `ripple:` callers your change left behind.
- Before changing a function's signature, name or existence: `pg ripple <name>` (callers, tests); after: `pg ripple` lists what is left.
- Learned something the next conversation needs (into `pg`, not your own memory): `pg write --rule "..."`, `--decision "..." --why "..."`, `--error "<error line>" --cause "..." --fix "..."`; anything else: a note, `pg write <topic>/<name> "..."`.
- Keys never go into notes: `pg write --secret "<title>" <value>`, then `$NAME` in `pg run`.
- Exit code 1: memory has nothing on it. More: `pg skill coding | projects | knowledge`.
- Real work (a feature, a fix, a refactor): `pg open <project> --goal "..." --step "..." --decision "..."` first, in the code's folder; in a new conversation on earlier work, `pg open` alone. Work from the brief it prints.
- Before your final answer on real work: `pg finish "<what was done; what is next>" --done <step numbers>`.
Memory lives in `pg` (Paragma): this project's plan, decisions, rules, errors with their fixes, its own skills and notes, a map of its code. Your agents share it, on every computer.
- Real work: `pg open <project> --goal "..." --step "..." --decision "..."` first, in the code's folder; on earlier work, `pg open` alone. Work from the brief it prints.
- Record the user's plan, every step also those for later, and their decisions, in their words. Beyond those, write what is worth remembering, never what the code, git or docs say. Project knowledge goes into `pg`, not your own memory.
- An error or a problem seen before: `pg find "<error line or question>"` first, then test your theory.
- Learn from your mistakes, regularly: an error that comes back, a problem met again, how this project must be done become skills, `pg write <project>-skills/<category>/<name> "..."`, one topic a file. Keep them current: replace what turned out wrong.
- Notes: many small ones in plainly named category folders, `pg write <category>/<topic> "..."`. Go back to them: fix, extend, `pg mv`, `pg rm`.
- Records: `pg write --decision "..." --why "..."`, `--rule "..."`, `--error "<line>" --cause "..." --fix "..."`; keys: `--secret "<title>" <value>`, then `$NAME` in `pg run`.
- Tests, builds: `pg run -- <command>`.
- pg adds lines to its answers (a known fix, callers left behind, a skill, a repeat, others at work): act on them.
- Before your final answer: `pg finish "<done; next>" --done <steps>`.
Commands: open · find · read (a function by name: its callers, tests) · write (--tell the others, --ask the user) · run · finish · steps · ls (--changed) · mv · rm · undo. Exit 1: nothing in memory. More: `pg skill coding | projects | knowledge`.
- Real work (a feature, a fix, a refactor) starts with `pg open <project> --goal "..." --step "..." --decision "..."` in the code's folder; on earlier work, `pg open` alone. Work from the brief it prints: goal, open steps, last handoff, skills.
- An error or a problem that may have been seen before: `pg find "<error line, question or code name>"` first (fixes, skills, notes, records, code), then test your theory. Independent lookups go together: parallel calls, or one `pg batch`.
- Tests, builds, commands that need a key: `pg run -- <command>`. It tells new and old failures, flaky tests and known fixes.
- pg adds lines to its answers (a known fix, callers a change left behind, a skill, an error that keeps coming back, others at work, an outdated note). They are facts: weigh them and act.
- Other conversations may share the project: take your step (`pg steps --take <n>`), tell them what they must know (`pg write --tell "..."`). A question only the user can answer: `pg write --ask "..."`.
- Records: `pg write --decision "..." --why "..."`, `--rule "..."`, `--error "<error line>" --cause "..." --fix "..."`. Keys never go into notes: `pg write --secret "<title>" <value>`, then `$NAME` in `pg run`.
Commands: open · find · read · write · run · finish · steps · ls · mv · rm · undo · batch. Exit code 1: memory has nothing on it. More: `pg skill coding | projects | knowledge`.
Memory lives in `pg` (Paragma): this project's plan, decisions, rules, errors with their fixes, its own skills and notes, and a map of its code. All of the user's agents and computers share it. The next conversation knows only what is in it: what is not written there is lost.
- Skills: learn from your mistakes, regularly. An error that comes back, a problem met again, the way this project must be done: `pg write <project>-skills/<category>/<name> "..."`, one topic a file, saying when it applies, its evidence, the steps and the traps.
- Remove what is wrong or no longer used, never what is old but still true: notes no longer true (`pg rm`, kept in .archive/), steps that will not be done (`pg steps --drop <n>`), options the user ruled out. A changed decision is replaced, not deleted: `--decision "..." --supersedes <id>`. The user's words and the reasons for a choice stay. Unsure: keep it, or ask the user.
- Notes: many small ones in plainly named category folders, `pg write <category>/<topic> "..."`, not one big file.
- Go back to notes and skills: fix, extend, merge, move (`pg mv`); replace what turned out wrong with what is right now.

Memory lives in `pg` (Paragma): this project's plan, decisions, rules, errors with their fixes, its own skills and notes, and a map of its code. All the user's agents and computers share it. The next conversation knows only what is in it: what is not written there is lost.

Start and end:
- Real work starts with `pg open <project> --goal "..." --step "..." --decision "..."` in the code's folder; on earlier work, `pg open` alone. Work from the brief it prints.
- Always record the user's whole plan, also steps for later, and every decision they make, in their words.
- Always, before your final answer on real work: `pg finish "<what was done; what is next>" --done <step numbers>`.

While working:
- Dependent calls sent together: in pg batch use --order 1, 2, ... (same number runs together). Across calls use a fresh group, e.g. --order build42:1 then --order build42:2. MCP: order.
- An error or a problem that may have been seen before: `pg find "<error line, question or code name>"` first (memory and code), then test your theory. Independent lookups: parallel calls, or one `pg batch`.
- Before changing a function's signature, name or existence: `pg read <function>` shows its callers and the tests that reach it.
- Tests, builds, commands that need a key: `pg run -- <command>`. It tells new and old failures and flaky tests.
- pg adds lines to its answers (known fixes, callers left behind, skills, repeated errors, others at work, outdated notes). They are facts: weigh them, act.
- Other conversations on the project: take your step (`pg steps --take <n>`), tell them what they must know (`pg write --tell "..."`). A question only the user can answer: `pg write --ask "..."`.

What to write: what is worth keeping and cannot be read from the code, git or the docs. Project knowledge goes into `pg`, not your own memory.
- Records: `pg write --decision "..." --why "..."`, `--rule "..."`, `--error "<error line>" --cause "..." --fix "..."`.
- Keys (API keys, tokens, passwords) go to the project's env file, never into notes or code: `pg write --secret "<title>" <value>`. Commands get it via `pg run -- <command>` as `$NAME`, its title in capitals (`Npm Api` is `$NPM_API`).
- Notes: many small ones in plainly named category folders, `pg write <category>/<topic> "..."`.
- Skills: learn from your mistakes, regularly. An error that comes back, a problem met again, a task done again, the way this project must be done: `pg write <project>-skills/<category>/<name> "..."`, one topic a file, saying when it applies, its evidence, the steps and the traps.

Keeping it right:
- Go back to notes and skills: fix, extend, merge, move (`pg mv`).
- Remove what is wrong or no longer used, never what is old but still true: notes no longer true (`pg rm`, kept in .archive/), steps that will not be done (`pg steps --drop <n>`). An option the user ruled out is a decision, not to be proposed again: `--decision "Not <option>" --why "..."`. A changed decision is replaced, not deleted: `--decision "..." --supersedes <id>`. The user's words and the reasons for a choice stay. Unsure: keep it, or ask the user.
- Something pg wrote by itself is wrong: `pg undo`.

Commands: open · find · read · write · run · finish · steps · ls · mv · rm · undo · batch. Exit 1: nothing found. More: `pg skill coding | projects | knowledge`.

- Coordinate with `pg steps --take` and `pg write --tell`. Use `pg finish` to record an explicit handoff and completed steps. Do not mark work done without evidence.
- At the start, if personal context matters, use `pg personal find "<topic>"` and `pg personal show <id>` for current, relevant information only. Keep user-stated personal facts, tastes, likes, and dislikes in Personal Brain, not project records. Save only at the owner's request with `pg personal add - --origin stated --source "<brief source>"` (local standard input); do not collect or preload personal information. Honor existing outbound sharing permissions before sending it to a model provider.
- On an error, open a matching project skill before retrying. Read its trigger and checks, apply only the relevant approved steps, then rerun the original check. If no skill matches, use `pg find "<error or symbol>"` for known fixes and verify your own diagnosis. `pg skill repair` shows the workflow.
- Use `pg run -- <command>` for trusted builds and tests. `pg read <symbol>` shows callers and relevant tests before code changes. Parallelize independent lookups; preserve dependencies with `pg batch` and `--order`.
More: `pg skill coding`, `pg skill projects`, `pg skill knowledge`, `pg skill maintenance`.
Paragma keeps this project's decisions, rules, open work, known fixes, skills and notes. Keep project work in the linked project; do not assume notes from another project apply.
- Save useful decisions, rules and verified fixes with `pg write`. Link the reason or evidence. For a recurring task or failure, update the matching project skill rather than making a copy. Project skills live in `<project>-skills/`.
- Keep credentials out of notes, chat and command arguments. Use `pg write --secret "<title>" -` from a trusted local input when authorized.
- When personal context matters, use `pg find --user "<topic>"` and `pg read --user <id>` for only the relevant current information. Store user-stated personal facts, likes, dislikes and preferences in User, not project records. Save only at the owner's request with `pg write --user - --source "<brief source>"` (stdin); do not collect or preload. Honor existing outbound sharing permissions.
- Correct outdated records by superseding them; preserve useful history. Use `pg undo` to inspect or reverse supported automatic changes.
Paragma keeps this project's decisions, rules, open work, known fixes, skills and notes. Keep project work in the linked project; notes named `other:n3` come from a project this one is linked to (`pg link --with <project>`).
- Start a new project in its working directory with `pg open <name> --goal "..."` (add `--step` and `--decision` as needed). In an already linked project, resume with `pg open`. Read the brief and check the next open step.
- On an error, open a matching project skill before retrying. Read its trigger and checks, apply only the relevant approved steps, then rerun the original check. If no skill matches, use `pg find "<error or symbol>"` for known fixes and verify your own diagnosis.
- Use `pg run -- <command>` for trusted builds and tests. `pg read <symbol>` shows callers and relevant tests before code changes. Send independent lookups together; put commands that depend on each other in one `pg batch`, in order.
- Personal memory (`p` notes) is about the owner and holds in every project; what they say now comes first. When they state a lasting preference, correct how you work, or tell something about themselves worth knowing next time, keep it at once and say so in one line: `pg write --user "<one sentence>" --why "..."`. `--before commit` brings a rule right before such a command; add `--must` only when they call it very important. What you only conclude: `--guess`. Never keep credentials, health, or anything they ask you not to. A preference for this project alone is a project rule. More: `pg find --user "<topic>"`, `pg read --user <id>`.
- Save useful decisions, rules and verified fixes with `pg write`. Link the reason or evidence. For a recurring task or failure, update the matching project skill rather than making a copy. Project skills live in `<project>-skills/`; start one with "When: ..." and "Not when: ...", and ask the owner before a new one.
- Keep credentials out of notes, chat and command arguments. When you need one, run `pg write --secret "<title>"`: a window opens, the owner pastes it, and you use it as `$NAME` in `pg run -- <command>`.
- Coordinate with `pg steps --take` and `pg write --tell`. Record a handoff with `pg finish` only when the owner requests it. Project activity is not a handoff. Do not mark work done without evidence.
- Correct outdated records by superseding them (`--supersedes d4,d9` replaces several); preserve useful history. What `pg open` lists as possibly out of date, ask the owner about, then change it or keep it with `pg write --confirm <id>`. A decision is one sentence in your own words, the reason in `--why`. Use `pg undo` to inspect or reverse supported automatic changes.
How to use a command well: `pg <command> --help`. How things are done in this project: `pg skill`.
- Work done again, or an error that came back, belongs in a skill in `<project>-skills/`: "When: ...", "Not when: ...", then the steps. Update the one there is; ask the owner before a new one.
- Before work on a topic: `pg find "<topic>"`, then `pg read <id>` for a result in full. Before you change a function: `pg read <function>` shows its callers and tests. `api:n3` is a note of a linked project (`pg link --with <project>`). Send independent lookups together.
- Builds and tests: `pg run -- <command>`. On an error: a matching project skill first, then `pg find "<error line>"`. A known fix is a lead: check it against the code, then rerun what failed.
- Others at work here: `pg steps --take <n>`, `pg write --tell "..."`.
**The owner** (`p` notes, the same in every project; what they say now comes first)
- When they state a lasting preference, correct how you work or tell something worth knowing next time, keep it at once and say so in one line: `pg write --user "<one sentence>" --why "..."`. What you only conclude: `--guess`. For this project alone it is a project rule.
- `--before commit` brings it right before such a command; `--must` only when they call it very important.
- Never keep credentials, health, or what they ask you not to. More: `pg find --user "<topic>"`, `pg read --user <id>`.
Paragma (`pg`) keeps what one conversation should tell the next: this project's decisions, rules, steps, known fixes, skills and notes, and what the owner wants from every agent. Hooks bring much of it by themselves. Without them, run these commands yourself.
- Keep what the code does not say with `pg write`, when it happens: `--decision "<one sentence>" --why "..."`, `--rule "..."`, `--error "<line>" --cause "..." --fix "..."`, or a note: `<folder>/<name> "..."`.
- The moment they state a lasting wish, correct how you work or tell something true beyond this project, keep it, without asking, and say so in one line: `pg write --user "<one sentence>" --why "..."`. For this project alone it is a project rule. What you only conclude: `--guess`.
- What they want, what is kept about them, their taste before you design or word something: `pg find --user "<topic>"`; all of it: `pg ls --user`; one in full: `pg read p2`.
- `--before commit` brings a note right before such a command; `--must` only when they call it very important. Never keep credentials, health, or what they ask you not to.
- In a folder already linked to a project, `pg open`; read the brief and take the next step. A new project: `pg open <name> --goal "..." --step "..."`.
- Before work on a topic: `pg find "<topic>"`, then `pg read <id>` for a result in full; `pg find "<topic>" --summary` is where it stands, on one page. Before you change a function: `pg read <function>` shows its callers and tests. `api:n3` is a note of a linked project (`pg link --with <project>`). Send independent lookups together.
**The user** (personal memory: `p` notes, the same in every project and for every agent; what they say now comes first)
