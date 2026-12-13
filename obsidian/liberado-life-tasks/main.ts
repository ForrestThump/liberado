import {
  ItemView,
  Modal,
  Platform,
  Plugin,
  PluginSettingTab,
  Setting,
  WorkspaceLeaf,
  requestUrl,
  type App,
} from "obsidian";
import {
  COLUMN_LABELS,
  type SortKey,
  TASKS_URL,
  type HabitHistory,
  type HabitRecurrence,
  type HabitRow,
  type RecurrenceUnit,
  type Weekday,
  type TaskRow,
  type TaskWrite,
  cellsFor,
  detailFields,
  dialogAction,
  dialogActionLabel,
  habitArchiveBody,
  habitArchiveUrl,
  habitCheckinBody,
  habitCheckinUrl,
  habitHistoryFromApi,
  habitHistoryUrl,
  WEEKDAYS,
  habitRecurrenceBody,
  habitRecurrenceClearBody,
  habitRecurrenceFromApi,
  habitRecurrenceUrl,
  habitRemindersBody,
  habitRemindersUrl,
  habitTodayLabel,
  recurrenceIssue,
  recurrenceLabel,
  reminderTimesIssue,
  habitsFromApi,
  habitsUrl,
  historyRouteMissing,
  showArchive,
  statusColorKey,
  statusOptions,
  taskWriteUrl,
  tasksFromApi,
  useCompactLayout,
  visibleTasks,
} from "./view-model";

const VIEW_TYPE = "liberado-life-tasks";
const HABIT_VIEW_TYPE = "liberado-life-habits";
const LIST_TIMEOUT_MS = 15_000;

interface LiberadoTasksSettings {
  apiToken: string;
}

const DEFAULT_SETTINGS: LiberadoTasksSettings = {
  apiToken: "",
};

export default class LiberadoLifeTasksPlugin extends Plugin {
  settings: LiberadoTasksSettings = DEFAULT_SETTINGS;

