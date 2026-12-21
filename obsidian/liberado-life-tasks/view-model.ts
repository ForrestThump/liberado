/** Fields returned by GET /api/life/tasks. Dates use the API names. */
export interface LifeTaskJson {
  id?: unknown;
  text?: unknown;
  status?: unknown;
  due_date?: unknown;
  scheduled_date?: unknown;
  done_date?: unknown;
  priority?: unknown;
}

export interface TaskRow {
  id: string;
  text: string;
  status: string;
  due: string;
  scheduled: string;
  done: string;
  priority: string;
}

export type SortKey = "due" | "scheduled" | "text";

export const COLUMN_LABELS = ["id", "text", "status", "due", "scheduled"] as const;

/**
 * The loopback daemon default. The stored base URL lives in this vault's plugin data.json
 * alongside the token, so a synced vault shares both across devices.
 */
export const DEFAULT_BASE_URL = "http://127.0.0.1:4201";

/** Largest task page the daemon returns for one request. */
export const TASK_PAGE_SIZE = 500;

/** Upper bound on pages fetched in one reload. 200 pages is 100,000 rows. */
export const MAX_TASK_PAGES = 200;

export const TASK_LIST_REPEATED_MESSAGE =
  "The life API repeated a task page; the list may be incomplete.";
export const TASK_LIST_TOO_LONG_MESSAGE =
  "The life API returned the maximum number of task pages; the list may be incomplete.";

/** Validate one base URL. Only an http(s) origin is accepted, without a path or query. */
export function normalizeBaseUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return null;
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") return null;
  if (url.username || url.password) return null;
  if (url.pathname !== "/" || url.search || url.hash) return null;
  return url.origin;
}

/** The stored base URL. Blank means the loopback default. Null means invalid. */
export function apiBaseUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return DEFAULT_BASE_URL;
  return normalizeBaseUrl(trimmed);
}

function baseOrigin(baseUrl: string): string {
  return baseUrl.trim().replace(/\/+$/, "");
}

function clampInteger(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) return min;
  return Math.min(Math.max(Math.trunc(value), min), max);
}

export type TaskStatusFilter = "all" | "open" | "done";

export interface TasksQuery {
  status?: TaskStatusFilter;
  limit?: number;
  offset?: number;
}

/** GET /api/life/tasks for one page. The daemon clamps limit to 1..=500. */
export function tasksUrl(baseUrl: string, query: TasksQuery = {}): string {
  const status = query.status ?? "open";
  const limit = clampInteger(query.limit ?? TASK_PAGE_SIZE, 1, 500);
  const offset = clampInteger(query.offset ?? 0, 0, Number.MAX_SAFE_INTEGER);
  return `${baseOrigin(baseUrl)}/api/life/tasks?status=${encodeURIComponent(status)}&limit=${limit}&offset=${offset}`;
}

/** POST /api/life/tasks. The daemon stores the row. This call does not edit the vault. */
export function taskCreateUrl(baseUrl: string): string {
  return `${baseOrigin(baseUrl)}/api/life/tasks`;
}

/** Fields the new-task dialog collects. Dates and priority may be blank. */
export interface TaskCreate {
  text: string;
  due: string;
  scheduled: string;
  priority: string;
}

/** Why a new-task draft must not be sent. */
export function taskCreateIssue(draft: TaskCreate): "text" | "line" | "date" | "priority" | null {
  const trimmed = draft.text.trim();
  if (!trimmed) return "text";
  if (trimmed.includes("\n") || trimmed.includes("\r")) return "line";
  if (draft.due.trim() && !DAY_PATTERN.test(draft.due.trim())) return "date";
  if (draft.scheduled.trim() && !DAY_PATTERN.test(draft.scheduled.trim())) return "date";
  const priority = draft.priority.trim().toLowerCase();
  const known = (TASK_PRIORITIES as readonly string[]).includes(priority);
  if (priority && priority !== "normal" && !known) return "priority";
  return null;
}

/**
 * Create body. Blank dates and priority stay off the wire.
 * Null when the name, a date, or the priority is not sendable.
 */
