---
name: paragma-coding
description: Use when changing code with Paragma memory - finding where things are, the rules and past errors for a function, running tests, recording a fix.
---
# Coding with Paragma

## Find your way
- The brief of `pg open` already lists the rules and past errors for the task, the likely code, the test command and what changed since the last conversation. Start from it.
- The map: `pg ls --code` (folders and files with their functions; `[1 rule: r3; 1 error: e12]` marks code memory has notes on), `pg ls <code folder>/`, `pg ls <file>` (every function with its lines).
- One function instead of a whole file: `pg read <file>#Function` (`Type.Method` for a method), or `pg read <file>:40-60`. It shows the notes about that function too.
- Several things to look up: send them together, not one per turn. Either parallel tool calls, or one `pg batch` with all of them:
  one command a line on its input (`printf 'find "refund window"
read e12
read Refund
' | pg batch`), or JSON: `pg batch '[["find", "refund window"], ["read", "e12"]]'` (MCP: one `pg_batch` call with `calls`). Those that only look run side by side; one that writes waits for those before it, so a later command sees it. Each answers under its own line.
- Group what belongs together: one `pg open` with every step and decision of the plan (`--step` and `--decision` repeated), one `pg write` per record, one `pg finish` only if the owner asks for a handoff; many answers of the user at once: `pg write --answers '[{"question": "2", "answer": "..."}]'`.
- A code name or a file in `pg find` (`pg find Refund`, `pg find payments/refund.go`) finds the code itself first, with its notes.
- Shaders and queries kept in strings (`/* wgsl */` or `glsl`, `sql`, `gql` tags) are code too: `pg find groundAt` finds `sea.ts#SEA_SHADER.groundAt`. So are SQL, GraphQL and Protobuf files, Dockerfile stages and CI jobs.
- Documents have sections: `docs:` in the brief and `[doc]` in `pg find` name the one to read; `pg read README.md#Install` reads only it.

## Before and after a change
- What reaches a function before you change it: `pg read Refund` (or `pg read payments/refund.go#Refund`): its code, who calls it, which tests reach it, the notes about it.
- After changing a signature, renaming or removing something: pg says the callers left as they were at your next pg command, whatever it is (it looks in the background after each command; no hooks needed), and `pg run` and `pg finish` say them too. `pg ls --changed` lists what changed since the last commit, the callers left as they were (`not updated:`) and the tests to run. Callers it is sure of come first; `by name only` ones may call another function of that name: check them. `named outside a function` are lines that use it at a file's top level or pass it as a callback. A common method name (`push`, `get`) called on what may be another type is counted, not listed. A shader struct, GraphQL or Protobuf type or SQL table whose fields changed lists the other code that names it or its old fields (possible).
- Each is said once (`<function>: its signature changed; not updated: ...`). Update those callers, or say in the handoff why not.

## Libraries
- Not sure how a library is called at the version this project locks? `pg find "<library> <names>"` (`pg find "tree_sitter Parser set_language"`): the real signature, its doc and example, the feature it needs and whether it is on, deprecation, its source file. From the source already on this computer (Rust, npm, Go, Python), no guessing from older versions.
- `pg read <path>` (`pg read tree_sitter::Parser::set_language`) shows it with its code.
- A build that fails on a name the library does not have: `pg run` adds `library: ... has no X; it has Y` with the right signature.
- The brief: `libraries:` the ones the goal names, `upgraded:` what changed in what this code calls after an upgrade.

## Test
- `pg run -- <test command>` instead of running it directly: failing tests marked new, failing already or flaky; each error line with the function it points at, the values an assertion compared (long ones cut to where they differ), the project's own stack frames, and the fix memory has (from this project or another). The same errors as your last run are said in one line. Fixed tests are named too. It exits with the command's exit code.
- The numbers of tests are the test tool's own when it says them (`(node's count)`, cargo, pytest, jest, vitest, mocha, dotnet); else pg counts the lines. `pg run --json -- <command>` gives the counts, the failing tests, the error lines and the run's log file to a script.
- `how it runs here:` in the brief: the test, build and check commands that passed in this project. Use them as they are.
- The brief names the tests to run first for the likely code (`go test ./payments/`).
- Any command that needs a key: `pg run -- curl -H "Authorization: Bearer $STRIPE_TEST" ...`. `$NAME` is put in on every system; the value never shows.

## Errors
- `pg run` shows the output made short (errors whole, warnings grouped, repeats and progress counted, a library's frames counted; lines that differ in a value or a name are kept apart); a failure names the file with all of it (each run its own) and the lines of its errors: read only those.
- A failure memory knows: `pg run` prints `known: e12 ... fix: ...`. Read it: `pg read e12`.
- Fixed something that was not obvious: `pg write --error "<the error line as printed>" --cause "..." --fix "..."`. Without `--files`, the file and function in the error line are linked. The same error again is counted, not duplicated.
- When a test that failed passes and memory has no fix for its error, pg writes a draft record by itself: the error and the change that fixed it (the functions changed after the failing run). Say why and it is kept: `pg write --error "<the line>" --cause "..."` (`--fix` to change the fix). A draft is offered as `known:` for 14 days, marked as a draft; not worth keeping: `pg undo <number>` (the number is in the line that told it).
- A test that failed and passed with the same code (no change in between) is flaky: pg writes a draft record of it once. Why it fails: `pg write --error "flaky test: ..." --cause "..."`; not flaky: `pg undo <number>`.
- A known error that keeps coming back (its fix shown in several conversations, or written again and again) is said with its count: that is a lesson. Keep it as one of the project's skills (below). A known fix whose tests still fail at your handoff gets a dated line on its record.
- `may be outdated since it was written: ...` on a note: the code it names is gone, or its signature changed. Check it before relying on it; still right: `pg write --confirm <id>`, else change or remove it. `pg doctor` lists every such note.

## Lessons: the project's skills
- The project keeps its own skills in `<project>-skills/` (made with the project): what its conversations learned to do here. The brief names them; `pg find` searches them; `pg run` names the one about a failing error (`skill: pg read ...`); `pg skill <name>` or `pg read <path>` reads one.
- Learn from your mistakes, regularly. An error that comes back, a problem met again and again, a way this project must be done (a build quirk, a release routine, a test that needs a setup): `pg write <project>-skills/<category>/<name> "..."`. One topic a file, in category folders (`release/publish`, `build/windows-linker`), plainly named; never one file for everything.
- What a skill holds: when it applies (the symptom, the error line, the files), what to do (the steps), the trap (what not to do and what happens then), and why it is so (the errors and tests it comes from: `e12`, `TestRefund`). A rule is one sentence that always holds; a skill is a way of doing something.
- Keep them current: when a skill turns out wrong or old, write it again with what is right now and without what is not (pg keeps the old version: `pg undo`). Solved something no skill had, and it belongs to this project: write it.
- A skill names code that is gone: the brief says so; check it.

## When the owner asks for a handoff
- `pg finish "<what was done; what is next>"` lists the functions you changed and the rules and notes about them (and about the code that calls them). Check your change against those rules.

Projects and handoffs: `pg skill projects`. Rules and decisions: `pg skill knowledge`.
