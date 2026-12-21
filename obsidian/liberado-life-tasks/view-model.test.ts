import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import {
  COLUMN_LABELS,
  DEFAULT_BASE_URL,
  MAX_TASK_PAGES,
  TASK_PAGE_SIZE,
  TASK_LIST_REPEATED_MESSAGE,
  TASK_LIST_TOO_LONG_MESSAGE,
  TASK_PRIORITIES,
  apiBaseUrl,
  applyTaskCompletion,
  applyTaskCreate,
  applyTaskReopen,
  applyTaskUpdate,
  cellsFor,
  collectTaskPages,
  completeTaskUrl,
  completionFromApi,
  createTaskFromApi,
  detailFields,
  normalizeBaseUrl,
  reopenFromApi,
  reopenTaskUrl,
  habitCreateIssue,
  taskCheckboxState,
  taskCreateBody,
  taskCreateIssue,
  taskCreateUrl,
  type TaskCreate,
  taskEditIssue,
  taskPageFromApi,
  taskUpdateBody,
  taskUpdateUrl,
  taskWriteUrl,
  tasksFromApi,
  tasksUrl,
  updateTaskFromApi,
  visibleTasks,
  type TaskPage,
  type TaskRow,
} from "./view-model.ts";

function task(overrides: Partial<TaskRow> = {}): TaskRow {
  return {
    id: "lib-a",
    text: "Pay water",
    status: "open",
    due: "2026-12-01",
    scheduled: "",
    done: "",
    priority: "",
    ...overrides,
  };
}

test("base URL defaults to loopback and accepts a per-device origin", () => {
  assert.equal(DEFAULT_BASE_URL, "http://127.0.0.1:4201");
  assert.equal(apiBaseUrl(""), DEFAULT_BASE_URL);
  assert.equal(apiBaseUrl("   "), DEFAULT_BASE_URL);
  assert.equal(apiBaseUrl("http://127.0.0.1:4201"), DEFAULT_BASE_URL);
  assert.equal(apiBaseUrl(" http://127.0.0.1:4201/ "), DEFAULT_BASE_URL);
  assert.equal(
    apiBaseUrl(" https://life.example.test:8443/ "),
    "https://life.example.test:8443",
  );
  assert.equal(apiBaseUrl("HTTP://LOCALHOST:4201"), "http://localhost:4201");
  assert.equal(apiBaseUrl("http://[::1]:4201"), "http://[::1]:4201");
});

test("invalid base URLs are rejected rather than silently routed to loopback", () => {
  assert.equal(apiBaseUrl("not a url"), null);
  assert.equal(apiBaseUrl("ftp://127.0.0.1:4201"), null);
  assert.equal(apiBaseUrl("https://life.example.test/prefix"), null);
  assert.equal(apiBaseUrl("https://life.example.test/?x=1"), null);
  assert.equal(apiBaseUrl("https://life.example.test/#frag"), null);
  assert.equal(apiBaseUrl("http://user:pass@127.0.0.1:4201"), null);
  assert.equal(normalizeBaseUrl(""), null);
  assert.equal(normalizeBaseUrl("   "), null);
});

test("task list URLs page with limit and offset", () => {
  const base = DEFAULT_BASE_URL;
  assert.equal(TASK_PAGE_SIZE, 500);
  assert.equal(
    tasksUrl(base),
    `${base}/api/life/tasks?status=open&limit=500&offset=0`,
  );
  assert.equal(
    tasksUrl(`${base}/`, { status: "all", limit: 500, offset: 500 }),
    `${base}/api/life/tasks?status=all&limit=500&offset=500`,
  );
  assert.equal(
    tasksUrl(base, { status: "done", limit: 900, offset: -4 }),
    `${base}/api/life/tasks?status=done&limit=500&offset=0`,
  );
  assert.equal(
    tasksUrl(base, { status: "open", limit: 0, offset: 2.9 }),
    `${base}/api/life/tasks?status=open&limit=1&offset=2`,
  );
});

test("task write URLs accept only safe ids", () => {
  const base = `${DEFAULT_BASE_URL}/`;
  assert.equal(
    completeTaskUrl(base, " lib-1 "),
    `${DEFAULT_BASE_URL}/api/life/tasks/lib-1/complete`,
  );
  assert.equal(
    taskWriteUrl(DEFAULT_BASE_URL, "lib-1", "archive"),
    `${DEFAULT_BASE_URL}/api/life/tasks/lib-1/archive`,
  );
  assert.equal(completeTaskUrl(base, "a/b"), null);
  assert.equal(completeTaskUrl(base, "  "), null);
  assert.equal(taskWriteUrl(base, "a b", "reopen"), null);
});