export function taskCreateBody(draft: TaskCreate): string | null {
  if (taskCreateIssue(draft)) return null;
  const body: { text: string; due_date?: string; scheduled_date?: string; priority?: string } = {
    text: draft.text.trim(),
  };
  const due = draft.due.trim();
  const scheduled = draft.scheduled.trim();
  const priority = draft.priority.trim().toLowerCase();
  if (due) body.due_date = due;
  if (scheduled) body.scheduled_date = scheduled;
  if (priority && priority !== "normal") body.priority = priority;
  return JSON.stringify(body);
}

/** Response from POST /api/life/tasks. The stored row must have an id. */
export function createTaskFromApi(body: unknown): TaskRow {
  if (!body || typeof body !== "object") {
    throw new Error("unexpected response");
  }
  const row = taskFromJson((body as Record<string, unknown>).task);
  if (!row.id.trim()) {
    throw new Error("unexpected response");
  }
  return row;
}

/** Insert or replace the created row. Archived rows stay out of the list. */
export function applyTaskCreate(tasks: TaskRow[], created: TaskRow): TaskRow[] {
  if (created.status === "archived") return tasks;
  if (tasks.some((task) => task.id === created.id)) {
    return tasks.map((task) => (task.id === created.id ? created : task));
  }
  return [...tasks, created];
}

/** Same characters the life API accepts in a task id path segment. */
const TASK_ID_PATTERN = /^[A-Za-z0-9^_-]+$/;

const DAY_PATTERN = /^\d{4}-\d{2}-\d{2}$/;

/** Priority labels the life API stores. Empty or normal means no priority. */
export const TASK_PRIORITIES = ["highest", "high", "medium", "low", "lowest"] as const;

export type TaskWrite = "complete" | "reopen" | "archive";

/** POST target for Done, Reopen, or Archive. Null when the id is empty or not safe in a path. */
export function taskWriteUrl(baseUrl: string, id: string, write: TaskWrite): string | null {
  const trimmed = id.trim();
  if (!TASK_ID_PATTERN.test(trimmed)) return null;
  return `${baseOrigin(baseUrl)}/api/life/tasks/${trimmed}/${write}`;
}

/** POST target for Done. Null when the id is empty or not safe in a path. */
export function completeTaskUrl(baseUrl: string, id: string): string | null {
  return taskWriteUrl(baseUrl, id, "complete");
}

/** POST target for Mark as not done. Null when the id is empty or not safe in a path. */
export function reopenTaskUrl(baseUrl: string, id: string): string | null {
  return taskWriteUrl(baseUrl, id, "reopen");
}

/** Open completes. Done reopens. Any other status has no write button. */
export function dialogAction(status: string): TaskWrite | null {
  if (status === "open") return "complete";
  if (status === "done") return "reopen";
  return null;
}

export function dialogActionLabel(action: TaskWrite): string {
  if (action === "complete") return "Done";
  if (action === "reopen") return "Mark as not done";
  return "Archive";
}

/** Archive sits beside Done or Mark as not done. Other statuses have neither. */
export function showArchive(status: string): boolean {
  return dialogAction(status) !== null;
}

function asString(value: unknown): string {
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  return "";
}

function taskFromJson(item: unknown): TaskRow {
  if (!item || typeof item !== "object") {
    throw new Error("unexpected response");
  }
  const row = item as LifeTaskJson;
  return {
    id: asString(row.id),
    text: asString(row.text),
    status: asString(row.status),
    due: asString(row.due_date),
    scheduled: asString(row.scheduled_date),
    done: asString(row.done_date),
    priority: asString(row.priority),
  };
}

export function tasksFromApi(body: unknown): TaskRow[] {
  if (!Array.isArray(body)) {
    throw new Error("unexpected response");
  }
  return body.map(taskFromJson).filter((task) => task.status !== "archived");
}

export interface TaskPage {
  tasks: TaskRow[];
  /** Row count the server returned, before archived rows are hidden. */
  received: number;
}

/** One list response. Callers page until the server returns a shorter page. */
export function taskPageFromApi(body: unknown): TaskPage {
  if (!Array.isArray(body)) {
    throw new Error("unexpected response");
  }
  return { tasks: tasksFromApi(body), received: body.length };
}

/**
 * Fetch task pages until a short page, a repeated page, or the page cap.
 * A fetch callback that returns null stops the load and returns null.
 */
