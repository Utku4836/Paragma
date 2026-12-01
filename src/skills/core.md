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
