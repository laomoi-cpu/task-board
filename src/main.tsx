import React from "react";
import ReactDOM from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { BrowserQRCodeReader, type IScannerControls } from "@zxing/browser";
import QRCode from "qrcode";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import {
  AlertTriangle,
  Bot,
  CheckCircle2,
  CircleStop,
  Clock,
  FolderOpen,
  GitMerge,
  History,
  Info,
  Paperclip,
  Pencil,
  Plus,
  RefreshCw,
  RotateCcw,
  Send,
  Settings,
  Smartphone,
  SquareTerminal,
  Trash2,
  Wrench,
  X,
} from "lucide-react";
import "./styles.css";

type ApiEnvelope<T> = {
  ok: boolean;
  data: T;
  error?: string;
};

type TaskStatus = "草稿" | "待领取" | "进行中" | "待审核" | "审核中" | "计划待确认" | "待合并" | "已合并" | "已完成";
type WorkerStatus = "working" | "attention" | "idle" | "offline";

type Task = {
  id: number;
  brief: string;
  status: TaskStatus;
  detail?: string | null;
  assignee?: string | null;
  workerId?: string | null;
  sessionId?: string | null;
  workDir?: string | null;
  gitBranch?: string | null;
  startTime?: string | null;
  endTime?: string | null;
  createdAt: string;
  updatedAt: string;
};

type CompletedTasksPage = {
  tasks: Task[];
  total: number;
  limit: number;
  offset: number;
};

type TaskSessionSnapshot = {
  taskId: number;
  brief: string;
  status: string;
  sessionId?: string | null;
  workerId?: string | null;
  workDir?: string | null;
  gitBranch?: string | null;
  capturedAt: string;
  eventCount: number;
  events: string[];
};

type Worker = {
  id: string;
  name: string;
  workDir: string;
  sessionId?: string | null;
  activeSessionId?: string | null;
  sessionPath?: string | null;
  model: string;
  effort: string;
  pid: number;
  running: boolean;
  workingSinceMs?: number | null;
  status: WorkerStatus;
  assignedTaskIds: number[];
  recentEvents: string[];
  queuedMessages: string[];
};

type WorkerEventsPush = {
  workerId: string;
  sessionId?: string | null;
  activeSessionId?: string | null;
  events: string[];
  worker?: Worker | null;
};

type WorkerRefreshMode = "websocket" | "polling";

type WorkerTaskHistory = {
  id: number;
  brief: string;
  status: TaskStatus;
  detail?: string | null;
  workerId?: string | null;
  sessionId?: string | null;
  workDir?: string | null;
  updatedAt: string;
  linkedAt?: string | null;
};

type ComposerAttachment = {
  id: string;
  name: string;
  path: string;
  size: number;
  mime: string;
  source: "paste" | "drop";
};

type UserInputListItem = {
  id?: string;
  text: string;
  queued?: boolean;
};

