// ConsensFlow 4's door into Pi, loaded for one launch with --extension.
//
// It hands Pi the text the host writes into the file named by CF4_DOOR, as a user message,
// and only while Pi is idle with nothing queued: Pi rejects a user message sent while it is
// streaming. It also adds the board's MCP server for this session, beside the person's own,
// and, where the board keeps the conversation (CF4_BIN), tells the host the session each
// `session_start` is in: Pi 1.9.0 reloads its extensions on `/new`, `/resume` and `/fork`
// and starts the session again, with no event of its own for a switch.
// Nothing is saved, and none of the person's Pi settings are read or changed.
import { spawn } from 'node:child_process'
import { existsSync, readFileSync, renameSync, unlinkSync } from 'node:fs'

// Tells the host the session `ctx` is in (`cf4 session-role --quiet`), and waits for nothing:
// whatever comes of it, Pi goes on.
const tellTheSession = (ctx) => {
  const cf4 = process.env.CF4_BIN
  if (!cf4 || !process.env.CF4_MEMBER) return
  try {
    // A session that is not kept (`--no-session`) is none to come back to.
    if (ctx?.sessionManager?.isPersisted?.() === false) return
    const id = ctx?.sessionManager?.getSessionId?.()
    if (typeof id !== 'string' || id.length === 0) return
    const child = spawn(cf4, ['session-role', '--quiet'], { stdio: ['pipe', 'ignore', 'ignore'], windowsHide: true })
    // A cf4 that is gone, or ends before it reads, never takes Pi down with it.
    child.on('error', () => {})
    child.stdin?.on('error', () => {})
    child.stdin?.end(JSON.stringify({ session_id: id }))
    child.unref?.()
  } catch (error) {
    console.error(`ConsensFlow: the session was not told to the board: ${error?.message ?? error}`)
  }
}

export default function consensflowDoor(pi) {
  const door = process.env.CF4_DOOR
  if (!door) return

  const mcp = process.env.CF4_MCP
  if (mcp) {
    try {
      const { name, ...config } = JSON.parse(mcp)
      pi.registerMcpServer(name, config)
    } catch (error) {
      // The board works through the cf4 command without it.
      console.error(`ConsensFlow: the board's MCP server was not added: ${error?.message ?? error}`)
    }
  }

  let context = null
  let timer = null
  const taking = `${door}.taking`
  const handIn = () => {
    if (context?.isIdle?.() !== true || context.hasPendingMessages?.() !== false) return
    if (!existsSync(door)) return
    let text
    try {
      // Atomically claim the door file before reading and unlinking so a concurrent write
      // from the host can never be unlinked unread (`ARCH-16`).
      renameSync(door, taking)
      text = readFileSync(taking, 'utf8')
      unlinkSync(taking)
    } catch {
      return
    }
    const line = text.trim()
    if (!line) return
    try {
      pi.sendUserMessage(line)
    } catch (error) {
      // Never let a transient send failure kill the delivery interval timer (`ARCH-16`).
      console.error(`ConsensFlow: Pi rejected the board's line: ${error?.message ?? error}`)
    }
  }

  pi.on('session_start', (_event, ctx) => {
    context = ctx
    if (!timer) timer = setInterval(handIn, 200)
    tellTheSession(ctx)
  })
  pi.on('session_shutdown', () => {
    if (timer) clearInterval(timer)
    timer = null
  })
}
