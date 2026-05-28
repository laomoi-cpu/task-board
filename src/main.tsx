import React from "react";
import ReactDOM from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import {
  Activity,
  AlertTriangle,
  Bot,
  CheckCircle2,
  Clock,
  FileText,
  GitBranch,
  Monitor,
  Play,
  Plus,
  RefreshCw,
  Send,
  Terminal,
  Trash2,
} from "lucide-react";
import "./styles.css";

type AgentStatus = "working" | "approval" | "idle_or_done" | "unknown";

type DashboardTask = {
  id: number;
  brief: string;
  status: string;
  detailLink?: string | null;
  assignee?: string | null;
  sessionId?: string | null;
  workDir?: string | null;
  gitBranch?: string | null;
  startTime?: string | null;
  endTime?: string | null;
  updatedAt: string;
  matchedPaneId?: string | null;
  matchedWindowId?: number | null;
  matchedTabId?: number | null;
  matchedPaneTitle?: string | null;
  matchedPaneCwd?: string | null;
  agentStatus: AgentStatus;
  agentStatusSource: string;
  lastPaneText?: string | null;
  canTail: boolean;
  canSend: boolean;
};

type AgentPane = {
  paneId: string;
  windowId: number;
  tabId: number;
  title: string;
  displayTitle?: string | null;
  codexSessionId?: string | null;
  aliases?: string[];
  cwd: string;
  isActive: boolean;
  isWorking: boolean;
  isConfirm: boolean;
  status: AgentStatus;
  statusSource: string;
  canTail: boolean;
  canSend: boolean;
};

type Dashboard = {
  tasks: DashboardTask[];
  agents: AgentPane[];
  loadedAt: string;
  errors: string[];
};

type TerminalSnapshot = {
  paneId: string;
  text: string;
  capturedAt: string;
};

type CodexMessage = {
  timestamp: string;
  role: string;
  text: string;
  line: number;
};

type CodexHistory = {
  sessionFile: string;
  messages: CodexMessage[];
};

type WorktreeName = "mgame3" | "mgame4" | "mgame5" | "mgame6";

type LaunchWorktreeResult = {
  target: string;
  workDir: string;
  createdWorktree: boolean;
  started: boolean;
  appServer: boolean;
};

type WorktreeJobStatus = "running" | "succeeded" | "failed";

type WorktreeJobSnapshot = {
  jobId: string;
  target: string;
  workDir: string;
  createWorktree: boolean;
  startEcodex: boolean;
  appServer: boolean;
  status: WorktreeJobStatus;
  message: string;
  log: string[];
  result?: LaunchWorktreeResult | null;
};

type CodexAppServerLabSnapshot = {
  sessionId?: string | null;
  cwd: string;
  pid: number;
  running: boolean;
  startedAtMs: number;
  eventCount: number;
  events: string[];
};

const REFRESH_MS = 30_000;
const WORKTREE_OPTIONS: WorktreeName[] = ["mgame3", "mgame4", "mgame5", "mgame6"];
const IN_PROGRESS = "进行中";
const REVIEW_STATUSES = new Set(["待审核", "待合并", "计划待确认", "待确认", "待 review", "待Review"]);

