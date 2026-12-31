# Project files

Keep audio, images, PDFs, source and other originals alongside a project's notes. A **file reference** belongs to its owner note in one project. A human-readable filename is not an access grant. Ordinary Project or User note permissions do not include file originals.

## Add and find

From a linked project, keep one or more files with a note:

```sh
pg write research/sources --file report.pdf --file interview.wav --file sketch.png
pg write research/sources --file model.py --attach
```

`--attach` keeps a text file itself; without it, the text becomes the note. Unknown formats can be kept and described; Paragma does not execute them.

```sh
pg ls --files
pg find --files "meeting"
pg read --attachment '<file-reference>#page=2'
```

When the matches do not all fit in `--budget`, the last line says how many were left out and how to see them. A reference is never shortened: if not even one row fits, the first reference is shown alone, or only the number of matches.

The source line includes the revision. Keep the whole `file:…@…#…` citation for later. The same reference remains valid after an authorized rename; an old revision is opened only when its original bytes are available. See [file previews](file-previews.md) for selecting a line, a page or a part of an image or recording.

## Edit or move

```sh
pg write '<file-reference>' --title "Quarterly review" --description "Approved source, second half of the year"
pg mv '<file-reference>' sources/review.pdf
```

A description says what the file is, in words you would search for; `pg find` and `pg find --files` look in it. Describe an image or a recording after opening it. The file itself does not change. Keeping a changed file under the same name again adds a new version; the older one stays readable. Moving a file changes its path within the project; the bytes stay in managed storage. A move cannot overwrite an existing destination, cross projects or silently change formats. Editing the owner note keeps its file cards intact.

When restore or sync preserves two conflicting versions of an owner note, Paragma does not choose one silently. Inspect the two Markdown records by path and keep copies of both before reconciling. Move the unwanted duplicate to the project archive by its exact note path (not the shared ID), then reopen the surviving reference.

### Keep a shared rule attachment readable (2.0.7)

After folder sync, an ordinary note and the project's `rules.md` can point to the **same file** if two devices attached the same filename and bytes independently. Check the link destinations, relative to each note: matching names alone aren't enough. Moving the ordinary note's file can break the rule's link even though the moved bytes still exist.

**Before moving:** keep the shared file in place. Read the **ordinary note's** file reference with `pg read --attachment "<file-reference>"`; `rules.md` may not have a usable reference of its own. On the rule card, use the main line's `hash` for the current edition or the matching nested `v1`, `v2`, … line's hash for a historical edition. The revision after `@` in the read's `Source:` line should match. Use a retained `@revision` if needed; don't guess a reference. If `Source:` or `File:` is missing, raise `--budget` and read again.

To keep an independent copy in another folder, choose a **fresh owner note** there. For example, if `collection/sources` hasn't been used, substitute the actual local path from `File:`:

```sh
pg write collection/sources --file "/path/shown/by/pg/evidence.txt" --attach
```

This copy has its own reference; later edits aren't shared. **After an accidental move:** only if the revision and contents match, copy the bytes from the reported local `File:` back to the rule's **missing link destination**. If they don't match, stop and look for the matching edition or backup. Never overwrite an existing file or move the remaining copy. Run your normal sync and verify the rule's link on the other device.

## Edit a selected file through local MCP

Local stdio editing is off unless the owner adds grants to that client's launch command. A read grant never implies an edit grant. Pin the exact project, then repeat `--file-mutation OPERATION=REFERENCE` for each desired pair (supported operations are `annotate`, `relocate` and `revise`):

```sh
pg -p atlas mcp --file-mutation 'annotate=file:n1:<file-id>'
```

Call `pg_file_edit_state` with `scope: "project"`, `project: "atlas"` and the exact `reference`. It returns an `expected` value and the operations granted for that file, not the original. Use that value with the same selection and a `change` in `pg_file_edit`, for example `{"operation":"annotate","title":"Reviewed source"}`. Read the state again after a change. Stale state is rejected instead of silently replacing another edit.

`relocate` takes a project-relative `destination` and changes the logical path only; the existing bytes stay attached to the owner and are not moved into a syncable directory. `revise` takes bounded UTF-8 `text`, retaining the prior revision. Both follow the same local format and scoping rules as the CLI. Owner-local CLI or TUI is required to import originals. Local edit grants never include User memory. Remove the launch option and restart the client to revoke it. These grants scope the typed file tools; they are not a sandbox for a client that already has shell or filesystem access.