function formatLocalDateTime(value?: string | null): string {
  if (!value) return "-";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString(undefined, {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

function capTerminalEvents(events: string[]): string[] {
  return events.slice(-TERMINAL_MAX_RENDERED_EVENTS);
}

type AssignmentJobStatus = "running" | "succeeded" | "failed";

type AssignmentJob = {
  jobId: string;
  workerId: string;
  target?: string | null;
  createWorktree: boolean;
  clearContext: boolean;
  status: AssignmentJobStatus;
  message: string;
  log: string[];
  result?: {
    taskId: number;
    workerId: string;
    sent: boolean;
  } | null;
  error?: string | null;
};

type WorkerCreationJob = {
  jobId: string;
  target?: string | null;
  createWorktree: boolean;
  status: AssignmentJobStatus;
  message: string;
  log: string[];
  result?: Worker | null;
  error?: string | null;
};

type ProgressJob = Pick<AssignmentJob, "jobId" | "target" | "createWorktree" | "status" | "message" | "log" | "error">;

type OperationProgress = {
  title: string;
  job: ProgressJob;
};

type CodexSession = {
  sessionId: string;
  cwd: string;
  summary: string;
  path: string;
  modifiedMs: number;
};

type PairingInfo = {
  baseUrl: string;
  urls: string[];
  token: string;
  tokenRequiredForRemote: boolean;
};

type PairingConfig = {
  baseUrl: string;
  token: string;
};

const importMeta = import.meta as unknown as { env?: { VITE_TASK_BOARD_API?: string } };
const PAIRING_STORAGE_KEY = "task-board.mobilePairing";
const PUBLIC_PAIRING_URL_STORAGE_KEY = "task-board.publicPairingUrl";
const SMART_CONTROL_LOG_STORAGE_KEY = "task-board.smartControl.logs";
const SMART_CONTROL_VISIBLE_LOG_LIMIT = 300;
const TERMINAL_FETCH_EVENT_LIMIT = 50;
const TERMINAL_MAX_RENDERED_EVENTS = 100;
const API_BASES = importMeta.env?.VITE_TASK_BOARD_API
  ? [importMeta.env.VITE_TASK_BOARD_API]
  : ["http://127.0.0.1:8788/api", "http://127.0.0.1:8789/api"];
let activePairingConfig = loadPairingConfig();
let activeApiBase = activePairingConfig?.baseUrl ?? API_BASES[0];
const REFRESH_MS = 30000;
const DEFAULT_WORK_DIR = "C:\\projects\\mgame";
const DEFAULT_CODEX_MODEL = "gpt-5.5";
const CODEX_MODEL_OPTIONS = ["gpt-5.5", "gpt-5.1", "gpt-5", "gpt-5.5-codex"];
const DEFAULT_CODEX_EFFORT = "high";
const CODEX_EFFORT_OPTIONS = ["medium", "high", "xhigh"];
const TASK_STATUS_DRAFT: TaskStatus = "\u8349\u7a3f";
const TASK_STATUS_CLAIMABLE: TaskStatus = "\u5f85\u9886\u53d6";
const TASK_STATUS_IN_PROGRESS: TaskStatus = "\u8fdb\u884c\u4e2d";
const TASK_STATUS_REVIEW_PENDING: TaskStatus = "\u5f85\u5ba1\u6838";
const TASK_STATUS_REVIEW_IN_PROGRESS: TaskStatus = "\u5ba1\u6838\u4e2d";
const TASK_STATUS_PLAN_REVIEW: TaskStatus = "\u8ba1\u5212\u5f85\u786e\u8ba4";
const TASK_STATUS_MERGE_PENDING: TaskStatus = "\u5f85\u5408\u5e76";
const TASK_STATUS_MERGED: TaskStatus = "\u5df2\u5408\u5e76";
const TASK_STATUS_COMPLETED: TaskStatus = "\u5df2\u5b8c\u6210";

class ApiResponseError extends Error {}

async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const pairingConfig = loadPairingConfig();
  if (pairingConfig && pairingConfig.baseUrl !== activeApiBase) {
    activePairingConfig = pairingConfig;
    activeApiBase = pairingConfig.baseUrl;
  }
  const localCandidates = pairingConfig ? [pairingConfig.baseUrl] : API_BASES;
  const candidates = [activeApiBase, ...localCandidates.filter((base) => base !== activeApiBase)];
  let lastError: unknown = null;
  const timeoutMs = requestTimeoutMs(path, init);
  for (const base of candidates) {
    const controller = new AbortController();
    const timer = window.setTimeout(() => controller.abort(), timeoutMs);
    try {
      const response = await fetch(`${base}${path}`, {
        headers: apiHeaders(init?.headers),
        signal: controller.signal,
        ...init,
      });
      const raw = await response.text();
      let envelope: ApiEnvelope<T> | null = null;
      try {
        envelope = raw ? (JSON.parse(raw) as ApiEnvelope<T>) : null;
      } catch {
        // Some framework-level errors are plain text; surface them instead of
        // hiding the useful message behind a JSON parse failure.
      }
      if (!response.ok || !envelope?.ok) {
        throw new ApiResponseError(envelope?.error || raw || `HTTP ${response.status}`);
      }
      activeApiBase = base;
      return envelope.data;
    } catch (err) {
      if (err instanceof ApiResponseError) throw err;
      lastError = err;
    } finally {
      window.clearTimeout(timer);
    }
  }
  throw lastError instanceof Error ? lastError : new Error(String(lastError));
}

function apiHeaders(headers?: HeadersInit): HeadersInit {
  const next = new Headers(headers);
  if (!next.has("content-type")) {
    next.set("content-type", "application/json");
  }
  const token = loadPairingConfig()?.token || activePairingConfig?.token || "";
  if (token) {
    next.set("x-task-board-token", token);
    next.set("authorization", `Bearer ${token}`);
  }
  return next;
}

function loadPairingConfig(): PairingConfig | null {
  try {
    const raw = window.localStorage.getItem(PAIRING_STORAGE_KEY);
    if (!raw) return null;
    const value = JSON.parse(raw) as Partial<PairingConfig>;
    if (!value.baseUrl || !value.token) return null;
    return { baseUrl: normalizeApiBase(value.baseUrl), token: value.token };
  } catch {
    return null;
  }
}

function savePairingConfig(config: PairingConfig) {
  const normalized = { baseUrl: normalizeApiBase(config.baseUrl), token: config.token };
  window.localStorage.setItem(PAIRING_STORAGE_KEY, JSON.stringify(normalized));
  activePairingConfig = normalized;
  activeApiBase = normalized.baseUrl;
}

function clearPairingConfig() {
  window.localStorage.removeItem(PAIRING_STORAGE_KEY);
  activePairingConfig = null;
  activeApiBase = API_BASES[0];
}

function loadPublicPairingUrl() {
  try {
    return window.localStorage.getItem(PUBLIC_PAIRING_URL_STORAGE_KEY) || "";
  } catch {
    return "";
  }
}

function savePublicPairingUrl(value: string) {
  try {
    if (value.trim()) {
      window.localStorage.setItem(PUBLIC_PAIRING_URL_STORAGE_KEY, value.trim());
    } else {
      window.localStorage.removeItem(PUBLIC_PAIRING_URL_STORAGE_KEY);
    }
  } catch {
    // Pairing still works with the local QR code if browser storage fails.
  }
}

function loadSmartControlLogs() {
  try {
    const raw = window.localStorage.getItem(SMART_CONTROL_LOG_STORAGE_KEY);
    if (!raw) return [];
    const value = JSON.parse(raw);
    return Array.isArray(value) ? value.filter((line): line is string => typeof line === "string") : [];
  } catch {
    return [];
  }
}

function saveSmartControlLogs(logs: string[]) {
  try {
    window.localStorage.setItem(SMART_CONTROL_LOG_STORAGE_KEY, JSON.stringify(logs));
  } catch {
    // Keep the in-memory log usable even if the browser storage quota is hit.
  }
}

function normalizeApiBase(value: string) {
  const trimmed = value.trim().replace(/\/+$/, "");
  if (!trimmed) return trimmed;
  return trimmed.endsWith("/api") ? trimmed : `${trimmed}/api`;
}

function isMobileClient() {
  return /Android|iPhone|iPad|iPod/i.test(navigator.userAgent);
}

function parsePairingPayload(raw: string): PairingConfig {
  const text = raw.trim();
  try {
    const value = JSON.parse(text) as Partial<PairingConfig> & { url?: string; api?: string };
    const baseUrl = value.baseUrl || value.url || value.api || "";
    const token = value.token || "";
    if (baseUrl && token) {
      return { baseUrl: normalizeApiBase(baseUrl), token };
    }
  } catch {
    // Fall through to URL parsing.
  }

  const url = new URL(text);
  const token = url.searchParams.get("token") || "";
  if (!token) throw new Error("二维码缺少 token");
  url.searchParams.delete("token");
  return { baseUrl: normalizeApiBase(url.toString()), token };
}

function pairingPayload(info: PairingInfo, baseUrl: string) {
  return JSON.stringify({
    type: "task-board-pairing",
    baseUrl,
    token: info.token,
  });
}

async function openCodexResumeCmd(worker: Worker) {
  if (!worker.sessionId) throw new Error("worker has no Codex session id yet");
  const tauriWindow = window as unknown as { __TAURI_INTERNALS__?: unknown };
  if (tauriWindow.__TAURI_INTERNALS__) {
    try {
      await invoke("open_codex_resume_cmd", {
        workDir: worker.workDir,
        sessionId: worker.sessionId,
      });
      return;
    } catch (err) {
      console.warn("Tauri open cmd failed, falling back to backend", err);
    }
  }
  await api(`/workers/${worker.id}/open-cmd`, { method: "POST" });
}

async function openWorkerDirectory(worker: Worker) {
  await invoke("open_work_dir", { workDir: worker.workDir });
}

function apiWebSocketUrl(path: string): string {
  const base = activeApiBase.replace(/\/$/, "");
  const url = new URL(`${base}${path}`);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  const token = loadPairingConfig()?.token || activePairingConfig?.token || "";
  if (token) url.searchParams.set("token", token);
  return url.toString();
}

async function saveComposerAttachment(file: File, source: ComposerAttachment["source"]): Promise<ComposerAttachment> {
  const existingPath = source === "drop" ? fileSystemPathForDroppedFile(file) : "";
  if (existingPath) {
    return {
      id: newId(),
      name: file.name || fileNameFromPath(existingPath),
      path: existingPath,
      size: file.size,
      mime: file.type,
      source,
    };
  }

  const bytes = Array.from(new Uint8Array(await file.arrayBuffer()));
  const path = await invoke<string>("save_temp_attachment", {
    fileName: file.name || defaultAttachmentName(file.type),
    bytes,
  });
  return {
    id: newId(),
    name: file.name || fileNameFromPath(path),
    path,
    size: file.size,
    mime: file.type,
    source,
  };
}

async function imageFileToPngFile(file: File): Promise<File> {
  const bitmap = await createImageBitmap(file);
  const canvas = document.createElement("canvas");
  canvas.width = bitmap.width;
  canvas.height = bitmap.height;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("failed to create image canvas");
  context.drawImage(bitmap, 0, 0);
  bitmap.close();
  const blob = await new Promise<Blob>((resolve, reject) => {
    canvas.toBlob((value) => (value ? resolve(value) : reject(new Error("failed to encode pasted image"))), "image/png");
  });
  return new File([blob], `pasted-image-${Date.now()}.png`, { type: "image/png" });
}

function buildComposerMessage(text: string, attachments: ComposerAttachment[]) {
  const message = text.trim();
  if (!attachments.length) return message;
  const lines = attachments.map((attachment) => `- ${attachment.path}`);
  const prefix = message || "Please inspect the attached file(s).";
  return `${prefix}\n\nAttachments:\n${lines.join("\n")}`;
}

function buildTaskDetail(text: string, attachments: ComposerAttachment[]) {
  const detail = text.trim();
  if (!attachments.length) return detail;
  const lines = attachments.map((attachment) => `- ${attachment.path}`);
  return `${detail ? `${detail}\n\n` : ""}附件:\n${lines.join("\n")}`;
}

async function openExternalUrl(href?: string) {
  if (!href) return;
  let url: URL;
  try {
    url = new URL(href, window.location.href);
  } catch {
    return;
  }
  if (!["http:", "https:"].includes(url.protocol)) return;
  try {
    await invoke("open_external_url", { url: url.href });
  } catch {
    window.open(url.href, "_blank", "noopener,noreferrer");
  }
}

function fileSystemPathForDroppedFile(file: File) {
  const candidate = file as unknown as { path?: string };
  return typeof candidate.path === "string" ? candidate.path : "";
}

function fileNameFromPath(path: string) {
  return path.split(/[\\/]/).filter(Boolean).pop() || "attachment";
}

function defaultAttachmentName(mime: string) {
  if (mime === "image/png") return `pasted-image-${Date.now()}.png`;
  return `attachment-${Date.now()}.bin`;
}

function newId() {
  return typeof crypto !== "undefined" && "randomUUID" in crypto ? crypto.randomUUID() : `${Date.now()}-${Math.random()}`;
}

function requestTimeoutMs(path: string, init?: RequestInit) {
  const method = String(init?.method ?? "GET").toUpperCase();
  if (method !== "GET") return 120000;
  if (path.startsWith("/codex-sessions")) return 15000;
  return 5000;
}

function Root() {
  const [paired, setPaired] = React.useState(() => !isMobileClient() || Boolean(loadPairingConfig()));
  if (!paired) {
    return (
      <MobilePairingScreen
        onPaired={(config) => {
          savePairingConfig(config);
          setPaired(true);
        }}
      />
    );
  }
  return <App onResetPairing={() => setPaired(false)} />;
}

function App({ onResetPairing }: { onResetPairing?: () => void }) {
  const [tasks, setTasks] = React.useState<Task[]>([]);
  const [workers, setWorkers] = React.useState<Worker[]>([]);
  const [loading, setLoading] = React.useState(true);
  const [refreshing, setRefreshing] = React.useState(false);
  const [error, setError] = React.useState("");
  const [apiBase, setApiBase] = React.useState(activeApiBase);
  const [taskDialogOpen, setTaskDialogOpen] = React.useState(false);
  const [editingTask, setEditingTask] = React.useState<Task | null>(null);
  const [nextStepTask, setNextStepTask] = React.useState<Task | null>(null);
  const [workerDialogOpen, setWorkerDialogOpen] = React.useState(false);
  const [settingsOpen, setSettingsOpen] = React.useState(false);
  const [activeView, setActiveView] = React.useState("tasks");
  const [taskBoardMode, setTaskBoardMode] = React.useState<"active" | "completed">("active");
  const [completedTotal, setCompletedTotal] = React.useState(0);

  const load = React.useCallback(async (initial = false) => {
    if (initial) setLoading(true);
    else setRefreshing(true);
    try {
      const [nextTasks, nextWorkers] = await Promise.all([api<Task[]>("/tasks"), api<Worker[]>("/workers")]);
      setTasks(nextTasks);
      setWorkers(nextWorkers);
      setApiBase(activeApiBase);
      setError("");
    } catch (err) {
      setError(String(err));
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

  React.useEffect(() => {
    if (activeView !== "tasks" && !workers.some((worker) => worker.id === activeView)) {
      setActiveView("tasks");
    }
  }, [activeView, workers]);

  const activeTasks = tasks.filter(
    (task) => task.status === TASK_STATUS_IN_PROGRESS || task.status === TASK_STATUS_REVIEW_IN_PROGRESS,
  );
  const attentionTasks = tasks.filter(isTaskAttention);
  const claimableTasks = tasks.filter((task) => task.status === TASK_STATUS_CLAIMABLE);
  const draftTasks = tasks.filter((task) => task.status === TASK_STATUS_DRAFT);

  return (
    <main className="app-shell">
      {loading ? <StateBand icon={<Clock size={18} />} text="正在连接 backend" /> : null}
      {error ? <StateBand icon={<AlertTriangle size={18} />} text={error} tone="error" /> : null}

      <section className="workspace-shell">
        <section className={`workspace-panel ${activeView === "tasks" ? "active" : ""}`} hidden={activeView !== "tasks"}>
          <section className="board-section task-board-section">
            <div className="task-manager-header">
              <div>
                <h1>Task Board</h1>
                <p>{apiBase}</p>
              </div>
              <div className="top-actions">
                <Metric label="任务" value={String(tasks.length)} />
                <Metric label="Workers" value={String(workers.length)} tone="active" />
                <button
                  className="icon-button"
                  onClick={() => {
                    setEditingTask(null);
                    setTaskDialogOpen(true);
                  }}
                  title="添加任务"
                >
                  <Plus size={18} />
                </button>
                <button className="icon-button" onClick={() => setWorkerDialogOpen(true)} title="添加 worker">
                  <Bot size={18} />
                </button>
                <button className="icon-button" onClick={() => setSettingsOpen(true)} title="设置">
                  <Settings size={18} />
                </button>
                <button className="icon-button" onClick={() => void load(false)} disabled={refreshing} title="刷新">
                  <RefreshCw size={18} className={refreshing ? "spin" : ""} />
                </button>
              </div>
            </div>
            <div className="task-board-tabs">
              <button
                className={taskBoardMode === "active" ? "active" : ""}
                type="button"
                onClick={() => setTaskBoardMode("active")}
              >
                进行中的任务
                <span>{activeTasks.length + attentionTasks.length + claimableTasks.length + draftTasks.length}</span>
              </button>
              <button
                className={taskBoardMode === "completed" ? "active" : ""}
                type="button"
                onClick={() => setTaskBoardMode("completed")}
              >
                已完成任务
                <span>{completedTotal}</span>
              </button>
              <small>{taskBoardMode === "active" ? "任务从这里分配给后台 worker" : "按完成时间倒序"}</small>
            </div>
            {taskBoardMode === "active" ? (
              <>
                <div className="task-lanes">
                  <TaskLane
                    title="进行中"
                    tasks={activeTasks}
                    workers={workers}
                    onEdit={setNextStepTask}
                    onOpenWorker={(worker) => setActiveView(worker.id)}
                  />
                  <TaskLane
                    title="需要确认"
                    tasks={attentionTasks}
                    workers={workers}
                    onEdit={setNextStepTask}
                    onOpenWorker={(worker) => setActiveView(worker.id)}
                  />
                  <TaskLane
                    title="待领取"
                    tasks={claimableTasks}
                    workers={workers}
                    onEdit={setEditingTaskAndOpen}
                    compact
                    compactTitleLimit={30}
                    collapsibleCount={8}
                  />
                  <TaskLane
                    title="草稿"
                    tasks={draftTasks}
                    workers={workers}
                    onEdit={setEditingTaskAndOpen}
                    compact
                    compactTitleLimit={30}
                    collapsibleCount={8}
                  />
                </div>
              </>
            ) : (
              <CompletedTaskList workers={workers} onTotalChange={setCompletedTotal} />
            )}
            <div hidden={taskBoardMode !== "active"}>
              <SmartControlPanel tasks={tasks} workers={workers} onChanged={() => load(false)} />
            </div>
          </section>
        </section>
        {workers.map((worker) => (
          <WorkerDetailDialog
            key={worker.id}
            worker={worker}
            embedded
            active={activeView === worker.id}
            onClose={() => setActiveView("tasks")}
            onDeleted={async () => {
              setActiveView("tasks");
              await load(false);
            }}
            onChanged={async () => {
              await load(false);
            }}
          />
        ))}
      </section>

      <nav className="worker-taskbar" aria-label="Workspace tabs">
        <button
          className={`taskbar-tab task-manager-tab ${activeView === "tasks" ? "active" : ""}`}
          onClick={() => setActiveView("tasks")}
          title="任务管理"
        >
          <CheckCircle2 size={17} />
          <span>任务管理</span>
        </button>
        <div className="taskbar-workers">
          {workers.map((worker) => {
            const workerTasks = tasks.filter((task) => task.status !== TASK_STATUS_COMPLETED && taskBelongsToWorker(task, worker));
            const hasAttentionTask = workerTasks.some(isTaskAttention);
            return (
              <button
                className={`taskbar-tab worker-tab ${worker.status} ${activeView === worker.id ? "active" : ""}`}
                key={worker.id}
                onClick={() => setActiveView(worker.id)}
                title={`${worker.name}\n${worker.workDir}`}
              >
                <span className="taskbar-worker-title">
                  <Bot size={16} />
                  <span className="taskbar-worker-name">{worker.name}</span>
                </span>
                {workerTasks[0] ? <span className="taskbar-task-name">{workerTasks[0].brief}</span> : null}
                {hasAttentionTask ? <span className="worker-attention-dot" title="有关联任务需要确认" /> : null}
              </button>
            );
          })}
          <button className="taskbar-add-worker" onClick={() => setWorkerDialogOpen(true)} title="添加 worker">
            <Plus size={17} />
          </button>
        </div>
      </nav>

      {taskDialogOpen ? (
        <TaskDialog
          task={editingTask}
          tasks={tasks}
          workers={workers}
          onClose={() => {
            setTaskDialogOpen(false);
            setEditingTask(null);
          }}
          onDone={() => void load(false)}
        />
      ) : null}
      {workerDialogOpen ? <WorkerDialog onClose={() => setWorkerDialogOpen(false)} onDone={() => void load(false)} /> : null}
      {settingsOpen ? <SettingsDialog onClose={() => setSettingsOpen(false)} onResetPairing={onResetPairing} /> : null}
      {nextStepTask ? (
        <TaskNextStepDialog
          task={nextStepTask}
          workers={workers}
          onClose={() => setNextStepTask(null)}
          onDone={() => void load(false)}
        />
      ) : null}
    </main>
  );

  function setEditingTaskAndOpen(task: Task) {
    if (
      task.status === TASK_STATUS_IN_PROGRESS ||
      task.status === TASK_STATUS_REVIEW_IN_PROGRESS ||
      task.status === TASK_STATUS_PLAN_REVIEW ||
      task.status === TASK_STATUS_REVIEW_PENDING ||
      task.status === TASK_STATUS_MERGE_PENDING
    ) {
      setNextStepTask(task);
      return;
    }
    setEditingTask(task);
    setTaskDialogOpen(true);
  }
}

function SettingsDialog({ onClose, onResetPairing }: { onClose: () => void; onResetPairing?: () => void }) {
  const [pairing, setPairing] = React.useState<PairingInfo | null>(null);
  const [selectedUrl, setSelectedUrl] = React.useState("");
  const [publicUrl, setPublicUrl] = React.useState(() => loadPublicPairingUrl());
  const [qrUrl, setQrUrl] = React.useState("");
  const [publicQrUrl, setPublicQrUrl] = React.useState("");
  const [error, setError] = React.useState("");

  React.useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const info = await api<PairingInfo>("/pairing");
        if (cancelled) return;
        setPairing(info);
        setSelectedUrl(info.baseUrl);
        setError("");
      } catch (err) {
        if (!cancelled) setError(String(err));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  React.useEffect(() => {
    if (!pairing || !selectedUrl) return;
    let cancelled = false;
    void QRCode.toDataURL(pairingPayload(pairing, selectedUrl), {
      margin: 1,
      width: 280,
      color: { dark: "#111827", light: "#ffffff" },
    }).then((url) => {
      if (!cancelled) setQrUrl(url);
    });
    return () => {
      cancelled = true;
    };
  }, [pairing, selectedUrl]);

  React.useEffect(() => {
    savePublicPairingUrl(publicUrl);
    const normalizedPublicUrl = publicUrl.trim() ? normalizeApiBase(publicUrl) : "";
    if (!pairing || !normalizedPublicUrl) {
      setPublicQrUrl("");
      return;
    }
    let cancelled = false;
    void QRCode.toDataURL(pairingPayload(pairing, normalizedPublicUrl), {
      margin: 1,
      width: 280,
      color: { dark: "#111827", light: "#ffffff" },
    }).then((url) => {
      if (!cancelled) setPublicQrUrl(url);
    });
    return () => {
      cancelled = true;
    };
  }, [pairing, publicUrl]);

  return (
    <Modal title="设置" subtitle="手机端配对" onClose={onClose} wide>
      {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
      <div className="settings-grid">
        <div className="qr-panel">
          <strong>本机访问</strong>
          {qrUrl ? <img src={qrUrl} alt="Task Board local HTTP QR" /> : <div className="qr-placeholder">Loading QR</div>}
        </div>
        <div className="qr-panel">
          <strong>公网访问</strong>
          {publicQrUrl ? <img src={publicQrUrl} alt="Task Board public HTTP QR" /> : <div className="qr-placeholder">输入公网 HTTP 地址</div>}
        </div>
        <div className="settings-fields">
          <label>
            <span>HTTP 地址</span>
            <select value={selectedUrl} onChange={(event) => setSelectedUrl(event.target.value)}>
              {(pairing?.urls ?? []).map((url) => (
                <option value={url} key={url}>
                  {url}
                </option>
              ))}
            </select>
          </label>
          <label>
            <span>公网 HTTP 地址</span>
            <input
              value={publicUrl}
              onChange={(event) => setPublicUrl(event.target.value)}
              placeholder="http://100.67.139.119"
            />
          </label>
          <label>
            <span>API Token</span>
            <input value={pairing?.token ?? ""} readOnly />
          </label>
          {isMobileClient() ? (
            <button
              className="secondary-button"
              onClick={() => {
                clearPairingConfig();
                onClose();
                onResetPairing?.();
              }}
            >
              重新扫码
            </button>
          ) : null}
        </div>
      </div>
      <DialogActions>
        <button className="primary-button" onClick={onClose}>关闭</button>
      </DialogActions>
    </Modal>
  );
}

function MobilePairingScreen({ onPaired }: { onPaired: (config: PairingConfig) => void }) {
  const videoRef = React.useRef<HTMLVideoElement | null>(null);
  const controlsRef = React.useRef<IScannerControls | null>(null);
  const [manual, setManual] = React.useState("");
  const [error, setError] = React.useState("");
  const [scanning, setScanning] = React.useState(false);

  const acceptPayload = React.useCallback(
    async (raw: string) => {
      try {
        const config = parsePairingPayload(raw);
        savePairingConfig(config);
        activeApiBase = config.baseUrl;
        await api("/health");
        controlsRef.current?.stop();
        onPaired(config);
      } catch (err) {
        setError(String(err));
      }
    },
    [onPaired],
  );

  React.useEffect(() => {
    let cancelled = false;
    const reader = new BrowserQRCodeReader();
    void (async () => {
      if (!videoRef.current) return;
      try {
        setScanning(true);
        controlsRef.current = await reader.decodeFromVideoDevice(undefined, videoRef.current, (result, err) => {
          if (cancelled) return;
          if (result) {
            void acceptPayload(result.getText());
          } else if (err && err.name !== "NotFoundException") {
            setError(err.message);
          }
        });
      } catch (err) {
        if (!cancelled) setError(String(err));
      } finally {
        if (!cancelled) setScanning(false);
      }
    })();
    return () => {
      cancelled = true;
      controlsRef.current?.stop();
    };
  }, [acceptPayload]);

  return (
    <main className="mobile-pairing-shell">
      <section className="mobile-pairing-card">
        <div className="mobile-pairing-title">
          <Smartphone size={22} />
          <h1>Task Board</h1>
        </div>
        <video ref={videoRef} className="qr-video" muted playsInline />
        <div className="scan-status">{scanning ? "正在打开相机" : "扫描 PC 设置里的 HTTP 二维码"}</div>
        {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
        <textarea
          value={manual}
          onChange={(event) => setManual(event.target.value)}
          placeholder="也可以粘贴二维码内容"
          rows={3}
        />
        <button className="primary-button" disabled={!manual.trim()} onClick={() => void acceptPayload(manual)}>
          连接
        </button>
      </section>
    </main>
  );
}

function SmartControlPanel({
  tasks,
  workers,
  onChanged,
}: {
  tasks: Task[];
  workers: Worker[];
  onChanged: () => Promise<void>;
}) {
  const [autoAssign, setAutoAssign] = React.useState(true);
  const [autoReview, setAutoReview] = React.useState(false);
  const [autoConfirm, setAutoConfirm] = React.useState(false);
  const [autoMerge, setAutoMerge] = React.useState(false);
  const [autoClose, setAutoClose] = React.useState(false);
  const [intervalSeconds, setIntervalSeconds] = React.useState(15);
  const [assignWorkerFilter, setAssignWorkerFilter] = React.useState<"all" | "selected">("all");
  const [selectedAssignWorkerIds, setSelectedAssignWorkerIds] = React.useState<string[]>([]);
  const [running, setRunning] = React.useState(false);
  const [logs, setLogs] = React.useState<string[]>(() => loadSmartControlLogs());
  const cycleRunningRef = React.useRef(false);
  const latestStateRef = React.useRef({
    tasks,
    workers,
    autoAssign,
    autoReview,
    autoMerge,
    autoClose,
    assignWorkerFilter,
    selectedAssignWorkerIds,
    onChanged,
  });
  const visibleLogs = logs.slice(-SMART_CONTROL_VISIBLE_LOG_LIMIT);
  const assignScopeLabel =
    assignWorkerFilter === "all" ? "全部 worker" : selectedAssignWorkerIds.length ? `${selectedAssignWorkerIds.length} 个 worker` : "未选择 worker";
  const options = React.useMemo(
    () =>
      [
        autoAssign ? `自动分配任务(${assignScopeLabel})` : "",
        autoReview ? "自动审核" : "",
        autoConfirm ? "自动确认(慎用)" : "",
        autoMerge ? "自动合并" : "",
        autoClose ? "自动关闭任务" : "",
      ].filter(Boolean),
    [assignScopeLabel, autoAssign, autoClose, autoConfirm, autoMerge, autoReview],
  );

  const appendLog = React.useCallback((message: string) => {
    setLogs((current) => [...current, `${new Date().toLocaleString()}  ${message}`]);
  }, []);

  React.useEffect(() => {
    saveSmartControlLogs(logs);
  }, [logs]);

  React.useEffect(() => {
    latestStateRef.current = {
      tasks,
      workers,
      autoAssign,
      autoReview,
      autoMerge,
      autoClose,
      assignWorkerFilter,
      selectedAssignWorkerIds,
      onChanged,
    };
  }, [tasks, workers, autoAssign, autoReview, autoMerge, autoClose, assignWorkerFilter, selectedAssignWorkerIds, onChanged]);

  const runCycle = React.useCallback(async () => {
    if (cycleRunningRef.current) {
      appendLog("上一轮检查仍在执行，跳过本轮");
      return;
    }
    cycleRunningRef.current = true;
    let actionCount = 0;
    try {
      const snapshot = latestStateRef.current;
      appendLog(`开始检查: ${options.length ? options.join(" / ") : "未启用任何自动项"}`);

      if (snapshot.autoReview) {
        const reviewTasks = snapshot.tasks.filter((task) => task.status === TASK_STATUS_REVIEW_PENDING);
        for (const task of reviewTasks) {
          const worker = workerForTask(task, snapshot.workers);
          if (!worker || worker.status !== "idle" || !taskBelongsToWorker(task, worker)) {
            appendLog(`TASK-${task.id} 自动审核跳过: worker 不空闲或未关联当前任务`);
            continue;
          }
          await api(`/workers/${worker.id}/send`, {
            method: "POST",
            body: JSON.stringify({ text: buildAutoReviewInstruction(task.id) }),
          });
          await api(`/tasks/${task.id}`, {
            method: "PATCH",
            body: JSON.stringify({ status: TASK_STATUS_REVIEW_IN_PROGRESS }),
          });
          actionCount += 1;
          appendLog(`TASK-${task.id} 已发送自动审核给 ${worker.name}`);
        }
      }

      if (snapshot.autoMerge) {
        const mergeTasks = snapshot.tasks.filter((task) => task.status === TASK_STATUS_MERGE_PENDING);
        for (const task of mergeTasks) {
          const worker = workerForTask(task, snapshot.workers);
          if (!worker || worker.status !== "idle" || !taskBelongsToWorker(task, worker)) {
            appendLog(`TASK-${task.id} 自动合并跳过: worker 不空闲或未关联当前任务`);
            continue;
          }
          await api(`/tasks/${task.id}/merge`, { method: "POST" });
          actionCount += 1;
          appendLog(`TASK-${task.id} 已发送自动合并给 ${worker.name}`);
        }
      }

      if (snapshot.autoClose) {
        const mergedTasks = snapshot.tasks.filter((task) => task.status === TASK_STATUS_MERGED);
        for (const task of mergedTasks) {
          await api(`/tasks/${task.id}`, {
            method: "PATCH",
            body: JSON.stringify({
              status: TASK_STATUS_COMPLETED,
              userConfirmedCompleted: true,
            }),
          });
          actionCount += 1;
          appendLog(`TASK-${task.id} 已自动关闭为已完成`);
        }
      }

      if (snapshot.autoAssign) {
        const claimableTasks = snapshot.tasks.filter((task) => task.status === TASK_STATUS_CLAIMABLE);
        const scopedWorkers =
          snapshot.assignWorkerFilter === "selected"
            ? snapshot.workers.filter((worker) => snapshot.selectedAssignWorkerIds.includes(worker.id))
            : snapshot.workers;
        const freeWorkers = scopedWorkers.filter((worker) => isWorkerAssignableForNewTask(worker, snapshot.tasks));
        const assignCount = Math.min(claimableTasks.length, freeWorkers.length);
        for (let index = 0; index < assignCount; index += 1) {
          const task = claimableTasks[index];
          const worker = freeWorkers[index];
          await api(`/workers/${worker.id}/assign-task`, {
            method: "POST",
            body: JSON.stringify({
              taskId: task.id,
              brief: task.brief,
              detail: task.detail || null,
              createWorktree: false,
              clearContext: true,
            }),
          });
          actionCount += 1;
          appendLog(`TASK-${task.id} 已自动分配给 ${worker.name}`);
        }
        if (claimableTasks.length && snapshot.assignWorkerFilter === "selected" && !snapshot.selectedAssignWorkerIds.length) {
          appendLog("存在待领取任务，但自动分配 worker 范围未选择任何 worker");
        }
        if (claimableTasks.length && !assignCount) {
          appendLog("存在待领取任务，但当前没有空闲且无关联任务的 worker");
        }
      }

      if (actionCount > 0) {
        await snapshot.onChanged();
      } else {
        appendLog("本轮没有可执行操作");
      }
    } catch (err) {
      appendLog(`执行失败: ${String(err)}`);
    } finally {
      cycleRunningRef.current = false;
    }
  }, [appendLog, options]);

  React.useEffect(() => {
    if (!running) return undefined;
    appendLog(`智能总控已启动，检查间隔 ${intervalSeconds}s`);
    void runCycle();
    const timer = window.setInterval(() => {
      void runCycle();
    }, Math.max(1, intervalSeconds) * 1000);
    return () => window.clearInterval(timer);
  }, [appendLog, intervalSeconds, runCycle, running]);

  function toggleRunning() {
    setRunning((current) => {
      const next = !current;
      appendLog(next ? "收到启动指令" : "收到停止指令");
      return next;
    });
  }

  function toggleAssignWorker(workerId: string) {
    setSelectedAssignWorkerIds((current) =>
      current.includes(workerId) ? current.filter((id) => id !== workerId) : [...current, workerId],
    );
  }

  return (
    <section className="smart-control-panel" aria-label="智能总控">
      <div className="smart-control-options">
        <div className="smart-control-title">
          <strong>智能总控</strong>
          <span>{running ? "执行中" : "未执行"}</span>
        </div>
        <label className="inline-check">
          <input type="checkbox" checked={autoAssign} onChange={(event) => setAutoAssign(event.target.checked)} />
          <span>自动分配任务</span>
        </label>
        <div className="smart-worker-scope">
          <label>
            <span>分配 worker 范围</span>
            <select value={assignWorkerFilter} onChange={(event) => setAssignWorkerFilter(event.target.value as "all" | "selected")}>
              <option value="all">全部 worker</option>
              <option value="selected">指定 worker</option>
            </select>
          </label>
          {assignWorkerFilter === "selected" ? (
            <div className="smart-worker-picker">
              {workers.map((worker) => (
                <label className="inline-check" key={worker.id}>
                  <input
                    type="checkbox"
                    checked={selectedAssignWorkerIds.includes(worker.id)}
                    onChange={() => toggleAssignWorker(worker.id)}
                  />
                  <span>{worker.name}</span>
                </label>
              ))}
              {!workers.length ? <small>暂无 worker</small> : null}
            </div>
          ) : null}
        </div>
        <label className="inline-check">
          <input type="checkbox" checked={autoReview} onChange={(event) => setAutoReview(event.target.checked)} />
          <span>自动审核</span>
        </label>
        <label className="inline-check smart-danger-option">
          <input type="checkbox" checked={autoConfirm} onChange={(event) => setAutoConfirm(event.target.checked)} />
          <span>自动确认</span>
          <em>慎用</em>
        </label>
        <label className="inline-check">
          <input type="checkbox" checked={autoMerge} onChange={(event) => setAutoMerge(event.target.checked)} />
          <span>自动合并</span>
        </label>
        <label className="inline-check">
          <input type="checkbox" checked={autoClose} onChange={(event) => setAutoClose(event.target.checked)} />
          <span>自动关闭任务</span>
        </label>
        <label className="smart-interval">
          <span>检查间隔</span>
          <input
            type="number"
            min={1}
            max={3600}
            value={intervalSeconds}
            onChange={(event) => setIntervalSeconds(Math.max(1, Number(event.target.value) || 1))}
          />
          <small>秒</small>
        </label>
        <button
          className={`run-switch ${running ? "running" : ""}`}
          type="button"
          role="switch"
          aria-checked={running}
          onClick={toggleRunning}
        >
          <span />
          <strong>{running ? "执行中" : "执行"}</strong>
        </button>
      </div>
      <div className="smart-control-log">
        <header>
          <strong>执行日志</strong>
          <span>{visibleLogs.length}/{logs.length}</span>
        </header>
        <div className="smart-log-lines">
          {visibleLogs.length ? visibleLogs.map((line, index) => <p key={`${line}-${index}`}>{line}</p>) : <p>暂无日志</p>}
        </div>
      </div>
    </section>
  );
}

function TaskLane({
  title,
  tasks,
  workers,
  onEdit,
  onOpenWorker,
  compact = false,
  compactTitleLimit = 20,
  collapsibleCount,
}: {
  title: string;
  tasks: Task[];
  workers: Worker[];
  onEdit: (task: Task) => void;
  onOpenWorker?: (worker: Worker) => void;
  compact?: boolean;
  compactTitleLimit?: number;
  collapsibleCount?: number;
}) {
  const [expanded, setExpanded] = React.useState(false);
  const canCollapse = typeof collapsibleCount === "number" && tasks.length > collapsibleCount;
  const visibleTasks = canCollapse && !expanded ? tasks.slice(0, collapsibleCount) : tasks;

  return (
    <div className="task-lane">
      <header>
        <h3>{title}</h3>
        <span>{tasks.length}</span>
      </header>
      <div className="task-stack">
        {visibleTasks.map((task) => (
          <article
            className={`task-card ${compact ? "compact" : ""}`}
            key={task.id}
            role="button"
            tabIndex={0}
            onClick={() => onEdit(task)}
            onKeyDown={(event) => {
              if (event.key === "Enter" || event.key === " ") onEdit(task);
            }}
          >
            <div className="task-card-top">
              <span className="task-id">TASK-{task.id}</span>
              {!compact ? (
                <span className="task-card-actions">
                  <StatusBadge status={task.status} />
                  {workerForTask(task, workers) ? (
                    <button
                      className="task-worker-button"
                      type="button"
                      title="打开关联 worker"
                      onClick={(event) => {
                        event.stopPropagation();
                        const worker = workerForTask(task, workers);
                        if (worker) onOpenWorker?.(worker);
                      }}
                      onKeyDown={(event) => event.stopPropagation()}
                    >
                      <Bot size={14} />
                    </button>
                  ) : null}
                </span>
              ) : null}
            </div>
            <h4>{compact ? taskTitlePreview(task.brief, compactTitleLimit) : task.brief}</h4>
            {!compact && task.detail ? <p>{task.detail}</p> : null}
            {!compact ? (
              <footer>
                <span>{task.workDir || "未绑定工作目录"}</span>
                <strong>{workerNameForTask(task, workers)}</strong>
              </footer>
            ) : null}
          </article>
        ))}
        {canCollapse ? (
          <button className="task-lane-more" type="button" onClick={() => setExpanded((value) => !value)}>
            {expanded ? "收起" : `更多 ${tasks.length - visibleTasks.length} 条`}
          </button>
        ) : null}
        {!tasks.length ? <div className="empty-row">暂无任务</div> : null}
      </div>
    </div>
  );
}

function CompletedTaskList({ workers, onTotalChange }: { workers: Worker[]; onTotalChange: (total: number) => void }) {
  const pageSize = 20;
  const [page, setPage] = React.useState(0);
  const [tasks, setTasks] = React.useState<Task[]>([]);
  const [total, setTotal] = React.useState(0);
  const [historyTask, setHistoryTask] = React.useState<Task | null>(null);
  const [snapshotTask, setSnapshotTask] = React.useState<Task | null>(null);
  const [messages, setMessages] = React.useState<string[]>([]);
  const [snapshot, setSnapshot] = React.useState<TaskSessionSnapshot | null>(null);
  const [snapshotMissing, setSnapshotMissing] = React.useState(false);
  const [loading, setLoading] = React.useState(false);
  const [snapshotLoading, setSnapshotLoading] = React.useState(false);
  const [pageLoading, setPageLoading] = React.useState(false);
  const [error, setError] = React.useState("");
  const pageCount = Math.max(1, Math.ceil(total / pageSize));
  const offset = page * pageSize;

  const loadPage = React.useCallback(async () => {
    setPageLoading(true);
    try {
      const result = await api<CompletedTasksPage>(`/tasks/completed?limit=${pageSize}&offset=${offset}`);
      setTasks(result.tasks);
      setTotal(result.total);
      onTotalChange(result.total);
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setPageLoading(false);
    }
  }, [offset, onTotalChange]);

  React.useEffect(() => {
    void loadPage();
  }, [loadPage]);

  async function openHistory(task: Task) {
    if (!task.sessionId) return;
    setHistoryTask(task);
    setLoading(true);
    try {
      setMessages(await api<string[]>(`/tasks/${task.id}/session-events?limit=0`));
      setError("");
    } catch (err) {
      setError(String(err));
      setMessages([]);
    } finally {
      setLoading(false);
    }
  }

  async function openSnapshot(task: Task) {
    setSnapshotTask(task);
    setSnapshot(null);
    setSnapshotMissing(false);
    setSnapshotLoading(true);
    try {
      setSnapshot(await api<TaskSessionSnapshot>(`/tasks/${task.id}/session-snapshot`));
      setError("");
    } catch (err) {
      const message = String(err);
      if (message.includes("no saved session snapshot") || message.includes("404")) {
        setSnapshotMissing(true);
        setError("");
      } else {
        setError(message);
      }
    } finally {
      setSnapshotLoading(false);
    }
  }

  return (
    <>
      <div className="completed-task-list">
        <div className="completed-task-pagination">
          <strong>已完成任务</strong>
          <span>
            {total ? `${offset + 1}-${Math.min(offset + tasks.length, total)} / ${total}` : "0 / 0"}
          </span>
          <button type="button" disabled={pageLoading || page <= 0} onClick={() => setPage((value) => Math.max(0, value - 1))}>
            上一页
          </button>
          <button
            type="button"
            disabled={pageLoading || page >= pageCount - 1}
            onClick={() => setPage((value) => Math.min(pageCount - 1, value + 1))}
          >
            下一页
          </button>
          <button type="button" disabled={pageLoading} onClick={() => void loadPage()}>
            刷新
          </button>
        </div>
        <div className="completed-task-row header">
          <span>任务ID</span>
          <span>名称</span>
          <span>工作目录</span>
          <span>Worker</span>
          <span>完成时间</span>
          <span>历史</span>
        </div>
        {tasks.map((task) => (
          <div className="completed-task-row" key={task.id}>
            <strong>TASK-{task.id}</strong>
            <span title={task.brief}>{task.brief}</span>
            <span title={task.workDir || ""}>{task.workDir || "-"}</span>
            <span>{workerNameForTask(task, workers)}</span>
            <span>{formatLocalDateTime(task.endTime || task.updatedAt)}</span>
            <span className="completed-task-actions">
              <button type="button" disabled={!task.sessionId || loading} onClick={() => void openHistory(task)}>
                <History size={14} />
                当前会话
              </button>
              <button type="button" disabled={snapshotLoading} onClick={() => void openSnapshot(task)}>
                <History size={14} />
                历史快照
              </button>
            </span>
          </div>
        ))}
        {!tasks.length ? <div className="empty-row">{pageLoading ? "正在读取已完成任务" : "暂无已完成任务"}</div> : null}
      </div>
      {historyTask ? (
        <Modal title={`TASK-${historyTask.id} 会话历史`} subtitle={historyTask.sessionId || "无 session"} onClose={() => setHistoryTask(null)} wide>
          {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
          {loading ? <StateBand icon={<Clock size={16} />} text="正在读取会话历史" /> : null}
          <SessionMessageList messages={messages} emptyText="暂无会话历史" full />
        </Modal>
      ) : null}
      {snapshotTask ? (
        <Modal title={`TASK-${snapshotTask.id} 历史快照`} subtitle={snapshot ? formatLocalDateTime(snapshot.capturedAt) : "未读取"} onClose={() => setSnapshotTask(null)} wide>
          {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
          {snapshotLoading ? <StateBand icon={<Clock size={16} />} text="正在读取历史快照" /> : null}
          {snapshotMissing ? <StateBand icon={<Info size={16} />} text="暂无历史快照；只有关闭任务之后才会自动保存快照" /> : null}
          {snapshot ? (
            <div className="snapshot-view">
              <div className="snapshot-meta">
                <span>Session: {snapshot.sessionId || "无"}</span>
                <span>Worker: {snapshot.workerId || "无"}</span>
                <span>工作目录: {snapshot.workDir || "无"}</span>
                <span>消息: {snapshot.eventCount}</span>
              </div>
              <SessionMessageList messages={snapshot.events} emptyText="快照中没有会话消息" full />
            </div>
          ) : null}
        </Modal>
      ) : null}
    </>
  );
}

function TaskDialog({
  task,
  tasks,
  workers,
  onClose,
  onDone,
}: {
  task: Task | null;
  tasks: Task[];
  workers: Worker[];
  onClose: () => void;
  onDone: () => void;
}) {
  const [brief, setBrief] = React.useState(task?.brief ?? "");
  const [detail, setDetail] = React.useState(task?.detail ?? "");
  const [workerId, setWorkerId] = React.useState(task ? workerIdForTask(task, workers) : "");
  const [createWorktree, setCreateWorktree] = React.useState(false);
  const [clearContext, setClearContext] = React.useState(false);
  const [attachments, setAttachments] = React.useState<ComposerAttachment[]>([]);
  const [attachmentBusy, setAttachmentBusy] = React.useState(false);
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState("");
  const [assignmentJob, setAssignmentJob] = React.useState<AssignmentJob | null>(null);
  const assignableWorkers = workers.filter((worker) => isWorkerAssignableForNewTask(worker, tasks, task?.id));

  React.useEffect(() => {
    if (!assignmentJob || assignmentJob.status !== "running") return;
    let cancelled = false;
    const poll = async () => {
      try {
        const next = await api<AssignmentJob>(`/assignment-jobs/${assignmentJob.jobId}`);
        if (cancelled) return;
        setAssignmentJob(next);
        if (next.status !== "running") {
          setSaving(false);
          if (next.status === "succeeded") onDone();
        }
      } catch (err) {
        if (!cancelled) {
          setSaving(false);
          setError(String(err));
        }
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 800);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [assignmentJob?.jobId, assignmentJob?.status, onDone]);

  React.useEffect(() => {
    if (workerId && !assignableWorkers.some((worker) => worker.id === workerId)) {
      setWorkerId("");
    }
  }, [assignableWorkers, workerId]);

  async function saveDraft() {
    if (!brief.trim()) return;
    setSaving(true);
    try {
      const nextDetail = buildTaskDetail(detail, attachments);
      if (task) {
        await api(`/tasks/${task.id}`, {
          method: "PATCH",
          body: JSON.stringify({
            brief,
            detail: nextDetail || null,
            status: TASK_STATUS_DRAFT,
            assignee: null,
            workerId: null,
            sessionId: null,
            workDir: null,
            gitBranch: null,
          }),
        });
      } else {
        await api("/tasks", {
          method: "POST",
          body: JSON.stringify({
            brief,
            detail: nextDetail || null,
            status: TASK_STATUS_DRAFT,
          }),
        });
      }
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  async function markClaimable() {
    if (!brief.trim()) return;
    setSaving(true);
    try {
      const nextDetail = buildTaskDetail(detail, attachments);
      if (task) {
        await api(`/tasks/${task.id}`, {
          method: "PATCH",
          body: JSON.stringify({
            brief,
            detail: nextDetail || null,
            status: TASK_STATUS_CLAIMABLE,
            assignee: null,
            workerId: null,
            sessionId: null,
            workDir: null,
            gitBranch: null,
          }),
        });
      } else {
        await api("/tasks", {
          method: "POST",
          body: JSON.stringify({
            brief,
            detail: nextDetail || null,
            status: TASK_STATUS_CLAIMABLE,
          }),
        });
      }
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  async function assignToWorker(targetWorkerId: string, options: { createWorktree: boolean; clearContext: boolean }) {
    if (!brief.trim() || !targetWorkerId) return;
    setSaving(true);
    try {
      const nextDetail = buildTaskDetail(detail, attachments);
      if (options.createWorktree) {
        const job = await api<AssignmentJob>("/assignment-jobs", {
          method: "POST",
          body: JSON.stringify({
            workerId: targetWorkerId,
            taskId: task?.id ?? null,
            brief,
            detail: nextDetail || null,
            createWorktree: options.createWorktree,
            clearContext: options.clearContext,
          }),
        });
        setAssignmentJob(job);
        setError("");
        return;
      }
      await api(`/workers/${targetWorkerId}/assign-task`, {
        method: "POST",
        body: JSON.stringify({
          taskId: task?.id ?? null,
          brief,
          detail: nextDetail || null,
          createWorktree: options.createWorktree,
          clearContext: options.clearContext,
        }),
      });
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  async function submit() {
    await assignToWorker(workerId, { createWorktree, clearContext });
  }

  async function autoAssign() {
    const targetWorkerId = assignableWorkers.find((worker) => worker.id === workerId)?.id || assignableWorkers[0]?.id || "";
    if (!targetWorkerId) {
      setError("当前没有可自动分配的 worker");
      return;
    }
    setWorkerId(targetWorkerId);
    setCreateWorktree(false);
    setClearContext(true);
    await assignToWorker(targetWorkerId, { createWorktree: false, clearContext: true });
  }

  async function addDescriptionImages(files: File[]) {
    if (!files.length) return;
    setAttachmentBusy(true);
    try {
      const nextAttachments: ComposerAttachment[] = [];
      for (const file of files) {
        const attachmentFile = file.type.startsWith("image/") ? await imageFileToPngFile(file) : file;
        nextAttachments.push(await saveComposerAttachment(attachmentFile, "paste"));
      }
      setAttachments((current) => [...current, ...nextAttachments]);
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setAttachmentBusy(false);
    }
  }

  function removeDescriptionAttachment(id: string) {
    setAttachments((current) => current.filter((item) => item.id !== id));
  }

  function handleDescriptionPaste(event: React.ClipboardEvent<HTMLTextAreaElement>) {
    const imageFiles = Array.from(event.clipboardData.items)
      .filter((item) => item.kind === "file" && item.type.startsWith("image/"))
      .map((item) => item.getAsFile())
      .filter((file): file is File => Boolean(file));
    if (!imageFiles.length) return;
    event.preventDefault();
    void addDescriptionImages(imageFiles);
  }

  return (
    <>
    <Modal
      title={task ? `编辑 TASK-${task.id}` : "添加任务"}
      subtitle="不选择 worker 时保存为草稿；选择 worker 后会立即分配"
      onClose={assignmentJob?.status === "running" ? () => {} : onClose}
    >
      {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
      <div className="form-grid">
        <label>
          <span>任务摘要</span>
          <input value={brief} onChange={(event) => setBrief(event.target.value)} autoFocus disabled={saving} />
        </label>
        <label>
          <span>详细描述</span>
          <textarea value={detail} onChange={(event) => setDetail(event.target.value)} onPaste={handleDescriptionPaste} rows={6} disabled={saving || attachmentBusy} />
        </label>
        {attachments.length ? (
          <div className="composer-attachments task-description-attachments">
            {attachments.map((attachment) => (
              <span className="attachment-chip" key={attachment.id} title={attachment.path}>
                <Paperclip size={13} />
                <span>{attachment.name}</span>
                <button type="button" onClick={() => removeDescriptionAttachment(attachment.id)} title="移除附件">
                  <X size={12} />
                </button>
              </span>
            ))}
          </div>
        ) : null}
        {attachmentBusy ? <div className="attachment-hint">正在保存粘贴图片...</div> : null}
        <label>
          <span>Worker</span>
          <select value={workerId} onChange={(event) => setWorkerId(event.target.value)} disabled={saving}>
            <option value="">无 worker - 保存草稿</option>
            {assignableWorkers.map((worker) => (
              <option value={worker.id} key={worker.id}>
                {worker.name} - {worker.workDir}
              </option>
            ))}
          </select>
        </label>
        {!assignableWorkers.length ? <div className="empty-row">当前没有可分配 worker</div> : null}
        {workerId ? (
          <>
            <label className="inline-check">
              <input type="checkbox" checked={createWorktree} onChange={(event) => setCreateWorktree(event.target.checked)} disabled={saving} />
              <span>同时创建新 worktree</span>
            </label>
            <label className="inline-check">
              <input type="checkbox" checked={clearContext} onChange={(event) => setClearContext(event.target.checked)} disabled={saving} />
              <span>clear 上下文后执行</span>
            </label>
          </>
        ) : null}
      </div>
      <DialogActions>
        <button onClick={onClose} disabled={saving || attachmentBusy}>取消</button>
        <button disabled={saving || attachmentBusy || !brief.trim()} onClick={() => void saveDraft()}>
          存草稿
        </button>
        <button disabled={saving || attachmentBusy || !brief.trim()} onClick={() => void markClaimable()} title="转为待领取">
          进入待领取
        </button>
        <button className="primary-button" disabled={saving || attachmentBusy || !brief.trim() || !workerId} onClick={() => void submit()}>
          {saving ? "处理中" : "人工分配"}
        </button>
        <button className="automation-button" disabled={saving || attachmentBusy || !brief.trim() || !assignableWorkers.length} onClick={() => void autoAssign()} title="自动选择 worker，清空上下文后分配">
          自动分配
        </button>
      </DialogActions>
    </Modal>
    {assignmentJob ? (
      <AssignmentProgressDialog
        job={assignmentJob}
        onClose={() => {
          if (assignmentJob.status === "succeeded") onClose();
          else setAssignmentJob(null);
        }}
      />
    ) : null}
    </>
  );
}

function AssignmentProgressDialog({ job, onClose }: { job: ProgressJob; onClose: () => void }) {
  const running = job.status === "running";
  return (
    <Modal
      title="创建 worktree"
      subtitle={`${job.target || "worktree"} · ${job.message}`}
      onClose={running ? () => {} : onClose}
    >
      {job.error ? <StateBand icon={<AlertTriangle size={16} />} text={job.error} tone="error" /> : null}
      <div className="job-progress">
        <div className={`job-status ${job.status}`}>
          <StatusDot status={running ? "working" : job.status === "succeeded" ? "idle" : "attention"} />
          <strong>{job.message}</strong>
        </div>
        <pre className="job-log">{job.log.length ? job.log.join("\n") : "Waiting for backend..."}</pre>
      </div>
      <DialogActions>
        <button onClick={onClose} disabled={running}>
          {job.status === "succeeded" ? "完成" : "关闭"}
        </button>
      </DialogActions>
    </Modal>
  );
}

function TaskNextStepDialog({
  task,
  workers,
  onClose,
  onDone,
}: {
  task: Task;
  workers: Worker[];
  onClose: () => void;
  onDone: () => void;
}) {
  const currentWorkerId = workerIdForTask(task, workers);
  const idleWorkers = workers.filter((worker) => worker.status === "idle");
  const [workerId, setWorkerId] = React.useState(() => {
    const currentWorkerIsIdle = currentWorkerId && idleWorkers.some((worker) => worker.id === currentWorkerId);
    return currentWorkerIsIdle ? currentWorkerId : idleWorkers[0]?.id || "";
  });
  const [description, setDescription] = React.useState(() =>
    [
      `TASK-${task.id}`,
      `任务所在工作目录: ${task.workDir || "-"}`,
      "",
      "转交说明:",
    ].join("\n"),
  );
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState("");
  const [confirmNote, setConfirmNote] = React.useState("");
  const [recentMessages, setRecentMessages] = React.useState<string[]>([]);
  const [allMessages, setAllMessages] = React.useState<string[]>([]);
  const [historyOpen, setHistoryOpen] = React.useState(false);
  const [loadingMessages, setLoadingMessages] = React.useState(false);
  const isReviewPending = task.status === TASK_STATUS_REVIEW_PENDING;
  const isPlanReview = task.status === TASK_STATUS_PLAN_REVIEW;
  const isMergePending = task.status === TASK_STATUS_MERGE_PENDING;
  const hideTransferControls = isReviewPending || isPlanReview || isMergePending;

  React.useEffect(() => {
    let cancelled = false;
    const loadRecent = async () => {
      setLoadingMessages(true);
      try {
        const messages = await api<string[]>(`/tasks/${task.id}/session-events?limit=5`);
        if (!cancelled) {
          setRecentMessages(messages);
          setError("");
        }
      } catch (err) {
        if (!cancelled) setError(String(err));
      } finally {
        if (!cancelled) setLoadingMessages(false);
      }
    };
    void loadRecent();
    return () => {
      cancelled = true;
    };
  }, [task.id]);

  async function closeTask() {
    setSaving(true);
    try {
      await api(`/tasks/${task.id}`, {
        method: "PATCH",
        body: JSON.stringify({
          status: TASK_STATUS_COMPLETED,
          userConfirmedCompleted: true,
        }),
      });
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  async function transferTask() {
    if (!workerId || !description.trim()) return;
    setSaving(true);
    try {
      await api(`/tasks/${task.id}/transfer`, {
        method: "POST",
        body: JSON.stringify({
          workerId,
          description,
        }),
      });
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  async function markReviewed() {
    setSaving(true);
    try {
      await api(`/tasks/${task.id}`, {
        method: "PATCH",
        body: JSON.stringify({
          status: TASK_STATUS_MERGE_PENDING,
        }),
      });
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  async function autoReviewTask() {
    if (!currentWorkerId) {
      setError("任务没有关联 worker，无法自动审核");
      return;
    }
    setSaving(true);
    try {
      await api(`/workers/${currentWorkerId}/send`, {
        method: "POST",
        body: JSON.stringify({ text: buildAutoReviewInstruction(task.id) }),
      });
      await api(`/tasks/${task.id}`, {
        method: "PATCH",
        body: JSON.stringify({
          status: TASK_STATUS_REVIEW_IN_PROGRESS,
        }),
      });
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  async function confirmPlan() {
    if (!currentWorkerId) {
      setError("任务没有关联 worker，无法继续发送确认意见");
      return;
    }
    setSaving(true);
    try {
      const note = confirmNote.trim();
      const message = [
        `TASK-${task.id} 人工已确认，继续执行。`,
        `任务状态将切回进行中。`,
        "",
        "修改意见:",
        note || "无",
      ].join("\n");
      await api(`/workers/${currentWorkerId}/send`, {
        method: "POST",
        body: JSON.stringify({ text: message }),
      });
      await api(`/tasks/${task.id}`, {
        method: "PATCH",
        body: JSON.stringify({
          status: TASK_STATUS_IN_PROGRESS,
          detail: note ? `${task.detail || ""}\n\n人工确认修改意见:\n${note}`.trim() : task.detail,
        }),
      });
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  async function openFullHistory() {
    setLoadingMessages(true);
    try {
      setAllMessages(await api<string[]>(`/tasks/${task.id}/session-events?limit=0`));
      setHistoryOpen(true);
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setLoadingMessages(false);
    }
  }

  async function mergeTask() {
    const currentWorkerName = workerNameForTask(task, workers);
    if (!window.confirm(`确认让 ${currentWorkerName} 合并 TASK-${task.id} 到 master?`)) return;
    if (!window.confirm(`第二次确认：合并可能修改 master，并可能需要处理冲突。确认发送合并指令？`)) return;
    setSaving(true);
    try {
      await api<Task>(`/tasks/${task.id}/merge`, { method: "POST" });
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <>
    <Modal title={`TASK-${task.id} 下一步`} subtitle={task.brief} onClose={onClose}>
      <div className="next-step-dialog">
      {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
      <div className="form-grid">
        <label>
          <span>当前状态</span>
          <input value={task.status} readOnly />
        </label>
        <label>
          <span>当前 Worker</span>
          <input value={workerNameForTask(task, workers)} readOnly />
        </label>
        <label>
          <span>任务详情</span>
          <textarea value={task.detail || "无"} rows={7} readOnly />
        </label>
        <div className="task-session-box">
          <div className="task-session-header">
            <strong>最后 5 句会话消息</strong>
            <button type="button" onClick={() => void openFullHistory()} disabled={loadingMessages || !task.sessionId}>
              <History size={14} />
              查看所有历史
            </button>
          </div>
          <SessionMessageList messages={recentMessages} emptyText={task.sessionId ? "暂无会话消息" : "任务未关联 session"} />
        </div>
        {isPlanReview ? (
          <label>
            <span>修改意见</span>
            <textarea value={confirmNote} onChange={(event) => setConfirmNote(event.target.value)} rows={6} />
          </label>
        ) : null}
        {!hideTransferControls ? (
          <>
            <label>
              <span>转交给</span>
              <select value={workerId} onChange={(event) => setWorkerId(event.target.value)}>
                <option value="">选择 worker</option>
                {idleWorkers.map((worker) => (
                  <option value={worker.id} key={worker.id}>
                    {worker.name} - {worker.workDir}
                  </option>
                ))}
              </select>
            </label>
            {!idleWorkers.length ? <div className="empty-row">当前没有空闲 worker</div> : null}
            <label>
              <span>转交描述</span>
              <textarea value={description} onChange={(event) => setDescription(event.target.value)} rows={8} />
            </label>
          </>
        ) : null}
      </div>
      <DialogActions>
        {isReviewPending ? (
          <>
            <button className="danger-button" disabled={saving} onClick={() => void closeTask()}>
              关闭任务
            </button>
            <button className="primary-button" disabled={saving} onClick={() => void markReviewed()}>
              人工已审核
            </button>
            <button className="automation-button" disabled={saving || !currentWorkerId} onClick={() => void autoReviewTask()}>
              自动审核
            </button>
          </>
        ) : isPlanReview ? (
          <>
            <button className="danger-button" disabled={saving} onClick={() => void closeTask()}>
              关闭任务
            </button>
            <button className="primary-button" disabled={saving || !currentWorkerId} onClick={() => void confirmPlan()}>
              人工已确认
            </button>
            <button className="automation-button" disabled title="预留功能">
              自动确认
            </button>
          </>
        ) : isMergePending ? (
          <>
            <button className="danger-button" disabled={saving} onClick={() => void closeTask()}>
              关闭任务
            </button>
            <button disabled={saving || !currentWorkerId} onClick={() => void mergeTask()}>
              <GitMerge size={15} />
              合并到 master
            </button>
          </>
        ) : (
          <>
            <button onClick={onClose} disabled={saving}>取消</button>
            <button className="danger-button" disabled={saving} onClick={() => void closeTask()}>
              关闭任务
            </button>
            <button disabled={saving || !currentWorkerId} onClick={() => void mergeTask()}>
              <GitMerge size={15} />
              合并到 master
            </button>
            <button className="automation-button" disabled title="预留功能">
              自动合并
            </button>
            <button className="primary-button" disabled={saving || !workerId || !description.trim()} onClick={() => void transferTask()}>
              转交给 worker
            </button>
          </>
        )}
      </DialogActions>
      </div>
    </Modal>
    {historyOpen ? (
      <Modal title={`TASK-${task.id} 会话历史`} subtitle={task.sessionId || "无 session"} onClose={() => setHistoryOpen(false)} wide>
        <SessionMessageList messages={allMessages} emptyText="暂无会话历史" full />
      </Modal>
    ) : null}
    </>
  );
}

function SessionMessageList({
  messages,
  emptyText,
  full = false,
}: {
  messages: string[];
  emptyText: string;
  full?: boolean;
}) {
  return (
    <div className={`task-session-messages ${full ? "full" : ""}`}>
      {messages.map((message, index) => {
        const parts = splitEventLine(message);
        return (
          <div className={`event-line ${eventTone(message)}`} key={`${index}-${message}`}>
            <span className="event-label">{parts.label}</span>
            <div className="event-content">{renderEventText(parts.text)}</div>
          </div>
        );
      })}
      {!messages.length ? <div className="empty-row">{emptyText}</div> : null}
    </div>
  );
}

function UserInputList({
  inputs,
  emptyText,
  full = false,
}: {
  inputs: Array<string | UserInputListItem>;
  emptyText: string;
  full?: boolean;
}) {
  return (
    <div className={`user-input-list ${full ? "full" : ""}`}>
      {inputs.map((input, index) => {
        const item = typeof input === "string" ? { text: input } : input;
        return (
          <article className={`user-input-card ${item.queued ? "queued" : ""}`} key={item.id ?? `${index}-${item.text}`}>
            <span>{index + 1}</span>
            <div>
              {item.queued ? <em>queue</em> : null}
              {renderEventText(item.text)}
            </div>
          </article>
        );
      })}
      {!inputs.length ? <div className="empty-row">{emptyText}</div> : null}
    </div>
  );
}

function WorkerDialog({ onClose, onDone }: { onClose: () => void; onDone: () => void }) {
  const [name, setName] = React.useState("");
  const [workDir, setWorkDir] = React.useState(DEFAULT_WORK_DIR);
  const [model, setModel] = React.useState(DEFAULT_CODEX_MODEL);
  const [effort, setEffort] = React.useState(DEFAULT_CODEX_EFFORT);
  const [createWorktree, setCreateWorktree] = React.useState(false);
  const [sessions, setSessions] = React.useState<CodexSession[]>([]);
  const [sessionId, setSessionId] = React.useState("");
  const [loadingSessions, setLoadingSessions] = React.useState(false);
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState("");
  const [creationJob, setCreationJob] = React.useState<WorkerCreationJob | null>(null);

  const loadSessions = React.useCallback(async () => {
    setLoadingSessions(true);
    try {
      const query = new URLSearchParams({ workDir }).toString();
      setSessions(await api<CodexSession[]>(`/codex-sessions?${query}`));
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setLoadingSessions(false);
    }
  }, [workDir]);

  React.useEffect(() => {
    void loadSessions();
  }, [loadSessions]);

  React.useEffect(() => {
    if (createWorktree) setSessionId("");
  }, [createWorktree]);

  React.useEffect(() => {
    if (!creationJob || creationJob.status !== "running") return;
    let cancelled = false;
    const poll = async () => {
      try {
        const next = await api<WorkerCreationJob>(`/worker-creation-jobs/${creationJob.jobId}`);
        if (cancelled) return;
        setCreationJob(next);
        if (next.status !== "running") {
          setSaving(false);
          if (next.status === "succeeded") onDone();
        }
      } catch (err) {
        if (!cancelled) {
          setSaving(false);
          setError(String(err));
        }
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 800);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [creationJob?.jobId, creationJob?.status, onDone]);

  async function submit() {
    setSaving(true);
    try {
      if (createWorktree) {
        const job = await api<WorkerCreationJob>("/worker-creation-jobs", {
          method: "POST",
          body: JSON.stringify({
            name: name || null,
            workDir,
            model,
            effort,
            sessionId: null,
            sessionPath: null,
            createWorktree,
          }),
        });
        setCreationJob(job);
        setError("");
        return;
      }
      await api<Worker>("/workers", {
        method: "POST",
        body: JSON.stringify({
          name: name || null,
          workDir,
          model,
          effort,
          sessionId: sessionId || null,
          sessionPath: sessions.find((session) => session.sessionId === sessionId)?.path ?? null,
        }),
      });
      onDone();
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <>
    <Modal
      title="添加 worker"
      subtitle="选择工作目录和已有 Codex session，或创建新 session"
      onClose={creationJob?.status === "running" ? () => {} : onClose}
    >
      {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
      <div className="form-grid">
        <label>
          <span>名称</span>
          <input value={name} onChange={(event) => setName(event.target.value)} placeholder="留空则自动生成" />
        </label>
        <label>
          <span>工作目录</span>
          <div className="input-row">
            <input value={workDir} onChange={(event) => setWorkDir(event.target.value)} />
            <button onClick={() => void loadSessions()} disabled={loadingSessions}>
              <FolderOpen size={15} />
              {loadingSessions ? "读取中" : "读取"}
            </button>
          </div>
        </label>
        <label>
          <span>Model</span>
          <input list="codex-model-options" value={model} onChange={(event) => setModel(event.target.value)} />
        </label>
        <label>
          <span>Effort</span>
          <select value={effort} onChange={(event) => setEffort(event.target.value)}>
            {CODEX_EFFORT_OPTIONS.map((option) => (
              <option value={option} key={option}>
                {option}
              </option>
            ))}
          </select>
        </label>
        <label className="inline-check">
          <input
            type="checkbox"
            checked={createWorktree}
            onChange={(event) => setCreateWorktree(event.target.checked)}
            disabled={saving}
          />
          <span>同时创建新 worktree</span>
        </label>
        <div className="session-list">
          <label className="session-option">
            <input type="radio" checked={!sessionId} onChange={() => setSessionId("")} disabled={createWorktree} />
            <span>新 session</span>
          </label>
          {sessions.map((session) => (
            <label className="session-option" key={session.sessionId}>
              <input
                type="radio"
                checked={sessionId === session.sessionId}
                onChange={() => setSessionId(session.sessionId)}
                disabled={createWorktree}
              />
              <span>{session.summary || session.sessionId}</span>
              <small>
                {session.sessionId} · {session.path}
              </small>
            </label>
          ))}
          {!sessions.length ? <div className="empty-row">该目录下暂无可选 Codex session</div> : null}
        </div>
      </div>
      <DialogActions>
        <button onClick={onClose}>取消</button>
        <button className="primary-button" disabled={saving || !workDir.trim()} onClick={() => void submit()}>
          {saving ? "启动中" : "启动 worker"}
        </button>
      </DialogActions>
    </Modal>
    {creationJob ? (
      <AssignmentProgressDialog
        job={creationJob}
        onClose={() => {
          if (creationJob.status === "succeeded") onClose();
          else setCreationJob(null);
        }}
      />
    ) : null}
    </>
  );
}

function OperationProgressDialog({ progress, onClose }: { progress: OperationProgress; onClose: () => void }) {
  const running = progress.job.status === "running";
  return (
    <Modal
      title={progress.title}
      subtitle={`${progress.job.target || "worker"} · ${progress.job.message}`}
      onClose={running ? () => {} : onClose}
    >
      {progress.job.error ? <StateBand icon={<AlertTriangle size={16} />} text={progress.job.error} tone="error" /> : null}
      <div className="job-progress">
        <div className={`job-status ${progress.job.status}`}>
          <StatusDot status={running ? "working" : progress.job.status === "succeeded" ? "idle" : "attention"} />
          <strong>{progress.job.message}</strong>
        </div>
        <pre className="job-log">{progress.job.log.length ? progress.job.log.join("\n") : "Waiting for backend..."}</pre>
      </div>
      <DialogActions>
        <button onClick={onClose} disabled={running}>
          {progress.job.status === "succeeded" ? "完成" : "关闭"}
        </button>
      </DialogActions>
    </Modal>
  );
}

function WorkerRebuildProgressDialog({ job, onClose }: { job: ProgressJob; onClose: () => void }) {
  const running = job.status === "running";
  return (
    <Modal
      title="重建 worktree"
      subtitle={`${job.target || "worktree"} · ${job.message}`}
      onClose={running ? () => {} : onClose}
    >
      {job.error ? <StateBand icon={<AlertTriangle size={16} />} text={job.error} tone="error" /> : null}
      <div className="job-progress">
        <div className={`job-status ${job.status}`}>
          <StatusDot status={running ? "working" : job.status === "succeeded" ? "idle" : "attention"} />
          <strong>{job.message}</strong>
        </div>
        <pre className="job-log">{job.log.length ? job.log.join("\n") : "Waiting for backend..."}</pre>
      </div>
      <DialogActions>
        <button onClick={onClose} disabled={running}>
          {job.status === "succeeded" ? "完成" : "关闭"}
        </button>
      </DialogActions>
    </Modal>
  );
}

function WorkerDetailDialog({
  worker,
  onClose,
  onChanged,
  onDeleted,
  embedded = false,
  active = true,
}: {
  worker: Worker;
  onClose: () => void;
  onChanged: () => void;
  onDeleted: () => void;
  embedded?: boolean;
  active?: boolean;
}) {
  const [currentWorker, setCurrentWorker] = React.useState(worker);
  const [events, setEvents] = React.useState<string[]>(() => capTerminalEvents(worker.recentEvents ?? []));
  const [historyOpen, setHistoryOpen] = React.useState(false);
  const [eventHistoryOpen, setEventHistoryOpen] = React.useState(false);
  const [eventHistoryLoading, setEventHistoryLoading] = React.useState(false);
  const [historyEvents, setHistoryEvents] = React.useState<string[]>([]);
  const [history, setHistory] = React.useState<WorkerTaskHistory[]>([]);
  const [userInputsOpen, setUserInputsOpen] = React.useState(false);
  const [allUserInputs, setAllUserInputs] = React.useState<string[]>([]);
  const [loadingUserInputs, setLoadingUserInputs] = React.useState(false);
  const [operationProgress, setOperationProgress] = React.useState<OperationProgress | null>(null);
  const [rebuildJob, setRebuildJob] = React.useState<WorkerCreationJob | null>(null);
  const [model, setModel] = React.useState(worker.model || DEFAULT_CODEX_MODEL);
  const [effort, setEffort] = React.useState(worker.effort || DEFAULT_CODEX_EFFORT);
  const [text, setText] = React.useState("");
  const [attachments, setAttachments] = React.useState<ComposerAttachment[]>([]);
  const [refreshMode, setRefreshMode] = React.useState<WorkerRefreshMode>("websocket");
  const [attachmentBusy, setAttachmentBusy] = React.useState(false);
  const [dragActive, setDragActive] = React.useState(false);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState("");
  const eventRef = React.useRef<HTMLDivElement | null>(null);
  const dragDepthRef = React.useRef(0);
  const recentUserInputs = React.useMemo(() => userInputsFromEvents(events).slice(-10), [events]);
  const queuedUserInputs = React.useMemo(
    () => (currentWorker.queuedMessages ?? []).map((item, index) => ({ id: `queued-${index}`, text: item, queued: true })),
    [currentWorker.queuedMessages],
  );
  const visibleUserInputs = React.useMemo(
    () => [...recentUserInputs.map((item) => ({ text: item })), ...queuedUserInputs].slice(-10),
    [queuedUserInputs, recentUserInputs],
  );
  const allVisibleUserInputs = React.useMemo(
    () => [...allUserInputs.map((item) => ({ text: item })), ...queuedUserInputs],
    [allUserInputs, queuedUserInputs],
  );
  const visibleEvents = capTerminalEvents(events);

  React.useEffect(() => {
    setCurrentWorker(worker);
    setModel(worker.model || DEFAULT_CODEX_MODEL);
    setEffort(worker.effort || DEFAULT_CODEX_EFFORT);
  }, [worker]);

  React.useEffect(() => {
    if (!rebuildJob || rebuildJob.status !== "running") return;
    let cancelled = false;
    const poll = async () => {
      try {
        const next = await api<WorkerCreationJob>(`/worker-creation-jobs/${rebuildJob.jobId}`);
        if (cancelled) return;
        setRebuildJob(next);
        if (next.status !== "running") {
          setBusy(false);
          if (next.status === "succeeded" && next.result) {
            setCurrentWorker(next.result);
            setModel(next.result.model || DEFAULT_CODEX_MODEL);
            setEffort(next.result.effort || DEFAULT_CODEX_EFFORT);
            onChanged();
          }
        }
      } catch (err) {
        if (!cancelled) {
          setBusy(false);
          setError(String(err));
        }
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 800);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [rebuildJob?.jobId, rebuildJob?.status, onChanged]);

  const refresh = React.useCallback(async () => {
    const [next, nextWorker] = await Promise.all([
      api<string[]>(`/workers/${worker.id}/events?limit=${TERMINAL_FETCH_EVENT_LIMIT}`),
      api<Worker>(`/workers/${worker.id}`),
    ]);
    setEvents(capTerminalEvents(next));
    setCurrentWorker(nextWorker);
  }, [worker.id]);

  const loadHistory = React.useCallback(async () => {
    setHistory(await api<WorkerTaskHistory[]>(`/workers/${worker.id}/tasks`));
  }, [worker.id]);

  const openAllUserInputs = React.useCallback(async () => {
    setLoadingUserInputs(true);
    try {
      setAllUserInputs(await api<string[]>(`/workers/${worker.id}/user-inputs`));
      setUserInputsOpen(true);
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setLoadingUserInputs(false);
    }
  }, [worker.id]);

  const openEventHistory = React.useCallback(async () => {
    setEventHistoryLoading(true);
    try {
      setHistoryEvents(await api<string[]>(`/workers/${worker.id}/events?limit=0`));
      setEventHistoryOpen(true);
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setEventHistoryLoading(false);
    }
  }, [worker.id]);

  React.useEffect(() => {
    if (!active) return;
    if (refreshMode !== "polling") return;
    void refresh();
    const timer = window.setInterval(() => void refresh(), 5000);
    return () => window.clearInterval(timer);
  }, [active, refresh, refreshMode]);

  React.useEffect(() => {
    if (!active || refreshMode !== "websocket") return;
    const socket = new WebSocket(apiWebSocketUrl(`/workers/${worker.id}/events/ws?limit=${TERMINAL_FETCH_EVENT_LIMIT}`));
    socket.onmessage = (event) => {
      try {
        const envelope = JSON.parse(String(event.data)) as ApiEnvelope<WorkerEventsPush>;
        if (!envelope.ok) {
          setError(envelope.error || "worker WebSocket 推送失败");
          return;
        }
        if (envelope.data.workerId && envelope.data.workerId !== worker.id) return;
        setEvents(capTerminalEvents(envelope.data.events ?? []));
        if (envelope.data.worker) setCurrentWorker(envelope.data.worker);
        setError("");
      } catch (err) {
        setError(String(err));
      }
    };
    socket.onerror = () => {
      setError("worker WebSocket 连接失败，可切换到 5 秒轮询");
    };
    return () => socket.close();
  }, [active, refreshMode, worker.id]);

  React.useEffect(() => {
    if (!active) return;
    if (eventRef.current) eventRef.current.scrollTop = eventRef.current.scrollHeight;
  }, [active, events.length]);

  React.useEffect(() => {
    if (active && historyOpen) void loadHistory();
  }, [active, historyOpen, loadHistory]);

  async function send() {
    const message = buildComposerMessage(text, attachments);
    if (!message.trim()) return;
    setBusy(true);
    try {
      await api(`/workers/${worker.id}/send`, {
        method: "POST",
        body: JSON.stringify({ text: message }),
      });
      setText("");
      setAttachments([]);
      await refresh();
      onChanged();
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function addComposerFiles(files: File[], source: ComposerAttachment["source"]) {
    if (!files.length) return;
    setAttachmentBusy(true);
    try {
      const nextAttachments: ComposerAttachment[] = [];
      for (const file of files) {
        const attachmentFile = source === "paste" && file.type.startsWith("image/")
          ? await imageFileToPngFile(file)
          : file;
        nextAttachments.push(await saveComposerAttachment(attachmentFile, source));
      }
      setAttachments((current) => [...current, ...nextAttachments]);
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setAttachmentBusy(false);
    }
  }

  function removeAttachment(id: string) {
    setAttachments((current) => current.filter((item) => item.id !== id));
  }

  function handlePaste(event: React.ClipboardEvent<HTMLTextAreaElement>) {
    const imageFiles = Array.from(event.clipboardData.items)
      .filter((item) => item.kind === "file" && item.type.startsWith("image/"))
      .map((item) => item.getAsFile())
      .filter((file): file is File => Boolean(file));
    if (!imageFiles.length) return;
    event.preventDefault();
    void addComposerFiles(imageFiles, "paste");
  }

  function handleDrop(event: React.DragEvent<HTMLDivElement>) {
    event.preventDefault();
    dragDepthRef.current = 0;
    setDragActive(false);
    const files = Array.from(event.dataTransfer.files);
    void addComposerFiles(files, "drop");
  }

  async function interrupt() {
    setBusy(true);
    try {
      const nextWorker = await api<Worker>(`/workers/${currentWorker.id}/interrupt`, { method: "POST" });
      setCurrentWorker(nextWorker);
      await refresh();
      onChanged();
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  React.useEffect(() => {
    if (!active) return;
    const handleEscapeInterrupt = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.repeat) return;
      if (busy || currentWorker.status !== "working") return;
      event.preventDefault();
      event.stopPropagation();
      void interrupt();
    };
    window.addEventListener("keydown", handleEscapeInterrupt, { capture: true });
    return () => window.removeEventListener("keydown", handleEscapeInterrupt, { capture: true });
  }, [active, busy, currentWorker.id, currentWorker.status]);

  async function openCmd() {
    if (!currentWorker.sessionId) return;
    setBusy(true);
    try {
      await openCodexResumeCmd(currentWorker);
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function restartWorker() {
    setBusy(true);
    setOperationProgress({
      title: "重启 Codex",
      job: {
        jobId: `restart-${currentWorker.id}`,
        target: currentWorker.name,
        createWorktree: false,
        status: "running",
        message: "正在重启 Codex",
        log: [
          `worker: ${currentWorker.name}`,
          `session: ${currentWorker.sessionId || currentWorker.activeSessionId || "未建立"}`,
          "正在停止旧进程并恢复当前 session...",
        ],
      },
    });
    try {
      const nextWorker = await api<Worker>(`/workers/${currentWorker.id}/restart`, { method: "POST" });
      setCurrentWorker(nextWorker);
      await refresh();
      onChanged();
      setOperationProgress({
        title: "重启 Codex",
        job: {
          jobId: `restart-${currentWorker.id}`,
          target: currentWorker.name,
          createWorktree: false,
          status: "succeeded",
          message: "重启完成",
          log: [
            `worker: ${nextWorker.name}`,
            `pid: ${nextWorker.pid}`,
            `session: ${nextWorker.sessionId || nextWorker.activeSessionId || "未建立"}`,
          ],
        },
      });
      setError("");
    } catch (err) {
      const message = String(err);
      setOperationProgress({
        title: "重启 Codex",
        job: {
          jobId: `restart-${currentWorker.id}`,
          target: currentWorker.name,
          createWorktree: false,
          status: "failed",
          message: "重启失败",
          log: [`worker: ${currentWorker.name}`, message],
          error: message,
        },
      });
      setError(message);
    } finally {
      setBusy(false);
    }
  }

  async function rebuildWorktree() {
    if (!window.confirm(`确认重建 worker ${currentWorker.name} 的 worktree?`)) return;
    if (!window.confirm(`第二次确认：这会停止当前 Codex，并重置该 worker 的 worktree。确认继续？`)) return;
    setBusy(true);
    setOperationProgress({
      title: "重建 worktree",
      job: {
        jobId: `rebuild-${currentWorker.id}`,
        target: currentWorker.name,
        createWorktree: true,
        status: "running",
        message: "正在提交重建任务",
        log: [`worker: ${currentWorker.name}`, `工作目录: ${currentWorker.workDir}`, "等待 backend 创建异步任务..."],
      },
    });
    try {
      const job = await api<WorkerCreationJob>(`/workers/${currentWorker.id}/rebuild-worktree`, { method: "POST" });
      setOperationProgress(null);
      setRebuildJob(job);
      setError("");
    } catch (err) {
      const message = String(err);
      setOperationProgress({
        title: "重建 worktree",
        job: {
          jobId: `rebuild-${currentWorker.id}`,
          target: currentWorker.name,
          createWorktree: true,
          status: "failed",
          message: "提交重建任务失败",
          log: [`worker: ${currentWorker.name}`, message],
          error: message,
        },
      });
      setError(message);
      setBusy(false);
    }
  }

  async function deleteWorker() {
    if (!window.confirm(`第一次确认：删除 worker ${currentWorker.name}?`)) return;
    if (!window.confirm(`第二次确认：会同时关闭该 worker 的 Codex 进程，确认删除？`)) return;
    setBusy(true);
    try {
      await api(`/workers/${currentWorker.id}`, { method: "DELETE" });
      setError("");
      onDeleted();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function saveModelValue(nextModel: string) {
    const normalized = nextModel.trim();
    if (!normalized || normalized === currentWorker.model) return;
    setBusy(true);
    try {
      const nextWorker = await api<Worker>(`/workers/${currentWorker.id}/model`, {
        method: "POST",
        body: JSON.stringify({ model: normalized }),
      });
      setCurrentWorker(nextWorker);
      setModel(nextWorker.model);
      onChanged();
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function saveWorkerName(nextName: string) {
    const normalized = nextName.trim();
    if (!normalized) return;
    if (normalized === currentWorker.name) return;
    setBusy(true);
    try {
      const nextWorker = await api<Worker>(`/workers/${currentWorker.id}/name`, {
        method: "POST",
        body: JSON.stringify({ name: normalized }),
      });
      setCurrentWorker(nextWorker);
      onChanged();
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function renameWorker() {
    const nextName = window.prompt("Worker 名字", currentWorker.name);
    if (nextName === null) return;
    await saveWorkerName(nextName);
  }

  async function saveEffortValue(nextEffort: string) {
    if (!nextEffort.trim() || nextEffort === currentWorker.effort) return;
    setBusy(true);
    try {
      const nextWorker = await api<Worker>(`/workers/${currentWorker.id}/effort`, {
        method: "POST",
        body: JSON.stringify({ effort: nextEffort }),
      });
      setCurrentWorker(nextWorker);
      setEffort(nextWorker.effort);
      onChanged();
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  async function resumeHistorySession(item: WorkerTaskHistory) {
    if (!item.sessionId) return;
    if (!window.confirm(`让 worker 恢复会话 ${item.sessionId}?`)) return;
    setBusy(true);
    try {
      const nextWorker = await api<Worker>(`/workers/${currentWorker.id}/resume-session`, {
        method: "POST",
        body: JSON.stringify({ sessionId: item.sessionId }),
      });
      setCurrentWorker(nextWorker);
      await refresh();
      onChanged();
      setError("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  function showSessionInfo(item: WorkerTaskHistory) {
    window.alert(
      [
        `TASK-${item.id}`,
        `状态: ${item.status}`,
        `Session: ${item.sessionId || "无"}`,
        `工作目录: ${item.workDir || currentWorker.workDir}`,
        `更新时间: ${formatLocalDateTime(item.updatedAt)}`,
      ].join("\n"),
    );
  }

  return (
    <>
    <Modal
      title={currentWorker.name}
      titleActions={
        <button
          className="title-icon-button"
          onClick={() => void renameWorker()}
          disabled={busy}
          title="修改 worker 名字"
        >
          <Pencil size={14} />
        </button>
      }
      subtitle={`${currentWorker.sessionId || `pid ${currentWorker.pid}`} ${
        currentWorker.activeSessionId && currentWorker.activeSessionId !== currentWorker.sessionId
          ? `(active ${currentWorker.activeSessionId})`
          : ""
      } · ${currentWorker.workDir}`}
      onClose={onClose}
      embedded={embedded}
      active={active}
      actions={
        <div className="modal-action-row">
          <span className={`header-status-pill ${currentWorker.status}`}>
            <StatusDot status={currentWorker.status} />
            {workerStatusLabel(currentWorker.status)}
          </span>
          <button className="icon-button small-icon" onClick={() => setHistoryOpen((value) => !value)} title="历史">
            <History size={16} />
          </button>
          <button
            className="icon-button small-icon"
            onClick={() => void restartWorker()}
            disabled={busy}
            title="重启 Codex 并保持当前 session"
          >
            <RotateCcw size={16} />
          </button>
          <button
            className="icon-button small-icon"
            onClick={() => void rebuildWorktree()}
            disabled={busy}
            title="重建 worktree 并重启 Codex"
          >
            <Wrench size={16} />
          </button>
          <button
            className="icon-button small-icon"
            onClick={() => void openCmd()}
            disabled={busy || !currentWorker.sessionId}
            title={currentWorker.sessionId ? "在 cmd 中 resume 这个 Codex session" : "等待 session id"}
          >
            <SquareTerminal size={16} />
          </button>
          <button
            className="icon-button small-icon danger-icon"
            onClick={() => void deleteWorker()}
            disabled={busy}
            title="删除 worker 并关闭 Codex"
          >
            <Trash2 size={16} />
          </button>
        </div>
      }
      wide
    >
      {error ? <StateBand icon={<AlertTriangle size={16} />} text={error} tone="error" /> : null}
      {historyOpen ? (
        <div className="worker-task-history">
          {history.map((item) => (
            <div className="worker-task-row" key={item.id}>
              <div>
                <strong>TASK-{item.id}</strong>
                <span>{item.brief}</span>
                <small>{item.sessionId || "无 session"}</small>
              </div>
              <div className="history-actions">
                <button onClick={() => showSessionInfo(item)}>
                  <Info size={14} />
                  会话信息
                </button>
                <button disabled={busy || !item.sessionId} onClick={() => void resumeHistorySession(item)}>
                  <RotateCcw size={14} />
                  恢复会话
                </button>
              </div>
            </div>
          ))}
          {!history.length ? <div className="empty-row">暂无历史任务</div> : null}
        </div>
      ) : null}
      <div className="worker-session-layout">
        <div className="worker-events" ref={eventRef}>
          {events.length >= TERMINAL_FETCH_EVENT_LIMIT ? (
            <button className="event-history-button" type="button" onClick={() => void openEventHistory()} disabled={eventHistoryLoading}>
              {eventHistoryLoading ? "正在读取历史" : "查看全部历史"}
            </button>
          ) : null}
          {visibleEvents.map((event, index) => {
            const parts = splitEventLine(event);
            return (
              <div className={`event-line ${eventTone(event)}`} key={`${events.length - visibleEvents.length + index}-${event}`}>
                <span className="event-label">{parts.label}</span>
                <div className="event-content">{renderEventText(parts.text)}</div>
              </div>
            );
          })}
          {currentWorker.status === "working" ? (
            <div className="working-line">
              Working {formatDuration(currentWorker.workingSinceMs ?? 0)}
            </div>
          ) : null}
          {!events.length ? <div className="empty-row">暂无交互内容</div> : null}
        </div>
        <aside className="worker-user-inputs">
          <header>
            <strong>最近用户输入</strong>
            <button className="title-icon-button" onClick={() => void openAllUserInputs()} disabled={loadingUserInputs || !currentWorker.sessionId} title="显示全部用户输入">
              <History size={14} />
            </button>
          </header>
          <UserInputList inputs={visibleUserInputs} emptyText="暂无用户输入" />
        </aside>
      </div>
      <footer className="terminal-controls">
        <div className="composer-settings">
          <label>
            <span>Model</span>
            <input
              list="codex-model-options"
              value={model}
              onChange={(event) => setModel(event.target.value)}
              onBlur={(event) => void saveModelValue(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  event.currentTarget.blur();
                }
              }}
            />
          </label>
          <label>
            <span>Effort</span>
            <select
              value={effort}
              onChange={(event) => {
                const nextEffort = event.target.value;
                setEffort(nextEffort);
                void saveEffortValue(nextEffort);
              }}
            >
              {CODEX_EFFORT_OPTIONS.map((option) => (
                <option value={option} key={option}>
                  {option}
                </option>
              ))}
            </select>
          </label>
          <div className="composer-settings-actions">
            <button className="composer-open-dir" type="button" onClick={() => void openWorkerDirectory(currentWorker).catch((err) => setError(String(err)))} disabled={busy}>
              <FolderOpen size={14} />
              打开工作目录
            </button>
            <button
              className={`composer-refresh-mode ${refreshMode}`}
              type="button"
              onClick={() => setRefreshMode((value) => (value === "websocket" ? "polling" : "websocket"))}
              title={refreshMode === "websocket" ? "当前使用 WebSocket 推送" : "当前使用 5 秒轮询"}
            >
              <RefreshCw size={14} />
              {refreshMode === "websocket" ? "WS" : "轮询"}
            </button>
          </div>
        </div>
        <div
          className={`composer-dropzone ${dragActive ? "drag-active" : ""}`}
          onDragEnter={(event) => {
            event.preventDefault();
            dragDepthRef.current += 1;
            setDragActive(true);
          }}
          onDragOver={(event) => event.preventDefault()}
          onDragLeave={(event) => {
            event.preventDefault();
            dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
            if (dragDepthRef.current === 0) setDragActive(false);
          }}
          onDrop={handleDrop}
        >
          {attachments.length ? (
            <div className="composer-attachments">
              {attachments.map((attachment) => (
                <span className="attachment-chip" key={attachment.id} title={attachment.path}>
                  <Paperclip size={13} />
                  <span>{attachment.name}</span>
                  <button type="button" onClick={() => removeAttachment(attachment.id)} title="Remove attachment">
                    <X size={12} />
                  </button>
                </span>
              ))}
            </div>
          ) : null}
        <textarea
          className="composer-input"
          rows={2}
          value={text}
          onChange={(event) => setText(event.target.value)}
          onPaste={handlePaste}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.ctrlKey && !event.shiftKey && !event.altKey && !event.metaKey) {
              event.preventDefault();
              void send();
            }
          }}
          placeholder="输入消息，Enter 发送，Ctrl+Enter 换行"
          disabled={busy || attachmentBusy || !currentWorker.running}
        />
          {attachmentBusy ? <div className="attachment-hint">Saving attachment...</div> : null}
        </div>
        <div className="composer-actions">
          <button className="danger-button" onClick={() => void interrupt()} disabled={busy || currentWorker.status !== "working"}>
            <CircleStop size={15} />
            打断
          </button>
          <button
            className="primary-button"
            onClick={() => void send()}
            disabled={busy || attachmentBusy || (!text.trim() && !attachments.length) || !currentWorker.running}
          >
            <Send size={15} />
            发送
          </button>
        </div>
      </footer>
    </Modal>
    {rebuildJob ? (
      <WorkerRebuildProgressDialog
        job={rebuildJob}
        onClose={() => {
          if (rebuildJob.status !== "running") setRebuildJob(null);
        }}
      />
    ) : null}
    {operationProgress ? (
      <OperationProgressDialog
        progress={operationProgress}
        onClose={() => {
          if (operationProgress.job.status !== "running") setOperationProgress(null);
        }}
      />
    ) : null}
    {userInputsOpen ? (
      <Modal title="全部用户输入" subtitle={currentWorker.sessionId || "无 session"} onClose={() => setUserInputsOpen(false)} wide>
        <UserInputList inputs={allVisibleUserInputs} emptyText="暂无用户输入" full />
      </Modal>
    ) : null}
    {eventHistoryOpen ? (
      <Modal title="会话历史" subtitle={`${historyEvents.length} 条消息`} onClose={() => setEventHistoryOpen(false)} wide>
        <div className="worker-events event-history-viewer">
          {historyEvents.map((event, index) => {
            const parts = splitEventLine(event);
            return (
              <div className={`event-line ${eventTone(event)}`} key={`${index}-${event}`}>
                <span className="event-label">{parts.label}</span>
                <div className="event-content">{renderEventText(parts.text)}</div>
              </div>
            );
          })}
        </div>
      </Modal>
    ) : null}
    </>
  );
}

function Modal({
  title,
  titleActions,
  subtitle,
  children,
  onClose,
  actions,
  wide = false,
  embedded = false,
  active = true,
}: {
  title: string;
  titleActions?: React.ReactNode;
  subtitle: string;
  children: React.ReactNode;
  onClose: () => void;
  actions?: React.ReactNode;
  wide?: boolean;
  embedded?: boolean;
  active?: boolean;
}) {
  const content = (
    <section className={`${embedded ? "workspace-modal" : "modal"} ${wide ? "wide-modal" : ""}`}>
      <header className="modal-header">
        <div className="modal-heading">
          <div className="modal-title-row">
            <h2>{title}</h2>
            {titleActions}
          </div>
          <p>{subtitle}</p>
        </div>
        <div className="modal-actions">
          {actions}
          {!embedded ? (
            <button className="icon-button small-icon" onClick={onClose}>
              <X size={16} />
            </button>
          ) : null}
        </div>
      </header>
      <div className="modal-body">{children}</div>
    </section>
  );

  if (embedded) {
    return (
      <section className={`workspace-panel worker-workspace ${active ? "active" : ""}`} hidden={!active}>
        {content}
      </section>
    );
  }

  return (
    <div className="modal-backdrop">
      {content}
    </div>
  );
}

function DialogActions({ children }: { children: React.ReactNode }) {
  return <div className="dialog-actions">{children}</div>;
}

function SectionHeader({ title, detail }: { title: string; detail: string }) {
  return (
    <div className="section-heading">
      <h2>{title}</h2>
      <span>{detail}</span>
    </div>
  );
}

function Metric({ label, value, tone }: { label: string; value: string; tone?: "active" }) {
  return (
    <div className={`metric ${tone ?? ""}`}>
      <span>{label}</span>
      <strong>{value}</strong>
    </div>
  );
}

function StateBand({ icon, text, tone = "info" }: { icon: React.ReactNode; text: string; tone?: "info" | "error" }) {
  return (
    <div className={`state-band ${tone}`}>
      {icon}
      <span>{text}</span>
    </div>
  );
}

function StatusBadge({ status }: { status: TaskStatus }) {
  return <span className={`status-badge ${statusClass(status)}`}>{status}</span>;
}

function StatusDot({ status }: { status: WorkerStatus }) {
  return <span className={`status-dot ${status}`} />;
}

function splitEventLine(event: string) {
  const match = event.match(/^([^:\n]{2,24}):\s*([\s\S]*)$/);
  if (!match) return { label: "", text: event };
  return { label: `${match[1]}:`, text: match[2] };
}

type EventTextPart =
  | { type: "text"; text: string }
  | { type: "code"; lang: string; text: string };

function renderEventText(text: string) {
  return parseFencedBlocks(text).map((part, index) => {
    if (part.type === "code") {
      return (
        <pre className={`event-code-block ${eventCodeTone(part.lang)}`} key={`code-${index}`}>
          {part.lang ? <span className="event-code-lang">{part.lang}</span> : null}
          <code>{part.text}</code>
        </pre>
      );
    }
    return (
      <div className="event-markdown" key={`text-${index}`}>
        <ReactMarkdown components={EVENT_MARKDOWN_COMPONENTS} remarkPlugins={[remarkGfm]}>
          {part.text}
        </ReactMarkdown>
      </div>
    );
  });
}

const EVENT_MARKDOWN_COMPONENTS: Components = {
  p({ children }) {
    return <p className="event-md-p">{children}</p>;
  },
  strong({ children }) {
    return <strong className="event-md-strong">{children}</strong>;
  },
  ol({ children }) {
    return <ol className="event-md-list event-md-ol">{children}</ol>;
  },
  ul({ children }) {
    return <ul className="event-md-list event-md-ul">{children}</ul>;
  },
  li({ children }) {
    return <li className="event-md-li">{children}</li>;
  },
  a({ href, children }) {
    return (
      <a
        className="event-md-link"
        href={href}
        title={href}
        onClick={(event) => {
          event.preventDefault();
          void openExternalUrl(href);
        }}
      >
        {children}
      </a>
    );
  },
  code({ children }) {
    return <code className="event-inline-code">{children}</code>;
  },
  blockquote({ children }) {
    return <blockquote className="event-md-quote">{children}</blockquote>;
  },
};

function parseFencedBlocks(text: string): EventTextPart[] {
  const parts: EventTextPart[] = [];
  const fence = /```([^\n`]*)\n?([\s\S]*?)```/g;
  let lastIndex = 0;
  for (const match of text.matchAll(fence)) {
    if (match.index > lastIndex) {
      parts.push({ type: "text", text: text.slice(lastIndex, match.index) });
    }
    parts.push({
      type: "code",
      lang: match[1].trim().toLowerCase(),
      text: match[2].replace(/^\n/, "").replace(/\n$/, ""),
    });
    lastIndex = match.index + match[0].length;
  }
  if (lastIndex < text.length) {
    parts.push({ type: "text", text: text.slice(lastIndex) });
  }
  return parts.length ? parts : [{ type: "text", text }];
}

function eventCodeTone(lang: string) {
  if (lang === "text" || lang === "log" || !lang) return "event-code-text";
  if (lang.includes("sh") || lang === "bash" || lang === "powershell" || lang === "ps1") return "event-code-shell";
  if (lang === "json" || lang === "yaml" || lang === "yml" || lang === "toml") return "event-code-data";
  return "event-code-source";
}

function eventTone(event: string) {
  if (event.startsWith("User:")) return "event-user";
  if (event.startsWith("Assistant:")) return "event-assistant";
  if (event.startsWith("Reasoning:")) return "event-reasoning";
  if (event.startsWith("Command output:")) return "event-output";
  if (event.startsWith("Command:")) return "event-command";
  if (event.startsWith("Approval:") || event.startsWith("Status: aborted")) return "event-warning";
  if (event.startsWith("System:") || event.startsWith("Session:") || event.startsWith("Status:")) return "event-system";
  return "event-plain";
}

function formatDuration(ms: number) {
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  if (minutes <= 0) return `${seconds}s`;
  return `${minutes}m ${seconds.toString().padStart(2, "0")}s`;
}

function statusClass(status: TaskStatus) {
  if (status === TASK_STATUS_IN_PROGRESS || status === TASK_STATUS_REVIEW_IN_PROGRESS) return "working";
  if (
    status === TASK_STATUS_REVIEW_PENDING ||
    status === TASK_STATUS_PLAN_REVIEW ||
    status === TASK_STATUS_MERGE_PENDING ||
    status === TASK_STATUS_MERGED
  ) return "attention";
  return "idle";
}

function workerStatusLabel(status: WorkerStatus) {
  switch (status) {
    case "working":
      return "Working";
    case "attention":
      return "需要处理";
    case "offline":
      return "Offline";
    default:
      return "Idle";
  }
}

function userInputsFromEvents(events: string[]) {
  return events
    .filter((event) => event.startsWith("User:"))
    .map((event) => splitEventLine(event).text.trim())
    .filter(Boolean);
}

function buildAutoReviewInstruction(taskId: number) {
  return [
    `TASK-${taskId} 自动审核指令。`,
    "",
    "把任务更新为审核中状态, 开启一个新的干净子worker进行详细的code review, 把审核意见回馈给主agent, 让主worker修改高确信度的问题,修改验证没问题之后,把任务状态改成 待合并,如果存在解决不了的问题,把状态改回计划待确认,并把你遇到的无法解决的问题用html方式描述,并上传R2, 把html链接更新到任务详情里",
  ].join("\n");
}

function workerNameForTask(task: Task, workers: Worker[]) {
  const workerId = workerIdForTask(task, workers);
  if (workerId) {
    const byId = workers.find((worker) => worker.id === workerId);
    return byId?.name ?? `Worker ${workerId.slice(-8)}`;
  }
  return "未分配";
}

function workerIdForTask(task: Task, workers: Worker[]) {
  if (task.workerId) {
    return task.workerId;
  }
  const bySession = workers.find((worker) => worker.sessionId && worker.sessionId === task.sessionId);
  if (bySession) return bySession.id;
  const byTask = workers.find((worker) => worker.assignedTaskIds.includes(task.id));
  return byTask?.id ?? "";
}

function workerForTask(task: Task, workers: Worker[]) {
  const workerId = workerIdForTask(task, workers);
  if (!workerId) return null;
  return workers.find((worker) => worker.id === workerId) ?? null;
}

function taskBelongsToWorker(task: Task, worker: Worker) {
  if (task.workerId) return task.workerId === worker.id;
  if (task.sessionId && worker.sessionId && task.sessionId === worker.sessionId) return true;
  return worker.assignedTaskIds.includes(task.id);
}

function isTaskAttention(task: Task) {
  return (
    task.status === TASK_STATUS_REVIEW_PENDING ||
    task.status === TASK_STATUS_PLAN_REVIEW ||
    task.status === TASK_STATUS_MERGE_PENDING ||
    task.status === TASK_STATUS_MERGED
  );
}

function isWorkerAssignableForNewTask(worker: Worker, tasks: Task[], currentTaskId?: number) {
  if (worker.status !== "idle") return false;
  return !tasks.some(
    (task) =>
      task.id !== currentTaskId &&
      task.status !== TASK_STATUS_COMPLETED &&
      taskBelongsToWorker(task, worker),
  );
}

function taskTitlePreview(value: string, limit = 20) {
  const text = value.trim();
  if (text.length <= limit) return text;
  return `${text.slice(0, Math.max(0, limit - 1))}…`;
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <datalist id="codex-model-options">
      {CODEX_MODEL_OPTIONS.map((model) => (
        <option value={model} key={model} />
      ))}
    </datalist>
    <Root />
  </React.StrictMode>,
);
