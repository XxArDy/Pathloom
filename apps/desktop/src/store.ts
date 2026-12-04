import { create } from 'zustand';
import type { AgentProfile, Board, Editor, StageView, Tool } from '@pathloom/canvas';
import { api, errorText, type GitStatus, type ProjectSnapshot } from './api';
import type { Proposal } from './agentSync';
import type { InboxItem } from './api';
import type { LogEntry } from './agents';
import { parseCustomTheme, type AppTheme, type ThemeId } from './theme';

type SaveState = { kind: 'saved' } | { kind: 'saving' } | { kind: 'error'; message: string };

interface AppStore {
  project: ProjectSnapshot | null;
  boards: string[];
  stages: StageView[];
  openBoards: string[];
  activeBoard: string | null;
  board: Board | null;
  selectedStage: string | null;
  /** Task opened in the side panel (inside `selectedStage`). */
  selectedTask: string | null;
  /** Side panel width in px (persisted). */
  inspWidth: number;
  /** Usage meter turns yellow from this weekly-limit percent (persisted). */
  quotaWarn: number;
  git: GitStatus | null;
  tool: Tool;
  zoom: number;
  save: SaveState;
  theme: ThemeId;
  customThemes: AppTheme[];
  /** Drawing style: follow the theme's default, or force one. */
  renderStyle: 'theme' | 'clean' | 'sketch';
  error: string | null;
  view: 'board' | 'list' | 'overview' | 'agenda' | 'timeline';
  /** Quick add, export, import and history dialogs (docs/m10 А2, А6, А7). */
  peopleDialog: 'quickAdd' | 'export' | 'import' | 'history' | null;
  /** Template dialog inside an open project. */
  templateDialog: 'add' | 'save' | null;
  paletteOpen: boolean;
  /** VS Code style list picker for the theme or the UI language. */
  picker: 'theme' | 'language' | null;
  snap: boolean;
  minimap: boolean;
  /** Dependency arrows: hide A→C when A→B→C, bundle arrows between frames (persisted). */
  edgeHideRedundant: boolean;
  edgeBundle: boolean;
  exec: boolean;
  /** Simple mode: hides developer-only details (branch, commits, checks, command lines, raw ids) (persisted). */
  simple: boolean;
  settingsTab: 'general' | 'keys' | 'agents' | null;
  proposals: Proposal[];
  proposalsOpen: boolean;
  /** Proposal to show first when the proposals dialog opens (from Waiting for me). */
  proposalFocus: string | null;
  inbox: InboxItem[];
  inboxOpen: boolean;
  activity: LogEntry[];
  agents: AgentProfile[];
  agentChange: { group: number; stages: string[]; boards: string[]; at: number } | null;
  boardConflict: boolean;
  dropPendingSave(): void;

  enterProject(snap: ProjectSnapshot): Promise<void>;
  closeProject(): Promise<void>;
  openBoard(name: string): Promise<void>;
  closeBoard(name: string): Promise<void>;
  createBoard(name: string): Promise<void>;
  setStages(stages: StageView[]): void;
  boardChanged(board: Board): void;
  flushSave(): Promise<void>;
  set(partial: Partial<AppStore>): void;
}

function savedTheme(): ThemeId {
  try {
    const t = localStorage.getItem('pathloom.theme');
    return t || 'graphite';
  } catch {
    return 'graphite';
  }
}

function savedStyle(): 'theme' | 'clean' | 'sketch' {
  try {
    const s = localStorage.getItem('pathloom.renderStyle');
    return s === 'clean' || s === 'sketch' ? s : 'theme';
  } catch {
    return 'theme';
  }
}

// The live canvas editor; owned by CanvasView, used by sidebar/inspector for focus and tools.
export const editorRef: { current: Editor | null } = { current: null };

let saveTimer: ReturnType<typeof setTimeout> | null = null;
let pending: { name: string; board: Board } | null = null;
const SAVE_DELAY_MS = 400;

async function writePending(setSave: (s: SaveState) => void): Promise<void> {
  if (!pending) return;
  const job = pending;
  pending = null;
  try {
    await api.boardSave(job.name, job.board);
    if (!pending) setSave({ kind: 'saved' });
  } catch (e) {
    setSave({ kind: 'error', message: errorText(e) });
  }
}