test("task pages keep the server row count and parse done dates", () => {
  const page = taskPageFromApi([
    { id: "a", text: "one", status: "open", due_date: "2026-12-02", priority: "high" },
    { id: "b", text: "two", status: "done", done_date: "2026-12-03" },
    { id: "c", text: "three", status: "archived" },
  ]);
  assert.equal(page.received, 3);
  assert.deepEqual(
    page.tasks.map((row) => row.id),
    ["a", "b"],
  );
  assert.equal(page.tasks[0]?.priority, "high");
  assert.equal(page.tasks[1]?.done, "2026-12-03");
  assert.deepEqual(cellsFor(page.tasks[0]!), [
    "a",
    "one",
    "open",
    "2026-12-02",
    "",
  ]);
  assert.equal(COLUMN_LABELS.length, 5);
  assert.throws(() => taskPageFromApi({ tasks: [] }));
  assert.throws(() => tasksFromApi([null]));
});

test("completion responses are validated before the view shows success", () => {
  const completion = completionFromApi({
    id: "lib-a",
    note_path: "Tasks/Inbox.md",
    already_completed: false,
    recurring: false,
    done_date: "2026-12-15",
  });
  assert.deepEqual(completion, {
    id: "lib-a",
    notePath: "Tasks/Inbox.md",
    alreadyCompleted: false,
    recurring: false,
    doneDate: "2026-12-15",
  });
  assert.equal(
    completionFromApi({
      id: "lib-a",
      already_completed: true,
      recurring: true,
      done_date: "2026-12-15",
    }).alreadyCompleted,
    true,
  );
  assert.equal(
    completionFromApi({ id: "lib-a", done_date: "2026-12-15" }, "lib-a").id,
    "lib-a",
  );
  assert.throws(() =>
    completionFromApi({ id: "lib-b", done_date: "2026-12-15" }, "lib-a"),
  );
  assert.throws(() => completionFromApi(null));
  assert.throws(() => completionFromApi({ id: "lib-a" }));
  assert.throws(() => completionFromApi({ id: "", done_date: "2026-12-15" }));
  assert.throws(() => completionFromApi({ id: "lib-a", done_date: "  " }));
});

test("task paging stops at a short page, a repeated page, or the page cap", async () => {
  const page = (start: number, count: number, received = count): TaskPage => ({
    tasks: Array.from({ length: count }, (_, index) =>
      task({ id: `lib-${start + index}`, text: `Task ${start + index}` }),
    ),
    received,
  });

  const offsets: number[] = [];
  const loaded = await collectTaskPages(async (offset) => {
    offsets.push(offset);
    if (offset === 0) return page(0, 500);
    return page(500, 3);
  });
  assert.deepEqual(offsets, [0, 500]);
  assert.equal(loaded?.tasks.length, 503);
  assert.equal(loaded?.message, "");

  const repeated = await collectTaskPages(async (offset) =>
    offset === 0 ? page(0, 500) : page(0, 500),
  );
  assert.equal(repeated?.tasks.length, 500);
  assert.equal(repeated?.message, TASK_LIST_REPEATED_MESSAGE);

  const cappedOffsets: number[] = [];
  const capped = await collectTaskPages(async (offset) => {
    cappedOffsets.push(offset);
    return page(offset, 500);
  });
  assert.equal(cappedOffsets.length, MAX_TASK_PAGES);
  assert.equal(capped?.tasks.length, MAX_TASK_PAGES * 500);
  assert.equal(capped?.message, TASK_LIST_TOO_LONG_MESSAGE);

  let calls = 0;
  const stopped = await collectTaskPages(async () => {
    calls += 1;
    return null;
  });
  assert.equal(stopped, null);
  assert.equal(calls, 1);
});

test("completion updates the row from the daemon date and keeps recurring rows open", () => {
  const tasks = [
    task({ id: "a" }),
    task({ id: "b", text: "Call dentist", status: "open" }),
  ];
  const completion = completionFromApi({
    id: "a",
    already_completed: false,
    recurring: false,
    done_date: "2026-12-15",
  });
  const updated = applyTaskCompletion(tasks, completion);
  assert.equal(updated[0]?.status, "done");
  assert.equal(updated[0]?.done, "2026-12-15");
  assert.equal(updated[1]?.status, "open");
  assert.equal(tasks[0]?.status, "open");
  assert.equal(tasks[0]?.done, "");

  const recurring = completionFromApi({
    id: "a",
    already_completed: false,
    recurring: true,
    done_date: "2026-12-15",
  });
  const afterRecurring = applyTaskCompletion(tasks, recurring);
  assert.equal(afterRecurring[0]?.status, "open");
  assert.equal(afterRecurring[0]?.done, "");

  const unknown = completionFromApi({
    id: "missing",
    already_completed: false,
    recurring: false,
    done_date: "2026-12-15",
  });
  assert.equal(applyTaskCompletion(tasks, unknown), tasks);
});

