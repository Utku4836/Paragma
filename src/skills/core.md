Memory lives in `pg` (Paragma): this project's plan, decisions, rules, errors with their fixes, its own skills and notes, and a map of its code. All of the user's agents and computers share it. The next conversation knows only what is in it: what is not written there is lost.

Start and end:
- Real work (a feature, a fix, a refactor) starts with `pg open <project> --goal "..." --step "..." --decision "..."` in the code's folder; on earlier work, `pg open` alone. Work from the brief it prints: goal, open steps, last handoff, skills.
- Always record the user's whole plan, also steps for later, and every decision they make, in their words.
- Always, before your final answer on real work: `pg finish "<what was done; what is next>" --done <step numbers>`.

While working:
- An error or a problem that may have been seen before: `pg find "<error line, question or code name>"` first (fixes, skills, notes, records, code), then test your theory. Independent lookups go together: parallel calls, or one `pg batch`.
- Before changing a function's signature, name or existence: `pg read <function>` shows its callers and the tests that reach it.
- Tests, builds, commands that need a key: `pg run -- <command>`. It tells new and old failures, flaky tests and known fixes.
- pg adds lines to its answers (a known fix, callers a change left behind, a skill, an error that keeps coming back, others at work, an outdated note). They are facts: weigh them and act.
- Other conversations may share the project: take your step (`pg steps --take <n>`), tell them what they must know (`pg write --tell "..."`). A question only the user can answer: `pg write --ask "..."`.

What to write: what is worth keeping and cannot be read from the code, git or the docs. Project knowledge goes into `pg`, not your own memory.
- Records: `pg write --decision "..." --why "..."`, `--rule "..."`, `--error "<error line>" --cause "..." --fix "..."`. Keys never go into notes: `pg write --secret "<title>" <value>`, then `$NAME` in `pg run`.
- Notes: many small ones in plainly named category folders, `pg write <category>/<topic> "..."`, not one big file.
- Skills: learn from your mistakes, regularly. An error that comes back, a problem met again, the way this project must be done: `pg write <project>-skills/<category>/<name> "..."`, one topic a file, saying when it applies, its evidence, the steps and the traps.

Keeping it right:
- Go back to notes and skills: fix, extend, merge, move (`pg mv`); replace what turned out wrong with what is right now.
- Remove what is wrong or no longer used, never what is old but still true: notes no longer true (`pg rm`, kept in .archive/), steps that will not be done (`pg steps --drop <n>`), options the user ruled out. A changed decision is replaced, not deleted: `--decision "..." --supersedes <id>`. The user's words and the reasons for a choice stay. Unsure: keep it, or ask the user.
- Something pg wrote by itself is wrong: `pg undo`.

Commands: open · find · read · write · run · finish · steps · ls · mv · rm · undo · batch. Exit code 1: memory has nothing on it. More: `pg skill coding | projects | knowledge`.
