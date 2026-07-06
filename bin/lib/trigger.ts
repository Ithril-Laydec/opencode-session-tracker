import { join } from "path"
import { homedir } from "os"

export const POLYBAR_TRIGGER_PATH = join(
  process.env.HOME ?? homedir(),
  ".local",
  "share",
  "opencode",
  "polybar-session.trigger",
)

/**
 * Write a trigger file to notify polybar of session state changes.
 * Fire-and-forget: never throws, never blocks.
 *
 * @param path - Path to write the trigger file. Defaults to POLYBAR_TRIGGER_PATH.
 */
export function touchPolybarTrigger(path: string = POLYBAR_TRIGGER_PATH): void {
  if (!path) return
  Bun.write(path, "").catch(() => {
    // silently ignore all errors (missing dirs, permissions, etc.)
  })
}