export async function collectTaskPages(
  fetchPage: (offset: number) => Promise<TaskPage | null>,
): Promise<{ tasks: TaskRow[]; message: string } | null> {
  const tasks: TaskRow[] = [];
  const seen = new Set<string>();
  let offset = 0;
  let message = "";
  for (let pages = 0; ; pages += 1) {
    if (pages >= MAX_TASK_PAGES) {
      message = TASK_LIST_TOO_LONG_MESSAGE;
      break;
    }
    const page = await fetchPage(offset);
    if (page === null) return null;
    let added = 0;
    for (const task of page.tasks) {
      if (seen.has(task.id)) continue;
      seen.add(task.id);
      tasks.push(task);
      added += 1;
    }
    if (page.received < TASK_PAGE_SIZE) break;
    if (added === 0) {
      message = TASK_LIST_REPEATED_MESSAGE;
      break;
    }
    offset += page.received;
  }
  return { tasks, message };
}

export interface TaskCompletion {
  id: string;
  notePath: string;
  alreadyCompleted: boolean;
  recurring: boolean;
  doneDate: string;
}

/** Response from POST /api/life/tasks/{id}/complete. The id must match the requested task. */
export function completionFromApi(body: unknown, taskId?: string): TaskCompletion {
  if (!body || typeof body !== "object") {
    throw new Error("unexpected response");
  }
  const row = body as Record<string, unknown>;
  const id = asString(row.id).trim();
  const doneDate = asString(row.done_date).trim();
  if (!id || !doneDate) {
    throw new Error("unexpected response");
  }
  if (taskId !== undefined && id !== taskId.trim()) {
    throw new Error("unexpected response");
  }
  return {
    id,
    notePath: asString(row.note_path),
    alreadyCompleted: row.already_completed === true,
    recurring: row.recurring === true,
    doneDate,
  };
}

/** Apply the daemon's completion response. A recurring task stays open and is unchanged. */
export function applyTaskCompletion(tasks: TaskRow[], completion: TaskCompletion): TaskRow[] {
  if (completion.recurring) return tasks;
  if (!tasks.some((task) => task.id === completion.id)) return tasks;
  return tasks.map((task) =>
    task.id === completion.id
      ? { ...task, status: "done", done: completion.doneDate }
      : task,
  );
}

export interface TaskReopen {
  id: string;
  notePath: string;
  alreadyOpen: boolean;
}

/** Response from POST /api/life/tasks/{id}/reopen. The id must match the requested task. */
export function reopenFromApi(body: unknown, taskId?: string): TaskReopen {
  if (!body || typeof body !== "object") {
    throw new Error("unexpected response");
  }
  const row = body as Record<string, unknown>;
  const id = asString(row.id).trim();
  if (!id) {
    throw new Error("unexpected response");
  }
  if (taskId !== undefined && id !== taskId.trim()) {
    throw new Error("unexpected response");
  }
  return {
    id,
    notePath: asString(row.note_path),
    alreadyOpen: row.already_open === true,
  };
}

/** Apply the daemon's reopen response. */
export function applyTaskReopen(tasks: TaskRow[], reopened: TaskReopen): TaskRow[] {
  if (!tasks.some((task) => task.id === reopened.id)) return tasks;
  return tasks.map((task) =>
    task.id === reopened.id ? { ...task, status: "open", done: "" } : task,
  );
}

/** PATCH target for one task. Null when the id is empty or not safe in a path. */
export function taskUpdateUrl(baseUrl: string, id: string): string | null {
  const trimmed = id.trim();
  if (!TASK_ID_PATTERN.test(trimmed)) return null;
  return `${baseOrigin(baseUrl)}/api/life/tasks/${trimmed}`;
}

/** The editable fields of one task as the edit form shows them. */
export interface TaskEdit {
  text: string;
  due: string;
  scheduled: string;
  priority: string;
}

/** Why an edit draft must not be sent. */
export function taskEditIssue(edit: TaskEdit): "text" | "date" | "priority" | null {
  if (!edit.text.trim()) return "text";
  if (edit.due.trim() && !DAY_PATTERN.test(edit.due.trim())) return "date";
  if (edit.scheduled.trim() && !DAY_PATTERN.test(edit.scheduled.trim())) return "date";
  const priority = edit.priority.trim().toLowerCase();
  const known = (TASK_PRIORITIES as readonly string[]).includes(priority);
  if (priority && priority !== "normal" && !known) return "priority";
  return null;
}

