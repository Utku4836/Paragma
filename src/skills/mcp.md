Paragma keeps what one conversation should tell the next: a project's decisions, rules, steps, known fixes, skills and notes. You reach it with these tools. Unless the app has Paragma's hooks, nothing comes by itself: call them at these moments.

**Starting**
- `pg_open` first, unless its brief is below. Read it and take the next step. A new project: `name`, `goal` and the user's plan as `steps`.
- Before work on a topic: `pg_find`, then `pg_read` with an id for a result in full. Before you change a function: `pg_read` with its name shows its callers and tests.

**Working**
- Builds and tests: `pg_run`. On an error: `pg_find` with the error line. A known fix is a lead: check it against the code, then rerun what failed.
- Keep what the code does not say with `pg_write`, when it happens: a `decision` in one sentence with its `why`, a `rule`, an `error` with `cause` and `fix`, or a note as `path` and `text`. One that no longer holds is replaced with `supersedes`. With each, `asked`: two short sentences the user would type when it should come up, in their words and language.
- Work done for the third time, an error that came back, several rules about one piece of work: write it as a skill yourself, without asking, and say so in one line. Its `path` is `<project>-skills/<topic>/<name>`, its `text` "When: ...", "Not when: ...", the steps, the traps, the check. Update the one there is before you open another.
- What the brief lists as possibly out of date, ask the user about; then change it, or keep it with `confirm`.
- A key: `pg` with `["write","--secret","<title>"]` opens a window on the user's computer for them to paste it. Use it as `$NAME` in `pg_run`. Keys never go into notes, code or the chat.
- Others at work here: `pg_steps` with `take`, `pg_write` with `tell`.

**Stopping**
- Tick off only what you checked: `pg_steps` with `done`. When the user asks for a handoff: `pg_finish`.

Every tool takes `project`, for one other than the folder's, and `budget`, the most tokens of the answer (1200). `pg_batch` runs several calls at once. `pg` runs any other command, such as `["setup","guide"]` or `["write","--help"]`. Prompts are the project's skills. The user's personal notes are not reachable here; to keep one, they run `pg write --user "..."` in a terminal.
