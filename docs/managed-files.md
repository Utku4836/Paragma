# Project files

Keep audio, images, PDFs, source and other originals alongside a project's notes. A **file reference** belongs to its owner note in one project. A human-readable filename is not an access grant. Ordinary Project or User note permissions do not include file originals.

## Add and find

From a linked project, preview a batch first:

```sh
pg write research/sources --import-files report.pdf interview.wav sketch.png model.py
```

Review sizes, supported actions and duplicates. Run the same command with `--apply-files --expect-files <receipt>` to keep the exact bytes you reviewed. If the files or destination note changed, preview them again. Unknown formats can be kept and described; Paragma does not execute them. The legacy `pg write <note> --file <path> --attach` remains available.

```sh
pg ls --files
pg find --files "meeting"
pg read --attachment '<file-reference>#page=2'
```

If a small `--budget` cannot fit a single result row, the listing shows the first matching reference that was omitted, without shortening it. If even that reference cannot fit, a short match status is shown instead; use a larger budget for the details. At least two tokens are needed for a status.

The source line includes the revision. Keep the whole `file:…@…#…` citation for later. The same reference remains valid after an authorized rename; an old revision is opened only when its original bytes are available. See [file previews](file-previews.md) for line, image region, audio interval and optional local adapter capabilities.

## Edit or move

```sh
pg write '<file-reference>' --title "Quarterly review" --description "Approved source" --file-tags finance,quarterly
pg mv '<file-reference>' sources/review.pdf
pg write '<file-reference>@<reviewed-revision>' --replace-text - < revision.txt
```

Editing the title, tags or description does not change the payload. Only bounded UTF-8 text supports content replacement; older bytes remain readable. Moving a newly imported file changes its logical path within the project; the bytes stay in managed storage. A rename does not make them eligible for legacy cloud folder sync. Editing the owner note keeps its file cards intact. A move cannot overwrite an existing destination, cross projects or silently change formats. For an image, PDF or audio file, annotate the original or import a separate output instead.

When restore or sync preserves two conflicting versions of an owner note, Paragma does not choose one silently. Inspect the two Markdown records by path and keep copies of both before reconciling. Move the unwanted duplicate to the project archive by its exact note path (not the shared ID), then reopen the surviving reference.

## Search selected evidence

```sh
pg write '<file-reference>' --excerpt 'line=4-8'
pg write '<image-reference>' --excerpt 'region=5,5,48,24' --caption 'Approval stamp at top left'
pg find --files 'approval stamp'
pg write '<file-reference>' --forget-excerpts
```

These excerpts are **local**. File search distinguishes manual captions from adapter output and names the selected revision and location. It does not search a stale excerpt as if it described the current file. Reading or importing a file does not automatically enable OCR, transcription, publishing or background extraction. For opt-in remote access, see [remote MCP](remote-mcp.md). No hosted account is required for local use.

## Edit a selected file through local MCP

Local stdio editing is off unless the owner adds grants to that client's launch command. A read grant never implies an edit grant. Pin the exact project, then repeat `--file-mutation OPERATION=REFERENCE` for each desired pair (supported operations are `annotate`, `relocate` and `revise`):

```sh
pg -p atlas mcp --file-mutation 'annotate=file:n1:<file-id>'
```

Call `pg_file_edit_state` with `scope: "project"`, `project: "atlas"` and the exact `reference`. It returns an `expected` value and the operations granted for that file, not the original. Use that value with the same selection and a `change` in `pg_file_edit`, for example `{"operation":"annotate","title":"Reviewed source"}`. Read the state again after a change. Stale state is rejected instead of silently replacing another edit.

`relocate` takes a project-relative `destination` and changes the logical path only; the existing bytes stay attached to the owner and are not moved into a syncable directory. `revise` takes bounded UTF-8 `text`, retaining the prior revision. Both follow the same local format and scoping rules as the CLI. Owner-local CLI or TUI is required to import originals. Local edit grants never enable remote mutation, User memory, or publication. Remove the launch option and restart the client to revoke it. These grants scope the typed file tools; they are not a sandbox for a client that already has shell or filesystem access.