/** PATCH body. An empty date or priority becomes null, which clears it. */
export function taskUpdateBody(edit: TaskEdit): string | null {
  if (taskEditIssue(edit)) return null;
  const priority = edit.priority.trim().toLowerCase();
  return JSON.stringify({
    text: edit.text.trim(),
    due_date: edit.due.trim() || null,
    scheduled_date: edit.scheduled.trim() || null,
    priority: priority === "" || priority === "normal" ? null : priority,
  });
}

/** Response from PATCH /api/life/tasks/{id}. The id must match the requested task. */
export function updateTaskFromApi(body: unknown, taskId?: string): TaskRow {
  if (!body || typeof body !== "object") {
    throw new Error("unexpected response");
  }
  const row = taskFromJson((body as Record<string, unknown>).task);
  if (!row.id.trim()) {
    throw new Error("unexpected response");
  }
  if (taskId !== undefined && row.id !== taskId.trim()) {
    throw new Error("unexpected response");
  }
  return row;
}

/** Apply the daemon's edit response to the list row with the same id. */
export function applyTaskUpdate(tasks: TaskRow[], saved: TaskRow): TaskRow[] {
  if (!tasks.some((task) => task.id === saved.id)) return tasks;
  return tasks.map((task) => (task.id === saved.id ? saved : task));
}

export interface TaskCheckboxState {
  checked: boolean;
  disabled: boolean;
  label: string;
}

/** Open rows complete when checked. Done rows reopen when unchecked. Other rows do not write. */
export function taskCheckboxState(task: TaskRow): TaskCheckboxState {
  if (task.status === "open") {
    return { checked: false, disabled: false, label: `Complete task: ${task.text}` };
  }
  if (task.status === "done") {
    return { checked: true, disabled: false, label: `Mark task not done: ${task.text}` };
  }
  return { checked: false, disabled: true, label: `Task: ${task.text}` };
}

export function cellsFor(task: TaskRow): string[] {
  return [task.id, task.text, task.status, task.due, task.scheduled];
}

/** Compact list below this viewport width. Obsidian mobile always uses it. */
export const COMPACT_VIEWPORT_PX = 600;

export function useCompactLayout(viewportWidthPx: number, obsidianMobile: boolean): boolean {
  return obsidianMobile || viewportWidthPx < COMPACT_VIEWPORT_PX;
}

export type StatusColor = "open" | "done" | "other";

export function statusColorKey(status: string): StatusColor {
  if (status === "open" || status === "done") return status;
  return "other";
}

export interface DetailField {
  label: string;
  value: string;
}

/** Fields the compact row hides. The row already shows the task text. */
export function detailFields(task: TaskRow): DetailField[] {
  return [
    { label: "id", value: task.id },
    { label: "status", value: task.status },
    { label: "due", value: task.due },
    { label: "scheduled", value: task.scheduled },
    { label: "done", value: task.done },
    { label: "priority", value: task.priority },
  ];
}

export function statusOptions(tasks: TaskRow[]): string[] {
  const found = new Set<string>();
  for (const task of tasks) {
    if (task.status) found.add(task.status);
  }
  return ["all", ...Array.from(found).sort((a, b) => a.localeCompare(b))];
}

function compareText(a: TaskRow, b: TaskRow): number {
  const byText = a.text.localeCompare(b.text, undefined, { sensitivity: "base" });
  if (byText !== 0) return byText;
  return a.id.localeCompare(b.id);
}

function compareDate(a: string, b: string, idA: string, idB: string): number {
  if (a === b) return idA.localeCompare(idB);
  if (!a) return 1;
  if (!b) return -1;
  return a.localeCompare(b) || idA.localeCompare(idB);
}

export interface HabitRow {
  habit: string;
  currentStreak: number;
  longestStreak: number;
  checkedInToday: boolean;
  totalCheckins: number;
  recentDates: string[];
  reminderTimes: string[];
  recurrence: HabitRecurrence | null;
}

export interface HabitCompletion {
  date: string;
  recordedAt: string;
}

export interface HabitHistory {
  habit: string;
  completions: HabitCompletion[];
}