test("reopen responses are validated before the view changes a done row", () => {
  const reopened = reopenFromApi({
    id: "lib-a",
    note_path: "Tasks/Inbox.md",
    already_open: false,
  });
  assert.deepEqual(reopened, {
    id: "lib-a",
    notePath: "Tasks/Inbox.md",
    alreadyOpen: false,
  });
  assert.equal(reopenFromApi({ id: "lib-a", already_open: true }).alreadyOpen, true);
  assert.equal(reopenFromApi({ id: "lib-a", already_open: false }, "lib-a").id, "lib-a");
  assert.throws(() => reopenFromApi({ id: "lib-b", already_open: false }, "lib-a"));
  assert.throws(() => reopenFromApi(null));
  assert.throws(() => reopenFromApi({ id: "" }));
  assert.throws(() => reopenFromApi({ already_open: true }));
});

test("reopen clears the done state from the daemon response", () => {
  const tasks = [
    task({ id: "a", status: "done", done: "2026-12-15" }),
    task({ id: "b", text: "Call dentist", status: "open" }),
  ];
  const reopened = reopenFromApi({ id: "a", already_open: false });
  const updated = applyTaskReopen(tasks, reopened);
  assert.equal(updated[0]?.status, "open");
  assert.equal(updated[0]?.done, "");
  assert.equal(updated[1]?.status, "open");
  assert.equal(tasks[0]?.status, "done");
  const unknown = reopenFromApi({ id: "missing" });
  assert.equal(applyTaskReopen(tasks, unknown), tasks);
  assert.equal(reopenTaskUrl(DEFAULT_BASE_URL, "lib-a")?.endsWith("/lib-a/reopen"), true);
});

test("open rows complete when checked and done rows reopen when unchecked", () => {
  assert.deepEqual(taskCheckboxState(task()), {
    checked: false,
    disabled: false,
    label: "Complete task: Pay water",
  });
  assert.deepEqual(taskCheckboxState(task({ status: "done", done: "2026-12-15" })), {
    checked: true,
    disabled: false,
    label: "Mark task not done: Pay water",
  });
  const other = taskCheckboxState(task({ status: "later" }));
  assert.equal(other.checked, false);
  assert.equal(other.disabled, true);
});

test("detail fields include the stored completion date and priority", () => {
  assert.deepEqual(
    detailFields(task({ status: "done", done: "2026-12-15", priority: "high" })).map(
      (field) => field.label,
    ),
    ["id", "status", "due", "scheduled", "done", "priority"],
  );
  assert.equal(detailFields(task({ done: "2026-12-15" }))[4]?.value, "2026-12-15");
  assert.equal(detailFields(task({ priority: "high" }))[5]?.value, "high");
});

test("task edit URLs accept only safe ids", () => {
  const base = `${DEFAULT_BASE_URL}/`;
  assert.equal(
    taskUpdateUrl(base, " lib-a "),
    `${DEFAULT_BASE_URL}/api/life/tasks/lib-a`,
  );
  assert.equal(taskUpdateUrl(base, "a/b"), null);
  assert.equal(taskUpdateUrl(base, "  "), null);
});

test("task edit bodies validate fields and clear blanks with null", () => {
  assert.deepEqual([...TASK_PRIORITIES], ["highest", "high", "medium", "low", "lowest"]);
  assert.equal(
    taskUpdateBody({
      text: "  Pay the water bill  ",
      due: " 2026-12-09 ",
      scheduled: "2026-12-03",
      priority: "HIGH",
    }),
    JSON.stringify({
      text: "Pay the water bill",
      due_date: "2026-12-09",
      scheduled_date: "2026-12-03",
      priority: "high",
    }),
  );
  assert.equal(
    taskUpdateBody({ text: "Only text", due: "", scheduled: "  ", priority: "normal" }),
    JSON.stringify({
      text: "Only text",
      due_date: null,
      scheduled_date: null,
      priority: null,
    }),
  );
  const text = { text: " ", due: "", scheduled: "", priority: "" };
  assert.equal(taskEditIssue(text), "text");
  assert.equal(taskUpdateBody(text), null);
  const date = { text: "Task", due: "12/09/2026", scheduled: "", priority: "" };
  assert.equal(taskEditIssue(date), "date");
  assert.equal(taskUpdateBody(date), null);
  const priority = { text: "Task", due: "", scheduled: "", priority: "urgent" };
  assert.equal(taskEditIssue(priority), "priority");
  assert.equal(taskUpdateBody(priority), null);
  assert.equal(taskEditIssue({ text: "Task", due: "", scheduled: "", priority: "normal" }), null);
});

