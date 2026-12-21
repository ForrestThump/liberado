"use strict";
var __defProp = Object.defineProperty;
var __getOwnPropDesc = Object.getOwnPropertyDescriptor;
var __getOwnPropNames = Object.getOwnPropertyNames;
var __hasOwnProp = Object.prototype.hasOwnProperty;
var __export = (target, all) => {
  for (var name in all)
    __defProp(target, name, { get: all[name], enumerable: true });
};
var __copyProps = (to, from, except, desc) => {
  if (from && typeof from === "object" || typeof from === "function") {
    for (let key of __getOwnPropNames(from))
      if (!__hasOwnProp.call(to, key) && key !== except)
        __defProp(to, key, { get: () => from[key], enumerable: !(desc = __getOwnPropDesc(from, key)) || desc.enumerable });
  }
  return to;
};
var __toCommonJS = (mod) => __copyProps(__defProp({}, "__esModule", { value: true }), mod);

// main.ts
var main_exports = {};
__export(main_exports, {
  default: () => LiberadoLifeTasksPlugin
});
module.exports = __toCommonJS(main_exports);
var import_obsidian = require("obsidian");

// view-model.ts
var COLUMN_LABELS = ["id", "text", "status", "due", "scheduled"];
var DEFAULT_BASE_URL = "http://127.0.0.1:4201";
var TASK_PAGE_SIZE = 500;
var MAX_TASK_PAGES = 200;
var TASK_LIST_REPEATED_MESSAGE = "The life API repeated a task page; the list may be incomplete.";
var TASK_LIST_TOO_LONG_MESSAGE = "The life API returned the maximum number of task pages; the list may be incomplete.";
function normalizeBaseUrl(raw) {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  let url;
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
function apiBaseUrl(raw) {
  const trimmed = raw.trim();
  if (!trimmed) return DEFAULT_BASE_URL;
  return normalizeBaseUrl(trimmed);
}
function baseOrigin(baseUrl) {
  return baseUrl.trim().replace(/\/+$/, "");
}
function clampInteger(value, min, max) {
  if (!Number.isFinite(value)) return min;
  return Math.min(Math.max(Math.trunc(value), min), max);
}
function tasksUrl(baseUrl, query = {}) {
  const status = query.status ?? "open";
  const limit = clampInteger(query.limit ?? TASK_PAGE_SIZE, 1, 500);
  const offset = clampInteger(query.offset ?? 0, 0, Number.MAX_SAFE_INTEGER);
  return `${baseOrigin(baseUrl)}/api/life/tasks?status=${encodeURIComponent(status)}&limit=${limit}&offset=${offset}`;
}
function taskCreateUrl(baseUrl) {
  return `${baseOrigin(baseUrl)}/api/life/tasks`;
}
function taskCreateIssue(draft) {
  const trimmed = draft.text.trim();
  if (!trimmed) return "text";
  if (trimmed.includes("\n") || trimmed.includes("\r")) return "line";
  if (draft.due.trim() && !DAY_PATTERN.test(draft.due.trim())) return "date";
  if (draft.scheduled.trim() && !DAY_PATTERN.test(draft.scheduled.trim())) return "date";
  const priority = draft.priority.trim().toLowerCase();
  const known = TASK_PRIORITIES.includes(priority);
  if (priority && priority !== "normal" && !known) return "priority";
  return null;
}
function taskCreateBody(draft) {
  if (taskCreateIssue(draft)) return null;
  const body = {
    text: draft.text.trim()
  };
  const due = draft.due.trim();
  const scheduled = draft.scheduled.trim();
  const priority = draft.priority.trim().toLowerCase();
  if (due) body.due_date = due;
  if (scheduled) body.scheduled_date = scheduled;
  if (priority && priority !== "normal") body.priority = priority;
  return JSON.stringify(body);
}
function createTaskFromApi(body) {
  if (!body || typeof body !== "object") {
    throw new Error("unexpected response");
  }
  const row = taskFromJson(body.task);
  if (!row.id.trim()) {
    throw new Error("unexpected response");
  }
  return row;
}
function applyTaskCreate(tasks, created) {
  if (created.status === "archived") return tasks;
  if (tasks.some((task) => task.id === created.id)) {
    return tasks.map((task) => task.id === created.id ? created : task);
  }
  return [...tasks, created];
}
var TASK_ID_PATTERN = /^[A-Za-z0-9^_-]+$/;
var DAY_PATTERN = /^\d{4}-\d{2}-\d{2}$/;
var TASK_PRIORITIES = ["highest", "high", "medium", "low", "lowest"];
function taskWriteUrl(baseUrl, id, write) {
  const trimmed = id.trim();
  if (!TASK_ID_PATTERN.test(trimmed)) return null;
  return `${baseOrigin(baseUrl)}/api/life/tasks/${trimmed}/${write}`;
}
function completeTaskUrl(baseUrl, id) {
  return taskWriteUrl(baseUrl, id, "complete");
}
function reopenTaskUrl(baseUrl, id) {
  return taskWriteUrl(baseUrl, id, "reopen");
}
function dialogAction(status) {
  if (status === "open") return "complete";
  if (status === "done") return "reopen";
  return null;
}
function dialogActionLabel(action) {
  if (action === "complete") return "Done";
  if (action === "reopen") return "Mark as not done";
  return "Archive";
}
function showArchive(status) {
  return dialogAction(status) !== null;
}
function asString(value) {
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  return "";
}
function taskFromJson(item) {
  if (!item || typeof item !== "object") {
    throw new Error("unexpected response");
  }
  const row = item;
  return {
    id: asString(row.id),
    text: asString(row.text),
    status: asString(row.status),
    due: asString(row.due_date),
    scheduled: asString(row.scheduled_date),
    done: asString(row.done_date),
    priority: asString(row.priority)
  };
}
function tasksFromApi(body) {
  if (!Array.isArray(body)) {
    throw new Error("unexpected response");
  }
  return body.map(taskFromJson).filter((task) => task.status !== "archived");
}
function taskPageFromApi(body) {
  if (!Array.isArray(body)) {
    throw new Error("unexpected response");
  }
  return { tasks: tasksFromApi(body), received: body.length };
}
async function collectTaskPages(fetchPage) {
  const tasks = [];
  const seen = /* @__PURE__ */ new Set();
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
function completionFromApi(body, taskId) {
  if (!body || typeof body !== "object") {
    throw new Error("unexpected response");
  }
  const row = body;
  const id = asString(row.id).trim();
  const doneDate = asString(row.done_date).trim();
  if (!id || !doneDate) {
    throw new Error("unexpected response");
  }
  if (taskId !== void 0 && id !== taskId.trim()) {
    throw new Error("unexpected response");
  }
  return {
    id,
    notePath: asString(row.note_path),
    alreadyCompleted: row.already_completed === true,
    recurring: row.recurring === true,
    doneDate
  };
}
function applyTaskCompletion(tasks, completion) {
  if (completion.recurring) return tasks;
  if (!tasks.some((task) => task.id === completion.id)) return tasks;
  return tasks.map(
    (task) => task.id === completion.id ? { ...task, status: "done", done: completion.doneDate } : task
  );
}
function reopenFromApi(body, taskId) {
  if (!body || typeof body !== "object") {
    throw new Error("unexpected response");
  }
  const row = body;
  const id = asString(row.id).trim();
  if (!id) {
    throw new Error("unexpected response");
  }
  if (taskId !== void 0 && id !== taskId.trim()) {
    throw new Error("unexpected response");
  }
  return {
    id,
    notePath: asString(row.note_path),
    alreadyOpen: row.already_open === true
  };
}
function applyTaskReopen(tasks, reopened) {
  if (!tasks.some((task) => task.id === reopened.id)) return tasks;
  return tasks.map(
    (task) => task.id === reopened.id ? { ...task, status: "open", done: "" } : task
  );
}
function taskUpdateUrl(baseUrl, id) {
  const trimmed = id.trim();
  if (!TASK_ID_PATTERN.test(trimmed)) return null;
  return `${baseOrigin(baseUrl)}/api/life/tasks/${trimmed}`;
}
function taskEditIssue(edit) {
  if (!edit.text.trim()) return "text";
  if (edit.due.trim() && !DAY_PATTERN.test(edit.due.trim())) return "date";
  if (edit.scheduled.trim() && !DAY_PATTERN.test(edit.scheduled.trim())) return "date";
  const priority = edit.priority.trim().toLowerCase();
  const known = TASK_PRIORITIES.includes(priority);
  if (priority && priority !== "normal" && !known) return "priority";
  return null;
}
function taskUpdateBody(edit) {
  if (taskEditIssue(edit)) return null;
  const priority = edit.priority.trim().toLowerCase();
  return JSON.stringify({
    text: edit.text.trim(),
    due_date: edit.due.trim() || null,
    scheduled_date: edit.scheduled.trim() || null,
    priority: priority === "" || priority === "normal" ? null : priority
  });
}
function updateTaskFromApi(body, taskId) {
  if (!body || typeof body !== "object") {
    throw new Error("unexpected response");
  }
  const row = taskFromJson(body.task);
  if (!row.id.trim()) {
    throw new Error("unexpected response");
  }
  if (taskId !== void 0 && row.id !== taskId.trim()) {
    throw new Error("unexpected response");
  }
  return row;
}
function applyTaskUpdate(tasks, saved) {
  if (!tasks.some((task) => task.id === saved.id)) return tasks;
  return tasks.map((task) => task.id === saved.id ? saved : task);
}
function taskCheckboxState(task) {
  if (task.status === "open") {
    return { checked: false, disabled: false, label: `Complete task: ${task.text}` };
  }
  if (task.status === "done") {
    return { checked: true, disabled: false, label: `Mark task not done: ${task.text}` };
  }
  return { checked: false, disabled: true, label: `Task: ${task.text}` };
}
function cellsFor(task) {
  return [task.id, task.text, task.status, task.due, task.scheduled];
}
var COMPACT_VIEWPORT_PX = 600;
function useCompactLayout(viewportWidthPx, obsidianMobile) {
  return obsidianMobile || viewportWidthPx < COMPACT_VIEWPORT_PX;
}
function statusColorKey(status) {
  if (status === "open" || status === "done") return status;
  return "other";
}
function detailFields(task) {
  return [
    { label: "id", value: task.id },
    { label: "status", value: task.status },
    { label: "due", value: task.due },
    { label: "scheduled", value: task.scheduled },
    { label: "done", value: task.done },
    { label: "priority", value: task.priority }
  ];
}
function statusOptions(tasks) {
  const found = /* @__PURE__ */ new Set();
  for (const task of tasks) {
    if (task.status) found.add(task.status);
  }
  return ["all", ...Array.from(found).sort((a, b) => a.localeCompare(b))];
}
function compareText(a, b) {
  const byText = a.text.localeCompare(b.text, void 0, { sensitivity: "base" });
  if (byText !== 0) return byText;
  return a.id.localeCompare(b.id);
}
function compareDate(a, b, idA, idB) {
  if (a === b) return idA.localeCompare(idB);
  if (!a) return 1;
  if (!b) return -1;
  return a.localeCompare(b) || idA.localeCompare(idB);
}
var TIME_PATTERN = /^([01]\d|2[0-3]):[0-5]\d$/;
var TIME_WITH_ZERO_SECONDS = /^([01]\d|2[0-3]):[0-5]\d:00$/;
function habitsUrl(baseUrl) {
  return `${baseOrigin(baseUrl)}/api/life/habits`;
}
function habitHistoryUrl(baseUrl, habit) {
  const trimmed = habit.trim();
  if (!trimmed) return null;
  return `${baseOrigin(baseUrl)}/api/life/habits/history?habit=${encodeURIComponent(trimmed)}`;
}
function habitCheckinUrl(baseUrl) {
  return `${baseOrigin(baseUrl)}/api/life/habits/checkin`;
}
function habitCheckinBody(habit) {
  const trimmed = habit.trim();
  if (!trimmed) return null;
  return JSON.stringify({ habit: trimmed });
}
function habitCreateIssue(draft) {
  if (!habitCheckinBody(draft.name)) return "name";
  const timesIssue = reminderTimesIssue(draft.times);
  if (timesIssue) return timesIssue;
  if (draft.recurrence) return recurrenceIssue(draft.recurrence);
  return null;
}
function historyRouteMissing(status) {
  return status === 404 || status === 405;
}
function habitArchiveUrl(baseUrl) {
  return `${baseOrigin(baseUrl)}/api/life/habits/archive`;
}
function habitArchiveBody(habit) {
  return habitCheckinBody(habit);
}
function habitRemindersUrl(baseUrl) {
  return `${baseOrigin(baseUrl)}/api/life/habits/reminders`;
}
function normalizeReminderTime(raw) {
  const trimmed = raw.trim();
  if (TIME_PATTERN.test(trimmed)) return trimmed;
  if (TIME_WITH_ZERO_SECONDS.test(trimmed)) return trimmed.slice(0, 5);
  return null;
}
function reminderTimesIssue(times) {
  const seen = /* @__PURE__ */ new Set();
  for (const time of times) {
    if (time.trim() === "") return "blank";
    const normalized = normalizeReminderTime(time);
    if (!normalized) return "invalid";
    if (seen.has(normalized)) return "duplicate";
    seen.add(normalized);
  }
  return null;
}
function habitRemindersBody(habit, times) {
  const name = habit.trim();
  if (!name || reminderTimesIssue(times)) return null;
  const normalized = times.map((time) => normalizeReminderTime(time) ?? "");
  return JSON.stringify({ habit: name, times: normalized });
}
var WEEKDAYS = [
  "sunday",
  "monday",
  "tuesday",
  "wednesday",
  "thursday",
  "friday",
  "saturday"
];
var UNIT_SINGULAR = {
  day: "day",
  week: "week",
  month: "month",
  year: "year"
};
var UNIT_PLURAL = {
  day: "days",
  week: "weeks",
  month: "months",
  year: "years"
};
var WEEKDAY_SHORT = {
  sunday: "Sun",
  monday: "Mon",
  tuesday: "Tue",
  wednesday: "Wed",
  thursday: "Thu",
  friday: "Fri",
  saturday: "Sat"
};
function habitRecurrenceUrl(baseUrl) {
  return `${baseOrigin(baseUrl)}/api/life/habits/recurrence`;
}
function isUnit(value) {
  return value === "day" || value === "week" || value === "month" || value === "year";
}
function isWeekday(value) {
  return WEEKDAYS.includes(value);
}
function recurrenceIssue(rule) {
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
function orderedWeekdays(days) {
  return WEEKDAYS.filter((day) => days.includes(day));
}
function recurrencePayload(rule) {
  const end = rule.end.type === "on" ? { type: "on", date: rule.end.date } : rule.end.type === "after" ? { type: "after", count: rule.end.count } : { type: "never" };
  const payload = {
    interval: rule.interval,
    unit: rule.unit,
    end
  };
  if (rule.unit === "week") payload.weekdays = orderedWeekdays(rule.weekdays);
  return payload;
}
function habitRecurrenceBody(habit, rule) {
  const name = habit.trim();
  if (!name || recurrenceIssue(rule)) return null;
  return JSON.stringify({ habit: name, recurrence: recurrencePayload(rule) });
}
function habitRecurrenceClearBody(habit) {
  const name = habit.trim();
  if (!name) return null;
  return JSON.stringify({ habit: name, recurrence: null });
}
function recurrenceLabel(rule) {
  if (!rule) return "\u2014";
  const every = rule.interval === 1 ? `Every ${UNIT_SINGULAR[rule.unit]}` : `Every ${rule.interval} ${UNIT_PLURAL[rule.unit]}`;
  const days = rule.unit === "week" ? `: ${orderedWeekdays(rule.weekdays).map((day) => WEEKDAY_SHORT[day]).join(", ")}` : "";
  const tail = rule.end.type === "on" ? `, until ${rule.end.date}` : rule.end.type === "after" ? `, ${rule.end.count} times` : "";
  return `${every}${days}${tail}`;
}
function habitTodayLabel(checkedInToday) {
  return checkedInToday ? "Checked in" : "Not today";
}
function asCount(value) {
  if (typeof value === "number" && Number.isFinite(value) && value >= 0) return Math.trunc(value);
  return 0;
}
function asDayList(value) {
  if (!Array.isArray(value)) return [];
  return value.filter((item) => typeof item === "string" && DAY_PATTERN.test(item));
}
function asWeekdays(value) {
  if (!Array.isArray(value)) return [];
  const found = [];
  for (const item of value) {
    if (typeof item !== "string") continue;
    const day = item.trim().toLowerCase();
    if (!isWeekday(day) || found.includes(day)) continue;
    found.push(day);
  }
  return orderedWeekdays(found);
}
function asEnd(value) {
  if (!value || typeof value !== "object") return null;
  const end = value;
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
function asRecurrence(value) {
  if (!value || typeof value !== "object") return null;
  const row = value;
  const interval = asCount(row.interval);
  const unit = asString(row.unit);
  if (interval < 1 || !isUnit(unit)) return null;
  const weekdays = unit === "week" ? asWeekdays(row.weekdays) : [];
  if (unit === "week" && weekdays.length === 0) return null;
  const end = asEnd(row.end);
  if (!end) return null;
  return { interval, unit, weekdays, end };
}
function habitRecurrenceFromApi(body) {
  if (!body || typeof body !== "object" || !("recurrence" in body)) return null;
  return asRecurrence(body.recurrence);
}
function asTimeList(value) {
  if (!Array.isArray(value)) return [];
  const times = [];
  for (const item of value) {
    if (typeof item !== "string") continue;
    const normalized = normalizeReminderTime(item);
    if (!normalized || times.includes(normalized)) continue;
    times.push(normalized);
  }
  return times;
}
function habitsFromApi(body) {
  if (!Array.isArray(body)) throw new Error("unexpected response");
  const rows = [];
  for (const item of body) {
    if (!item || typeof item !== "object") throw new Error("unexpected response");
    const row = item;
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
      recurrence: asRecurrence(row.recurrence)
    });
  }
  return rows;
}
function habitHistoryFromApi(body) {
  if (!body || typeof body !== "object") throw new Error("unexpected response");
  const row = body;
  const raw = row.completions;
  if (!Array.isArray(raw)) throw new Error("unexpected response");
  const completions = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const day = item;
    const date = asString(day.date);
    if (!DAY_PATTERN.test(date)) continue;
    completions.push({ date, recordedAt: asString(day.recorded_at) });
  }
  return { habit: asString(row.habit).trim(), completions };
}
function visibleTasks(tasks, status, text, sort) {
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

// main.ts
var VIEW_TYPE = "liberado-life-tasks";
var HABIT_VIEW_TYPE = "liberado-life-habits";
var LIST_TIMEOUT_MS = 15e3;
var DEFAULT_SETTINGS = {
  apiBaseUrl: DEFAULT_BASE_URL,
  apiToken: ""
};
var LiberadoLifeTasksPlugin = class extends import_obsidian.Plugin {
  constructor() {
    super(...arguments);
    this.settings = DEFAULT_SETTINGS;
  }
  async onload() {
    await this.loadSettings();
    this.registerView(VIEW_TYPE, (leaf) => new LifeTasksView(leaf, this));
    this.registerView(HABIT_VIEW_TYPE, (leaf) => new LifeHabitsView(leaf, this));
    this.addRibbonIcon("list", "Liberado life tasks", () => {
      void this.activateView();
    });
    this.addRibbonIcon("check-circle", "Liberado life habits", () => {
      void this.activateHabits();
    });
    this.addCommand({
      id: "open-liberado-life-tasks",
      name: "Open Liberado life tasks",
      callback: () => {
        void this.activateView();
      }
    });
    this.addCommand({
      id: "open-liberado-life-habits",
      name: "Open Liberado life habits",
      callback: () => {
        void this.activateHabits();
      }
    });
    this.addSettingTab(new LiberadoTasksSettingTab(this.app, this));
  }
  onunload() {
    this.app.workspace.detachLeavesOfType(VIEW_TYPE);
    this.app.workspace.detachLeavesOfType(HABIT_VIEW_TYPE);
  }
  async loadSettings() {
    const stored = await this.loadData();
    const apiToken = typeof stored?.apiToken === "string" ? stored.apiToken.trim() : "";
    const storedBase = typeof stored?.apiBaseUrl === "string" ? stored.apiBaseUrl.trim() : "";
    this.settings = {
      apiBaseUrl: storedBase || DEFAULT_BASE_URL,
      apiToken
    };
  }
  async saveSettings() {
    await this.saveData(this.settings);
  }
  /** This device's daemon origin, or null when the stored setting is not a valid http(s) URL. */
  daemonBaseUrl() {
    return apiBaseUrl(this.settings.apiBaseUrl);
  }
  async activateView() {
    const { workspace } = this.app;
    const existing = workspace.getLeavesOfType(VIEW_TYPE)[0];
    if (existing) {
      await workspace.revealLeaf(existing);
      if (existing.view instanceof LifeTasksView) {
        await existing.view.reload();
      }
      return;
    }
    const leaf = workspace.getRightLeaf(false) ?? workspace.getLeaf(true);
    await leaf.setViewState({ type: VIEW_TYPE, active: true });
    await workspace.revealLeaf(leaf);
  }
  async activateHabits() {
    const { workspace } = this.app;
    const existing = workspace.getLeavesOfType(HABIT_VIEW_TYPE)[0];
    if (existing) {
      await workspace.revealLeaf(existing);
      if (existing.view instanceof LifeHabitsView) {
        await existing.view.reload();
      }
      return;
    }
    const leaf = workspace.getRightLeaf(false) ?? workspace.getLeaf(true);
    await leaf.setViewState({ type: HABIT_VIEW_TYPE, active: true });
    await workspace.revealLeaf(leaf);
  }
};
var LifeTasksView = class extends import_obsidian.ItemView {
  constructor(leaf, plugin) {
    super(leaf);
    this.tasks = [];
    this.statusFilter = "all";
    this.textFilter = "";
    this.sortKey = "due";
    this.message = "";
    this.frameReady = false;
    this.tableBody = null;
    this.compactList = null;
    this.layoutBound = false;
    this.messageEl = null;
    this.countEl = null;
    this.statusSelect = null;
    this.loadGeneration = 0;
    this.busyTasks = /* @__PURE__ */ new Set();
    this.plugin = plugin;
  }
  getViewType() {
    return VIEW_TYPE;
  }
  getDisplayText() {
    return "Liberado life tasks";
  }
  getIcon() {
    return "list";
  }
  async onOpen() {
    this.renderFrame();
    await this.reload();
  }
  async onClose() {
    this.frameReady = false;
    this.statusSelect = null;
    this.contentEl.empty();
  }
  async reload() {
    const generation = ++this.loadGeneration;
    if (!this.frameReady) this.renderFrame();
    const base = this.plugin.daemonBaseUrl();
    if (!base) {
      this.tasks = [];
      this.message = "Set a valid daemon base URL in plugin settings, then open this view again.";
      this.syncStatusOptions();
      this.paintRows();
      return;
    }
    const token = this.plugin.settings.apiToken.trim();
    if (!token) {
      this.tasks = [];
      this.message = "Add an API token in plugin settings, then open this view again.";
      this.syncStatusOptions();
      this.paintRows();
      return;
    }
    this.message = "Loading tasks\u2026";
    this.paintRows();
    try {
      const loaded = await this.fetchAllTasks(base, token, generation);
      if (loaded === null) return;
      this.tasks = loaded.tasks;
      this.message = loaded.message;
      this.syncStatusOptions();
      this.paintRows();
    } catch (error) {
      if (generation !== this.loadGeneration) return;
      this.tasks = [];
      const status = error instanceof LifeRequestError ? error.status : httpStatus(error);
      this.message = error instanceof ListTimeoutError ? "The life API did not respond." : status === void 0 ? "The life API request failed." : `The life API returned HTTP ${status}.`;
      this.syncStatusOptions();
      this.paintRows();
    }
  }
  async fetchAllTasks(base, token, generation) {
    return collectTaskPages(async (offset) => {
      const response = await withTimeout(
        (0, import_obsidian.requestUrl)({
          url: tasksUrl(base, { status: "all", limit: TASK_PAGE_SIZE, offset }),
          method: "GET",
          throw: false,
          headers: { Authorization: `Bearer ${token}` }
        }),
        LIST_TIMEOUT_MS
      );
      if (generation !== this.loadGeneration) return null;
      if (response.status < 200 || response.status >= 300) {
        throw new LifeRequestError("http", response.status);
      }
      return taskPageFromApi(response.json);
    });
  }
  renderFrame() {
    const root = this.contentEl;
    root.empty();
    root.addClass("liberado-life-tasks");
    const filters = root.createDiv({ cls: "liberado-life-filters" });
    const statusLabel = filters.createEl("label");
    statusLabel.setText("Status");
    this.statusSelect = statusLabel.createEl("select");
    this.statusSelect.addEventListener("change", () => {
      this.statusFilter = this.statusSelect?.value ?? "all";
      this.paintRows();
    });
    const textLabel = filters.createEl("label");
    textLabel.setText("Text");
    const textInput = textLabel.createEl("input", { type: "search" });
    textInput.placeholder = "Filter text";
    textInput.addEventListener("input", () => {
      this.textFilter = textInput.value;
      this.paintRows();
    });
    const sortLabel = filters.createEl("label");
    sortLabel.setText("Sort");
    const sortSelect = sortLabel.createEl("select");
    const sortLabels = {
      due: "Due",
      scheduled: "Scheduled",
      text: "Text"
    };
    for (const key of ["due", "scheduled", "text"]) {
      const option = sortSelect.createEl("option");
      option.value = key;
      option.textContent = sortLabels[key];
    }
    sortSelect.value = this.sortKey;
    sortSelect.addEventListener("change", () => {
      const value = sortSelect.value;
      if (value === "due" || value === "scheduled" || value === "text") {
        this.sortKey = value;
        this.paintRows();
      }
    });
    this.messageEl = root.createDiv({ cls: "liberado-life-message" });
    this.countEl = root.createDiv({ cls: "liberado-life-count" });
    const table = root.createEl("table", { cls: "liberado-life-table" });
    const head = table.createEl("thead").createEl("tr");
    const checkHead = head.createEl("th", { cls: "col-check" });
    checkHead.setAttr("aria-label", "complete");
    for (const label of COLUMN_LABELS) {
      head.createEl("th", { text: label });
    }
    this.tableBody = table.createEl("tbody");
    this.compactList = root.createEl("ul", { cls: "liberado-life-compact" });
    addFloatingAddButton(root, "Add task", () => this.openCreateDialog());
    this.bindLayout();
    this.frameReady = true;
    this.syncStatusOptions();
    this.paintRows();
  }
  bindLayout() {
    if (this.layoutBound) return;
    this.layoutBound = true;
    const onResize = () => this.applyLayout();
    window.addEventListener("resize", onResize);
    this.register(() => window.removeEventListener("resize", onResize));
  }
  applyLayout() {
    const compact = useCompactLayout(window.innerWidth, import_obsidian.Platform.isMobile);
    this.contentEl.toggleClass("is-compact", compact);
  }
  syncStatusOptions() {
    const select = this.statusSelect;
    if (!select) return;
    const options = statusOptions(this.tasks);
    if (!options.includes(this.statusFilter)) this.statusFilter = "all";
    select.empty();
    for (const status of options) {
      const option = select.createEl("option");
      option.value = status;
      option.textContent = status === "all" ? "All" : status;
    }
    select.value = this.statusFilter;
  }
  paintRows() {
    if (this.messageEl) this.messageEl.setText(this.message);
    const rows = visibleTasks(this.tasks, this.statusFilter, this.textFilter, this.sortKey);
    if (this.countEl) {
      this.countEl.setText(this.tasks.length === 0 ? "" : `${rows.length} tasks`);
    }
    this.paintTable(rows);
    this.paintCompact(rows);
    this.applyLayout();
  }
  paintTable(rows) {
    const body = this.tableBody;
    if (!body) return;
    body.empty();
    for (const task of rows) {
      const tr = body.createEl("tr");
      const checkCell = tr.createEl("td", { cls: "col-check" });
      this.addTaskCheckbox(checkCell, task);
      const cells = cellsFor(task);
      cells.forEach((value, index) => {
        const td = tr.createEl("td");
        if (COLUMN_LABELS[index] === "text") {
          td.addClass("col-text");
          const open = td.createEl("button", { cls: "liberado-life-task-open", text: value });
          open.type = "button";
          open.addEventListener("click", () => {
            this.openTaskDialog(task);
          });
        } else {
          td.setText(value);
        }
      });
    }
  }
  paintCompact(rows) {
    const list = this.compactList;
    if (!list) return;
    list.empty();
    for (const task of rows) {
      const item = list.createEl("li", { cls: "liberado-life-compact-item" });
      this.addTaskCheckbox(item, task);
      const button = item.createEl("button", { cls: "liberado-life-compact-row" });
      button.type = "button";
      button.addClass(`is-${statusColorKey(task.status)}`);
      const mark = button.createSpan({ cls: "liberado-life-status-mark" });
      mark.setAttr("aria-hidden", "true");
      button.createSpan({ cls: "liberado-life-compact-text", text: task.text });
      button.addEventListener("click", () => {
        this.openTaskDialog(task);
      });
    }
  }
  openTaskDialog(task) {
    new TaskDetailModal(
      this.app,
      task,
      (id, write) => this.postTaskWrite(id, write),
      (id, edit) => this.patchTask(id, edit)
    ).open();
  }
  openCreateDialog() {
    new TaskCreateModal(this.app, (draft) => this.postCreate(draft)).open();
  }
  addTaskCheckbox(parent, task) {
    const state = taskCheckboxState(task);
    const box = parent.createEl("input", { type: "checkbox", cls: "liberado-life-task-check" });
    box.checked = state.checked;
    box.disabled = state.disabled || this.busyTasks.has(task.id);
    box.setAttr("aria-label", state.label);
    box.addEventListener("change", () => {
      if (task.status === "open" && box.checked) {
        void this.completeTask(task);
      } else if (task.status === "done" && !box.checked) {
        void this.reopenTask(task);
      } else {
        this.paintRows();
      }
    });
  }
  async completeTask(task) {
    if (this.busyTasks.has(task.id)) return;
    this.busyTasks.add(task.id);
    this.paintRows();
    try {
      const base = this.plugin.daemonBaseUrl();
      if (!base) throw new LifeRequestError("bad-base-url");
      const token = this.plugin.settings.apiToken.trim();
      if (!token) throw new LifeRequestError("missing-token");
      const url = completeTaskUrl(base, task.id);
      if (!url) throw new LifeRequestError("bad-id");
      const response = await withTimeout(
        (0, import_obsidian.requestUrl)({
          url,
          method: "POST",
          throw: false,
          contentType: "application/json",
          body: "{}",
          headers: { Authorization: `Bearer ${token}` }
        }),
        LIST_TIMEOUT_MS
      );
      if (response.status < 200 || response.status >= 300) {
        throw new LifeRequestError("http", response.status, errorDetail(response.json));
      }
      let completion;
      try {
        completion = completionFromApi(response.json, task.id);
      } catch {
        throw new LifeRequestError("bad-response");
      }
      this.tasks = applyTaskCompletion(this.tasks, completion);
      this.message = completion.recurring ? `Recurring task stays open; the daemon recorded a completion on ${completion.doneDate}.` : "";
    } catch (error) {
      this.message = dialogErrorText(error);
    } finally {
      this.busyTasks.delete(task.id);
      this.syncStatusOptions();
      this.paintRows();
    }
  }
  async reopenTask(task) {
    if (this.busyTasks.has(task.id)) return;
    this.busyTasks.add(task.id);
    this.paintRows();
    try {
      const base = this.plugin.daemonBaseUrl();
      if (!base) throw new LifeRequestError("bad-base-url");
      const token = this.plugin.settings.apiToken.trim();
      if (!token) throw new LifeRequestError("missing-token");
      const url = reopenTaskUrl(base, task.id);
      if (!url) throw new LifeRequestError("bad-id");
      const response = await withTimeout(
        (0, import_obsidian.requestUrl)({
          url,
          method: "POST",
          throw: false,
          contentType: "application/json",
          body: "{}",
          headers: { Authorization: `Bearer ${token}` }
        }),
        LIST_TIMEOUT_MS
      );
      if (response.status < 200 || response.status >= 300) {
        throw new LifeRequestError("http", response.status, errorDetail(response.json));
      }
      let reopened;
      try {
        reopened = reopenFromApi(response.json, task.id);
      } catch {
        throw new LifeRequestError("bad-response");
      }
      this.tasks = applyTaskReopen(this.tasks, reopened);
      this.message = "";
    } catch (error) {
      this.message = dialogErrorText(error);
    } finally {
      this.busyTasks.delete(task.id);
      this.syncStatusOptions();
      this.paintRows();
    }
  }
  async patchTask(id, edit) {
    const base = this.plugin.daemonBaseUrl();
    if (!base) throw new LifeRequestError("bad-base-url");
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const url = taskUpdateUrl(base, id);
    if (!url) throw new LifeRequestError("bad-id");
    const body = taskUpdateBody(edit);
    if (!body) throw new LifeRequestError("bad-edit");
    const response = await withTimeout(
      (0, import_obsidian.requestUrl)({
        url,
        method: "PATCH",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` }
      }),
      LIST_TIMEOUT_MS
    );
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status, errorDetail(response.json));
    }
    let saved;
    try {
      saved = updateTaskFromApi(response.json, id);
    } catch {
      throw new LifeRequestError("bad-response");
    }
    this.tasks = applyTaskUpdate(this.tasks, saved);
    this.message = "";
    this.syncStatusOptions();
    this.paintRows();
    return saved;
  }
  async postCreate(draft) {
    const base = this.plugin.daemonBaseUrl();
    if (!base) throw new LifeRequestError("bad-base-url");
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = taskCreateBody(draft);
    if (!body) throw new LifeRequestError("bad-edit");
    const response = await withTimeout(
      (0, import_obsidian.requestUrl)({
        url: taskCreateUrl(base),
        method: "POST",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` }
      }),
      LIST_TIMEOUT_MS
    );
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status, errorDetail(response.json));
    }
    let created;
    try {
      created = createTaskFromApi(response.json);
    } catch {
      throw new LifeRequestError("bad-response");
    }
    this.tasks = applyTaskCreate(this.tasks, created);
    this.message = "";
    this.syncStatusOptions();
    this.paintRows();
    await this.reload();
  }
  async postTaskWrite(id, write) {
    const base = this.plugin.daemonBaseUrl();
    if (!base) throw new LifeRequestError("bad-base-url");
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const url = taskWriteUrl(base, id, write);
    if (!url) throw new LifeRequestError("bad-id");
    const response = await (0, import_obsidian.requestUrl)({
      url,
      method: "POST",
      throw: false,
      contentType: "application/json",
      body: "{}",
      headers: { Authorization: `Bearer ${token}` }
    });
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status);
    }
    await this.reload();
  }
};
var LifeHabitsView = class extends import_obsidian.ItemView {
  constructor(leaf, plugin) {
    super(leaf);
    this.habits = [];
    this.message = "";
    this.frameReady = false;
    this.tableBody = null;
    this.compactList = null;
    this.layoutBound = false;
    this.messageEl = null;
    this.countEl = null;
    this.loadGeneration = 0;
    this.plugin = plugin;
  }
  getViewType() {
    return HABIT_VIEW_TYPE;
  }
  getDisplayText() {
    return "Liberado life habits";
  }
  getIcon() {
    return "check-circle";
  }
  async onOpen() {
    this.renderFrame();
    await this.reload();
  }
  async onClose() {
    this.frameReady = false;
    this.contentEl.empty();
  }
  async reload() {
    const generation = ++this.loadGeneration;
    if (!this.frameReady) this.renderFrame();
    const base = this.plugin.daemonBaseUrl();
    if (!base) {
      this.habits = [];
      this.message = "Set a valid daemon base URL in plugin settings, then open this view again.";
      this.paintRows();
      return;
    }
    const token = this.plugin.settings.apiToken.trim();
    if (!token) {
      this.habits = [];
      this.message = "Add an API token in plugin settings, then open this view again.";
      this.paintRows();
      return;
    }
    this.message = "Loading habits\u2026";
    this.paintRows();
    try {
      const response = await withTimeout(
        (0, import_obsidian.requestUrl)({
          url: habitsUrl(base),
          method: "GET",
          throw: false,
          headers: { Authorization: `Bearer ${token}` }
        }),
        LIST_TIMEOUT_MS
      );
      if (generation !== this.loadGeneration) return;
      if (response.status < 200 || response.status >= 300) {
        this.habits = [];
        this.message = `The life API returned HTTP ${response.status}.`;
        this.paintRows();
        return;
      }
      this.habits = habitsFromApi(response.json);
      this.message = this.habits.length === 0 ? "No habits yet." : "";
      this.paintRows();
    } catch (error) {
      if (generation !== this.loadGeneration) return;
      this.habits = [];
      this.message = lifeErrorText(error);
      this.paintRows();
    }
  }
  renderFrame() {
    const root = this.contentEl;
    root.empty();
    root.addClass("liberado-life-habits");
    this.messageEl = root.createDiv({ cls: "liberado-life-message" });
    this.countEl = root.createDiv({ cls: "liberado-life-count" });
    const table = root.createEl("table", { cls: "liberado-life-table" });
    const head = table.createEl("thead").createEl("tr");
    for (const label of ["habit", "today", "streak", "reminders", "repeat"]) {
      head.createEl("th", { text: label });
    }
    this.tableBody = table.createEl("tbody");
    this.compactList = root.createEl("ul", { cls: "liberado-life-compact" });
    addFloatingAddButton(root, "Add habit", () => this.openCreateDialog());
    this.bindLayout();
    this.frameReady = true;
    this.paintRows();
  }
  bindLayout() {
    if (this.layoutBound) return;
    this.layoutBound = true;
    const onResize = () => this.applyLayout();
    window.addEventListener("resize", onResize);
    this.register(() => window.removeEventListener("resize", onResize));
  }
  applyLayout() {
    const compact = useCompactLayout(window.innerWidth, import_obsidian.Platform.isMobile);
    this.contentEl.toggleClass("is-compact", compact);
  }
  paintRows() {
    if (this.messageEl) this.messageEl.setText(this.message);
    if (this.countEl) {
      this.countEl.setText(this.habits.length === 0 ? "" : `${this.habits.length} habits`);
    }
    this.paintTable(this.habits);
    this.paintCompact(this.habits);
    this.applyLayout();
  }
  openCreateDialog() {
    new HabitCreateModal(this.app, (draft) => this.createHabit(draft)).open();
  }
  async createHabit(draft) {
    if (habitCreateIssue(draft)) throw new LifeRequestError("bad-id");
    await this.postCheckin(draft.name);
    if (draft.times.length > 0) {
      await this.putReminders(draft.name, draft.times);
    }
    if (draft.recurrence) {
      await this.putRecurrence(draft.name, draft.recurrence);
    }
  }
  openHabit(habit) {
    new HabitDetailModal(this.app, habit, {
      history: (name) => this.loadHistory(name),
      checkin: (name) => this.postCheckin(name),
      archive: (name) => this.postArchive(name),
      reminders: (name, times) => this.putReminders(name, times),
      saveRecurrence: (name, rule) => this.putRecurrence(name, rule),
      clearRecurrence: (name) => this.clearRecurrence(name)
    }).open();
  }
  paintTable(rows) {
    const body = this.tableBody;
    if (!body) return;
    body.empty();
    for (const habit of rows) {
      const tr = body.createEl("tr", { cls: "liberado-life-habit-row" });
      tr.createEl("td", { text: habit.habit, cls: "col-text" });
      tr.createEl("td", { text: habitTodayLabel(habit.checkedInToday) });
      tr.createEl("td", { text: String(habit.currentStreak) });
      tr.createEl("td", { text: reminderLabel(habit.reminderTimes) });
      tr.createEl("td", { text: recurrenceLabel(habit.recurrence), cls: "liberado-life-habit-repeat-cell" });
      tr.addEventListener("click", () => this.openHabit(habit));
    }
  }
  paintCompact(rows) {
    const list = this.compactList;
    if (!list) return;
    list.empty();
    for (const habit of rows) {
      const item = list.createEl("li");
      const button = item.createEl("button", { cls: "liberado-life-compact-row" });
      button.type = "button";
      button.addClass(habit.checkedInToday ? "is-done" : "is-open");
      const mark = button.createSpan({ cls: "liberado-life-status-mark" });
      mark.setAttr("aria-hidden", "true");
      button.createSpan({ cls: "liberado-life-compact-text", text: habit.habit });
      button.createSpan({ cls: "liberado-life-habit-streak", text: String(habit.currentStreak) });
      button.addEventListener("click", () => this.openHabit(habit));
    }
  }
  async loadHistory(habit) {
    const base = this.plugin.daemonBaseUrl();
    if (!base) throw new LifeRequestError("bad-base-url");
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const url = habitHistoryUrl(base, habit);
    if (!url) throw new LifeRequestError("bad-id");
    const response = await withTimeout(
      (0, import_obsidian.requestUrl)({
        url,
        method: "GET",
        throw: false,
        headers: { Authorization: `Bearer ${token}` }
      }),
      LIST_TIMEOUT_MS
    );
    if (historyRouteMissing(response.status)) return "missing";
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status);
    }
    return habitHistoryFromApi(response.json);
  }
  async postCheckin(habit) {
    const base = this.plugin.daemonBaseUrl();
    if (!base) throw new LifeRequestError("bad-base-url");
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitCheckinBody(habit);
    if (!body) throw new LifeRequestError("bad-id");
    const response = await withTimeout(
      (0, import_obsidian.requestUrl)({
        url: habitCheckinUrl(base),
        method: "POST",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` }
      }),
      LIST_TIMEOUT_MS
    );
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status, errorDetail(response.json));
    }
    await this.reload();
  }
  async postArchive(habit) {
    const base = this.plugin.daemonBaseUrl();
    if (!base) throw new LifeRequestError("bad-base-url");
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitArchiveBody(habit);
    if (!body) throw new LifeRequestError("bad-id");
    const response = await withTimeout(
      (0, import_obsidian.requestUrl)({
        url: habitArchiveUrl(base),
        method: "POST",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` }
      }),
      LIST_TIMEOUT_MS
    );
    if (historyRouteMissing(response.status)) throw new LifeRequestError("missing-route", response.status);
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status, errorDetail(response.json));
    }
    this.habits = this.habits.filter((row) => row.habit !== habit.trim());
    this.message = this.habits.length === 0 ? "No habits yet." : "";
    this.paintRows();
  }
  async putReminders(habit, times) {
    const base = this.plugin.daemonBaseUrl();
    if (!base) throw new LifeRequestError("bad-base-url");
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitRemindersBody(habit, times);
    if (!body) throw new LifeRequestError("bad-id");
    const response = await withTimeout(
      (0, import_obsidian.requestUrl)({
        url: habitRemindersUrl(base),
        method: "PUT",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` }
      }),
      LIST_TIMEOUT_MS
    );
    if (historyRouteMissing(response.status)) throw new LifeRequestError("missing-route", response.status);
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status, errorDetail(response.json));
    }
    const saved = reminderTimesFromBody(response.json);
    const row = this.habits.find((item) => item.habit === habit.trim());
    if (row) row.reminderTimes = saved;
    this.paintRows();
    return saved;
  }
  async putRecurrence(habit, rule) {
    const base = this.plugin.daemonBaseUrl();
    if (!base) throw new LifeRequestError("bad-base-url");
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitRecurrenceBody(habit, rule);
    if (!body) throw new LifeRequestError("bad-id");
    const saved = await this.sendRecurrence(base, token, body);
    const row = this.habits.find((item) => item.habit === habit.trim());
    if (row) row.recurrence = saved ?? rule;
    this.paintRows();
    return row?.recurrence ?? saved ?? rule;
  }
  async clearRecurrence(habit) {
    const base = this.plugin.daemonBaseUrl();
    if (!base) throw new LifeRequestError("bad-base-url");
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitRecurrenceClearBody(habit);
    if (!body) throw new LifeRequestError("bad-id");
    await this.sendRecurrence(base, token, body);
    const row = this.habits.find((item) => item.habit === habit.trim());
    if (row) row.recurrence = null;
    this.paintRows();
  }
  async sendRecurrence(base, token, body) {
    const response = await withTimeout(
      (0, import_obsidian.requestUrl)({
        url: habitRecurrenceUrl(base),
        method: "PUT",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` }
      }),
      LIST_TIMEOUT_MS
    );
    if (historyRouteMissing(response.status)) throw new LifeRequestError("missing-route", response.status);
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status, errorDetail(response.json));
    }
    return habitRecurrenceFromApi(response.json);
  }
};
function addFloatingAddButton(root, label, onClick) {
  const button = root.createEl("button", { cls: "liberado-life-add-fab", text: "+" });
  button.type = "button";
  button.setAttr("aria-label", label);
  button.addEventListener("click", onClick);
}
var TaskCreateModal = class extends import_obsidian.Modal {
  constructor(app, onCreate) {
    super(app);
    this.textInput = null;
    this.dueInput = null;
    this.scheduledInput = null;
    this.prioritySelect = null;
    this.saveButton = null;
    this.cancelButton = null;
    this.errorEl = null;
    this.busy = false;
    this.onCreate = onCreate;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.addClass("liberado-life-detail");
    contentEl.createEl("h2", { text: "New task" });
    const form = contentEl.createEl("form", { cls: "liberado-life-detail-form" });
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      void this.save();
    });
    this.textInput = this.addField(form, "Name", "text");
    this.textInput.placeholder = "Name";
    this.dueInput = this.addField(form, "Due", "date");
    this.scheduledInput = this.addField(form, "Scheduled", "date");
    const priorityRow = form.createEl("label");
    priorityRow.createSpan({ text: "Priority" });
    this.prioritySelect = priorityRow.createEl("select");
    for (const priority of ["", ...TASK_PRIORITIES]) {
      const option = this.prioritySelect.createEl("option", {
        text: priority === "" ? "None" : priority
      });
      option.value = priority;
    }
    const actions = contentEl.createDiv({ cls: "liberado-life-detail-actions" });
    const buttons = actions.createDiv({ cls: "liberado-life-detail-buttons" });
    this.saveButton = buttons.createEl("button", { text: "Add", cls: "mod-cta" });
    this.saveButton.type = "button";
    this.saveButton.addEventListener("click", () => {
      void this.save();
    });
    this.cancelButton = buttons.createEl("button", { text: "Cancel" });
    this.cancelButton.type = "button";
    this.cancelButton.addEventListener("click", () => {
      if (this.busy) return;
      this.close();
    });
    this.errorEl = actions.createDiv({ cls: "liberado-life-detail-error" });
    this.textInput.focus();
  }
  onClose() {
    this.contentEl.empty();
    this.textInput = null;
    this.dueInput = null;
    this.scheduledInput = null;
    this.prioritySelect = null;
    this.saveButton = null;
    this.cancelButton = null;
    this.errorEl = null;
  }
  addField(parent, label, type) {
    const row = parent.createEl("label");
    row.createSpan({ text: label });
    return row.createEl("input", { type });
  }
  draft() {
    return {
      text: this.textInput?.value ?? "",
      due: this.dueInput?.value ?? "",
      scheduled: this.scheduledInput?.value ?? "",
      priority: this.prioritySelect?.value ?? ""
    };
  }
  async save() {
    if (this.busy) return;
    const draft = this.draft();
    const issue = taskCreateIssue(draft);
    if (issue === "text") {
      this.errorEl?.setText("Enter a task name.");
      return;
    }
    if (issue === "line") {
      this.errorEl?.setText("Enter a single-line task name.");
      return;
    }
    if (issue === "date") {
      this.errorEl?.setText("Enter dates as YYYY-MM-DD.");
      return;
    }
    if (issue === "priority") {
      this.errorEl?.setText("Choose a listed priority.");
      return;
    }
    this.busy = true;
    if (this.saveButton) {
      this.saveButton.disabled = true;
      this.saveButton.setText("Saving\u2026");
    }
    if (this.cancelButton) this.cancelButton.disabled = true;
    this.errorEl?.setText("");
    try {
      await this.onCreate(draft);
      this.close();
    } catch (error) {
      this.busy = false;
      if (this.saveButton) {
        this.saveButton.disabled = false;
        this.saveButton.setText("Add");
      }
      if (this.cancelButton) this.cancelButton.disabled = false;
      this.errorEl?.setText(dialogErrorText(error));
    }
  }
};
var HabitCreateModal = class extends import_obsidian.Modal {
  constructor(app, onCreate) {
    super(app);
    this.nameInput = null;
    this.draftTimes = [];
    this.timesEl = null;
    this.repeatOn = false;
    this.repeatBox = null;
    this.repeatFields = null;
    this.repeatInterval = "1";
    this.repeatUnit = "day";
    this.repeatDays = /* @__PURE__ */ new Set();
    this.repeatEnd = "never";
    this.repeatDate = "";
    this.repeatCount = "1";
    this.weekdayEl = null;
    this.endDateEl = null;
    this.endCountEl = null;
    this.intervalInput = null;
    this.unitSelect = null;
    this.endSelect = null;
    this.dateInput = null;
    this.countInput = null;
    this.saveButton = null;
    this.cancelButton = null;
    this.errorEl = null;
    this.busy = false;
    this.onCreate = onCreate;
  }
  onOpen() {
    const { contentEl } = this;
    contentEl.addClass("liberado-life-detail");
    contentEl.createEl("h2", { text: "New habit" });
    const form = contentEl.createEl("form", { cls: "liberado-life-detail-form" });
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      void this.save();
    });
    const row = form.createEl("label");
    row.createSpan({ text: "Name" });
    this.nameInput = row.createEl("input", { type: "text" });
    this.nameInput.placeholder = "Name";
    contentEl.createEl("h3", { text: "Reminders" });
    this.timesEl = contentEl.createDiv({ cls: "liberado-life-habit-times" });
    const timeActions = contentEl.createDiv({ cls: "liberado-life-detail-buttons" });
    const addTime = timeActions.createEl("button", { text: "Add time" });
    addTime.type = "button";
    addTime.addEventListener("click", () => this.addTime());
    this.paintTimes();
    contentEl.createEl("h3", { text: "Repeat" });
    const repeatToggle = contentEl.createEl("label", { cls: "liberado-life-habit-repeat-toggle" });
    this.repeatBox = repeatToggle.createEl("input");
    this.repeatBox.type = "checkbox";
    this.repeatBox.checked = this.repeatOn;
    this.repeatBox.addEventListener("change", () => {
      this.repeatOn = this.repeatBox?.checked === true;
      this.syncRepeatVisible();
    });
    repeatToggle.appendText("Repeat");
    this.repeatFields = contentEl.createDiv({ cls: "liberado-life-habit-repeat-fields" });
    this.paintRepeat(this.repeatFields);
    this.syncRepeatVisible();
    const actions = contentEl.createDiv({ cls: "liberado-life-detail-actions" });
    const buttons = actions.createDiv({ cls: "liberado-life-detail-buttons" });
    this.saveButton = buttons.createEl("button", { text: "Add", cls: "mod-cta" });
    this.saveButton.type = "button";
    this.saveButton.addEventListener("click", () => {
      void this.save();
    });
    this.cancelButton = buttons.createEl("button", { text: "Cancel" });
    this.cancelButton.type = "button";
    this.cancelButton.addEventListener("click", () => {
      if (this.busy) return;
      this.close();
    });
    this.errorEl = actions.createDiv({ cls: "liberado-life-detail-error" });
    this.nameInput.focus();
  }
  onClose() {
    this.contentEl.empty();
    this.nameInput = null;
    this.timesEl = null;
    this.repeatBox = null;
    this.repeatFields = null;
    this.weekdayEl = null;
    this.endDateEl = null;
    this.endCountEl = null;
    this.intervalInput = null;
    this.unitSelect = null;
    this.endSelect = null;
    this.dateInput = null;
    this.countInput = null;
    this.saveButton = null;
    this.cancelButton = null;
    this.errorEl = null;
  }
  paintTimes() {
    const host = this.timesEl;
    if (!host) return;
    host.empty();
    if (this.draftTimes.length === 0) {
      host.setText("No reminders.");
      return;
    }
    this.draftTimes.forEach((time, index) => {
      const row = host.createDiv({ cls: "liberado-life-habit-time" });
      const input = row.createEl("input");
      input.type = "time";
      input.step = "60";
      input.value = time;
      input.addEventListener("input", () => {
        this.draftTimes[index] = input.value;
      });
      const remove = row.createEl("button", { text: "Remove" });
      remove.type = "button";
      remove.addEventListener("click", () => {
        if (this.busy) return;
        this.draftTimes.splice(index, 1);
        this.paintTimes();
      });
    });
  }
  addTime() {
    if (this.busy) return;
    this.draftTimes.push("");
    this.paintTimes();
    const inputs = this.timesEl?.querySelectorAll("input");
    inputs?.item(inputs.length - 1)?.focus();
  }
  paintRepeat(host) {
    const every = host.createDiv({ cls: "liberado-life-habit-repeat" });
    every.createSpan({ text: "Every" });
    this.intervalInput = every.createEl("input");
    this.intervalInput.type = "number";
    this.intervalInput.min = "1";
    this.intervalInput.step = "1";
    this.intervalInput.value = this.repeatInterval;
    this.intervalInput.addEventListener("input", () => {
      this.repeatInterval = this.intervalInput?.value ?? "";
    });
    this.unitSelect = every.createEl("select");
    for (const unit of ["day", "week", "month", "year"]) {
      const option = this.unitSelect.createEl("option", { text: unit });
      option.value = unit;
    }
    this.unitSelect.value = this.repeatUnit;
    this.unitSelect.addEventListener("change", () => {
      const value = this.unitSelect?.value ?? "day";
      this.repeatUnit = value === "week" || value === "month" || value === "year" ? value : "day";
      this.syncRepeatExtras();
    });
    this.weekdayEl = host.createDiv({ cls: "liberado-life-habit-weekdays" });
    for (const day of WEEKDAYS) {
      const label = this.weekdayEl.createEl("label");
      const box = label.createEl("input");
      box.type = "checkbox";
      box.checked = this.repeatDays.has(day);
      box.addEventListener("change", () => {
        if (box.checked) this.repeatDays.add(day);
        else this.repeatDays.delete(day);
      });
      label.appendText(weekdayLabel(day));
    }
    const end = host.createDiv({ cls: "liberado-life-habit-repeat" });
    end.createSpan({ text: "End" });
    this.endSelect = end.createEl("select");
    for (const [value, text] of [
      ["never", "never"],
      ["on", "on a date"],
      ["after", "after a count"]
    ]) {
      const option = this.endSelect.createEl("option", { text });
      option.value = value;
    }
    this.endSelect.value = this.repeatEnd;
    this.endSelect.addEventListener("change", () => {
      const value = this.endSelect?.value;
      this.repeatEnd = value === "on" || value === "after" ? value : "never";
      this.syncRepeatExtras();
    });
    this.endDateEl = host.createDiv({ cls: "liberado-life-habit-end-date" });
    this.dateInput = this.endDateEl.createEl("input");
    this.dateInput.type = "date";
    this.dateInput.value = this.repeatDate;
    this.dateInput.addEventListener("input", () => {
      this.repeatDate = this.dateInput?.value ?? "";
    });
    this.endCountEl = host.createDiv({ cls: "liberado-life-habit-end-count" });
    this.endCountEl.createSpan({ text: "Times" });
    this.countInput = this.endCountEl.createEl("input");
    this.countInput.type = "number";
    this.countInput.min = "1";
    this.countInput.step = "1";
    this.countInput.value = this.repeatCount;
    this.countInput.addEventListener("input", () => {
      this.repeatCount = this.countInput?.value ?? "";
    });
    this.syncRepeatExtras();
  }
  syncRepeatVisible() {
    this.repeatFields?.toggleClass("is-hidden", !this.repeatOn);
  }
  syncRepeatExtras() {
    this.weekdayEl?.toggleClass("is-hidden", this.repeatUnit !== "week");
    this.endDateEl?.toggleClass("is-hidden", this.repeatEnd !== "on");
    this.endCountEl?.toggleClass("is-hidden", this.repeatEnd !== "after");
  }
  currentRule() {
    const interval = Number(this.repeatInterval);
    const count = Number(this.repeatCount);
    const end = this.repeatEnd === "on" ? { type: "on", date: this.repeatDate.trim() } : this.repeatEnd === "after" ? { type: "after", count: Number.isInteger(count) ? count : 0 } : { type: "never" };
    return {
      interval: Number.isInteger(interval) ? interval : 0,
      unit: this.repeatUnit,
      weekdays: WEEKDAYS.filter((day) => this.repeatDays.has(day)),
      end
    };
  }
  draft() {
    return {
      name: this.nameInput?.value ?? "",
      times: [...this.draftTimes],
      recurrence: this.repeatOn ? this.currentRule() : null
    };
  }
  async save() {
    if (this.busy) return;
    const draft = this.draft();
    const issue = habitCreateIssue(draft);
    if (issue === "name") {
      this.errorEl?.setText("Enter a habit name.");
      return;
    }
    if (issue === "duplicate") {
      this.errorEl?.setText("Use each time once.");
      return;
    }
    if (issue === "blank" || issue === "invalid") {
      this.errorEl?.setText("Enter each time as HH:MM.");
      return;
    }
    if (issue === "weekdays") {
      this.errorEl?.setText("Pick at least one day.");
      return;
    }
    if (issue === "date") {
      this.errorEl?.setText("Enter an end date.");
      return;
    }
    if (issue === "count") {
      this.errorEl?.setText("Enter how many times.");
      return;
    }
    if (issue) {
      this.errorEl?.setText("Enter a number of at least 1.");
      return;
    }
    this.busy = true;
    if (this.saveButton) {
      this.saveButton.disabled = true;
      this.saveButton.setText("Saving\u2026");
    }
    if (this.cancelButton) this.cancelButton.disabled = true;
    this.errorEl?.setText("");
    try {
      await this.onCreate(draft);
      this.close();
    } catch (error) {
      this.busy = false;
      if (this.saveButton) {
        this.saveButton.disabled = false;
        this.saveButton.setText("Add");
      }
      if (this.cancelButton) this.cancelButton.disabled = false;
      this.errorEl?.setText(habitErrorText(error));
    }
  }
};
var HabitDetailModal = class extends import_obsidian.Modal {
  constructor(app, habit, actions) {
    super(app);
    this.draftTimes = [];
    this.timesEl = null;
    this.reminderErrorEl = null;
    this.saveTimesButton = null;
    this.checkinButton = null;
    this.archiveButton = null;
    this.errorEl = null;
    this.historyEl = null;
    this.repeatInterval = "1";
    this.repeatUnit = "day";
    this.repeatDays = /* @__PURE__ */ new Set();
    this.repeatEnd = "never";
    this.repeatDate = "";
    this.repeatCount = "1";
    this.weekdayEl = null;
    this.endDateEl = null;
    this.endCountEl = null;
    this.repeatStatusEl = null;
    this.repeatErrorEl = null;
    this.saveRepeatButton = null;
    this.clearRepeatButton = null;
    this.intervalInput = null;
    this.unitSelect = null;
    this.endSelect = null;
    this.dateInput = null;
    this.countInput = null;
    this.busy = false;
    this.openGeneration = 0;
    this.habit = habit;
    this.history = actions.history;
    this.checkin = actions.checkin;
    this.archive = actions.archive;
    this.reminders = actions.reminders;
    this.saveRecurrence = actions.saveRecurrence;
    this.clearRecurrence = actions.clearRecurrence;
  }
  onOpen() {
    const generation = ++this.openGeneration;
    this.draftTimes = [...this.habit.reminderTimes];
    const { contentEl } = this;
    contentEl.addClass("liberado-life-detail");
    contentEl.createEl("h2", { text: this.habit.habit });
    const fields = contentEl.createEl("dl");
    const shown = [
      ["today", habitTodayLabel(this.habit.checkedInToday)],
      ["streak", String(this.habit.currentStreak)],
      ["longest streak", String(this.habit.longestStreak)],
      ["check-ins", String(this.habit.totalCheckins)]
    ];
    for (const [label, value] of shown) {
      fields.createEl("dt", { text: label });
      fields.createEl("dd", { text: value });
    }
    contentEl.createEl("h3", { text: "Reminders" });
    this.timesEl = contentEl.createDiv({ cls: "liberado-life-habit-times" });
    const timeActions = contentEl.createDiv({ cls: "liberado-life-detail-buttons" });
    const addTime = timeActions.createEl("button", { text: "Add time" });
    addTime.type = "button";
    addTime.addEventListener("click", () => this.addTime());
    this.saveTimesButton = timeActions.createEl("button", { text: "Save", cls: "mod-cta" });
    this.saveTimesButton.type = "button";
    this.saveTimesButton.addEventListener("click", () => {
      void this.saveTimes();
    });
    this.reminderErrorEl = contentEl.createDiv({ cls: "liberado-life-detail-error" });
    this.paintTimes();
    contentEl.createEl("h3", { text: "Repeat" });
    this.paintRepeat(contentEl);
    contentEl.createEl("h3", { text: "History" });
    this.historyEl = contentEl.createDiv({ cls: "liberado-life-message", text: "Loading history\u2026" });
    const actions = contentEl.createDiv({ cls: "liberado-life-detail-actions" });
    const buttons = actions.createDiv({ cls: "liberado-life-detail-buttons" });
    if (!this.habit.checkedInToday) {
      this.checkinButton = buttons.createEl("button", { text: "Check in", cls: "mod-cta" });
      this.checkinButton.type = "button";
      this.checkinButton.addEventListener("click", () => {
        void this.saveCheckin();
      });
    }
    this.archiveButton = buttons.createEl("button", { text: "Archive" });
    this.archiveButton.type = "button";
    this.archiveButton.addEventListener("click", () => {
      void this.saveArchive();
    });
    this.errorEl = actions.createDiv({ cls: "liberado-life-detail-error" });
    void this.fillHistory(generation);
  }
  onClose() {
    this.openGeneration += 1;
    this.contentEl.empty();
    this.timesEl = null;
    this.reminderErrorEl = null;
    this.saveTimesButton = null;
    this.checkinButton = null;
    this.archiveButton = null;
    this.errorEl = null;
    this.historyEl = null;
    this.weekdayEl = null;
    this.endDateEl = null;
    this.endCountEl = null;
    this.repeatStatusEl = null;
    this.repeatErrorEl = null;
    this.saveRepeatButton = null;
    this.clearRepeatButton = null;
    this.intervalInput = null;
    this.unitSelect = null;
    this.endSelect = null;
    this.dateInput = null;
    this.countInput = null;
  }
  paintTimes() {
    const host = this.timesEl;
    if (!host) return;
    host.empty();
    if (this.draftTimes.length === 0) {
      host.setText("No reminders.");
      return;
    }
    this.draftTimes.forEach((time, index) => {
      const row = host.createDiv({ cls: "liberado-life-habit-time" });
      const input = row.createEl("input");
      input.type = "time";
      input.step = "60";
      input.value = time;
      input.addEventListener("input", () => {
        this.draftTimes[index] = input.value;
      });
      const remove = row.createEl("button", { text: "Remove" });
      remove.type = "button";
      remove.addEventListener("click", () => {
        if (this.busy) return;
        this.draftTimes.splice(index, 1);
        this.paintTimes();
      });
    });
  }
  addTime() {
    if (this.busy) return;
    this.draftTimes.push("");
    this.paintTimes();
    const inputs = this.timesEl?.querySelectorAll("input");
    inputs?.item(inputs.length - 1)?.focus();
  }
  setBusy(saving, label) {
    this.busy = true;
    saving?.setText("Saving\u2026");
    if (this.checkinButton) this.checkinButton.disabled = true;
    if (this.archiveButton) this.archiveButton.disabled = true;
    if (this.saveTimesButton) this.saveTimesButton.disabled = true;
    if (this.saveRepeatButton) this.saveRepeatButton.disabled = true;
    if (this.clearRepeatButton) this.clearRepeatButton.disabled = true;
    this.errorEl?.setText("");
    this.reminderErrorEl?.setText("");
    this.repeatErrorEl?.setText("");
    if (saving) saving.dataset.idle = label;
  }
  clearBusy(saving) {
    this.busy = false;
    if (saving?.dataset.idle) saving.setText(saving.dataset.idle);
    if (this.checkinButton) this.checkinButton.disabled = false;
    if (this.archiveButton) this.archiveButton.disabled = false;
    if (this.saveTimesButton) this.saveTimesButton.disabled = false;
    if (this.saveRepeatButton) this.saveRepeatButton.disabled = false;
    if (this.clearRepeatButton) this.clearRepeatButton.disabled = false;
  }
  async fillHistory(generation) {
    try {
      const loaded = await this.history(this.habit.habit);
      if (generation !== this.openGeneration) return;
      this.paintHistory(loaded);
    } catch (error) {
      if (generation !== this.openGeneration) return;
      this.historyEl?.setText(habitErrorText(error));
    }
  }
  paintHistory(loaded) {
    const host = this.historyEl;
    if (!host) return;
    host.empty();
    if (loaded === "missing") {
      host.setText("History is not on the daemon yet.");
      return;
    }
    if (loaded.completions.length === 0) {
      host.setText("No check-ins in this history.");
      return;
    }
    const list = host.createEl("ul", { cls: "liberado-life-habit-history" });
    for (const day of loaded.completions) {
      list.createEl("li", { text: day.date });
    }
  }
  async saveCheckin() {
    if (this.busy || this.habit.checkedInToday) return;
    this.setBusy(this.checkinButton, "Check in");
    try {
      await this.checkin(this.habit.habit);
      this.close();
    } catch (error) {
      this.clearBusy(this.checkinButton);
      this.errorEl?.setText(habitErrorText(error));
    }
  }
  async saveArchive() {
    if (this.busy) return;
    this.setBusy(this.archiveButton, "Archive");
    try {
      await this.archive(this.habit.habit);
      this.close();
    } catch (error) {
      this.clearBusy(this.archiveButton);
      this.errorEl?.setText(habitErrorText(error));
    }
  }
  paintRepeat(host) {
    this.loadRepeat(this.habit.recurrence);
    this.repeatStatusEl = host.createDiv({ cls: "liberado-life-message" });
    this.paintRepeatStatus(this.habit.recurrence);
    const every = host.createDiv({ cls: "liberado-life-habit-repeat" });
    every.createSpan({ text: "Every" });
    this.intervalInput = every.createEl("input");
    this.intervalInput.type = "number";
    this.intervalInput.min = "1";
    this.intervalInput.step = "1";
    this.intervalInput.value = this.repeatInterval;
    this.intervalInput.addEventListener("input", () => {
      this.repeatInterval = this.intervalInput?.value ?? "";
    });
    this.unitSelect = every.createEl("select");
    for (const unit of ["day", "week", "month", "year"]) {
      const option = this.unitSelect.createEl("option", { text: unit });
      option.value = unit;
    }
    this.unitSelect.value = this.repeatUnit;
    this.unitSelect.addEventListener("change", () => {
      const value = this.unitSelect?.value ?? "day";
      this.repeatUnit = value === "week" || value === "month" || value === "year" ? value : "day";
      this.syncRepeatExtras();
    });
    this.weekdayEl = host.createDiv({ cls: "liberado-life-habit-weekdays" });
    for (const day of WEEKDAYS) {
      const label = this.weekdayEl.createEl("label");
      const box = label.createEl("input");
      box.type = "checkbox";
      box.checked = this.repeatDays.has(day);
      box.addEventListener("change", () => {
        if (box.checked) this.repeatDays.add(day);
        else this.repeatDays.delete(day);
      });
      label.appendText(weekdayLabel(day));
    }
    const end = host.createDiv({ cls: "liberado-life-habit-repeat" });
    end.createSpan({ text: "End" });
    this.endSelect = end.createEl("select");
    for (const [value, text] of [
      ["never", "never"],
      ["on", "on a date"],
      ["after", "after a count"]
    ]) {
      const option = this.endSelect.createEl("option", { text });
      option.value = value;
    }
    this.endSelect.value = this.repeatEnd;
    this.endSelect.addEventListener("change", () => {
      const value = this.endSelect?.value;
      this.repeatEnd = value === "on" || value === "after" ? value : "never";
      this.syncRepeatExtras();
    });
    this.endDateEl = host.createDiv({ cls: "liberado-life-habit-end-date" });
    this.dateInput = this.endDateEl.createEl("input");
    this.dateInput.type = "date";
    this.dateInput.value = this.repeatDate;
    this.dateInput.addEventListener("input", () => {
      this.repeatDate = this.dateInput?.value ?? "";
    });
    this.endCountEl = host.createDiv({ cls: "liberado-life-habit-end-count" });
    this.endCountEl.createSpan({ text: "Times" });
    this.countInput = this.endCountEl.createEl("input");
    this.countInput.type = "number";
    this.countInput.min = "1";
    this.countInput.step = "1";
    this.countInput.value = this.repeatCount;
    this.countInput.addEventListener("input", () => {
      this.repeatCount = this.countInput?.value ?? "";
    });
    const actions = host.createDiv({ cls: "liberado-life-detail-buttons" });
    this.saveRepeatButton = actions.createEl("button", { text: "Save", cls: "mod-cta" });
    this.saveRepeatButton.type = "button";
    this.saveRepeatButton.addEventListener("click", () => {
      void this.saveRepeat();
    });
    this.clearRepeatButton = actions.createEl("button", { text: "Clear" });
    this.clearRepeatButton.type = "button";
    this.clearRepeatButton.addEventListener("click", () => {
      void this.clearRepeat();
    });
    this.repeatErrorEl = host.createDiv({ cls: "liberado-life-detail-error" });
    this.syncRepeatExtras();
  }
  loadRepeat(rule) {
    this.repeatInterval = String(rule?.interval ?? 1);
    this.repeatUnit = rule?.unit ?? "day";
    this.repeatDays = new Set(rule?.weekdays ?? []);
    this.repeatEnd = rule?.end.type ?? "never";
    this.repeatDate = rule?.end.type === "on" ? rule.end.date : "";
    this.repeatCount = rule?.end.type === "after" ? String(rule.end.count) : "1";
  }
  paintRepeatStatus(rule) {
    this.repeatStatusEl?.setText(rule ? recurrenceLabel(rule) : "No repeat.");
  }
  syncRepeatExtras() {
    this.weekdayEl?.toggleClass("is-hidden", this.repeatUnit !== "week");
    this.endDateEl?.toggleClass("is-hidden", this.repeatEnd !== "on");
    this.endCountEl?.toggleClass("is-hidden", this.repeatEnd !== "after");
  }
  currentRule() {
    const interval = Number(this.repeatInterval);
    const count = Number(this.repeatCount);
    const end = this.repeatEnd === "on" ? { type: "on", date: this.repeatDate.trim() } : this.repeatEnd === "after" ? { type: "after", count: Number.isInteger(count) ? count : 0 } : { type: "never" };
    return {
      interval: Number.isInteger(interval) ? interval : 0,
      unit: this.repeatUnit,
      weekdays: WEEKDAYS.filter((day) => this.repeatDays.has(day)),
      end
    };
  }
  applyRepeat(rule) {
    this.loadRepeat(rule);
    if (this.intervalInput) this.intervalInput.value = this.repeatInterval;
    if (this.unitSelect) this.unitSelect.value = this.repeatUnit;
    if (this.endSelect) this.endSelect.value = this.repeatEnd;
    if (this.dateInput) this.dateInput.value = this.repeatDate;
    if (this.countInput) this.countInput.value = this.repeatCount;
    const boxes = this.weekdayEl?.querySelectorAll("input");
    WEEKDAYS.forEach((day, index) => {
      const box = boxes?.item(index);
      if (box) box.checked = this.repeatDays.has(day);
    });
    this.syncRepeatExtras();
    this.paintRepeatStatus(rule);
  }
  async saveRepeat() {
    if (this.busy) return;
    const rule = this.currentRule();
    const issue = recurrenceIssue(rule);
    if (issue === "weekdays") {
      this.repeatErrorEl?.setText("Pick at least one day.");
      return;
    }
    if (issue === "date") {
      this.repeatErrorEl?.setText("Enter an end date.");
      return;
    }
    if (issue === "count") {
      this.repeatErrorEl?.setText("Enter how many times.");
      return;
    }
    if (issue) {
      this.repeatErrorEl?.setText("Enter a number of at least 1.");
      return;
    }
    this.setBusy(this.saveRepeatButton, "Save");
    try {
      const saved = await this.saveRecurrence(this.habit.habit, rule);
      this.applyRepeat(saved ?? rule);
      this.clearBusy(this.saveRepeatButton);
    } catch (error) {
      this.clearBusy(this.saveRepeatButton);
      this.repeatErrorEl?.setText(habitErrorText(error));
    }
  }
  async clearRepeat() {
    if (this.busy) return;
    this.setBusy(this.clearRepeatButton, "Clear");
    try {
      await this.clearRecurrence(this.habit.habit);
      this.applyRepeat(null);
      this.clearBusy(this.clearRepeatButton);
    } catch (error) {
      this.clearBusy(this.clearRepeatButton);
      this.repeatErrorEl?.setText(habitErrorText(error));
    }
  }
  async saveTimes() {
    if (this.busy) return;
    const issue = reminderTimesIssue(this.draftTimes);
    if (issue === "duplicate") {
      this.reminderErrorEl?.setText("Use each time once.");
      return;
    }
    if (issue) {
      this.reminderErrorEl?.setText("Enter each time as HH:MM.");
      return;
    }
    this.setBusy(this.saveTimesButton, "Save");
    try {
      const saved = await this.reminders(this.habit.habit, this.draftTimes);
      this.draftTimes = [...saved];
      this.clearBusy(this.saveTimesButton);
      this.paintTimes();
    } catch (error) {
      this.clearBusy(this.saveTimesButton);
      this.reminderErrorEl?.setText(habitErrorText(error));
    }
  }
};
var TaskDetailModal = class extends import_obsidian.Modal {
  constructor(app, task, onWrite, onUpdate) {
    super(app);
    this.action = null;
    this.idleLabel = "";
    this.doneButton = null;
    this.archiveButton = null;
    this.editButton = null;
    this.saveButton = null;
    this.cancelButton = null;
    this.textInput = null;
    this.dueInput = null;
    this.scheduledInput = null;
    this.prioritySelect = null;
    this.errorEl = null;
    this.savedMessage = "";
    this.busy = false;
    this.task = task;
    this.onWrite = onWrite;
    this.onUpdate = onUpdate;
  }
  onOpen() {
    this.contentEl.addClass("liberado-life-detail");
    this.renderDetail();
  }
  onClose() {
    this.contentEl.empty();
    this.clearControls();
  }
  clearControls() {
    this.doneButton = null;
    this.archiveButton = null;
    this.editButton = null;
    this.saveButton = null;
    this.cancelButton = null;
    this.textInput = null;
    this.dueInput = null;
    this.scheduledInput = null;
    this.prioritySelect = null;
    this.errorEl = null;
  }
  renderDetail() {
    const { contentEl } = this;
    contentEl.empty();
    this.clearControls();
    this.busy = false;
    contentEl.createEl("h2", { text: this.task.text || "Task" });
    if (this.savedMessage) {
      contentEl.createDiv({ cls: "liberado-life-detail-status", text: this.savedMessage });
    }
    const fields = contentEl.createEl("dl");
    for (const field of detailFields(this.task)) {
      fields.createEl("dt", { text: field.label });
      const shown = field.value === "" ? "\u2014" : field.value;
      fields.createEl("dd", { text: shown });
    }
    const action = dialogAction(this.task.status);
    this.action = action;
    this.idleLabel = action ? dialogActionLabel(action) : "";
    const actions = contentEl.createDiv({ cls: "liberado-life-detail-actions" });
    const buttons = actions.createDiv({ cls: "liberado-life-detail-buttons" });
    this.editButton = buttons.createEl("button", { text: "Edit" });
    this.editButton.type = "button";
    this.editButton.addEventListener("click", () => {
      if (this.busy) return;
      this.renderEdit();
    });
    if (action) {
      this.doneButton = buttons.createEl("button", { text: this.idleLabel, cls: "mod-cta" });
      this.doneButton.type = "button";
      this.doneButton.addEventListener("click", () => {
        void this.saveWrite(action);
      });
      if (showArchive(this.task.status)) {
        this.archiveButton = buttons.createEl("button", { text: "Archive" });
        this.archiveButton.type = "button";
        this.archiveButton.addEventListener("click", () => {
          void this.saveWrite("archive");
        });
      }
    }
    this.errorEl = actions.createDiv({ cls: "liberado-life-detail-error" });
  }
  renderEdit() {
    const { contentEl } = this;
    contentEl.empty();
    this.clearControls();
    this.savedMessage = "";
    contentEl.createEl("h2", { text: "Edit task" });
    const form = contentEl.createDiv({ cls: "liberado-life-detail-form" });
    this.textInput = this.addField(form, "Text", "text");
    this.textInput.value = this.task.text;
    this.dueInput = this.addField(form, "Due", "date");
    this.dueInput.value = this.task.due;
    this.scheduledInput = this.addField(form, "Scheduled", "date");
    this.scheduledInput.value = this.task.scheduled;
    const priorityRow = form.createEl("label");
    priorityRow.createSpan({ text: "Priority" });
    this.prioritySelect = priorityRow.createEl("select");
    const priorityOptions = ["", ...TASK_PRIORITIES];
    for (const priority of priorityOptions) {
      const option = this.prioritySelect.createEl("option", {
        text: priority === "" ? "None" : priority
      });
      option.value = priority;
    }
    const current = this.task.priority.trim().toLowerCase();
    this.prioritySelect.value = TASK_PRIORITIES.includes(current) ? current : "";
    const actions = contentEl.createDiv({ cls: "liberado-life-detail-actions" });
    const buttons = actions.createDiv({ cls: "liberado-life-detail-buttons" });
    this.saveButton = buttons.createEl("button", { text: "Save", cls: "mod-cta" });
    this.saveButton.type = "button";
    this.saveButton.addEventListener("click", () => {
      void this.saveEdit();
    });
    this.cancelButton = buttons.createEl("button", { text: "Cancel" });
    this.cancelButton.type = "button";
    this.cancelButton.addEventListener("click", () => {
      if (this.busy) return;
      this.renderDetail();
    });
    this.errorEl = actions.createDiv({ cls: "liberado-life-detail-error" });
  }
  addField(parent, label, type) {
    const row = parent.createEl("label");
    row.createSpan({ text: label });
    return row.createEl("input", { type });
  }
  async saveEdit() {
    if (this.busy) return;
    const edit = {
      text: this.textInput?.value ?? "",
      due: this.dueInput?.value ?? "",
      scheduled: this.scheduledInput?.value ?? "",
      priority: this.prioritySelect?.value ?? ""
    };
    const issue = taskEditIssue(edit);
    if (issue === "text") {
      this.errorEl?.setText("Enter a task description.");
      return;
    }
    if (issue === "date") {
      this.errorEl?.setText("Enter dates as YYYY-MM-DD.");
      return;
    }
    if (issue === "priority") {
      this.errorEl?.setText("Choose a listed priority.");
      return;
    }
    this.busy = true;
    if (this.saveButton) {
      this.saveButton.disabled = true;
      this.saveButton.setText("Saving\u2026");
    }
    if (this.cancelButton) this.cancelButton.disabled = true;
    this.errorEl?.setText("");
    try {
      const saved = await this.onUpdate(this.task.id, edit);
      this.task = saved;
      this.busy = false;
      this.savedMessage = "Saved.";
      this.renderDetail();
    } catch (error) {
      this.busy = false;
      if (this.saveButton) {
        this.saveButton.disabled = false;
        this.saveButton.setText("Save");
      }
      if (this.cancelButton) this.cancelButton.disabled = false;
      this.errorEl?.setText(dialogErrorText(error));
    }
  }
  async saveWrite(write) {
    if (this.busy || !this.action) return;
    this.busy = true;
    const clicked = write === "archive" ? this.archiveButton : this.doneButton;
    clicked?.setText("Saving\u2026");
    if (this.doneButton) this.doneButton.disabled = true;
    if (this.archiveButton) this.archiveButton.disabled = true;
    if (this.editButton) this.editButton.disabled = true;
    this.errorEl?.setText("");
    try {
      await this.onWrite(this.task.id, write);
      this.close();
    } catch (error) {
      this.busy = false;
      this.doneButton?.setText(this.idleLabel);
      this.archiveButton?.setText("Archive");
      if (this.doneButton) this.doneButton.disabled = false;
      if (this.archiveButton) this.archiveButton.disabled = false;
      if (this.editButton) this.editButton.disabled = false;
      this.errorEl?.setText(dialogErrorText(error));
    }
  }
};
var LifeRequestError = class extends Error {
  constructor(kind, status, detail) {
    super(kind);
    this.kind = kind;
    this.status = status;
    this.detail = detail;
  }
};
function errorDetail(body) {
  if (!body || typeof body !== "object" || !("error" in body)) return void 0;
  const error = body.error;
  if (typeof error !== "string") return void 0;
  const trimmed = error.trim();
  return trimmed === "" ? void 0 : trimmed;
}
function weekdayLabel(day) {
  return day.charAt(0).toUpperCase() + day.slice(1);
}
function reminderLabel(times) {
  return times.length === 0 ? "\u2014" : times.join(", ");
}
function reminderTimesFromBody(body) {
  if (!body || typeof body !== "object" || !("times" in body)) return [];
  const times = body.times;
  if (!Array.isArray(times)) return [];
  const saved = [];
  for (const time of times) {
    if (typeof time !== "string") continue;
    const trimmed = time.trim();
    if (/^([01]\d|2[0-3]):[0-5]\d$/.test(trimmed) && !saved.includes(trimmed)) saved.push(trimmed);
  }
  return saved;
}
function habitErrorText(error) {
  if (error instanceof LifeRequestError && error.kind === "missing-route") {
    return "The daemon does not have this yet.";
  }
  if (error instanceof LifeRequestError && error.kind === "bad-id") {
    return "Enter a habit name.";
  }
  if (error instanceof LifeRequestError && error.kind === "http" && error.detail) {
    return error.status === void 0 ? error.detail : `The life API returned HTTP ${error.status}. ${error.detail}`;
  }
  return dialogErrorText(error);
}
function lifeErrorText(error) {
  if (error instanceof ListTimeoutError) return "The life API did not respond.";
  return dialogErrorText(error);
}
function dialogErrorText(error) {
  if (error instanceof LifeRequestError) {
    if (error.kind === "missing-token") {
      return "Add an API token in plugin settings, then open this view again.";
    }
    if (error.kind === "bad-id") return "This task has no usable id.";
    if (error.kind === "bad-edit") {
      return "Enter a task description, valid dates, and a priority.";
    }
    if (error.kind === "bad-base-url") {
      return "Set a valid daemon base URL in plugin settings.";
    }
    if (error.kind === "bad-response") {
      return "The life API returned an unexpected response.";
    }
    if (error.kind === "http" && error.detail) {
      return error.status === void 0 ? error.detail : `The life API returned HTTP ${error.status}. ${error.detail}`;
    }
  }
  const status = error instanceof LifeRequestError ? error.status : httpStatus(error);
  return status === void 0 ? "The life API request failed." : `The life API returned HTTP ${status}.`;
}
var LiberadoTasksSettingTab = class extends import_obsidian.PluginSettingTab {
  constructor(app, plugin) {
    super(app, plugin);
    this.plugin = plugin;
  }
  display() {
    const { containerEl } = this;
    containerEl.empty();
    containerEl.createEl("h2", { text: "Liberado life tasks" });
    new import_obsidian.Setting(containerEl).setName("Daemon base URL").setDesc(
      `Address of the Liberado daemon. The default is ${DEFAULT_BASE_URL}. Stored in this vault's plugin data, so a synced vault can share it across devices.`
    ).addText((text) => {
      text.setPlaceholder(DEFAULT_BASE_URL).setValue(this.plugin.settings.apiBaseUrl).onChange(async (value) => {
        this.plugin.settings.apiBaseUrl = value.trim() || DEFAULT_BASE_URL;
        await this.plugin.saveSettings();
      });
    });
    new import_obsidian.Setting(containerEl).setName("API token").setDesc("Paste the bearer token. Tasks and habits both use it.").addText((text) => {
      text.inputEl.type = "password";
      text.setPlaceholder("Paste token").setValue(this.plugin.settings.apiToken).onChange(async (value) => {
        this.plugin.settings.apiToken = value.trim();
        await this.plugin.saveSettings();
      });
    });
  }
};
var ListTimeoutError = class extends Error {
  constructor() {
    super("timeout");
  }
};
function withTimeout(work, ms) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new ListTimeoutError()), ms);
    work.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error);
      }
    );
  });
}
function httpStatus(error) {
  if (!error || typeof error !== "object" || !("status" in error)) return void 0;
  const status = error.status;
  return typeof status === "number" ? status : void 0;
}