const TIME_PATTERN = /^([01]\d|2[0-3]):[0-5]\d$/;
const TIME_WITH_ZERO_SECONDS = /^([01]\d|2[0-3]):[0-5]\d:00$/;

/** GET /api/life/habits. The daemon picks the local day when `date` is omitted. */
export function habitsUrl(baseUrl: string): string {
  return `${baseOrigin(baseUrl)}/api/life/habits`;
}

/** GET history for one display name. Null when the name is blank. */
export function habitHistoryUrl(baseUrl: string, habit: string): string | null {
  const trimmed = habit.trim();
  if (!trimmed) return null;
  return `${baseOrigin(baseUrl)}/api/life/habits/history?habit=${encodeURIComponent(trimmed)}`;
}

/** POST /api/life/habits/checkin. The body omits `date`, so the daemon uses today. */
export function habitCheckinUrl(baseUrl: string): string {
  return `${baseOrigin(baseUrl)}/api/life/habits/checkin`;
}

/** `{habit}` for today's check-in. Null when the name is blank. */
export function habitCheckinBody(habit: string): string | null {
  const trimmed = habit.trim();
  if (!trimmed) return null;
  return JSON.stringify({ habit: trimmed });
}

/** Fields the new-habit dialog collects. Times and repeat may be empty. */
export interface HabitCreate {
  name: string;
  times: string[];
  recurrence: HabitRecurrence | null;
}

/** Why a new-habit draft must not be sent. */
export function habitCreateIssue(
  draft: HabitCreate,
): "name" | "blank" | "invalid" | "duplicate" | "interval" | "weekdays" | "date" | "count" | null {
  if (!habitCheckinBody(draft.name)) return "name";
  const timesIssue = reminderTimesIssue(draft.times);
  if (timesIssue) return timesIssue;
  if (draft.recurrence) return recurrenceIssue(draft.recurrence);
  return null;
}

/** A route the running daemon does not have answers 404 or 405. */
export function historyRouteMissing(status: number): boolean {
  return status === 404 || status === 405;
}

/** POST /api/life/habits/archive. */
export function habitArchiveUrl(baseUrl: string): string {
  return `${baseOrigin(baseUrl)}/api/life/habits/archive`;
}

/** `{habit}` for archive. Null when the name is blank. */
export function habitArchiveBody(habit: string): string | null {
  return habitCheckinBody(habit);
}

/** PUT /api/life/habits/reminders. */
export function habitRemindersUrl(baseUrl: string): string {
  return `${baseOrigin(baseUrl)}/api/life/habits/reminders`;
}

/** Local HH:MM, or HH:MM:00 from a time control. Anything else is unusable. */
export function normalizeReminderTime(raw: string): string | null {
  const trimmed = raw.trim();
  if (TIME_PATTERN.test(trimmed)) return trimmed;
  if (TIME_WITH_ZERO_SECONDS.test(trimmed)) return trimmed.slice(0, 5);
  return null;
}

/** Why a reminder draft must not be sent. An empty list is ready to clear. */
export function reminderTimesIssue(times: string[]): "blank" | "invalid" | "duplicate" | null {
  const seen = new Set<string>();
  for (const time of times) {
    if (time.trim() === "") return "blank";
    const normalized = normalizeReminderTime(time);
    if (!normalized) return "invalid";
    if (seen.has(normalized)) return "duplicate";
    seen.add(normalized);
  }
  return null;
}

/** Replacement set. Null when the name is blank or a time is blank, invalid, or repeated. */
export function habitRemindersBody(habit: string, times: string[]): string | null {
  const name = habit.trim();
  if (!name || reminderTimesIssue(times)) return null;
  const normalized = times.map((time) => normalizeReminderTime(time) ?? "");
  return JSON.stringify({ habit: name, times: normalized });
}

export type RecurrenceUnit = "day" | "week" | "month" | "year";

export const WEEKDAYS = [
  "sunday",
  "monday",
  "tuesday",
  "wednesday",
  "thursday",
  "friday",
  "saturday",
] as const;

export type Weekday = (typeof WEEKDAYS)[number];

export type RecurrenceEnd =
  | { type: "never" }
  | { type: "on"; date: string }
  | { type: "after"; count: number };

