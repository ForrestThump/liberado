import {
  COLUMN_LABELS,
  DEFAULT_BASE_URL,
  TASK_PAGE_SIZE,
  apiBaseUrl,
  applyTaskCompletion,
  applyTaskCreate,
  applyTaskReopen,
  applyTaskUpdate,
  cellsFor,
  completeTaskUrl,
  completionFromApi,
  createTaskFromApi,
  detailFields,
  dialogAction,
  dialogActionLabel,
  normalizeBaseUrl,
  showArchive,
  reopenFromApi,
  reopenTaskUrl,
  statusColorKey,
  taskCheckboxState,
  taskCreateBody,
  taskCreateIssue,
  taskCreateUrl,
  taskEditIssue,
  taskPageFromApi,
  taskUpdateBody,
  taskUpdateUrl,
  tasksUrl,
  updateTaskFromApi,
  habitArchiveBody,
  habitArchiveUrl,
  habitCheckinBody,
  habitCheckinUrl,
  habitCreateIssue,
  habitRecurrenceBody,
  habitRecurrenceClearBody,
  habitRecurrenceFromApi,
  habitRecurrenceUrl,
  recurrenceIssue,
  recurrenceLabel,
  habitRemindersBody,
  habitRemindersUrl,
  normalizeReminderTime,
  reminderTimesIssue,
  habitHistoryFromApi,
  habitHistoryUrl,
  habitTodayLabel,
  habitsFromApi,
  habitsUrl,
  historyRouteMissing,
  statusOptions,
  tasksFromApi,
  useCompactLayout,
  visibleTasks,
} from "./view-model.ts";

const fixtures = [
  {
    id: "a",
    has_stable_id: true,
    text: "alpha",
    status: "open",
    note_path: "notes/a.md",
    due_date: "2026-12-02",
    scheduled_date: "2026-12-05",
    priority: "high",
    recurring: false,
  },
  {
    id: "b",
    has_stable_id: true,
    text: "bravo",
    status: "done",
    note_path: "notes/b.md",
    scheduled_date: "2026-12-01",
    recurring: false,
  },
  {
    id: "c",
    has_stable_id: false,
    text: "alpha two",
    status: "open",
    note_path: "notes/c.md",
    due_date: "2026-11-01",
    recurring: true,
  },
];

function check(name: string, ok: boolean): void {
  if (!ok) {
    console.error(`FAIL ${name}`);
    process.exitCode = 1;
  }
}

