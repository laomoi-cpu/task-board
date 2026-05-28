# task-board-backend

Standalone backend for the next task board architecture.

Runtime dependency policy:

- Does not call `tasktodo`, `ecodex`, or `git_tools`.
- Owns task storage in `data/task_board.db`.
- Uses `codex app-server --listen stdio://` for workers.

Run:

```powershell
cargo run
```

Environment:

```powershell
$env:TASK_BOARD_ADDR = "127.0.0.1:8788"
$env:TASK_BOARD_DATA_DIR = "C:\projects\tools\task_board\backend\data"
```

Current API slice:

- `GET /api/health`
- `GET /api/tasks`
- `POST /api/tasks`
- `GET /api/tasks/:id`
- `PATCH /api/tasks/:id`
- `DELETE /api/tasks/:id`
- `GET /api/codex-sessions?workDir=C:\projects\mgame`
- `GET /api/workers`
- `POST /api/workers`
- `GET /api/workers/:id`
- `DELETE /api/workers/:id`
- `GET /api/workers/:id/events`
- `POST /api/workers/:id/send`
- `POST /api/workers/:id/assign-task`

Worktree creation is intentionally not wired to `git_tools`. The endpoint currently rejects `createWorktree=true` until a Rust-native worktree backend is added.