export interface HabitRecurrence {
  interval: number;
  unit: RecurrenceUnit;
  weekdays: Weekday[];
  end: RecurrenceEnd;
}

const UNIT_SINGULAR: Record<RecurrenceUnit, string> = {
  day: "day",
  week: "week",
  month: "month",
  year: "year",
};

const UNIT_PLURAL: Record<RecurrenceUnit, string> = {
  day: "days",
  week: "weeks",
  month: "months",
  year: "years",
};

const WEEKDAY_SHORT: Record<Weekday, string> = {
  sunday: "Sun",
  monday: "Mon",
  tuesday: "Tue",
  wednesday: "Wed",
  thursday: "Thu",
  friday: "Fri",
  saturday: "Sat",
};

/** PUT /api/life/habits/recurrence. The same path clears a rule. */
export function habitRecurrenceUrl(baseUrl: string): string {
  return `${baseOrigin(baseUrl)}/api/life/habits/recurrence`;
}

function isUnit(value: string): value is RecurrenceUnit {
  return value === "day" || value === "week" || value === "month" || value === "year";
}

function isWeekday(value: string): value is Weekday {
  return (WEEKDAYS as readonly string[]).includes(value);
}

/** Why a repeat draft must not be sent. */
export function recurrenceIssue(
  rule: HabitRecurrence,
): "interval" | "weekdays" | "date" | "count" | null {
  if (!Number.isInteger(rule.interval) || rule.interval < 1) return "interval";
  if (!isUnit(rule.unit)) return "interval";
  if (rule.unit === "week") {
    if (rule.weekdays.length === 0) return "weekdays";
    if (rule.weekdays.some((day) => !isWeekday(day))) return "weekdays";
    if (new Set(rule.weekdays).size !== rule.weekdays.length) return "weekdays";
  }
  if (rule.end.type === "on" && !DAY_PATTERN.test(rule.end.date)) return "date";
  if (rule.end.type === "after" && (!Number.isInteger(rule.end.count) || rule.end.count < 1)) {
    return "count";
  }
  return null;
}

function orderedWeekdays(days: readonly Weekday[]): Weekday[] {
  return WEEKDAYS.filter((day) => days.includes(day));
}

function recurrencePayload(rule: HabitRecurrence): Record<string, unknown> {
  const end =
    rule.end.type === "on"
      ? { type: "on", date: rule.end.date }
      : rule.end.type === "after"
        ? { type: "after", count: rule.end.count }
        : { type: "never" };
  const payload: Record<string, unknown> = {
    interval: rule.interval,
    unit: rule.unit,
    end,
  };
  if (rule.unit === "week") payload.weekdays = orderedWeekdays(rule.weekdays);
  return payload;
}

/** Replacement rule. Null when the name is blank or the rule is not sendable. */
export function habitRecurrenceBody(habit: string, rule: HabitRecurrence): string | null {
  const name = habit.trim();
  if (!name || recurrenceIssue(rule)) return null;
  return JSON.stringify({ habit: name, recurrence: recurrencePayload(rule) });
}

/** Clear. The body includes `recurrence: null`, which the route requires. */
export function habitRecurrenceClearBody(habit: string): string | null {
  const name = habit.trim();
  if (!name) return null;
  return JSON.stringify({ habit: name, recurrence: null });
}

export function recurrenceLabel(rule: HabitRecurrence | null): string {
  if (!rule) return "—";
  const every =
    rule.interval === 1
      ? `Every ${UNIT_SINGULAR[rule.unit]}`
      : `Every ${rule.interval} ${UNIT_PLURAL[rule.unit]}`;
  const days =
    rule.unit === "week"
      ? `: ${orderedWeekdays(rule.weekdays).map((day) => WEEKDAY_SHORT[day]).join(", ")}`
      : "";
  const tail =
    rule.end.type === "on"
      ? `, until ${rule.end.date}`
      : rule.end.type === "after"
        ? `, ${rule.end.count} times`
        : "";
  return `${every}${days}${tail}`;
}

export function habitTodayLabel(checkedInToday: boolean): string {
  return checkedInToday ? "Checked in" : "Not today";
}

function asCount(value: unknown): number {
  if (typeof value === "number" && Number.isFinite(value) && value >= 0) return Math.trunc(value);
  return 0;
}

