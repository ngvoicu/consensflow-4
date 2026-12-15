// ConsensFlow 4's door into Pi, loaded for one launch with --extension.
//
// It hands Pi the text the host writes into the file named by CF4_DOOR, as a user message,
// and only while Pi is idle with nothing queued: Pi rejects a user message sent while it is
// streaming. It also adds the board's MCP server for this session, beside the person's own,
// and, where the board keeps the conversation (CF4_BIN), tells the host the session each
// `session_start` is in: Pi 1.9.0 reloads its extensions on `/new`, `/resume` and `/fork`
// and starts the session again, with no event of its own for a switch. For a Chief, a lead or a
// Counsel (CF4_TURN), it hands each turn, as it starts, what changed of the team since the
// session was last told (`cf4 session-role --turn`).
// CF4_DOOR and CF4_MCP are taken out of Pi's environment as they are read: another Pi started
// from this one (a sub-agent of an extension's) gets neither this door's lines nor the board's MCP
// server. It still inherits CF4_MEMBER, so a `cf4` it runs acts as this team member.
// Nothing is saved, and none of the person's Pi settings are read or changed.
import { spawn } from 'node:child_process'
import { existsSync, readFileSync, renameSync, unlinkSync } from 'node:fs'

// How long a turn waits for its team news: longer than cf4 gives itself (2 s) for asking the
// board, writing the news and saying it was handed on, so that news cf4 says it handed on is
// never dropped here for lateness.
const TURN_NEWS_MS = 3000

// The team news for the turn that starts (`cf4 session-role --turn`), as the text its answer
// holds; nothing where there is none, or where cf4 is missing, fails, is slow or says what is no
// answer. Never throws, and never keeps Pi waiting past TURN_NEWS_MS.
const turnNews = (ctx) =>
  new Promise((resolve) => {
    const cf4 = process.env.CF4_BIN
    if (!cf4 || !process.env.CF4_MEMBER) return resolve(undefined)
    let settled = false
    let child = null
    const done = (content) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      resolve(typeof content === 'string' && content.length > 0 ? content : undefined)
    }
    const timer = setTimeout(() => {
      try {
        child?.kill()
      } catch {}
      done(undefined)
    }, TURN_NEWS_MS)
    try {
      // The session, where it is kept, so that the board hears one begun anew first.
      let event = {}
      if (ctx?.sessionManager?.isPersisted?.() !== false) {
        const id = ctx?.sessionManager?.getSessionId?.()
        if (typeof id === 'string' && id.length > 0) event = { session_id: id }
      }
      child = spawn(cf4, ['session-role', '--turn'], { stdio: ['pipe', 'pipe', 'ignore'], windowsHide: true })
      let out = ''
      child.stdout?.setEncoding?.('utf8')
      child.stdout?.on('data', (chunk) => {
        out += chunk
      })
      child.on('error', () => done(undefined))
      child.on('close', () => {
        try {
          done(JSON.parse(out)?.hookSpecificOutput?.additionalContext)
        } catch {
          done(undefined)
        }
      })
      child.stdin?.on('error', () => {})
      child.stdin?.end(JSON.stringify(event))
    } catch {
      done(undefined)
    }
  })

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

// This launch's CF4_DOOR and CF4_MCP. They are kept on `globalThis`, not in this module: Pi runs
// the door again in the same process on `/new`, `/resume`, `/fork` and `/reload`, the last from a
// module read anew.
const LAUNCH = Symbol.for('consensflow4.door')
const takeLaunch = () => {
  const { CF4_DOOR: door, CF4_MCP: mcp } = process.env
  delete process.env.CF4_DOOR
  delete process.env.CF4_MCP
  if (door) globalThis[LAUNCH] = { door, mcp }
  return globalThis[LAUNCH] ?? {}
}

export default function consensflowDoor(pi) {
  const { door, mcp } = takeLaunch()
  if (!door) return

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
  if (process.env.CF4_TURN === '1') {
    // Pi 1.9.1's `before_agent_start` (its docs/extensions.md): a returned message is added to
    // the run and sent to the model; `display: false` leaves it off the screen.
    pi.on('before_agent_start', async (_event, ctx) => {
      const content = await turnNews(ctx ?? context)
      if (!content) return undefined
      return { message: { customType: 'consensflow-team', content, display: false } }
    })
  }
  pi.on('session_shutdown', () => {
    if (timer) clearInterval(timer)
    timer = null
  })
}
