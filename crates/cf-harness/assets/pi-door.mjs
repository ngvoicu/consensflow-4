// ConsensFlow 4's door into Pi, loaded for one launch with --extension.
//
// It hands Pi the text the host writes into the file named by CF4_DOOR, as a user message,
// and only while Pi is idle with nothing queued: Pi rejects a user message sent while it is
// streaming. It also adds the board's MCP server for this session, beside the person's own.
// Nothing is saved, and none of the person's Pi settings are read or changed.
import { existsSync, readFileSync, renameSync, unlinkSync } from 'node:fs'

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
  })
  pi.on('session_shutdown', () => {
    if (timer) clearInterval(timer)
    timer = null
  })
}
