Paragma (`pg`) keeps what one conversation should tell the next: this project's decisions, rules, steps, known fixes, skills and notes, and what the user wants from every agent. Hooks bring much of it by themselves. Without them, run these commands yourself.

**Starting**
- In a folder already linked to a project, `pg open`; read the brief and take the next step. A new project: `pg open <name> --goal "..." --step "..."`.
- Before work on a topic: `pg find "<topic>"`, then `pg read <id>` for a result in full; `pg find "<topic>" --summary` is where it stands, on one page. Before you change a function: `pg read <function>` shows its callers and tests. `api:n3` is a note of a linked project (`pg link --with <project>`). Send independent lookups together.

**The user** (personal memory: `p` notes, the same in every project and for every agent; what they say now comes first)
- When they state a lasting wish, correct how you work or tell something true beyond this project, keep it at once and say so in one line: `pg write --user "<one sentence>" --why "..."`. For this project alone it is a project rule. What you only conclude: `--guess`.
- What is kept about them, their taste before you design or word something: `pg find --user "<topic>"`, all of it `pg ls --user`, one `pg read p2`.
- `--before commit` brings a note right before such a command; `--must` only when they call it very important. Never keep credentials, health, or what they ask you not to.

**Working**
- Builds and tests: `pg run -- <command>`; a benchmark: `pg run --measure "<name>" -- <command>` tells its numbers against the last time. On an error: a matching project skill first, then `pg find "<error line>"`. A known fix is a lead: check it against the code, then rerun what failed.
- Keep what the code does not say with `pg write`, when it happens: `--decision "<one sentence>" --why "..."`, `--rule "..."`, `--error "<line>" --cause "..." --fix "..."`, or a note: `<folder>/<name> "..."`. With each, twice `--asked "..."`: how the user would bring it up, in their words and language; such a message then brings it.
- Work done for the third time, an error that came back, several rules about one piece of work: write it as a skill yourself, without asking, and say so in one line. `pg write <project>-skills/<topic>/<name> "..."`: "When: ...", "Not when: ...", the steps, the traps, the check. Update the one there is before you open another. What must always hold stays a rule.
- A key: `pg write --secret "<title>"` opens a window for the owner to paste it. Use it as `$NAME` in `pg run -- <command>`. Keys never go into notes, code, chat or a command.
- The plan: `pg steps --take <n>` for the step you work on, `--move <n> --after <m>` for the order, `--ask-first <n>` for what the owner wants to be asked about. To the others at work here: `pg write --tell "..."`.
- What no longer holds is replaced, not left: `--supersedes <id>`. What `pg open` lists as possibly out of date, ask the owner about; then change it, or keep it with `pg write --confirm <id>`.

**Stopping**
- Tick off only what you checked: `pg steps --done <n>`. When the owner asks for a handoff: `pg finish "<done; next>"`.

`pg <command> --help` says how to use a command well, `pg skill` how things are done in this project, `pg setup guide` how to set up or change Paragma for the owner.
