---
name: task-draft-explore
description: Use when the user asks to 新建任务草稿, 更新任务草稿, 整理任务草稿, 创建任务草稿, or otherwise wants Codex to clarify a vague task/design through $openspec-explore, produce a human-readable HTML execution plan, upload it to R2, and then create or update a 草稿 task in the local Task Board/tasktodo system.
---

# Task Draft Explore

Use this skill to turn an unclear idea into a well-defined Task Board draft. This is a discovery-and-capture workflow, not implementation.

## Required Companion Skills

Load and follow these skills before doing the work:

- `$openspec-explore` at `C:\Users\admin\.codex\skills\openspec-explore\SKILL.md`
- `$tasktodo` at `C:\Users\admin\.codex\skills\tasktodo\SKILL.md`

If either skill is unavailable, say which one is missing and continue with the closest safe fallback. Do not implement product code during this workflow.

## Workflow

1. Determine whether the request is creating a new draft or updating an existing draft.
   - If the user provides an existing task id, fetch that task first and update it later.
   - If no task id is provided, prepare to create a new Task Board task with status `草稿`.

2. Use the `$openspec-explore` stance to clarify the task.
   - Ask natural follow-up questions instead of filling a rigid form.
   - Ground the conversation in the codebase when useful.
   - Explore tradeoffs, risks, unknowns, and implementation boundaries.
   - Do not write application code or make implementation edits.

3. Do not finalize the draft until these points are clear enough:
   - Goal and user-visible outcome.
   - Scope and explicit non-goals.
   - Relevant workflow, data, state, API, UI, or integration points.
   - Acceptance criteria and validation/test expectations.
   - Risks, open questions, and decisions that need user confirmation.
   - Suggested implementation sequence.

4. Stop for explicit user confirmation before publishing anything.
   - If any meaningful question, ambiguity, tradeoff, or unconfirmed assumption remains, ask the user and wait.
   - Do not upload HTML to R2 while questions remain.
   - Do not create or update the Task Board draft while questions remain.
   - After all questions are answered, summarize the final draft content in the conversation and ask the user to confirm it should be published.
   - Only proceed when the user explicitly confirms, for example: "确认", "可以创建", "上传 task board", "发布草稿", or an equivalent approval.

5. Produce an execution plan as HTML.
   - The HTML should be self-contained, readable in a browser, and suitable for human review.
   - Include sections for summary, background, scope, design, execution steps, tests, risks, and open questions.
   - Use simple inline CSS. Avoid external assets.

6. Upload the HTML to R2.
   - Use the environment's configured R2 upload tool, script, API, or documented project mechanism if one exists.
   - If no R2 upload mechanism is available in the current environment, do not invent a URL. Save or present the HTML plan, tell the user that R2 upload capability is missing, and ask for the upload mechanism before writing a fake link into Task Board.

7. Create or update the Task Board draft using `$tasktodo`.
   - Discover API details first if unsure. Try `http://127.0.0.1:8789/api/task-api`; if unavailable, try `http://127.0.0.1:8788/api/task-api`.
   - Create uses `POST /api/tasks`; update uses `PATCH /api/tasks/:id`.
   - Always set or preserve `status: "草稿"` for this workflow unless the user explicitly says otherwise.
   - If the user provided a task id, update that task instead of creating a new one.
   - Include the R2 HTML link in `detail` when upload succeeded.
   - Use the current real Codex session id when available, preferring `$env:CODEX_THREAD_ID`.

## Task Content

Use a concise `brief` that a task board can scan quickly:

```text
[草稿] <short task name>
```

Use `detail` to capture:

```text
需求摘要:
<short summary>

设计方案:
<R2 HTML link or local HTML note if upload is blocked>

验收标准:
- ...

执行备注:
- ...
```

When updating an existing draft, preserve useful prior detail and append a dated update section rather than erasing context.

## Completion Response

End with:

- Whether the task was created or updated.
- Task id.
- Brief.
- R2 HTML link, or a clear note that upload was blocked because no R2 upload mechanism was available.