  async onload(): Promise<void> {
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
      },
    });
    this.addCommand({
      id: "open-liberado-life-habits",
      name: "Open Liberado life habits",
      callback: () => {
        void this.activateHabits();
      },
    });
    this.addSettingTab(new LiberadoTasksSettingTab(this.app, this));
  }

  onunload(): void {
    this.app.workspace.detachLeavesOfType(VIEW_TYPE);
    this.app.workspace.detachLeavesOfType(HABIT_VIEW_TYPE);
  }

  async loadSettings(): Promise<void> {
    const stored = (await this.loadData()) as Partial<LiberadoTasksSettings> | null;
    this.settings = { ...DEFAULT_SETTINGS, ...stored };
    this.settings.apiToken = this.settings.apiToken.trim();
  }

  async saveSettings(): Promise<void> {
    await this.saveData(this.settings);
  }

  async activateView(): Promise<void> {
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

  async activateHabits(): Promise<void> {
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
}

class LifeTasksView extends ItemView {
  private readonly plugin: LiberadoLifeTasksPlugin;
  private tasks: TaskRow[] = [];
  private statusFilter = "all";
  private textFilter = "";
  private sortKey: SortKey = "due";
  private message = "";
  private frameReady = false;
  private tableBody: HTMLTableSectionElement | null = null;
  private compactList: HTMLElement | null = null;
  private layoutBound = false;
  private messageEl: HTMLElement | null = null;
  private countEl: HTMLElement | null = null;
  private statusSelect: HTMLSelectElement | null = null;
  private loadGeneration = 0;

  constructor(leaf: WorkspaceLeaf, plugin: LiberadoLifeTasksPlugin) {
    super(leaf);
    this.plugin = plugin;
  }

  getViewType(): string {
    return VIEW_TYPE;
  }

  getDisplayText(): string {
    return "Liberado life tasks";
  }

  getIcon(): string {
    return "list";
  }

  async onOpen(): Promise<void> {
    this.renderFrame();
    await this.reload();
  }

  async onClose(): Promise<void> {
    this.frameReady = false;
    this.contentEl.empty();
  }

  async reload(): Promise<void> {
    const generation = ++this.loadGeneration;
    if (!this.frameReady) this.renderFrame();
    const token = this.plugin.settings.apiToken.trim();
    if (!token) {
      this.tasks = [];
      this.message = "Add an API token in plugin settings, then open this view again.";
      this.syncStatusOptions();
      this.paintRows();
      return;
    }
    this.message = "Loading tasks…";
    this.paintRows();
    try {
      const response = await withTimeout(
        requestUrl({
          url: TASKS_URL,
          method: "GET",
          headers: { Authorization: `Bearer ${token}` },
        }),
        LIST_TIMEOUT_MS,
      );
      if (generation !== this.loadGeneration) return;
      if (response.status < 200 || response.status >= 300) {
        this.tasks = [];
        this.message = `The life API returned HTTP ${response.status}.`;
        this.syncStatusOptions();
        this.paintRows();
        return;
      }
      this.tasks = tasksFromApi(response.json);
      this.message = "";
      this.syncStatusOptions();
      this.paintRows();
    } catch (error) {
      if (generation !== this.loadGeneration) return;
      this.tasks = [];
      const status = httpStatus(error);
      this.message =
        error instanceof ListTimeoutError
          ? "The life API did not respond."
          : status === undefined
            ? "The life API request failed."
            : `The life API returned HTTP ${status}.`;
      this.syncStatusOptions();
      this.paintRows();
    }
  }

  private renderFrame(): void {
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
    const sortLabels: Record<SortKey, string> = {
      due: "Due",
      scheduled: "Scheduled",
      text: "Text",
    };
    for (const key of ["due", "scheduled", "text"] as const) {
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
    for (const label of COLUMN_LABELS) {
      head.createEl("th", { text: label });
    }
    this.tableBody = table.createEl("tbody");
    this.compactList = root.createEl("ul", { cls: "liberado-life-compact" });
    this.bindLayout();
    this.frameReady = true;
    this.syncStatusOptions();
    this.paintRows();
  }

  private bindLayout(): void {
    if (this.layoutBound) return;
    this.layoutBound = true;
    const onResize = () => this.applyLayout();
    window.addEventListener("resize", onResize);
    this.register(() => window.removeEventListener("resize", onResize));
  }

  private applyLayout(): void {
    const compact = useCompactLayout(window.innerWidth, Platform.isMobile);
    this.contentEl.toggleClass("is-compact", compact);
  }

  private syncStatusOptions(): void {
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

  private paintRows(): void {
    if (this.messageEl) this.messageEl.setText(this.message);
    const rows = visibleTasks(this.tasks, this.statusFilter, this.textFilter, this.sortKey);
    if (this.countEl) {
      this.countEl.setText(this.tasks.length === 0 ? "" : `${rows.length} tasks`);
    }
    this.paintTable(rows);
    this.paintCompact(rows);
    this.applyLayout();
  }

  private paintTable(rows: TaskRow[]): void {
    const body = this.tableBody;
    if (!body) return;
    body.empty();
    for (const task of rows) {
      const tr = body.createEl("tr");
      const cells = cellsFor(task);
      cells.forEach((value, index) => {
        const td = tr.createEl("td", { text: value });
        if (COLUMN_LABELS[index] === "text") td.addClass("col-text");
      });
    }
  }

  private paintCompact(rows: TaskRow[]): void {
    const list = this.compactList;
    if (!list) return;
    list.empty();
    for (const task of rows) {
      const item = list.createEl("li");
      const button = item.createEl("button", { cls: "liberado-life-compact-row" });
      button.type = "button";
      button.addClass(`is-${statusColorKey(task.status)}`);
      const mark = button.createSpan({ cls: "liberado-life-status-mark" });
      mark.setAttr("aria-hidden", "true");
      button.createSpan({ cls: "liberado-life-compact-text", text: task.text });
      button.addEventListener("click", () => {
        new TaskDetailModal(this.app, task, (id, write) => this.postTaskWrite(id, write)).open();
      });
    }
  }

  private async postTaskWrite(id: string, write: TaskWrite): Promise<void> {
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const url = taskWriteUrl(id, write);
    if (!url) throw new LifeRequestError("bad-id");
    const response = await requestUrl({
      url,
      method: "POST",
      contentType: "application/json",
      body: "{}",
      headers: { Authorization: `Bearer ${token}` },
    });
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status);
    }
    await this.reload();
  }
}

class LifeHabitsView extends ItemView {
  private readonly plugin: LiberadoLifeTasksPlugin;
  private habits: HabitRow[] = [];
  private message = "";
  private frameReady = false;
  private tableBody: HTMLTableSectionElement | null = null;
  private compactList: HTMLElement | null = null;
  private layoutBound = false;
  private messageEl: HTMLElement | null = null;
  private countEl: HTMLElement | null = null;
  private nameInput: HTMLInputElement | null = null;
  private createButton: HTMLButtonElement | null = null;
  private createErrorEl: HTMLElement | null = null;
  private createBusy = false;
  private loadGeneration = 0;

  constructor(leaf: WorkspaceLeaf, plugin: LiberadoLifeTasksPlugin) {
    super(leaf);
    this.plugin = plugin;
  }

  getViewType(): string {
    return HABIT_VIEW_TYPE;
  }

  getDisplayText(): string {
    return "Liberado life habits";
  }

  getIcon(): string {
    return "check-circle";
  }

  async onOpen(): Promise<void> {
    this.renderFrame();
    await this.reload();
  }

  async onClose(): Promise<void> {
    this.frameReady = false;
    this.nameInput = null;
    this.createButton = null;
    this.createErrorEl = null;
    this.contentEl.empty();
  }

  async reload(): Promise<void> {
    const generation = ++this.loadGeneration;
    if (!this.frameReady) this.renderFrame();
    const token = this.plugin.settings.apiToken.trim();
    if (!token) {
      this.habits = [];
      this.message = "Add an API token in plugin settings, then open this view again.";
      this.paintRows();
      return;
    }
    this.message = "Loading habits…";
    this.paintRows();
    try {
      const response = await withTimeout(
        requestUrl({
          url: habitsUrl(),
          method: "GET",
          throw: false,
          headers: { Authorization: `Bearer ${token}` },
        }),
        LIST_TIMEOUT_MS,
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

  private renderFrame(): void {
    const root = this.contentEl;
    root.empty();
    root.addClass("liberado-life-habits");
    const form = root.createEl("form", { cls: "liberado-life-habit-create" });
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      void this.submitNewHabit();
    });
    const nameLabel = form.createEl("label");
    nameLabel.setText("New habit");
    this.nameInput = nameLabel.createEl("input", { type: "text" });
    this.nameInput.placeholder = "Name";
    this.createButton = form.createEl("button", { text: "Add", cls: "mod-cta" });
    this.createButton.type = "submit";
    this.createErrorEl = root.createDiv({ cls: "liberado-life-detail-error" });
    this.messageEl = root.createDiv({ cls: "liberado-life-message" });
    this.countEl = root.createDiv({ cls: "liberado-life-count" });
    const table = root.createEl("table", { cls: "liberado-life-table" });
    const head = table.createEl("thead").createEl("tr");
    for (const label of ["habit", "today", "streak", "reminders", "repeat"]) {
      head.createEl("th", { text: label });
    }
    this.tableBody = table.createEl("tbody");
    this.compactList = root.createEl("ul", { cls: "liberado-life-compact" });
    this.bindLayout();
    this.frameReady = true;
    this.paintRows();
  }

  private bindLayout(): void {
    if (this.layoutBound) return;
    this.layoutBound = true;
    const onResize = () => this.applyLayout();
    window.addEventListener("resize", onResize);
    this.register(() => window.removeEventListener("resize", onResize));
  }

  private applyLayout(): void {
    const compact = useCompactLayout(window.innerWidth, Platform.isMobile);
    this.contentEl.toggleClass("is-compact", compact);
  }

  private paintRows(): void {
    if (this.messageEl) this.messageEl.setText(this.message);
    if (this.countEl) {
      this.countEl.setText(this.habits.length === 0 ? "" : `${this.habits.length} habits`);
    }
    this.paintTable(this.habits);
    this.paintCompact(this.habits);
    this.applyLayout();
  }

  private async submitNewHabit(): Promise<void> {
    if (this.createBusy) return;
    const name = this.nameInput?.value ?? "";
    if (!habitCheckinBody(name)) {
      this.createErrorEl?.setText("Enter a habit name.");
      return;
    }
    this.createBusy = true;
    this.createButton?.setText("Saving…");
    if (this.createButton) this.createButton.disabled = true;
    if (this.nameInput) this.nameInput.disabled = true;
    this.createErrorEl?.setText("");
    try {
      await this.postCheckin(name);
      if (this.nameInput) this.nameInput.value = "";
    } catch (error) {
      this.createErrorEl?.setText(habitErrorText(error));
    } finally {
      this.createBusy = false;
      this.createButton?.setText("Add");
      if (this.createButton) this.createButton.disabled = false;
      if (this.nameInput) this.nameInput.disabled = false;
    }
  }

  private openHabit(habit: HabitRow): void {
    new HabitDetailModal(this.app, habit, {
      history: (name) => this.loadHistory(name),
      checkin: (name) => this.postCheckin(name),
      archive: (name) => this.postArchive(name),
      reminders: (name, times) => this.putReminders(name, times),
      saveRecurrence: (name, rule) => this.putRecurrence(name, rule),
      clearRecurrence: (name) => this.clearRecurrence(name),
    }).open();
  }

  private paintTable(rows: HabitRow[]): void {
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

  private paintCompact(rows: HabitRow[]): void {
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

  private async loadHistory(habit: string): Promise<HabitHistory | "missing"> {
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const url = habitHistoryUrl(habit);
    if (!url) throw new LifeRequestError("bad-id");
    const response = await withTimeout(
      requestUrl({
        url,
        method: "GET",
        throw: false,
        headers: { Authorization: `Bearer ${token}` },
      }),
      LIST_TIMEOUT_MS,
    );
    if (historyRouteMissing(response.status)) return "missing";
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status);
    }
    return habitHistoryFromApi(response.json);
  }

  private async postCheckin(habit: string): Promise<void> {
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitCheckinBody(habit);
    if (!body) throw new LifeRequestError("bad-id");
    const response = await withTimeout(
      requestUrl({
        url: habitCheckinUrl(),
        method: "POST",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` },
      }),
      LIST_TIMEOUT_MS,
    );
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status, errorDetail(response.json));
    }
    await this.reload();
  }

  private async postArchive(habit: string): Promise<void> {
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitArchiveBody(habit);
    if (!body) throw new LifeRequestError("bad-id");
    const response = await withTimeout(
      requestUrl({
        url: habitArchiveUrl(),
        method: "POST",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` },
      }),
      LIST_TIMEOUT_MS,
    );
    if (historyRouteMissing(response.status)) throw new LifeRequestError("missing-route", response.status);
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status, errorDetail(response.json));
    }
    this.habits = this.habits.filter((row) => row.habit !== habit.trim());
    this.message = this.habits.length === 0 ? "No habits yet." : "";
    this.paintRows();
  }

  private async putReminders(habit: string, times: string[]): Promise<string[]> {
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitRemindersBody(habit, times);
    if (!body) throw new LifeRequestError("bad-id");
    const response = await withTimeout(
      requestUrl({
        url: habitRemindersUrl(),
        method: "PUT",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` },
      }),
      LIST_TIMEOUT_MS,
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

  private async putRecurrence(habit: string, rule: HabitRecurrence): Promise<HabitRecurrence | null> {
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitRecurrenceBody(habit, rule);
    if (!body) throw new LifeRequestError("bad-id");
    const saved = await this.sendRecurrence(token, body);
    const row = this.habits.find((item) => item.habit === habit.trim());
    if (row) row.recurrence = saved ?? rule;
    this.paintRows();
    return row?.recurrence ?? saved ?? rule;
  }

  private async clearRecurrence(habit: string): Promise<void> {
    const token = this.plugin.settings.apiToken.trim();
    if (!token) throw new LifeRequestError("missing-token");
    const body = habitRecurrenceClearBody(habit);
    if (!body) throw new LifeRequestError("bad-id");
    await this.sendRecurrence(token, body);
    const row = this.habits.find((item) => item.habit === habit.trim());
    if (row) row.recurrence = null;
    this.paintRows();
  }

  private async sendRecurrence(token: string, body: string): Promise<HabitRecurrence | null> {
    const response = await withTimeout(
      requestUrl({
        url: habitRecurrenceUrl(),
        method: "PUT",
        throw: false,
        contentType: "application/json",
        body,
        headers: { Authorization: `Bearer ${token}` },
      }),
      LIST_TIMEOUT_MS,
    );
    if (historyRouteMissing(response.status)) throw new LifeRequestError("missing-route", response.status);
    if (response.status < 200 || response.status >= 300) {
      throw new LifeRequestError("http", response.status, errorDetail(response.json));
    }
    return habitRecurrenceFromApi(response.json);
  }
}

class HabitDetailModal extends Modal {
  private readonly habit: HabitRow;
  private readonly history: (habit: string) => Promise<HabitHistory | "missing">;
  private readonly checkin: (habit: string) => Promise<void>;
  private readonly archive: (habit: string) => Promise<void>;
  private readonly reminders: (habit: string, times: string[]) => Promise<string[]>;
  private readonly saveRecurrence: (
    habit: string,
    rule: HabitRecurrence,
  ) => Promise<HabitRecurrence | null>;
  private readonly clearRecurrence: (habit: string) => Promise<void>;
  private draftTimes: string[] = [];
  private timesEl: HTMLElement | null = null;
  private reminderErrorEl: HTMLElement | null = null;
  private saveTimesButton: HTMLButtonElement | null = null;
  private checkinButton: HTMLButtonElement | null = null;
  private archiveButton: HTMLButtonElement | null = null;
  private errorEl: HTMLElement | null = null;
  private historyEl: HTMLElement | null = null;
  private repeatInterval = "1";
  private repeatUnit: RecurrenceUnit = "day";
  private repeatDays = new Set<Weekday>();
  private repeatEnd: "never" | "on" | "after" = "never";
  private repeatDate = "";
  private repeatCount = "1";
  private weekdayEl: HTMLElement | null = null;
  private endDateEl: HTMLElement | null = null;
  private endCountEl: HTMLElement | null = null;
  private repeatStatusEl: HTMLElement | null = null;
  private repeatErrorEl: HTMLElement | null = null;
  private saveRepeatButton: HTMLButtonElement | null = null;
  private clearRepeatButton: HTMLButtonElement | null = null;
  private intervalInput: HTMLInputElement | null = null;
  private unitSelect: HTMLSelectElement | null = null;
  private endSelect: HTMLSelectElement | null = null;
  private dateInput: HTMLInputElement | null = null;
  private countInput: HTMLInputElement | null = null;
  private busy = false;
  private openGeneration = 0;

  constructor(
    app: App,
    habit: HabitRow,
    actions: {
      history: (habit: string) => Promise<HabitHistory | "missing">;
      checkin: (habit: string) => Promise<void>;
      archive: (habit: string) => Promise<void>;
      reminders: (habit: string, times: string[]) => Promise<string[]>;
      saveRecurrence: (habit: string, rule: HabitRecurrence) => Promise<HabitRecurrence | null>;
      clearRecurrence: (habit: string) => Promise<void>;
    },
  ) {
    super(app);
    this.habit = habit;
    this.history = actions.history;
    this.checkin = actions.checkin;
    this.archive = actions.archive;
    this.reminders = actions.reminders;
    this.saveRecurrence = actions.saveRecurrence;
    this.clearRecurrence = actions.clearRecurrence;
  }

  onOpen(): void {
    const generation = ++this.openGeneration;
    this.draftTimes = [...this.habit.reminderTimes];
    const { contentEl } = this;
    contentEl.addClass("liberado-life-detail");
    contentEl.createEl("h2", { text: this.habit.habit });
    const fields = contentEl.createEl("dl");
    const shown: Array<[string, string]> = [
      ["today", habitTodayLabel(this.habit.checkedInToday)],
      ["streak", String(this.habit.currentStreak)],
      ["longest streak", String(this.habit.longestStreak)],
      ["check-ins", String(this.habit.totalCheckins)],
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
    this.historyEl = contentEl.createDiv({ cls: "liberado-life-message", text: "Loading history…" });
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

  onClose(): void {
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

  private paintTimes(): void {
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

  private addTime(): void {
    if (this.busy) return;
    this.draftTimes.push("");
    this.paintTimes();
    const inputs = this.timesEl?.querySelectorAll("input");
    inputs?.item(inputs.length - 1)?.focus();
  }

  private setBusy(saving: HTMLButtonElement | null, label: string): void {
    this.busy = true;
    saving?.setText("Saving…");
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

  private clearBusy(saving: HTMLButtonElement | null): void {
    this.busy = false;
    if (saving?.dataset.idle) saving.setText(saving.dataset.idle);
    if (this.checkinButton) this.checkinButton.disabled = false;
    if (this.archiveButton) this.archiveButton.disabled = false;
    if (this.saveTimesButton) this.saveTimesButton.disabled = false;
    if (this.saveRepeatButton) this.saveRepeatButton.disabled = false;
    if (this.clearRepeatButton) this.clearRepeatButton.disabled = false;
  }

  private async fillHistory(generation: number): Promise<void> {
    try {
      const loaded = await this.history(this.habit.habit);
      if (generation !== this.openGeneration) return;
      this.paintHistory(loaded);
    } catch (error) {
      if (generation !== this.openGeneration) return;
      this.historyEl?.setText(habitErrorText(error));
    }
  }

  private paintHistory(loaded: HabitHistory | "missing"): void {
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

  private async saveCheckin(): Promise<void> {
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

  private async saveArchive(): Promise<void> {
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

  private paintRepeat(host: HTMLElement): void {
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
    for (const unit of ["day", "week", "month", "year"] as const) {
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
      ["after", "after a count"],
    ] as const) {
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

  private loadRepeat(rule: HabitRecurrence | null): void {
    this.repeatInterval = String(rule?.interval ?? 1);
    this.repeatUnit = rule?.unit ?? "day";
    this.repeatDays = new Set(rule?.weekdays ?? []);
    this.repeatEnd = rule?.end.type ?? "never";
    this.repeatDate = rule?.end.type === "on" ? rule.end.date : "";
    this.repeatCount = rule?.end.type === "after" ? String(rule.end.count) : "1";
  }

  private paintRepeatStatus(rule: HabitRecurrence | null): void {
    this.repeatStatusEl?.setText(rule ? recurrenceLabel(rule) : "No repeat.");
  }

  private syncRepeatExtras(): void {
    this.weekdayEl?.toggleClass("is-hidden", this.repeatUnit !== "week");
    this.endDateEl?.toggleClass("is-hidden", this.repeatEnd !== "on");
    this.endCountEl?.toggleClass("is-hidden", this.repeatEnd !== "after");
  }

  private currentRule(): HabitRecurrence {
    const interval = Number(this.repeatInterval);
    const count = Number(this.repeatCount);
    const end =
      this.repeatEnd === "on"
        ? { type: "on" as const, date: this.repeatDate.trim() }
        : this.repeatEnd === "after"
          ? { type: "after" as const, count: Number.isInteger(count) ? count : 0 }
          : { type: "never" as const };
    return {
      interval: Number.isInteger(interval) ? interval : 0,
      unit: this.repeatUnit,
      weekdays: WEEKDAYS.filter((day) => this.repeatDays.has(day)),
      end,
    };
  }

  private applyRepeat(rule: HabitRecurrence | null): void {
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

  private async saveRepeat(): Promise<void> {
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

  private async clearRepeat(): Promise<void> {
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

  private async saveTimes(): Promise<void> {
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
}

class TaskDetailModal extends Modal {
  private readonly task: TaskRow;
  private readonly onWrite: (id: string, write: TaskWrite) => Promise<void>;
  private action: TaskWrite | null = null;
  private idleLabel = "";
  private doneButton: HTMLButtonElement | null = null;
  private archiveButton: HTMLButtonElement | null = null;
  private errorEl: HTMLElement | null = null;
  private busy = false;

  constructor(app: App, task: TaskRow, onWrite: (id: string, write: TaskWrite) => Promise<void>) {
    super(app);
    this.task = task;
    this.onWrite = onWrite;
  }

  onOpen(): void {
    const { contentEl } = this;
    contentEl.addClass("liberado-life-detail");
    contentEl.createEl("h2", { text: this.task.text || "Task" });
    const fields = contentEl.createEl("dl");
    for (const field of detailFields(this.task)) {
      fields.createEl("dt", { text: field.label });
      const shown = field.value === "" ? "—" : field.value;
      fields.createEl("dd", { text: shown });
    }
    const action = dialogAction(this.task.status);
    if (!action) return;
    this.action = action;
    this.idleLabel = dialogActionLabel(action);
    const actions = contentEl.createDiv({ cls: "liberado-life-detail-actions" });
    const buttons = actions.createDiv({ cls: "liberado-life-detail-buttons" });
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
    this.errorEl = actions.createDiv({ cls: "liberado-life-detail-error" });
  }

  onClose(): void {
    this.contentEl.empty();
    this.doneButton = null;
    this.archiveButton = null;
    this.errorEl = null;
  }

  private async saveWrite(write: TaskWrite): Promise<void> {
    if (this.busy || !this.action) return;
    this.busy = true;
    const clicked = write === "archive" ? this.archiveButton : this.doneButton;
    clicked?.setText("Saving…");
    if (this.doneButton) this.doneButton.disabled = true;
    if (this.archiveButton) this.archiveButton.disabled = true;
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
      this.errorEl?.setText(dialogErrorText(error));
    }
  }
}

class LifeRequestError extends Error {
  readonly kind: "missing-token" | "bad-id" | "http" | "missing-route";
  readonly status?: number;
  readonly detail?: string;

  constructor(
    kind: "missing-token" | "bad-id" | "http" | "missing-route",
    status?: number,
    detail?: string,
  ) {
    super(kind);
    this.kind = kind;
    this.status = status;
    this.detail = detail;
  }
}

function errorDetail(body: unknown): string | undefined {
  if (!body || typeof body !== "object" || !("error" in body)) return undefined;
  const error = (body as { error: unknown }).error;
  if (typeof error !== "string") return undefined;
  const trimmed = error.trim();
  return trimmed === "" ? undefined : trimmed;
}

function weekdayLabel(day: Weekday): string {
  return day.charAt(0).toUpperCase() + day.slice(1);
}

function reminderLabel(times: string[]): string {
  return times.length === 0 ? "—" : times.join(", ");
}

function reminderTimesFromBody(body: unknown): string[] {
  if (!body || typeof body !== "object" || !("times" in body)) return [];
  const times = (body as { times: unknown }).times;
  if (!Array.isArray(times)) return [];
  const saved: string[] = [];
  for (const time of times) {
    if (typeof time !== "string") continue;
    const trimmed = time.trim();
    if (/^([01]\d|2[0-3]):[0-5]\d$/.test(trimmed) && !saved.includes(trimmed)) saved.push(trimmed);
  }
  return saved;
}

function habitErrorText(error: unknown): string {
  if (error instanceof LifeRequestError && error.kind === "missing-route") {
    return "The daemon does not have this yet.";
  }
  if (error instanceof LifeRequestError && error.kind === "bad-id") {
    return "Enter a habit name.";
  }
  if (error instanceof LifeRequestError && error.kind === "http" && error.detail) {
    return error.status === undefined
      ? error.detail
      : `The life API returned HTTP ${error.status}. ${error.detail}`;
  }
  return dialogErrorText(error);
}

function lifeErrorText(error: unknown): string {
  if (error instanceof ListTimeoutError) return "The life API did not respond.";
  return dialogErrorText(error);
}

function dialogErrorText(error: unknown): string {
  if (error instanceof LifeRequestError) {
    if (error.kind === "missing-token") {
      return "Add an API token in plugin settings, then open this view again.";
    }
    if (error.kind === "bad-id") return "This task has no usable id.";
  }
  const status = error instanceof LifeRequestError ? error.status : httpStatus(error);
  return status === undefined
    ? "The life API request failed."
    : `The life API returned HTTP ${status}.`;
}

class LiberadoTasksSettingTab extends PluginSettingTab {
  plugin: LiberadoLifeTasksPlugin;

  constructor(app: LiberadoLifeTasksPlugin["app"], plugin: LiberadoLifeTasksPlugin) {
    super(app, plugin);
    this.plugin = plugin;
  }

  display(): void {
    const { containerEl } = this;
    containerEl.empty();
    containerEl.createEl("h2", { text: "Liberado life tasks" });
    new Setting(containerEl)
      .setName("API token")
      .setDesc("Paste the bearer token. Tasks and habits both use it.")
      .addText((text) => {
        text.inputEl.type = "password";
        text
          .setPlaceholder("Paste token")
          .setValue(this.plugin.settings.apiToken)
          .onChange(async (value) => {
            this.plugin.settings.apiToken = value.trim();
            await this.plugin.saveSettings();
          });
      });
  }
}

class ListTimeoutError extends Error {
  constructor() {
    super("timeout");
  }
}

function withTimeout<T>(work: Promise<T>, ms: number): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new ListTimeoutError()), ms);
    work.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error: unknown) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

function httpStatus(error: unknown): number | undefined {
  if (!error || typeof error !== "object" || !("status" in error)) return undefined;
  const status = (error as { status: unknown }).status;
  return typeof status === "number" ? status : undefined;
}
