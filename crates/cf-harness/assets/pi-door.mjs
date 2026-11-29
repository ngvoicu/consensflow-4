// ConsensFlow 4's door into Pi, loaded for one launch with --extension.
//
// It hands Pi the text the host writes into the file named by CF4_DOOR, as a user message,
// and only while Pi is idle with nothing queued: Pi rejects a user message sent while it is
// streaming. It also adds the board's MCP server for this session, beside the person's own.
// And it leaves what the agent said as its turn ended in the file named by CF4_LAST_REPLY.
// Nothing is saved, and none of the person's Pi settings are read or changed.
import { existsSync, readFileSync, renameSync, rmSync, unlinkSync, writeFileSync } from 'node:fs'

// The text of the agent's last message of a run, as Pi hands the run's messages over when it
// ends. Nothing for a run that was stopped or that failed, or whose last message is no text.
export function lastReplyOf(messages) {
  if (!Array.isArray(messages)) return null
  for (let i = messages.length - 1; i >= 0; i--) {
    const message = messages[i]
    if (message?.role !== 'assistant') continue
    if (message.stopReason === 'aborted' || message.stopReason === 'error') return null
    const text = (Array.isArray(message.content) ? message.content : [])
      .filter((part) => part?.type === 'text' && typeof part.text === 'string')
      .map((part) => part.text)
      .join('\n')
      .trim()
    return text || null
  }
  return null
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

  const lastReply = process.env.CF4_LAST_REPLY
  if (lastReply) {
    pi.on('agent_end', (event) => {
      // Whatever goes wrong here is nothing to Pi: the board then says what happened
      // without the agent's words.
      try {
        const said = lastReplyOf(event?.messages)
        if (said === null) {
          rmSync(lastReply, { force: true })
          return
        }
        // Whole or not at all: whoever reads it never finds half of it.
        writeFileSync(`${lastReply}.partial`, said)
        renameSync(`${lastReply}.partial`, lastReply)
      } catch {}
    })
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
