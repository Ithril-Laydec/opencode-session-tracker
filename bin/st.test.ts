import { afterEach, describe, expect, test } from "bun:test"
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"

const projectRoot = join(import.meta.dir, "..")
const temporaryDirectories: string[] = []

afterEach(async () => {
  await Promise.all(temporaryDirectories.splice(0).map((directory) => rm(directory, { force: true, recursive: true })))
})

async function temporaryDirectory(): Promise<string> {
  const directory = await mkdtemp(join(tmpdir(), "session-tracker-st-"))
  temporaryDirectories.push(directory)
  return directory
}

async function runWrapper(launchLine: string, launchCwd?: string): Promise<{
  exitCode: number
  stdout: string
  stderr: string
  launcherLog: string
}> {
  const directory = await temporaryDirectory()
  const launcherLog = join(directory, "launcher.log")
  const sessionsTrack = join(directory, "sessions-track")
  const launcher = join(directory, "launcher")
  if (launchCwd) await mkdir(launchCwd, { recursive: true })
  await writeFile(sessionsTrack, `#!/usr/bin/env bash
set -euo pipefail
while (($#)); do
  if [[ $1 == --launch-file ]]; then
    printf '%s' "$ST_LAUNCH_LINE" > "$2"
    exit 0
  fi
  shift
done
`)
  await writeFile(launcher, `#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "cwd=$PWD" >> "$ST_LAUNCHER_LOG"
printf '%s\n' "OC_PROFILE=$OC_PROFILE" "args=$*" >> "$ST_LAUNCHER_LOG"
`)
  await chmod(sessionsTrack, 0o755)
  await chmod(launcher, 0o755)

  const child = Bun.spawn({
    cmd: ["script", "-qec", "bash bin/st", "/dev/null"],
    cwd: projectRoot,
    env: {
      ...process.env,
      PATH: `${directory}:${process.env.PATH ?? ""}`,
      ST_LAUNCH_LINE: launchLine,
      ST_LAUNCHER_LOG: launcherLog,
      SESSIONS_TRACK_LAUNCHER: launcher,
    },
    stdout: "pipe",
    stderr: "pipe",
  })
  const [exitCode, stdout, stderr] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ])
  const logFile = Bun.file(launcherLog)
  return {
    exitCode,
    stdout,
    stderr,
    launcherLog: await logFile.exists() ? await logFile.text() : "",
  }
}

describe("st launch-file consumer", () => {
  test("keeps an empty cwd between the session ID and profile", async () => {
    const result = await runWrapper("ses_demo\t\tgentle-ai\n")

    expect(result.exitCode).toBe(0)
    expect(result.launcherLog).toContain(`cwd=${projectRoot}`)
    expect(result.launcherLog).toContain("OC_PROFILE=gentle-ai")
    expect(result.launcherLog).toContain("args=--session ses_demo")
    expect(result.stdout).not.toContain("\u001b]7;file://")
  })

  test("preserves ordinary fields and paths containing spaces", async () => {
    const directory = await temporaryDirectory()
    const pathWithSpaces = join(directory, "project with spaces")
    const result = await runWrapper(`ses_space\t${pathWithSpaces}\tpersonal\n`, pathWithSpaces)

    expect(result.exitCode).toBe(0)
    expect(result.launcherLog).toContain(`cwd=${pathWithSpaces}`)
    expect(result.launcherLog).toContain("OC_PROFILE=personal")
    expect(result.launcherLog).toContain("args=--session ses_space")
  })

  test("keeps the existing personal fallback for an empty trailing profile", async () => {
    const result = await runWrapper("ses_empty_profile\t/tmp\t\n")

    expect(result.exitCode).toBe(0)
    expect(result.launcherLog).toContain("OC_PROFILE=personal")
    expect(result.launcherLog).toContain("args=--session ses_empty_profile")
  })

  test("rejects a launch line with no tab delimiters", async () => {
    const result = await runWrapper("ses_malformed\n")

    expect(result.exitCode).not.toBe(0)
    expect(result.launcherLog).toBe("")
    expect(result.stdout).not.toContain("\u001b]7;file://")
  })

  test("rejects a launch line with only one tab delimiter", async () => {
    const result = await runWrapper("ses_malformed\t/tmp\n")

    expect(result.exitCode).not.toBe(0)
    expect(result.launcherLog).toBe("")
    expect(result.stdout).not.toContain("\u001b]7;file://")
  })

  test("rejects a launch line with extra tab delimiters", async () => {
    const result = await runWrapper("ses_malformed\t/tmp\tpersonal\textra\n", "/tmp")

    expect(result.exitCode).not.toBe(0)
    expect(result.launcherLog).toBe("")
    expect(result.stdout).not.toContain("\u001b]7;file://")
  })

  test("rejects a launch line with an empty session ID", async () => {
    const result = await runWrapper("\t/tmp\tpersonal\n", "/tmp")

    expect(result.exitCode).not.toBe(0)
    expect(result.launcherLog).toBe("")
    expect(result.stdout).not.toContain("\u001b]7;file://")
  })
})