function App() {
  const [dashboard, setDashboard] = React.useState<Dashboard | null>(null);
  const [loading, setLoading] = React.useState(true);
  const [refreshing, setRefreshing] = React.useState(false);
  const [fatalError, setFatalError] = React.useState("");
  const [terminalTask, setTerminalTask] = React.useState<DashboardTask | null>(null);
  const [historyTask, setHistoryTask] = React.useState<DashboardTask | null>(null);
  const [deletingTaskId, setDeletingTaskId] = React.useState<number | null>(null);
  const [worktreeDialogOpen, setWorktreeDialogOpen] = React.useState(false);
  const [appServerLabOpen, setAppServerLabOpen] = React.useState(false);
  const [launchingTarget, setLaunchingTarget] = React.useState<WorktreeName | null>(null);
  const [worktreeJob, setWorktreeJob] = React.useState<WorktreeJobSnapshot | null>(null);

  const load = React.useCallback(async (initial = false) => {
    if (initial) setLoading(true);
    else setRefreshing(true);
    try {
      const next = await invoke<Dashboard>("load_dashboard");
      setDashboard(next);
      setFatalError("");
    } catch (error) {
      setFatalError(String(error));
    } finally {
      setLoading(false);
      setRefreshing(false);
    }
  }, []);

  React.useEffect(() => {
    void load(true);
    const timer = window.setInterval(() => void load(false), REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [load]);

  const tasks = dashboard?.tasks ?? [];
  const activeTasks = tasks.filter((task) => task.status === IN_PROGRESS);
  const reviewTasks = tasks.filter((task) => task.status !== IN_PROGRESS && REVIEW_STATUSES.has(task.status));
  const otherTasks = tasks.filter((task) => task.status !== IN_PROGRESS && !REVIEW_STATUSES.has(task.status));

  const deleteTask = React.useCallback(
    async (task: DashboardTask) => {
      const ok = window.confirm(`确认删除 TASK-${task.id}：${task.brief}？`);
      if (!ok) return;
      setDeletingTaskId(task.id);
      try {
        await invoke("delete_task", { taskId: task.id });
        await load(false);
      } catch (error) {
        setFatalError(String(error));
      } finally {
        setDeletingTaskId(null);
      }
    },
    [load],
  );

  const launchWorktree = React.useCallback(
    async (target: WorktreeName, createWorktree: boolean, startEcodex: boolean, appServer: boolean) => {
      setLaunchingTarget(target);
      try {
        const job = await invoke<WorktreeJobSnapshot>("start_worktree_launch", { target, createWorktree, startEcodex, appServer });
        setWorktreeJob(job);
      } catch (error) {
        setFatalError(String(error));
        setLaunchingTarget(null);
        setWorktreeJob(null);
      }
    },
    [],
  );

  React.useEffect(() => {
    if (!worktreeJob || worktreeJob.status !== "running") return;
    let cancelled = false;
    let timer = 0;

    async function poll() {
      if (!worktreeJob || cancelled) return;
      let shouldContinue = false;
      try {
        const next = await invoke<WorktreeJobSnapshot>("get_worktree_launch_job", { jobId: worktreeJob.jobId });
        if (cancelled) return;
        setWorktreeJob(next);
        if (next.status === "running") {
          shouldContinue = true;
        } else {
          setLaunchingTarget(null);
          void load(false);
        }
      } finally {
        if (!cancelled && shouldContinue) {
          timer = window.setTimeout(poll, 600);
        }
      }
    }

    timer = window.setTimeout(poll, 400);
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [load, worktreeJob]);

  return (
    <main className="app-shell">
      <header className="topbar">
        <div>
          <h1>任务看板</h1>
          <p>{dashboard ? `最后刷新 ${formatDateTime(dashboard.loadedAt)}` : "等待数据"}</p>
        </div>
        <div className="top-actions">
          <Metric label="非完成" value={String(tasks.length)} />
          <Metric label="进行中" value={String(activeTasks.length)} tone="active" />
          <button className="icon-button" onClick={() => setWorktreeDialogOpen(true)} title="新建 worktree 并启动 ecodex">
            <Plus size={18} />
          </button>
          <button className="icon-button" onClick={() => setAppServerLabOpen(true)} title="验证 Codex app-server">
            <Bot size={18} />
          </button>
          <button className="icon-button" onClick={() => void load(false)} disabled={refreshing} title="刷新">
            <RefreshCw size={18} className={refreshing ? "spin" : ""} />
          </button>
        </div>
      </header>

      {loading ? <StateBand icon={<Clock size={18} />} text="正在加载任务和终端状态" /> : null}
      {fatalError ? <StateBand icon={<AlertTriangle size={18} />} text={fatalError} tone="error" /> : null}
      {dashboard?.errors.length ? (
        <StateBand icon={<AlertTriangle size={18} />} text={dashboard.errors.join(" | ")} tone="warn" />
      ) : null}

      <section className="focus-section">
        <div className="section-heading">
          <h2>进行中</h2>
          <span>{activeTasks.length ? "重点关注" : "暂无进行中任务"}</span>
        </div>
        <div className="focus-grid">
          {activeTasks.length ? (
            activeTasks.map((task) => (
              <FocusTask
                key={task.id}
                task={task}
                onOpenTerminal={setTerminalTask}
                onOpenHistory={setHistoryTask}
                onResume={async (target) => {
                  await resumeSession(target);
                  void load(false);
                }}
                onDelete={(target) => void deleteTask(target)}
                deleting={deletingTaskId === task.id}
              />
            ))
          ) : (
            <div className="empty-focus">
              <CheckCircle2 size={24} />
              <span>当前没有进行中的任务</span>
            </div>
          )}
        </div>
      </section>

      <section className="lower-grid no-agent-panel">
        <div className="task-list-panel review-panel">
          <div className="section-heading compact">
            <h2>待审核/待合并</h2>
            <span>{reviewTasks.length} 个</span>
          </div>
          <div className="task-list">
            {reviewTasks.map((task) => (
              <TaskRow
                key={task.id}
                task={task}
                onOpenTerminal={setTerminalTask}
                onOpenHistory={setHistoryTask}
                onResume={async (target) => {
                  await resumeSession(target);
                  void load(false);
                }}
                onDelete={(target) => void deleteTask(target)}
                deleting={deletingTaskId === task.id}
              />
            ))}
            {!reviewTasks.length ? <div className="empty-row">没有待审核或待合并任务</div> : null}
          </div>
        </div>

        <div className="task-list-panel">
          <div className="section-heading compact">
            <h2>其他非完成任务</h2>
            <span>{otherTasks.length} 个</span>
          </div>
          <div className="task-list">
            {otherTasks.map((task) => (
              <TaskRow
                key={task.id}
                task={task}
                onOpenTerminal={setTerminalTask}
                onOpenHistory={setHistoryTask}
                onResume={async (target) => {
                  await resumeSession(target);
                  void load(false);
                }}
                onDelete={(target) => void deleteTask(target)}
                deleting={deletingTaskId === task.id}
              />
            ))}
            {!otherTasks.length ? <div className="empty-row">没有待展示任务</div> : null}
          </div>
        </div>
      </section>

      {terminalTask ? <TerminalDialog task={terminalTask} onClose={() => setTerminalTask(null)} /> : null}
      {historyTask ? <HistoryDialog task={historyTask} onClose={() => setHistoryTask(null)} /> : null}
      {appServerLabOpen ? <CodexAppServerLabDialog onClose={() => setAppServerLabOpen(false)} /> : null}
      {worktreeDialogOpen ? (
        <WorktreeDialog
          launchingTarget={launchingTarget}
          job={worktreeJob}
          onLaunch={(target, createWorktree, startEcodex, appServer) =>
            void launchWorktree(target, createWorktree, startEcodex, appServer)
          }
          onClose={() => {
            if (!launchingTarget) {
              setWorktreeDialogOpen(false);
              setWorktreeJob(null);
            }
          }}
        />
      ) : null}
    </main>
  );
}

function CodexAppServerLabDialog({ onClose }: { onClose: () => void }) {
  const [snapshot, setSnapshot] = React.useState<CodexAppServerLabSnapshot | null>(null);
  const [input, setInput] = React.useState("");
  const [busy, setBusy] = React.useState(true);
  const [sending, setSending] = React.useState(false);
  const [error, setError] = React.useState("");
  const eventRef = React.useRef<HTMLPreElement | null>(null);

  const refresh = React.useCallback(async () => {
    const next = await invoke<CodexAppServerLabSnapshot | null>("get_codex_appserver_lab");
    setSnapshot(next);
  }, []);

  React.useEffect(() => {
    let cancelled = false;
    let timer = 0;

    async function start() {
      try {
        setBusy(true);
        const next = await invoke<CodexAppServerLabSnapshot>("start_codex_appserver_lab", { cwd: null });
        if (!cancelled) {
          setSnapshot(next);
          setError("");
        }
      } catch (err) {
        if (!cancelled) setError(String(err));
      } finally {
        if (!cancelled) setBusy(false);
      }
    }

    async function poll() {
      try {
        await refresh();
      } catch (err) {
        setError(String(err));
      } finally {
        if (!cancelled) timer = window.setTimeout(poll, 800);
      }
    }

    void start().then(() => {
      if (!cancelled) void poll();
    });
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [refresh]);

  React.useEffect(() => {
    if (eventRef.current) eventRef.current.scrollTop = eventRef.current.scrollHeight;
  }, [snapshot?.eventCount]);

  async function sendMessage() {
    const text = input.trim();
    if (!text || sending) return;
    setInput("");
    setSending(true);
    try {
      const next = await invoke<CodexAppServerLabSnapshot>("send_codex_appserver_lab_message", { text });
      setSnapshot(next);
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setSending(false);
    }
  }

  async function stopLab() {
    setBusy(true);
    try {
      const next = await invoke<CodexAppServerLabSnapshot | null>("stop_codex_appserver_lab");
      setSnapshot(next);
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  const eventText = snapshot?.events.join("\n") || (busy ? "starting codex app-server..." : "no events");

  return (
    <div className="modal-backdrop">
      <section className="modal codex-lab-modal">
        <header className="modal-header">
          <div>
            <h2>Codex App Server Lab</h2>
            <p>
              {snapshot
                ? `${snapshot.running ? "running" : "stopped"} · ${snapshot.sessionId || `pid ${snapshot.pid}`} · ${snapshot.cwd}`
                : "starting codex app-server with yolo settings in C:\\projects\\mgame"}
            </p>
          </div>
          <div className="modal-header-actions">
            <button className="close-button" onClick={() => void stopLab()} disabled={busy || !snapshot?.running}>
              停止
            </button>
            <button className="close-button" onClick={onClose}>
              关闭
            </button>
          </div>
        </header>
        {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
        <pre className="codex-lab-events" ref={eventRef}>
          {eventText}
        </pre>
        <footer className="terminal-controls">
          <input
            value={input}
            onChange={(event) => setInput(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") void sendMessage();
            }}
            placeholder="输入消息，回车发送到 codex app-server"
            disabled={busy || sending || !snapshot?.running}
          />
          <button type="button" onClick={() => void sendMessage()} disabled={busy || sending || !snapshot?.running}>
            <Send size={15} />
            <span>{sending ? "发送中" : "发送"}</span>
          </button>
        </footer>
      </section>
    </div>
  );
}

function WorktreeDialog({
  launchingTarget,
  job,
  onLaunch,
  onClose,
}: {
  launchingTarget: WorktreeName | null;
  job: WorktreeJobSnapshot | null;
  onLaunch: (target: WorktreeName, createWorktree: boolean, startEcodex: boolean, appServer: boolean) => void;
  onClose: () => void;
}) {
  const [createWorktree, setCreateWorktree] = React.useState(false);
  const [startEcodex, setStartEcodex] = React.useState(true);
  const [appServer, setAppServer] = React.useState(true);
  const busy = Boolean(launchingTarget);

  return (
    <div className="modal-backdrop">
      <section className="modal worktree-modal">
        <header className="modal-header">
          <div>
            <h2>选择工作目录</h2>
            <p>{worktreeLaunchSummary(createWorktree, startEcodex, appServer)}</p>
          </div>
          <button className="close-button" onClick={onClose} disabled={busy}>
            关闭
          </button>
        </header>
        <div className="worktree-toggles">
          <label className="worktree-toggle">
            <input
              type="checkbox"
              checked={createWorktree}
              disabled={busy}
              onChange={(event) => setCreateWorktree(event.target.checked)}
            />
            <span>新建 worktree</span>
          </label>
          <label className="worktree-toggle">
            <input
              type="checkbox"
              checked={startEcodex}
              disabled={busy}
              onChange={(event) => setStartEcodex(event.target.checked)}
            />
            <span>启动 ecodex</span>
          </label>
        </div>
        <div className="worktree-mode-options">
          <label className="worktree-toggle">
            <input
              type="radio"
              name="ecodex-mode"
              checked={appServer}
              disabled={busy || !startEcodex}
              onChange={() => setAppServer(true)}
            />
            <span>app-server</span>
          </label>
          <label className="worktree-toggle">
            <input
              type="radio"
              name="ecodex-mode"
              checked={!appServer}
              disabled={busy || !startEcodex}
              onChange={() => setAppServer(false)}
            />
            <span>direct</span>
          </label>
        </div>
        <div className="worktree-options">
          {WORKTREE_OPTIONS.map((target) => (
            <button
              key={target}
              type="button"
              onClick={() => onLaunch(target, createWorktree, startEcodex, appServer)}
              disabled={busy}
              className={launchingTarget === target ? "launching" : ""}
            >
              <Terminal size={18} />
              <span>{target}</span>
              <small>{launchingTarget === target ? job?.message || "处理中" : `C:\\projects\\${target}`}</small>
            </button>
          ))}
        </div>
        {job ? <WorktreeProgress job={job} /> : null}
      </section>
    </div>
  );
}

function WorktreeProgress({ job }: { job: WorktreeJobSnapshot }) {
  return (
    <div className={`worktree-progress ${job.status}`}>
      <div className="worktree-progress-header">
        <strong>{job.message}</strong>
        <span>{worktreeStatusLabel(job.status)}</span>
      </div>
      <p>
        {job.target} · {job.createWorktree ? "新建 worktree" : "使用现有目录"} · {job.startEcodex ? "启动 ecodex" : "不启动 ecodex"}
      </p>
      {job.log.length ? <pre>{job.log.slice(-10).join("\n")}</pre> : null}
    </div>
  );
}

function worktreeLaunchSummary(createWorktree: boolean, startEcodex: boolean, appServer: boolean) {
  const mode = appServer ? "ecodex app-server" : "ecodex --yolo";
  if (createWorktree && startEcodex) return `会先执行 git_tools/add.py，然后在该目录启动 ${mode}`;
  if (createWorktree) return "只执行 git_tools/add.py 创建 worktree，不启动 ecodex";
  if (startEcodex) return `直接在已存在的工作目录启动 ${mode}`;
  return "只检查并选择已存在的工作目录，不启动 ecodex";
}

function worktreeStatusLabel(status: WorktreeJobStatus) {
  switch (status) {
    case "running":
      return "进行中";
    case "succeeded":
      return "完成";
    case "failed":
      return "失败";
  }
}

function FocusTask({
  task,
  onOpenTerminal,
  onOpenHistory,
  onResume,
  onDelete,
  deleting,
}: {
  task: DashboardTask;
  onOpenTerminal: (task: DashboardTask) => void;
  onOpenHistory: (task: DashboardTask) => void;
  onResume: (task: DashboardTask) => Promise<void>;
  onDelete: (task: DashboardTask) => void;
  deleting: boolean;
}) {
  return (
    <article className={`focus-card ${task.agentStatus}`}>
      <div className="focus-card-header">
        <div>
          <span className="task-id">TASK-{task.id}</span>
          <h3>{task.brief}</h3>
        </div>
        <StatusBadge status={task.agentStatus} />
      </div>

      <TaskActions
        task={task}
        onOpenTerminal={onOpenTerminal}
        onOpenHistory={onOpenHistory}
        onResume={onResume}
        onDelete={onDelete}
        deleting={deleting}
      />

      <div className="task-meta-grid">
        <Meta icon={<Terminal size={15} />} label="Session" value={task.sessionId || "未登记"} />
        <Meta icon={<Monitor size={15} />} label="ecodex" value={task.matchedPaneId ? shortId(task.matchedPaneId) : "未匹配"} />
        <Meta icon={<GitBranch size={15} />} label="Branch" value={task.gitBranch || "-"} />
        <Meta icon={<Activity size={15} />} label="Source" value={task.agentStatusSource} />
      </div>

      <div className="path-line">{task.workDir || "未设置工作目录"}</div>
      {task.lastPaneText ? <pre className="terminal-tail">{tailLines(task.lastPaneText, 6)}</pre> : null}
    </article>
  );
}

function TaskRow({
  task,
  onOpenTerminal,
  onOpenHistory,
  onResume,
  onDelete,
  deleting,
}: {
  task: DashboardTask;
  onOpenTerminal: (task: DashboardTask) => void;
  onOpenHistory: (task: DashboardTask) => void;
  onResume: (task: DashboardTask) => Promise<void>;
  onDelete: (task: DashboardTask) => void;
  deleting: boolean;
}) {
  return (
    <div className="task-row">
      <div>
        <span className="task-id">TASK-{task.id}</span>
        <strong>{task.brief}</strong>
        <p>{task.workDir || "未设置工作目录"}</p>
      </div>
      <div className="row-side">
        <span className="plain-badge">{task.status}</span>
        <StatusBadge status={task.agentStatus} />
        <TaskActions
          task={task}
          onOpenTerminal={onOpenTerminal}
          onOpenHistory={onOpenHistory}
          onResume={onResume}
          onDelete={onDelete}
          deleting={deleting}
          compact
        />
      </div>
    </div>
  );
}

function TaskActions({
  task,
  onOpenTerminal,
  onOpenHistory,
  onResume,
  onDelete,
  deleting,
  compact = false,
}: {
  task: DashboardTask;
  onOpenTerminal: (task: DashboardTask) => void;
  onOpenHistory: (task: DashboardTask) => void;
  onResume: (task: DashboardTask) => Promise<void>;
  onDelete: (task: DashboardTask) => void;
  deleting: boolean;
  compact?: boolean;
}) {
  const [resuming, setResuming] = React.useState(false);
  const hasPane = Boolean(task.matchedPaneId && task.canTail);
  const hasSession = Boolean(task.sessionId);

  async function handleResume() {
    setResuming(true);
    try {
      await onResume(task);
    } finally {
      setResuming(false);
    }
  }

  return (
    <div className={`task-actions ${compact ? "compact-actions" : ""}`}>
      {hasPane ? (
        <button type="button" onClick={() => onOpenTerminal(task)} title="打开终端交互">
          <Terminal size={15} />
          {!compact ? <span>会话</span> : null}
        </button>
      ) : null}
      {hasSession ? (
        <button type="button" onClick={() => onOpenHistory(task)} title="查看 Codex 会话历史">
          <FileText size={15} />
          {!compact ? <span>历史</span> : null}
        </button>
      ) : null}
      {!hasPane && hasSession ? (
        <button type="button" onClick={() => void handleResume()} disabled={resuming} title="继续 Codex 会话">
          <Play size={15} />
          {!compact ? <span>{resuming ? "启动中" : "继续"}</span> : null}
        </button>
      ) : null}
      <button type="button" className="danger-action" onClick={() => onDelete(task)} disabled={deleting} title="删除任务">
        <Trash2 size={15} />
        {!compact ? <span>{deleting ? "删除中" : "删除"}</span> : null}
      </button>
    </div>
  );
}

function TerminalDialog({ task, onClose }: { task: DashboardTask; onClose: () => void }) {
  const paneId = task.matchedPaneId || "";
  const [text, setText] = React.useState(task.lastPaneText || "");
  const [input, setInput] = React.useState("");
  const [error, setError] = React.useState("");
  const [directMode, setDirectMode] = React.useState(false);
  const terminalRef = React.useRef<HTMLPreElement | null>(null);

  React.useEffect(() => {
    let cancelled = false;
    let busy = false;
    let timer = 0;

    async function poll() {
      if (cancelled || busy || !paneId) return;
      busy = true;
      try {
        const snapshot = await invoke<TerminalSnapshot>("get_pane_snapshot", { paneId, lines: 100 });
        if (!cancelled) {
          setText(snapshot.text || "");
          setError("");
        }
      } catch (err) {
        if (!cancelled) setError(String(err));
      } finally {
        busy = false;
        if (!cancelled) timer = window.setTimeout(poll, 100);
      }
    }

    void poll();
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [paneId]);

  React.useEffect(() => {
    if (terminalRef.current) terminalRef.current.scrollTop = terminalRef.current.scrollHeight;
  }, [text]);

  React.useEffect(() => {
    if (directMode) terminalRef.current?.focus();
  }, [directMode]);

  async function sendText(value: string, enter = false, recordInput: boolean | null = null) {
    if (!paneId || (!value && !enter)) return;
    await invoke("send_pane_text", {
      paneId,
      text: value,
      enter,
      recordInput,
    });
  }

  async function submitInput() {
    const value = input;
    if (!value.trim()) return;
    setInput("");
    await sendText(value, true, true);
  }

  async function handleDirectKey(event: React.KeyboardEvent<HTMLElement>) {
    if (!directMode) return;
    const payload = keyPayload(event);
    if (!payload) return;
    event.preventDefault();
    try {
      await sendText(payload.text, payload.enter, false);
    } catch (err) {
      setError(String(err));
    }
  }

  async function handlePaste(event: React.ClipboardEvent<HTMLElement>) {
    if (!directMode) return;
    const value = event.clipboardData.getData("text");
    if (!value) return;
    event.preventDefault();
    try {
      await sendText(value, false, false);
    } catch (err) {
      setError(String(err));
    }
  }

  return (
    <div className="modal-backdrop">
      <section className="modal terminal-modal">
        <header className="modal-header">
          <div>
            <h2>{task.brief}</h2>
            <p>ecodex {shortId(paneId)} · 每 100ms 刷新终端输出</p>
          </div>
          <button className="close-button" onClick={onClose}>
            关闭
          </button>
        </header>
        {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
        <pre
          className={`terminal-live ${directMode ? "direct" : ""}`}
          tabIndex={0}
          ref={terminalRef}
          onKeyDown={(event) => void handleDirectKey(event)}
          onPaste={(event) => void handlePaste(event)}
        >
          {text}
        </pre>
        <footer className="terminal-controls">
          <button type="button" className={directMode ? "active-control" : ""} onClick={() => setDirectMode((value) => !value)}>
            <Terminal size={15} />
            <span>{directMode ? "直通输入中" : "焦点切到会话"}</span>
          </button>
          <input
            value={input}
            onChange={(event) => setInput(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") void submitInput();
            }}
            placeholder="输入命令或回复，回车发送"
          />
          <button type="button" onClick={() => void submitInput()}>
            <Send size={15} />
            <span>发送</span>
          </button>
        </footer>
      </section>
    </div>
  );
}

function HistoryDialog({ task, onClose }: { task: DashboardTask; onClose: () => void }) {
  const [history, setHistory] = React.useState<CodexHistory | null>(null);
  const [error, setError] = React.useState("");

  React.useEffect(() => {
    let cancelled = false;
    async function loadHistory() {
      if (!task.sessionId) return;
      try {
        const next = await invoke<CodexHistory>("get_codex_session_history", { sessionId: task.sessionId });
        if (!cancelled) setHistory(next);
      } catch (err) {
        if (!cancelled) setError(String(err));
      }
    }
    void loadHistory();
    return () => {
      cancelled = true;
    };
  }, [task.sessionId]);

  return (
    <div className="modal-backdrop">
      <section className="modal history-modal">
        <header className="modal-header">
          <div>
            <h2>{task.brief}</h2>
            <p>{history?.sessionFile || task.sessionId || "Codex session"}</p>
          </div>
          <button className="close-button" onClick={onClose}>
            关闭
          </button>
        </header>
        {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
        <div className="history-list">
          {history?.messages.map((message) => (
            <article className={`history-message ${message.role}`} key={`${message.line}-${message.role}`}>
              <header>
                <strong>{message.role}</strong>
                <span>{formatDateTime(message.timestamp)}</span>
              </header>
              <pre>{message.text}</pre>
            </article>
          ))}
          {!history && !error ? <div className="empty-row">正在读取会话历史</div> : null}
          {history && !history.messages.length ? <div className="empty-row">没有提取到 Message 内容</div> : null}
        </div>
      </section>
    </div>
  );
}

async function resumeSession(task: DashboardTask) {
  if (!task.sessionId) return;
  await invoke("resume_codex_session", { sessionId: task.sessionId });
}

function keyPayload(event: React.KeyboardEvent<HTMLElement>): { text: string; enter: boolean } | null {
  if (event.ctrlKey || event.metaKey || event.altKey) return null;
  if (event.key.length === 1) return { text: event.key, enter: false };
  switch (event.key) {
    case "Enter":
      return { text: "", enter: true };
    case "Backspace":
      return { text: "\u0008", enter: false };
    case "Tab":
      return { text: "\t", enter: false };
    case "Escape":
      return { text: "\u001b", enter: false };
    case "ArrowUp":
      return { text: "\u001b[A", enter: false };
    case "ArrowDown":
      return { text: "\u001b[B", enter: false };
    case "ArrowRight":
      return { text: "\u001b[C", enter: false };
    case "ArrowLeft":
      return { text: "\u001b[D", enter: false };
    case "Delete":
      return { text: "\u001b[3~", enter: false };
    default:
      return null;
  }
}

function Metric({ label, value, tone }: { label: string; value: string; tone?: "active" }) {
  return (
    <div className={`metric ${tone ?? ""}`}>
      <span>{label}</span>
      <strong>{value}</strong>
    </div>
  );
}

function Meta({ icon, label, value }: { icon: React.ReactNode; label: string; value: string }) {
  return (
    <div className="meta-item">
      {icon}
      <span>{label}</span>
      <strong>{value}</strong>
    </div>
  );
}

function StatusBadge({ status }: { status: AgentStatus }) {
  return <span className={`status-badge ${status}`}>{statusLabel(status)}</span>;
}

function StatusDot({ status }: { status: AgentStatus }) {
  return <span className={`status-dot ${status}`} />;
}

function StateBand({ icon, text, tone = "info" }: { icon: React.ReactNode; text: string; tone?: "info" | "warn" | "error" }) {
  return (
    <div className={`state-band ${tone}`}>
      {icon}
      <span>{text}</span>
    </div>
  );
}

function statusLabel(status: AgentStatus) {
  switch (status) {
    case "working":
      return "Working";
    case "approval":
      return "等待批准";
    case "idle_or_done":
      return "空闲/完成";
    default:
      return "未知";
  }
}

function formatDateTime(value: string) {
  if (!value || value === "unknown") return "unknown";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("zh-CN", { hour12: false });
}

function tailLines(text: string, count: number) {
  return text.split(/\r?\n/).slice(-count).join("\n").trim();
}

function shortId(value: string) {
  return value.length <= 8 ? value : value.slice(-8);
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
