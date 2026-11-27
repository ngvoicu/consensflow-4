// Scratch extension for the CF4-13 proof: a message put in a file is handed to Pi as a user
// message through Pi's own call. Nothing is typed and the editor is not touched.
import { existsSync, readFileSync, unlinkSync } from 'node:fs'

export default function cfDoorProbe(pi) {
  const inbox = process.env.CF_PROBE_INBOX
  if (!inbox) return
  setInterval(() => {
    if (!existsSync(inbox)) return
    const text = readFileSync(inbox, 'utf8')
    unlinkSync(inbox)
    pi.sendUserMessage(text)
  }, 200)
}
