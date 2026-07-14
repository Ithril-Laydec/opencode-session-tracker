import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"
import { describe, expect, test } from "bun:test"

const projectRoot = join(import.meta.dir, "..", "..")
const legacyRuntimePaths = [
  "bin/lib/db.ts",
  "bin/lib/schema.ts",
  "bin/lib/writers.ts",
  "bin/lib/trigger.ts",
]
const packagedRuntimePaths = [
  "plugin.ts",
  "publisher.ts",
  "bin/sessions-track",
  "bin/st",
  "bin/lib/cli.ts",
  "bin/lib/core.ts",
  "bin/lib/details.ts",
  "bin/lib/rpc.ts",
  "bin/lib/types.ts",
  "bin/lib/ui.ts",
]

function readProjectFile(path: string): string {
  return readFileSync(join(projectRoot, path), "utf8")
}

describe("N8e legacy ownership removal", () => {
  test("packages the RPC and publisher runtime graph without legacy writer artifacts", async () => {
    const child = Bun.spawn({
      cmd: ["npm", "pack", "--dry-run", "--json", "--ignore-scripts"],
      cwd: projectRoot,
      stdout: "pipe",
      stderr: "pipe",
    })
    const [exitCode, stdout, stderr] = await Promise.all([
      child.exited,
      new Response(child.stdout).text(),
      new Response(child.stderr).text(),
    ])

    expect(exitCode).toBe(0)
    expect(stderr).toBe("")
    const manifest = JSON.parse(stdout) as Array<{ files: Array<{ path: string }> }>
    const paths = manifest[0]!.files.map((file) => file.path)
    for (const runtimePath of packagedRuntimePaths) {
      expect(paths).toContain(runtimePath)
    }
    for (const legacyPath of legacyRuntimePaths) {
      expect(paths).not.toContain(legacyPath)
    }
  })

  test("keeps live ownership in the publisher and daemon RPC paths", () => {
    for (const legacyPath of legacyRuntimePaths) {
      expect(existsSync(join(projectRoot, legacyPath))).toBe(false)
    }

    const runtimeSources = packagedRuntimePaths.map(readProjectFile).join("\n")
    expect(runtimeSources).not.toContain("session-tracker.db")
    expect(runtimeSources).not.toContain("polybar-session.trigger")
    expect(runtimeSources).not.toContain("wait_state")
    expect(runtimeSources).not.toContain("terminal_open")
    expect(readProjectFile("plugin.ts")).toContain("createSessionTrackerPlugin")
    expect(readProjectFile("publisher.ts")).toContain("createSessionObservationPublisher")
    expect(readProjectFile("bin/sessions-track")).toContain("UnixReconcilerRpcClient")

    const readOnlyDetails = readProjectFile("bin/lib/details.ts")
    expect(readOnlyDetails).toContain('new Database(OPENCODE_DB_PATH, { readonly: true })')
    for (const runtimePath of packagedRuntimePaths.filter((path) => path !== "bin/lib/details.ts")) {
      expect(readProjectFile(runtimePath)).not.toContain("bun:sqlite")
    }
  })
})