const tasks = tasksFromApi(fixtures);
check("count", tasks.length === 3);
check("headers", COLUMN_LABELS.join(",") === "id,text,status,due,scheduled");
check(
  "cells",
  tasks.every((task) => cellsFor(task).length === COLUMN_LABELS.length),
);
check(
  "status-filter",
  visibleTasks(tasks, "open", "", "due")
    .map((task) => task.id)
    .join(",") === "c,a",
);
check(
  "text-filter",
  visibleTasks(tasks, "all", "alpha", "text")
    .map((task) => task.id)
    .join(",") === "a,c",
);
check("both-filters", visibleTasks(tasks, "done", "alpha", "text").length === 0);
check(
  "sort-due",
  visibleTasks(tasks, "all", "", "due")
    .map((task) => task.id)
    .join(",") === "c,a,b",
);
check(
  "sort-scheduled",
  visibleTasks(tasks, "all", "", "scheduled")
    .map((task) => task.id)
    .join(",") === "b,a,c",
);
check(
  "sort-text",
  visibleTasks(tasks, "all", "", "text")
    .map((task) => task.id)
    .join(",") === "a,c,b",
);
check("statuses", statusOptions(tasks).join(",") === "all,done,open");
check("empty-due-last", visibleTasks(tasks, "all", "", "due")[2]?.id === "b");
check("compact-narrow", useCompactLayout(599, false) === true);
check("compact-boundary", useCompactLayout(600, false) === false);
check("compact-wide", useCompactLayout(1024, false) === false);
check("compact-mobile", useCompactLayout(1024, true) === true);
check("status-color-open", statusColorKey("open") === "open");
check("status-color-done", statusColorKey("done") === "done");
check("status-color-other", statusColorKey("later") === "other");
const detail = detailFields(tasks[0]);
check(
  "detail-labels",
  detail.map((field) => field.label).join(",") === "id,status,due,scheduled,done,priority",
);
check("detail-count", detail.length === 6);
check("detail-due", detail[2]?.value === "2026-12-02");
check("detail-scheduled", detail[3]?.value === "2026-12-05");
check("detail-done", detail[4]?.value === "");
check("detail-priority", detail[5]?.value === "high");
check("detail-empty-date", detailFields(tasks[2])[3]?.value === "");
const origin = DEFAULT_BASE_URL;
check("default-base-url", origin === "http://127.0.0.1:4201");
check("api-base-url-blank", apiBaseUrl("  ") === DEFAULT_BASE_URL);
check("api-base-url-loopback", apiBaseUrl("http://127.0.0.1:4201/") === DEFAULT_BASE_URL);
check("api-base-url-remote", apiBaseUrl(" https://life.example.test:8443/ ") === "https://life.example.test:8443");
check("api-base-url-path", apiBaseUrl("https://life.example.test/prefix") === null);
check("api-base-url-scheme", apiBaseUrl("ftp://127.0.0.1:4201") === null);
check("api-base-url-userinfo", apiBaseUrl("http://user:pass@127.0.0.1:4201") === null);
check("api-base-url-garbage", normalizeBaseUrl("not a url") === null);
check("task-page-size", TASK_PAGE_SIZE === 500);
check(
  "tasks-url-default",
  tasksUrl(origin) ===
    `${origin}/api/life/tasks?status=open&limit=500&offset=0`,
);
check(
  "tasks-url-page",
  tasksUrl(origin, { status: "all", limit: 500, offset: 500 }) ===
    `${origin}/api/life/tasks?status=all&limit=500&offset=500`,
);
check(
  "tasks-url-clamp",
  tasksUrl(`${origin}/`, { status: "done", limit: 900, offset: -4 }) ===
    `${origin}/api/life/tasks?status=done&limit=500&offset=0`,
);
check(
  "complete-url",
  completeTaskUrl(origin, "lib-1") === `${origin}/api/life/tasks/lib-1/complete`,
);
check("complete-url-trim", completeTaskUrl(origin, " a ") === `${origin}/api/life/tasks/a/complete`);
check("complete-url-slash", completeTaskUrl(origin, "a/b") === null);
check("complete-url-empty", completeTaskUrl(origin, "  ") === null);
check("reopen-url", reopenTaskUrl(origin, "lib-1") === `${origin}/api/life/tasks/lib-1/reopen`);
check("reopen-slash", reopenTaskUrl(origin, "a/b") === null);
check("reopen-empty", reopenTaskUrl(origin, "  ") === null);
check("dialog-open", dialogAction("open") === "complete");
check("dialog-done", dialogAction("done") === "reopen");
check("dialog-other", dialogAction("later") === null);
check("label-open", dialogActionLabel("complete") === "Done");
check("label-done", dialogActionLabel("reopen") === "Mark as not done");
check("label-archive", dialogActionLabel("archive") === "Archive");
check("archive-open", showArchive("open") === true);
check("archive-done", showArchive("done") === true);
check("archive-other", showArchive("later") === false);
check(
  "archive-url",
  completeTaskUrl(origin, "lib-1")?.replace(/complete$/, "archive") ===
    `${origin}/api/life/tasks/lib-1/archive`,
);
const hidden = tasksFromApi([
  { id: "d", text: "x", status: "archived" },
  { id: "e", text: "y", status: "open", done_date: "2026-12-03" },
]);
check("hide-archived", hidden.map((task) => task.id).join(",") === "e");
check("done-date-parse", hidden[0]?.done === "2026-12-03");
const page = taskPageFromApi([
  { id: "a", text: "one", status: "open" },
  { id: "b", text: "two", status: "archived" },
]);
check("page-received", page.received === 2);
check("page-tasks", page.tasks.map((task) => task.id).join(",") === "a");
const completion = completionFromApi({
  id: "a",
  note_path: "Tasks/Inbox.md",
  already_completed: false,
  recurring: false,
  done_date: "2026-12-15",
});
check("completion-id", completion.id === "a");
check("completion-date", completion.doneDate === "2026-12-15");
check("completion-flags", !completion.alreadyCompleted && !completion.recurring);
const completed = applyTaskCompletion(
  [
    { id: "a", text: "one", status: "open", due: "", scheduled: "", done: "", priority: "" },
    { id: "b", text: "two", status: "open", due: "", scheduled: "", done: "", priority: "" },
  ],
  completion,
);
check("completion-applied", completed[0]?.status === "done" && completed[0]?.done === "2026-12-15");
check("completion-other-untouched", completed[1]?.status === "open");
const recurring = applyTaskCompletion(tasks, {
  id: "a",
  notePath: "",
  alreadyCompleted: false,
  recurring: true,
  doneDate: "2026-12-15",
});
check("completion-recurring-stays-open", recurring[0]?.status === "open" && recurring[0]?.done === "");
check("checkbox-open", taskCheckboxState(tasks[0]).checked === false && taskCheckboxState(tasks[0]).disabled === false);
check(
  "checkbox-done",
  taskCheckboxState(tasks[1]).checked === true &&
    taskCheckboxState(tasks[1]).disabled === false &&
    taskCheckboxState(tasks[1]).label === "Mark task not done: bravo",
);
check(
  "checkbox-other",
  taskCheckboxState({ ...tasks[0], status: "later" }).disabled === true,
);
const reopened = reopenFromApi({
  id: "b",
  note_path: "notes/b.md",
  already_open: false,
});
check("reopen-id", reopened.id === "b" && reopened.alreadyOpen === false);
const reopenedTasks = applyTaskReopen(tasks, reopened);
check(
  "reopen-applied",
  reopenedTasks[1]?.status === "open" && reopenedTasks[1]?.done === "",
);
check("reopen-source-unchanged", tasks[1]?.status === "done");
check("reopen-other-untouched", reopenedTasks[0]?.status === "open");
check("update-url", taskUpdateUrl(origin, "lib-1") === `${origin}/api/life/tasks/lib-1`);
check("update-url-trim", taskUpdateUrl(`${origin}/`, " a ") === `${origin}/api/life/tasks/a`);
check("update-url-slash", taskUpdateUrl(origin, "a/b") === null);
check("update-url-empty", taskUpdateUrl(origin, "  ") === null);
check(
  "update-body",
  taskUpdateBody({ text: "Pay water", due: "2026-12-09", scheduled: "", priority: "high" }) ===
    '{"text":"Pay water","due_date":"2026-12-09","scheduled_date":null,"priority":"high"}',
);
check(
  "update-body-clear",
  taskUpdateBody({ text: "Pay water", due: "", scheduled: "", priority: "normal" }) ===
    '{"text":"Pay water","due_date":null,"scheduled_date":null,"priority":null}',
);
check(
  "update-body-empty-text",
  taskUpdateBody({ text: "  ", due: "", scheduled: "", priority: "" }) === null,
);
check(
  "update-issue-text",
  taskEditIssue({ text: " ", due: "", scheduled: "", priority: "" }) === "text",
);
check(
  "update-body-bad-date",
  taskUpdateBody({ text: "x", due: "soon", scheduled: "", priority: "" }) === null,
);
check(
  "update-issue-priority",
  taskEditIssue({ text: "x", due: "", scheduled: "", priority: "urgent" }) === "priority",
);
const edited = updateTaskFromApi(
  {
    task: {
      id: "a",
      text: "alpha",
      status: "open",
      due_date: "2026-12-09",
      priority: "high",
    },
  },
  "a",
);
check("update-parse", edited.due === "2026-12-09" && edited.priority === "high");
let editMismatch = false;
try {
  updateTaskFromApi({ task: { id: "b", text: "x", status: "open" } }, "a");
} catch {
  editMismatch = true;
}
check("update-parse-mismatch", editMismatch);
const editedTasks = applyTaskUpdate(tasks, edited);
check("update-applied", editedTasks[0]?.due === "2026-12-09" && editedTasks[0]?.priority === "high");
check("update-source-unchanged", tasks[0]?.due === "2026-12-02");
const habits = habitsFromApi([
  {
    habit: "bravo",
    current_streak: 2,
    longest_streak: 4,
    checked_in_today: false,
    total_checkins: 9,
    recent_dates: ["2026-12-07", "soon"],
  },
  { habit: "  ", current_streak: 1, checked_in_today: true, total_checkins: 1, recent_dates: [] },
  {
    habit: "alpha",
    current_streak: 1.8,
    longest_streak: 1,
    checked_in_today: true,
    total_checkins: 1,
    recent_dates: ["2026-12-08"],
    reminder_times: ["07:00", "7:00", "22:00", "22:00"],
  },
]);
check("habit-count", habits.length === 2);
check("habit-order", habits.map((habit) => habit.habit).join(",") === "bravo,alpha");
check("habit-today", habits[1]?.checkedInToday === true);
check("habit-streak", habits[1]?.currentStreak === 1);
check("habit-dates", habits[1]?.recentDates.join(",") === "2026-12-08");
check("habit-reminders", habits[1]?.reminderTimes.join(",") === "07:00,22:00");
check("habit-reminders-empty", habits[0]?.reminderTimes.length === 0);
check("archive-url", habitArchiveUrl(origin) === `${origin}/api/life/habits/archive`);
check("archive-body", habitArchiveBody("alpha") === '{"habit":"alpha"}');
check("archive-body-empty", habitArchiveBody("  ") === null);
check("reminders-url", habitRemindersUrl(origin) === `${origin}/api/life/habits/reminders`);
check("time-ok", normalizeReminderTime("07:00") === "07:00");
check("time-seconds", normalizeReminderTime("22:00:00") === "22:00");
check("time-short", normalizeReminderTime("7:00") === null);
check("reminders-clear", habitRemindersBody("alpha", []) === '{"habit":"alpha","times":[]}');
check(
  "reminders-body",
  habitRemindersBody("alpha", ["07:00", "22:00:00"]) === '{"habit":"alpha","times":["07:00","22:00"]}',
);
check("reminders-blank", habitRemindersBody("alpha", [""]) === null);
check("reminders-invalid", habitRemindersBody("alpha", ["24:00"]) === null);
check("reminders-duplicate", reminderTimesIssue(["07:00", "07:00"]) === "duplicate");
check("habit-label-yes", habitTodayLabel(true) === "Checked in");
check("habit-label-no", habitTodayLabel(false) === "Not today");
check("habits-url", habitsUrl(origin) === `${origin}/api/life/habits`);
check(
  "history-url",
  habitHistoryUrl(origin, "a b") === `${origin}/api/life/habits/history?habit=a%20b`,
);
check("history-url-empty", habitHistoryUrl(origin, "  ") === null);
check("checkin-url", habitCheckinUrl(origin) === `${origin}/api/life/habits/checkin`);
check("checkin-body", habitCheckinBody("alpha") === '{"habit":"alpha"}');
check("checkin-body-empty", habitCheckinBody("  ") === null);
check("habit-create-name", habitCreateIssue({ name: "  ", times: [], recurrence: null }) === "name");
check("habit-create-ok", habitCreateIssue({ name: "Walk", times: [], recurrence: null }) === null);
check(
  "habit-create-time",
  habitCreateIssue({ name: "Walk", times: ["7:00"], recurrence: null }) === "invalid",
);
const trimmed = JSON.parse(habitCheckinBody("  alpha  ") ?? "{}") as { habit?: string; date?: string };
check("checkin-trim", trimmed.habit === "alpha" && trimmed.date === undefined);
check("history-missing-404", historyRouteMissing(404) === true);
check("history-missing-405", historyRouteMissing(405) === true);
check("history-missing-401", historyRouteMissing(401) === false);
const history = habitHistoryFromApi({
  habit: "alpha",
  completions: [
    { date: "2026-12-01", note: "leave this out", recorded_at: "2026-12-01T12:00:00Z" },
    { date: "soon" },
  ],
});
check("history-dates", history.completions.map((day) => day.date).join(",") === "2026-12-01");
check("history-recorded", history.completions[0]?.recordedAt === "2026-12-01T12:00:00Z");
check("history-no-note", !("note" in (history.completions[0] ?? {})));
check("repeat-url", habitRecurrenceUrl(origin) === `${origin}/api/life/habits/recurrence`);
const weekRule = {
  interval: 2,
  unit: "week" as const,
  weekdays: ["friday", "monday"] as const,
  end: { type: "on" as const, date: "2026-12-31" },
};
const weekSaved = JSON.parse(habitRecurrenceBody("alpha", { ...weekRule, weekdays: [...weekRule.weekdays] }) ?? "{}") as {
  habit?: string;
  recurrence?: { interval?: number; unit?: string; weekdays?: string[]; end?: { type?: string; date?: string }; times?: string[] };
};
check("repeat-week-habit", weekSaved.habit === "alpha");
check("repeat-week-interval", weekSaved.recurrence?.interval === 2 && weekSaved.recurrence.unit === "week");
check("repeat-week-days", weekSaved.recurrence?.weekdays?.join(",") === "monday,friday");
check("repeat-week-end", weekSaved.recurrence?.end?.type === "on" && weekSaved.recurrence.end.date === "2026-12-31");
check("repeat-week-no-times", weekSaved.recurrence?.times === undefined);
const daySaved = JSON.parse(
  habitRecurrenceBody("alpha", {
    interval: 1,
    unit: "day",
    weekdays: ["monday"],
    end: { type: "never" },
  }) ?? "{}",
) as { recurrence?: { unit?: string; weekdays?: string[]; end?: { type?: string; date?: string; count?: number } } };
check("repeat-day-unit", daySaved.recurrence?.unit === "day");
check("repeat-day-no-weekdays", daySaved.recurrence?.weekdays === undefined);
check(
  "repeat-never",
  daySaved.recurrence?.end?.type === "never" &&
    daySaved.recurrence.end.date === undefined &&
    daySaved.recurrence.end.count === undefined,
);
const afterSaved = JSON.parse(
  habitRecurrenceBody("alpha", {
    interval: 3,
    unit: "month",
    weekdays: [],
    end: { type: "after", count: 4 },
  }) ?? "{}",
) as { recurrence?: { unit?: string; end?: { type?: string; count?: number; date?: string } } };
check("repeat-after", afterSaved.recurrence?.unit === "month" && afterSaved.recurrence.end?.type === "after");
check("repeat-after-count", afterSaved.recurrence?.end?.count === 4 && afterSaved.recurrence.end.date === undefined);
check("repeat-interval", habitRecurrenceBody("alpha", { interval: 0, unit: "day", weekdays: [], end: { type: "never" } }) === null);
check(
  "repeat-empty-days",
  habitRecurrenceBody("alpha", { interval: 1, unit: "week", weekdays: [], end: { type: "never" } }) === null,
);
check(
  "repeat-bad-date",
  habitRecurrenceBody("alpha", { interval: 1, unit: "year", weekdays: [], end: { type: "on", date: "soon" } }) === null,
);
check(
  "repeat-bad-count",
  recurrenceIssue({ interval: 1, unit: "day", weekdays: [], end: { type: "after", count: 0 } }) === "count",
);
check("repeat-clear", habitRecurrenceClearBody("alpha") === '{"habit":"alpha","recurrence":null}');
check("repeat-clear-blank", habitRecurrenceClearBody("  ") === null);
const parsed = habitsFromApi([
  {
    habit: "alpha",
    current_streak: 1,
    checked_in_today: false,
    total_checkins: 1,
    recurrence: {
      interval: 1,
      unit: "week",
      weekdays: ["FRIDAY", "sunday", "friday"],
      end: { type: "after", count: 4 },
    },
  },
]);
check("repeat-parse-days", parsed[0]?.recurrence?.weekdays.join(",") === "sunday,friday");
check(
  "repeat-parse-end",
  parsed[0]?.recurrence?.end.type === "after" && parsed[0].recurrence.end.count === 4,
);
check("repeat-none", habitsFromApi([{ habit: "alpha", recurrence: null }])[0]?.recurrence === null);
check(
  "repeat-from-api",
  habitRecurrenceFromApi({ recurrence: { interval: 1, unit: "day", end: { type: "never" } } })?.unit === "day",
);
check("repeat-from-null", habitRecurrenceFromApi({ recurrence: null }) === null);
check("repeat-label-day", recurrenceLabel({ interval: 1, unit: "day", weekdays: [], end: { type: "never" } }) === "Every day");
check("repeat-label-none", recurrenceLabel(null) === "—");
check("create-url", taskCreateUrl(origin) === `${origin}/api/life/tasks`);
check(
  "create-body",
  taskCreateBody({ text: "  Pay water  ", due: "", scheduled: "", priority: "" }) ===
    '{"text":"Pay water"}',
);
check(
  "create-body-fields",
  taskCreateBody({
    text: "Pay water",
    due: "2026-12-09",
    scheduled: "2026-12-03",
    priority: "high",
  }) ===
    '{"text":"Pay water","due_date":"2026-12-09","scheduled_date":"2026-12-03","priority":"high"}',
);
check(
  "create-body-empty",
  taskCreateBody({ text: "  ", due: "", scheduled: "", priority: "" }) === null,
);
check(
  "create-issue-text",
  taskCreateIssue({ text: " ", due: "", scheduled: "", priority: "" }) === "text",
);
check(
  "create-issue-line",
  taskCreateIssue({ text: "one\ntwo", due: "", scheduled: "", priority: "" }) === "line",
);
check(
  "create-issue-date",
  taskCreateIssue({ text: "Pay water", due: "soon", scheduled: "", priority: "" }) === "date",
);
const created = createTaskFromApi({
  created: true,
  task: { id: "lib-new", text: "Pay water", status: "open" },
});
check("create-parse", created.id === "lib-new" && created.status === "open");
const createdTasks = applyTaskCreate(tasks, created);
check("create-applied", createdTasks.map((task) => task.id).join(",") === "a,b,c,lib-new");
check("create-source-unchanged", tasks.length === 3);

if (!process.exitCode) {
  console.log("render-check ok");
}
