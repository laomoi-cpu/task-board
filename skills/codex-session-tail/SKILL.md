---
name: codex-session-tail
description: Inspect local Codex session logs by session id and print the latest conversation message bodies. Use when Codex needs to understand the recent state of a Codex session, subagent session, background agent, or rollout by id from C:\Users\admin\.codex\sessions, especially to fetch the last messages without manually opening JSONL logs.
---

# Codex Session Tail

Use the bundled script to inspect recent user/assistant message bodies from a local Codex session JSONL file.

## Quick Start

Run from this skill directory:

```powershell
python .\scripts\session_tail.py <session-id> --limit 20
```

Or run with an absolute script path:

```powershell
python C:\Users\admin\.codex\skills\codex-session-tail\scripts\session_tail.py <session-id> --limit 20
```

By default, the script searches `%USERPROFILE%\.codex\sessions` recursively and finds `*.jsonl` files whose filename contains the supplied session id.

## Output

The script prints:

- matched session file path
- number of extracted messages shown
- messages in chronological order, each with timestamp and role/source

It extracts only conversation-style bodies:

- `payload.type == "message"` with `input_text` or `output_text` content
- `payload.type == "user_message"` or `payload.type == "agent_message"` event messages

It ignores tool calls, tool outputs, encrypted reasoning, and other non-message records unless they are represented as plain message text.

## Options

```powershell
python .\scripts\session_tail.py <session-id> --limit 50
python .\scripts\session_tail.py <session-id> --sessions-root C:\Users\admin\.codex\sessions
python .\scripts\session_tail.py <session-id> --json
python .\scripts\session_tail.py <session-id> --no-dedupe
```

Use `--json` when another script or agent needs machine-readable output.
By default, the script removes adjacent duplicate message bodies because Codex JSONL logs can contain the same message as both an event and a response item.