export const useApp = create<AppStore>((set, get) => ({
  project: null,
  boards: [],
  stages: [],
  openBoards: [],
  activeBoard: null,
  board: null,
  selectedStage: null,
  selectedTask: null,
  inspWidth: Number(localStorage.getItem('pathloom.inspWidth')) || 380,
  git: null,
  quotaWarn: Number(localStorage.getItem('pathloom.quotaWarn')) || 70,
  tool: 'select',
  zoom: 1,
  save: { kind: 'saved' },
  theme: savedTheme(),
  customThemes: [],
  renderStyle: savedStyle(),
  error: null,
  view: 'board',
  templateDialog: null,
  peopleDialog: null,
  paletteOpen: false,
  picker: null,
  snap: false,
  minimap: false,
  edgeHideRedundant: localStorage.getItem('pathloom.edgeHideRedundant') !== '0',
  edgeBundle: localStorage.getItem('pathloom.edgeBundle') !== '0',
  exec: false,
  simple: localStorage.getItem('pathloom.simple') === '1',
  settingsTab: null,
  proposals: [],
  proposalsOpen: false,
  proposalFocus: null,
  inbox: [],
  inboxOpen: false,
  activity: [],
  agents: [],
  agentChange: null,
  boardConflict: false,

  dropPendingSave() {
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = null;
    pending = null;
    set({ save: { kind: 'saved' } });
  },

  async enterProject(snap) {
    await get().flushSave();
    set({ project: snap, boards: snap.boards, stages: snap.stages, openBoards: [], activeBoard: null, board: null, selectedStage: null, view: 'board', exec: false, proposals: [], proposalsOpen: false, inbox: [], inboxOpen: false, agentChange: null, boardConflict: false });
    api.themesList()
      .then((raw) => set({ customThemes: raw.map(parseCustomTheme).filter((t): t is AppTheme => t !== null) }))
      .catch(() => set({ customThemes: [] }));
    const first = snap.boards.includes('roadmap') ? 'roadmap' : snap.boards[0];
    if (first) await get().openBoard(first);
  },

  async closeProject() {
    await get().flushSave();
    set({ project: null, boards: [], stages: [], openBoards: [], activeBoard: null, board: null, selectedStage: null });
  },

  async openBoard(name) {
    await get().flushSave();
    try {
      const board = await api.boardLoad(name);
      const open = get().openBoards.includes(name) ? get().openBoards : [...get().openBoards, name];
      set({ board, activeBoard: name, openBoards: open, selectedStage: null, error: null });
    } catch (e) {
      set({ error: errorText(e) });
    }
  },

  async closeBoard(name) {
    const open = get().openBoards.filter((b) => b !== name);
    set({ openBoards: open });
    if (get().activeBoard === name) {
      const next = open[open.length - 1];
      if (next) await get().openBoard(next);
      else {
        await get().flushSave();
        set({ activeBoard: null, board: null });
      }
    }
  },

  async createBoard(name) {
    try {
      await api.boardCreate(name, name);
      set({ boards: await api.boardsList() });
      await get().openBoard(name);
    } catch (e) {
      set({ error: errorText(e) });
    }
  },

  setStages(stages) {
    set({ stages });
    editorRef.current?.setStages(stages);
  },

  boardChanged(board) {
    const name = get().activeBoard;
    if (!name) return;
    pending = { name, board };
    set({ board, save: { kind: 'saving' } });
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => void writePending((s) => set({ save: s })), SAVE_DELAY_MS);
  },

  async flushSave() {
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = null;
    await writePending((s) => set({ save: s }));
  },

  set: (partial) => set(partial),
}));

// Best effort: flush pending board writes when the window closes.
window.addEventListener('beforeunload', () => {
  void useApp.getState().flushSave();
});

// Persist the arrow display options.
useApp.subscribe((st, prev) => {
  try {
    if (st.edgeHideRedundant !== prev.edgeHideRedundant) localStorage.setItem('pathloom.edgeHideRedundant', st.edgeHideRedundant ? '1' : '0');
    if (st.edgeBundle !== prev.edgeBundle) localStorage.setItem('pathloom.edgeBundle', st.edgeBundle ? '1' : '0');
    if (st.simple !== prev.simple) localStorage.setItem('pathloom.simple', st.simple ? '1' : '0');
  } catch { /* storage unavailable: keep the in-memory value */ }
});

// Persist the side panel width; a new stage opens on its details, not on a task of the previous one.
useApp.subscribe((st, prev) => {
  try { if (st.quotaWarn !== prev.quotaWarn) localStorage.setItem('pathloom.quotaWarn', String(st.quotaWarn)); } catch { /* ignore */ }
  try { if (st.inspWidth !== prev.inspWidth) localStorage.setItem('pathloom.inspWidth', String(Math.round(st.inspWidth))); } catch { /* ignore */ }
  if (st.selectedStage !== prev.selectedStage && st.selectedTask && !st.selectedTask.startsWith(`${st.selectedStage}-`)) {
    useApp.setState({ selectedTask: null });
  }
});
