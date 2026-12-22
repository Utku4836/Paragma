// Paragma for OpenCode: gives the agent what the project's memory holds for
// the moment. Made by `pg setup opencode --hooks`; a new pg writes it again.
import { spawn } from "node:child_process"

const PG = "{{pg}}"
// what a conversation was given stays with every later call of the model
const KEPT = 12
const EDITS = { edit: "Edit", write: "Write", patch: "apply_patch", apply_patch: "apply_patch" }

const SHELLS = { bash: "Bash", shell: "Bash" }

function ask(event) {
  return new Promise((done) => {
    const quiet = () => done(undefined)
    try {
      const pg = spawn(PG, ["hook", "opencode"], { stdio: ["pipe", "pipe", "ignore"], timeout: 5000, windowsHide: true })
      let out = ""
      pg.on("error", quiet)
      pg.stdin.on("error", quiet)
      pg.stdout.on("data", (part) => (out += part))
      pg.on("close", () => {
        try {
          done(out ? JSON.parse(out) : undefined)
        } catch {
          quiet()
        }
      })
      pg.stdin.end(JSON.stringify(event))
    } catch {
      quiet()
    }
  })
}

export default {
  id: "paragma",
  async setup(ctx) {
    const cwd = ctx.location.directory
    const given = new Map()
    const tell = async (session, name, more) => {
      const answer = await ask({ hook_event_name: name, session_id: session, cwd, ...more })
      const text = answer?.context
      if (text) given.set(session, [...(given.get(session) ?? []), text].slice(-KEPT))
      return answer
    }
    const start = async (session, source) => {
      if (given.has(session)) return
      given.set(session, [])
      let child = false
      try {
        const info = await ctx.session.get({ sessionID: session })
        child = Boolean(info?.parentID ?? info?.data?.parentID)
      } catch {}
      await tell(session, child ? "SubagentStart" : "SessionStart", { source })
    }
    const input = (event) => {
      const i = event.input ?? {}
      return {
        file_path: i.filePath ?? i.path ?? i.file_path,
        command: i.command ?? i.patchText ?? i.patch,
        old_string: i.oldString,
        new_string: i.newString,
        content: i.content,
      }
    }

    await ctx.session.hook("prompt", async (event) => {
      await start(event.sessionID, "startup")
      await tell(event.sessionID, "UserPromptSubmit", { prompt: event.prompt.text })
    })
    await ctx.session.hook("context", async (event) => {
      await start(event.sessionID, "startup")
      for (const text of given.get(event.sessionID) ?? []) event.system.push({ type: "text", text })
    })
    await ctx.session.hook("compaction", async (event) => {
      given.delete(event.sessionID)
      await start(event.sessionID, "compact")
    })
    await ctx.tool.hook("execute.before", async (event) => {
      const tool = EDITS[event.tool] ?? SHELLS[event.tool]
      if (!tool) return
      const answer = await tell(event.sessionID, "PreToolUse", { tool_name: tool, tool_input: input(event) })
      if (answer?.deny) throw new Error(answer.deny)
    })
    await ctx.tool.hook("execute.after", async (event) => {
      const tool = EDITS[event.tool] ?? SHELLS[event.tool]
      if (!tool) return
      const failed = event.status === "error"
      await tell(event.sessionID, failed ? "PostToolUseFailure" : "PostToolUse", {
        tool_name: tool,
        tool_use_id: event.callID,
        tool_input: input(event),
        tool_response: event.result,
        error: failed ? String(event.error?.message ?? "failed") : undefined,
      })
    })
  },
}
