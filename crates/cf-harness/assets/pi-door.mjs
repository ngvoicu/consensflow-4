// ConsensFlow 4's door into Pi, loaded for one launch with --extension.
//
// It hands Pi the text the host writes into the file named by CF4_DOOR, as a user message,
// and only while Pi is idle with nothing queued: Pi rejects a user message sent while it is
// streaming. It also adds the board's MCP server for this session, beside the person's own.
// Nothing is saved, and none of the person's Pi settings are read or changed.
import { existsSync, readFileSync, unlinkSync } from 'node:fs'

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
  const handIn = () => {
    if (context?.isIdle?.() !== true || context.hasPendingMessages?.() !== false) return
    if (!existsSync(door)) return
    let text
    try {
      text = readFileSync(door, 'utf8')
      unlinkSync(door)
    } catch {
      return
    }
    if (text.trim()) pi.sendUserMessage(text.trim())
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
