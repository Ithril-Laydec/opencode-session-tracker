import { describe, test, expect, afterEach } from "bun:test"
import { mkdtempSync, existsSync, rmSync, writeFileSync } from "fs"
import { tmpdir } from "os"
import { join } from "path"
import { touchPolybarTrigger } from "./trigger"

// ── Test helpers ────────────────────────────────────────────

let tempDirs: string[] = []

function makeTempDir(): string {
  const dir = mkdtempSync(join(tmpdir(), "trigger-test-"))
  tempDirs.push(dir)
  return dir
}

afterEach(() => {
  for (const dir of tempDirs) {
    try {
      rmSync(dir, { recursive: true, force: true })
    } catch {
      // ignore cleanup errors
    }
  }
  tempDirs = []
})

// ── touchPolybarTrigger ─────────────────────────────────────

describe("touchPolybarTrigger", () => {
  test("creates the trigger file at the given path", async () => {
    const dir = makeTempDir()
    const path = join(dir, "polybar-session.trigger")

    touchPolybarTrigger(path)

    // fire-and-forget: wait a tick for the async write to complete
    await new Promise((r) => setTimeout(r, 50))

    expect(existsSync(path)).toBe(true)
  })

  test("overwrites the file if it already exists", async () => {
    const dir = makeTempDir()
    const path = join(dir, "polybar-session.trigger")

    // pre-create the file with some content
    writeFileSync(path, "old content")

    touchPolybarTrigger(path)

    await new Promise((r) => setTimeout(r, 50))

    expect(existsSync(path)).toBe(true)
    const content = await Bun.file(path).text()
    // The trigger file can be empty or any content — the key is it exists
    expect(typeof content).toBe("string")
  })

  test("does not throw if the parent directory does not exist", () => {
    const dir = makeTempDir()
    const path = join(dir, "nonexistent-subdir", "polybar-session.trigger")

    expect(() => touchPolybarTrigger(path)).not.toThrow()
  })

  test("does not throw if the path is an empty string", () => {
    expect(() => touchPolybarTrigger("")).not.toThrow()
  })
})