function asDayList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === "string" && DAY_PATTERN.test(item));
}

function asWeekdays(value: unknown): Weekday[] {
  if (!Array.isArray(value)) return [];
  const found: Weekday[] = [];
  for (const item of value) {
    if (typeof item !== "string") continue;
    const day = item.trim().toLowerCase();
    if (!isWeekday(day) || found.includes(day)) continue;
    found.push(day);
  }
  return orderedWeekdays(found);
}

function asEnd(value: unknown): RecurrenceEnd | null {
  if (!value || typeof value !== "object") return null;
  const end = value as Record<string, unknown>;
  if (end.type === "never") return { type: "never" };
  if (end.type === "on") {
    const date = asString(end.date);
    return DAY_PATTERN.test(date) ? { type: "on", date } : null;
  }
  if (end.type === "after") {
    const count = asCount(end.count);
    return count >= 1 ? { type: "after", count } : null;
  }
  return null;
}

function asRecurrence(value: unknown): HabitRecurrence | null {
  if (!value || typeof value !== "object") return null;
  const row = value as Record<string, unknown>;
  const interval = asCount(row.interval);
  const unit = asString(row.unit);
  if (interval < 1 || !isUnit(unit)) return null;
  const weekdays = unit === "week" ? asWeekdays(row.weekdays) : [];
  if (unit === "week" && weekdays.length === 0) return null;
  const end = asEnd(row.end);
  if (!end) return null;
  return { interval, unit, weekdays, end };
}

/** The rule on a replace response. Null when the body clears it or omits a usable rule. */
export function habitRecurrenceFromApi(body: unknown): HabitRecurrence | null {
  if (!body || typeof body !== "object" || !("recurrence" in body)) return null;
  return asRecurrence((body as { recurrence: unknown }).recurrence);
}

function asTimeList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const times: string[] = [];
  for (const item of value) {
    if (typeof item !== "string") continue;
    const normalized = normalizeReminderTime(item);
    if (!normalized || times.includes(normalized)) continue;
    times.push(normalized);
  }
  return times;
}

/** List rows. A blank name is dropped. Names stay in API order after that. */
export function habitsFromApi(body: unknown): HabitRow[] {
  if (!Array.isArray(body)) throw new Error("unexpected response");
  const rows: HabitRow[] = [];
  for (const item of body) {
    if (!item || typeof item !== "object") throw new Error("unexpected response");
    const row = item as Record<string, unknown>;
    const habit = asString(row.habit).trim();
    if (!habit) continue;
    rows.push({
      habit,
      currentStreak: asCount(row.current_streak),
      longestStreak: asCount(row.longest_streak),
      checkedInToday: row.checked_in_today === true,
      totalCheckins: asCount(row.total_checkins),
      recentDates: asDayList(row.recent_dates),
      reminderTimes: asTimeList(row.reminder_times),
      recurrence: asRecurrence(row.recurrence),
    });
  }
  return rows;
}

/** One habit's completion days. Notes on a completion are not kept. */
export function habitHistoryFromApi(body: unknown): HabitHistory {
  if (!body || typeof body !== "object") throw new Error("unexpected response");
  const row = body as Record<string, unknown>;
  const raw = row.completions;
  if (!Array.isArray(raw)) throw new Error("unexpected response");
  const completions: HabitCompletion[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const day = item as Record<string, unknown>;
    const date = asString(day.date);
    if (!DAY_PATTERN.test(date)) continue;
    completions.push({ date, recordedAt: asString(day.recorded_at) });
  }
  return { habit: asString(row.habit).trim(), completions };
}

export function visibleTasks(
  tasks: TaskRow[],
  status: string,
  text: string,
  sort: SortKey,
): TaskRow[] {
  const needle = text.trim().toLowerCase();
  const filtered = tasks.filter((task) => {
    if (status !== "all" && task.status !== status) return false;
    if (needle && !task.text.toLowerCase().includes(needle)) return false;
    return true;
  });
  const rows = [...filtered];
  rows.sort((a, b) => {
    if (sort === "text") return compareText(a, b);
    if (sort === "scheduled") return compareDate(a.scheduled, b.scheduled, a.id, b.id);
    return compareDate(a.due, b.due, a.id, b.id);
  });
  return rows;
}
