---
name: tasktodo
description: Task Board HTTP API 使用说明。当用户提到创建、更新、领取、删除、查看、review，或修改本地 Task Board/tasktodo 后端管理的任务状态和详情时使用。
---

# tasktodo 任务管理

始终使用本地 Task Board HTTP 服务。

## API 发现

- 发现地址：`http://127.0.0.1:8789/api/task-api`
- 如果不确定接口细节、合法状态或示例，先查询发现接口。
- 优先使用非交互式 HTTP 调用，让任务记录可复现。
- 如果用户提示里提供了新的任务接口或规则，优先遵循用户提示。

```powershell
curl.exe -s http://127.0.0.1:8789/api/task-api
```

## 常用接口

| 操作 | 方法 | URL |
| --- | --- | --- |
| 列出任务 | `GET` | `http://127.0.0.1:8789/api/tasks` |
| 查看任务 | `GET` | `http://127.0.0.1:8789/api/tasks/:id` |
| 创建任务 | `POST` | `http://127.0.0.1:8789/api/tasks` |
| 更新任务 | `PATCH` | `http://127.0.0.1:8789/api/tasks/:id` |
| 删除任务 | `DELETE` | `http://127.0.0.1:8789/api/tasks/:id` |

## 状态值

除非发现接口返回了不同状态，否则只使用这些状态：

- `草稿`
- `待领取`
- `进行中`
- `待审核`
- `审核中`
- `计划待确认`
- `待合并`
- `已合并`
- `已完成`

## 规则

- 如果用户说某个任务已经注册或已经在进行，不要新建任务，只更新那个已有任务。
- 对已有任务相关代码做 review 时，不要新开任务；把原任务状态更新为 `审核中`，并把 review 结果写回该任务的 `detail`。
- 在运行过程中出现任何制定计划的需求时, 把任务状态更新为 `计划待确认`，并明确告诉用户正在等待确认,同时把详细计划再输出一份更容易人工阅读的html,上传R2,更新到任务详情里。
- 实现和自测完成后，把任务状态更新为 `待审核`，并汇报验证结果。
- 不要主动把任务设为 `已完成`，除非用户明确要求或确认完成。
- 设置 `已完成` 时必须同时传 `userConfirmedCompleted: true`。
- 创建任务或领取任务时，使用当前真实执行会话 id。对 Codex 来说，优先使用 `$env:CODEX_THREAD_ID`。
- 为任务提交 Git commit 时，在不破坏仓库要求格式的前提下，把任务 id 放进提交信息，例如 `Battle: 实现 2002 羁绊技能 (TASK-15)`。
- 更新任务状态时，如果已有相关 Git commit revision，也要记录进去。如果 API 有专用 revision 字段就用该字段；否则在 `detail` 里追加清晰的一行，例如 `Git revision: <sha>`。
- 用户手动把任务从草稿变成待领取状态后, 就可以被后面的自动分配任务的管理器分配, 只有用户才可操作这个状态.


## 常用字段

| 字段 | 说明 |
| --- | --- |
| `brief` | 创建任务时必填，任务简短摘要。 |
| `detail` | 详细需求、进度记录、链接、验证结果或 review 结果。 |
| `status` | 合法任务状态之一。 |
| `assignee` | Codex 负责时通常填 `codex`，Kimi 负责时通常填 `kimi`。 |
| `sessionId` | 当前真实执行会话 id。 |
| `workerId` | Task Board 提供 worker 时填写。 |
| `workDir` | 当前工作目录，例如 `C:/projects/mgame`。 |
| `gitBranch` | 当前 Git 分支。 |
| `gitRevision` | API 支持时使用；否则把 commit SHA 写入 `detail`。 |
| `userConfirmedCompleted` | 只有设置 `status` 为 `已完成` 时需要，并且必须为 `true`。 |

## PowerShell JSON 写法

使用 `Invoke-RestMethod` 配合 hashtable 和 `ConvertTo-Json`。请求体发送 UTF-8 字节，避免中文状态在请求体里乱码。

```powershell
$body = @{
  status = '审核中'
  detail = '这里写 review 结果'
} | ConvertTo-Json -Compress

Invoke-RestMethod `
  -Method Patch `
  -Uri 'http://127.0.0.1:8789/api/tasks/15' `
  -ContentType 'application/json; charset=utf-8' `
  -Body ([System.Text.Encoding]::UTF8.GetBytes($body))
```

## 示例

创建任务：

```powershell
$body = @{
  brief = '实现某功能'
  detail = '详细需求'
  status = '进行中'
  assignee = 'codex'
  sessionId = $env:CODEX_THREAD_ID
  workDir = 'C:/projects/mgame'
  gitBranch = 'master'
} | ConvertTo-Json -Compress

Invoke-RestMethod `
  -Method Post `
  -Uri 'http://127.0.0.1:8789/api/tasks' `
  -ContentType 'application/json; charset=utf-8' `
  -Body ([System.Text.Encoding]::UTF8.GetBytes($body))
```

查看单个任务：

```powershell
curl.exe -s http://127.0.0.1:8789/api/tasks/15
```

更新为待审核：

```powershell
$revision = git rev-parse HEAD
$body = @{
  status = '待审核'
  detail = "验证通过。`nGit revision: $revision"
} | ConvertTo-Json -Compress

Invoke-RestMethod `
  -Method Patch `
  -Uri 'http://127.0.0.1:8789/api/tasks/15' `
  -ContentType 'application/json; charset=utf-8' `
  -Body ([System.Text.Encoding]::UTF8.GetBytes($body))
```

用户确认后标记完成：

```powershell
$body = @{
  status = '已完成'
  userConfirmedCompleted = $true
} | ConvertTo-Json -Compress

Invoke-RestMethod `
  -Method Patch `
  -Uri 'http://127.0.0.1:8789/api/tasks/15' `
  -ContentType 'application/json; charset=utf-8' `
  -Body ([System.Text.Encoding]::UTF8.GetBytes($body))
```

删除任务：

```powershell
Invoke-RestMethod -Method Delete -Uri 'http://127.0.0.1:8789/api/tasks/15'
```

## 实用注意事项

- 如果本机 PowerShell profile 输出 execution-policy 错误，一次性命令可以用 `powershell -NoProfile -Command "..."`。
- `Invoke-RestMethod | ConvertTo-Json` 后 PowerShell 控制台可能把 UTF-8 中文显示成乱码，这可能只是显示问题。`curl.exe -s` 通常能正确显示 UTF-8。
- 避免在 PowerShell 里手写转义 JSON 字符串来发送中文状态；hashtable 加 `ConvertTo-Json` 更稳。
- 忽略旧的 `C:\projects\tools\tasktodo\tasktodo.py` 或 `tasktodo.exe` 引用，它们已经废弃。