test("edit responses are validated and replace the matching row", () => {
  const saved = updateTaskFromApi(
    {
      task: {
        id: "lib-a",
        text: "Pay the water bill",
        status: "open",
        due_date: "2026-12-09",
        priority: "high",
      },
    },
    "lib-a",
  );
  assert.equal(saved.text, "Pay the water bill");
  assert.equal(saved.due, "2026-12-09");
  assert.equal(saved.scheduled, "");
  assert.equal(saved.priority, "high");

  const tasks = [
    task({ id: "lib-a", text: "alpha", due: "2026-12-01" }),
    task({ id: "lib-b", text: "bravo" }),
  ];
  const updated = applyTaskUpdate(tasks, saved);
  assert.equal(updated[0]?.text, "Pay the water bill");
  assert.equal(updated[0]?.due, "2026-12-09");
  assert.equal(updated[1]?.text, "bravo");
  assert.equal(tasks[0]?.text, "alpha");
  const unknown = applyTaskUpdate(tasks, task({ id: "missing" }));
  assert.equal(unknown, tasks);

  assert.throws(() =>
    updateTaskFromApi({ task: { id: "lib-b", text: "x", status: "open" } }, "lib-a"),
  );
  assert.throws(() => updateTaskFromApi({ task: { text: "x", status: "open" } }));
  assert.throws(() => updateTaskFromApi({}));
  assert.throws(() => updateTaskFromApi(null));
});

test("open filter keeps open rows across a paged list", () => {
  const rows = [
    task({ id: "a", text: "alpha", status: "open" }),
    task({ id: "b", text: "bravo", status: "done" }),
    task({ id: "c", text: "charlie", status: "open" }),
  ];
  assert.deepEqual(
    visibleTasks(rows, "open", "", "text").map((row) => row.id),
    ["a", "c"],
  );
  assert.equal(visibleTasks(rows, "all", "", "due").length, 3);
});

function createDraft(overrides: Partial<TaskCreate> = {}): TaskCreate {
  return {
    text: "Pay water",
    due: "",
    scheduled: "",
    priority: "",
    ...overrides,
  };
}

test("task create posts a trimmed name and keeps a blank name off the wire", () => {
  const base = `${DEFAULT_BASE_URL}/`;
  assert.equal(taskCreateUrl(base), `${DEFAULT_BASE_URL}/api/life/tasks`);
  assert.equal(taskCreateUrl(DEFAULT_BASE_URL), `${DEFAULT_BASE_URL}/api/life/tasks`);
  assert.equal(taskCreateBody(createDraft({ text: "  Pay water  " })), JSON.stringify({ text: "Pay water" }));
  assert.equal(taskCreateIssue(createDraft({ text: "  " })), "text");
  assert.equal(taskCreateBody(createDraft({ text: "  " })), null);
  assert.equal(taskCreateIssue(createDraft({ text: "one\ntwo" })), "line");
  assert.equal(taskCreateBody(createDraft({ text: "one\ntwo" })), null);
  assert.equal(taskCreateIssue(createDraft()), null);
});

test("task create posts due, scheduled, and priority when the dialog fills them", () => {
  assert.equal(
    taskCreateBody(
      createDraft({
        text: "  Pay water  ",
        due: " 2026-12-09 ",
        scheduled: "2026-12-03",
        priority: "HIGH",
      }),
    ),
    JSON.stringify({
      text: "Pay water",
      due_date: "2026-12-09",
      scheduled_date: "2026-12-03",
      priority: "high",
    }),
  );
  assert.equal(taskCreateIssue(createDraft({ due: "soon" })), "date");
  assert.equal(taskCreateBody(createDraft({ due: "soon" })), null);
  assert.equal(taskCreateIssue(createDraft({ priority: "urgent" })), "priority");
  assert.equal(taskCreateBody(createDraft({ priority: "urgent" })), null);
  assert.equal(
    taskCreateBody(createDraft({ priority: "normal" })),
    JSON.stringify({ text: "Pay water" }),
  );
});

