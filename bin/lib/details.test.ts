import { describe, test, expect } from "bun:test"
import { parseMessages } from "./details"

// ── parseMessages ───────────────────────────────────────────
describe("parseMessages", () => {
  test("extracts skill loads", () => {
    const messages = [
      {
        info: { time: { created: 1000 } },
        parts: [
          {
            type: "tool",
            tool: "skill",
            state: {
              status: "completed",
              input: { name: "sdd-apply" },
              time: { start: 1500, end: 2000 },
              output: "",
              title: "",
              metadata: {},
            },
          },
        ],
      },
    ]

    const result = parseMessages(messages, "main")
    expect(result).toHaveLength(1)
    expect(result[0].agent).toBe("main")
    expect(result[0].action).toBe("skill")
    expect(result[0].name).toBe("sdd-apply")
  })

  test("extracts .md file reads", () => {
    const messages = [
      {
        info: { time: { created: 1000 } },
        parts: [
          {
            type: "tool",
            tool: "read",
            state: {
              status: "completed",
              input: { filePath: "/home/user/.config/skills/SKILL.md" },
              time: { start: 2000, end: 2500 },
              output: "",
              title: "",
              metadata: {},
            },
          },
        ],
      },
    ]

    const result = parseMessages(messages, "sub-1")
    expect(result).toHaveLength(1)
    expect(result[0].agent).toBe("sub-1")
    expect(result[0].action).toBe("read")
    expect(result[0].name).toBe("SKILL.md")
  })

  test("ignores non-.md file reads", () => {
    const messages = [
      {
        info: { time: { created: 1000 } },
        parts: [
          {
            type: "tool",
            tool: "read",
            state: {
              status: "completed",
              input: { filePath: "/home/user/project/src/index.ts" },
              time: { start: 2000, end: 2500 },
              output: "",
              title: "",
              metadata: {},
            },
          },
        ],
      },
    ]

    const result = parseMessages(messages, "main")
    expect(result).toHaveLength(0)
  })

  test("ignores non-tool parts", () => {
    const messages = [
      {
        info: { time: { created: 1000 } },
        parts: [
          {
            type: "text",
            text: "some text",
          },
          {
            type: "reasoning",
            text: "thinking...",
          },
        ],
      },
    ]

    const result = parseMessages(messages, "main")
    expect(result).toHaveLength(0)
  })

  test("ignores non-skill and non-read tools", () => {
    const messages = [
      {
        info: { time: { created: 1000 } },
        parts: [
          {
            type: "tool",
            tool: "edit",
            state: {
              status: "completed",
              input: { filePath: "/some/file.ts" },
              time: { start: 2000, end: 2500 },
              output: "",
              title: "",
              metadata: {},
            },
          },
          {
            type: "tool",
            tool: "bash",
            state: {
              status: "completed",
              input: { command: "ls" },
              time: { start: 3000, end: 3500 },
              output: "",
              title: "",
              metadata: {},
            },
          },
        ],
      },
    ]

    const result = parseMessages(messages, "main")
    expect(result).toHaveLength(0)
  })

  test("handles empty messages array", () => {
    const result = parseMessages([], "main")
    expect(result).toHaveLength(0)
  })

  test("handles messages with no parts", () => {
    const messages = [{ info: { time: { created: 1000 } }, parts: [] }]
    const result = parseMessages(messages, "main")
    expect(result).toHaveLength(0)
  })

  test("extracts multiple items from multiple messages", () => {
    const messages = [
      {
        info: { time: { created: 1000 } },
        parts: [
          {
            type: "tool",
            tool: "skill",
            state: {
              status: "completed",
              input: { name: "go-testing" },
              time: { start: 1500, end: 2000 },
              output: "",
              title: "",
              metadata: {},
            },
          },
        ],
      },
      {
        info: { time: { created: 3000 } },
        parts: [
          {
            type: "tool",
            tool: "read",
            state: {
              status: "completed",
              input: { filePath: "/path/to/README.md" },
              time: { start: 3500, end: 4000 },
              output: "",
              title: "",
              metadata: {},
            },
          },
          {
            type: "tool",
            tool: "skill",
            state: {
              status: "completed",
              input: { name: "sdd-spec" },
              time: { start: 5000, end: 5500 },
              output: "",
              title: "",
              metadata: {},
            },
          },
        ],
      },
    ]

    const result = parseMessages(messages, "sub-2")
    expect(result).toHaveLength(3)
    expect(result[0].name).toBe("go-testing")
    expect(result[1].name).toBe("README.md")
    expect(result[2].name).toBe("sdd-spec")
    expect(result.every((d) => d.agent === "sub-2")).toBe(true)
  })

  test("extracts skill even when tool has no time", () => {
    const messages = [
      {
        info: { time: { created: 5000 } },
        parts: [
          {
            type: "tool",
            tool: "skill",
            state: {
              status: "pending",
              input: { name: "reflect" },
              raw: "",
            },
          },
        ],
      },
    ]

    const result = parseMessages(messages, "main")
    expect(result).toHaveLength(1)
    expect(result[0].name).toBe("reflect")
  })

  test("handles skill with unknown name gracefully", () => {
    const messages = [
      {
        info: { time: { created: 1000 } },
        parts: [
          {
            type: "tool",
            tool: "skill",
            state: {
              status: "completed",
              input: {},
              time: { start: 1500, end: 2000 },
              output: "",
              title: "",
              metadata: {},
            },
          },
        ],
      },
    ]

    const result = parseMessages(messages, "main")
    expect(result).toHaveLength(1)
    expect(result[0].name).toBe("unknown")
  })
})
