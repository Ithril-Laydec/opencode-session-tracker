import type { Plugin } from "@opencode-ai/plugin"
import {
  createSessionObservationPublisher,
  readProcessIncarnation,
  resolvePublisherSocket,
  UnixPublisherTransport,
} from "./publisher"

type PublisherController = {
  start(): void
  publishEvent(event: unknown): void
  stop(): void
}

export function createSessionTrackerHooks(publisher: PublisherController) {
  publisher.start()
  return {
    event: async ({ event }: { event: unknown }) => {
      publisher.publishEvent(event)
    },
    dispose: async () => {
      publisher.stop()
    },
  }
}

function currentSessionId(): string | undefined {
  const environment = process.env.OPENCODE_SESSION_ID
  if (environment) return environment
  for (let index = 0; index < process.argv.length; index++) {
    const argument = process.argv[index]!
    if (argument.startsWith("--session=")) return argument.slice("--session=".length) || undefined
    if (argument === "--session" || argument === "-s") return process.argv[index + 1]
  }
  return undefined
}

export const SessionTracker: Plugin = async ({ client, directory }) => {
  const opencode = readProcessIncarnation(process.pid)
  const kittyPid = Number(process.env.KITTY_PID)
  const kitty = Number.isSafeInteger(kittyPid) && kittyPid > 0
    ? readProcessIncarnation(kittyPid)
    : undefined
  const sessionId = currentSessionId()
  const socket = resolvePublisherSocket(process.env)
  if (!opencode || !sessionId || !socket) return {}

  return createSessionTrackerHooks(createSessionObservationPublisher({
    client: client as any,
    sessionId,
    cwd: directory,
    profile: process.env.OC_PROFILE || "personal",
    identity: { opencode, kitty: kitty ?? null },
    transport: new UnixPublisherTransport(socket),
  }))
}
