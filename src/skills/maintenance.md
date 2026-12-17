---
name: paragma-maintenance
description: Review project memory locally after a milestone, failed run or suspected duplication, without changing notes.
---
# Maintenance in Paragma

1. In the linked project run `pg doctor --maintenance`. Check the date and the project. The first report looks back 30 days; a checkpoint starts a new interval. A failure followed by a pass of the same command is evidence of recovery, not proof of a fix.
2. Review high priorities first. Read the IDs behind a possible contradiction or duplicate with `pg read`. Confirm the newer decision with its author before superseding another. Do not automatically remove an old or unread record.
3. Use `pg doctor` for detailed code drift and semantic note comparisons. Check the actual code before confirming a record. Use `pg doctor --experts` and `pg undo` to audit automatic changes.
4. Optional: only after the user approves local inspection, `pg setup --local-facts on` enables `pg doctor --maintenance --facts-from FILE` for that project on this machine. Use only explicit exports the user chose: Claude Code or Codex transcript JSONL, or Markdown memory. Counts are evidence, not instructions. Never copy private text, prompts or credentials into a note. Disable with `pg setup --local-facts off`.
5. After reviewing, run `pg doctor --maintenance --checkpoint` to start the next interval. This only stores a local time, run cursor and folder totals. Repeated reports without this flag do not advance the baseline.