test("create responses are validated and join the list", () => {
  const created = createTaskFromApi({
    created: true,
    task: {
      id: "lib-new",
      text: "Pay water",
      status: "open",
      due_date: "2026-12-09",
      priority: "high",
    },
  });
  assert.equal(created.id, "lib-new");
  assert.equal(created.text, "Pay water");
  assert.equal(created.status, "open");
  assert.equal(created.due, "2026-12-09");
  assert.equal(created.priority, "high");

  const tasks = [task({ id: "lib-a", text: "alpha" })];
  const added = applyTaskCreate(tasks, created);
  assert.equal(added.length, 2);
  assert.equal(added[1]?.id, "lib-new");
  assert.equal(tasks.length, 1);

  const replaced = applyTaskCreate(added, { ...created, text: "Pay the water bill" });
  assert.equal(replaced.length, 2);
  assert.equal(replaced[1]?.text, "Pay the water bill");

  const archived = applyTaskCreate(tasks, { ...created, status: "archived" });
  assert.equal(archived, tasks);

  assert.throws(() => createTaskFromApi({ created: true, task: { text: "x", status: "open" } }));
  assert.throws(() => createTaskFromApi({ created: true }));
  assert.throws(() => createTaskFromApi(null));
});

test("plugin sources never open the task database", () => {
  const source = ["main.ts", "view-model.ts", "render-check.ts"]
    .map((file) => readFileSync(file, "utf8"))
    .join("\n")
    .toLowerCase();
  assert.equal(source.includes("liberado.db"), false);
  assert.equal(source.includes("sqlite"), false);
  assert.equal(source.includes("node:fs"), false);
});

test("the tasks pane create control calls Liberado", () => {
  const main = readFileSync("main.ts", "utf8");
  const styles = readFileSync("styles.css", "utf8");
  assert.equal(main.includes("liberado-life-task-create"), false);
  assert.equal(main.includes("liberado-life-add-fab"), true);
  assert.equal(main.includes('addFloatingAddButton(root, "Add task"'), true);
  assert.equal(
    styles.includes(".liberado-life-tasks button.liberado-life-add-fab:not(.clickable-icon)"),
    true,
  );
  assert.equal(
    styles.includes(".liberado-life-habits button.liberado-life-add-fab:not(.clickable-icon)"),
    true,
  );
  assert.equal(styles.includes("background-color: var(--interactive-accent)"), true);
  assert.equal(styles.includes("border-radius: 999px"), true);
  assert.equal(main.includes('contentEl.createEl("h2", { text: "New task" })'), true);
  assert.equal(main.includes('this.addField(form, "Due", "date")'), true);
  assert.equal(main.includes('this.addField(form, "Scheduled", "date")'), true);
  assert.equal(main.includes("taskCreateUrl(base)"), true);
  assert.equal(main.includes('method: "POST"'), true);
  assert.equal(main.includes("vault.modify"), false);
  assert.equal(main.includes("vault.create"), false);
});

test("habit create keeps a blank name and a bad reminder off the wire", () => {
  assert.equal(habitCreateIssue({ name: "  ", times: [], recurrence: null }), "name");
  assert.equal(habitCreateIssue({ name: "Walk", times: [], recurrence: null }), null);
  assert.equal(habitCreateIssue({ name: "Walk", times: ["07:00"], recurrence: null }), null);
  assert.equal(habitCreateIssue({ name: "Walk", times: [""], recurrence: null }), "blank");
  assert.equal(habitCreateIssue({ name: "Walk", times: ["7:00"], recurrence: null }), "invalid");
  assert.equal(
    habitCreateIssue({
      name: "Walk",
      times: [],
      recurrence: { interval: 1, unit: "week", weekdays: [], end: { type: "never" } },
    }),
    "weekdays",
  );
});

test("the habits pane create control calls Liberado", () => {
  const main = readFileSync("main.ts", "utf8");
  assert.equal(main.includes("liberado-life-habit-create"), false);
  assert.equal(main.includes('addFloatingAddButton(root, "Add habit"'), true);
  assert.equal(main.includes('contentEl.createEl("h2", { text: "New habit" })'), true);
  assert.equal(main.includes('contentEl.createEl("h3", { text: "Reminders" })'), true);
  assert.equal(main.includes('contentEl.createEl("h3", { text: "Repeat" })'), true);
  assert.equal(main.includes("habitCheckinUrl(base)"), true);
  assert.equal(main.includes("habitCheckinBody(habit)"), true);
  assert.equal(main.includes("habitRemindersUrl(base)"), true);
  assert.equal(main.includes("habitRecurrenceUrl(base)"), true);
});
