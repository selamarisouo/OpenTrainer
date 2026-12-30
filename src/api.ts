import { invoke } from '@tauri-apps/api/core';

export type TabId = 'home' | 'scan' | 'cheats' | 'inspector' | 'engines' | 'settings';

export interface ProcessInfo {
  pid: number;
  name: string;
  window_title: string | null;
  exe_path: string | null;
  is_wow64: boolean | null;
  anticheat: string | null;
}

export interface ModuleInfo {
  name: string;
  base: number;
  base_hex: string;
  size: number;
  path: string;
}

export interface EngineDetection {
  kind: string;
  label: string;
  summary: string;
  recommended_methods: string[];
  save_hints: string[];
}

export interface ScanProgress {
  active: boolean;
  phase: string;
  scanned_bytes: number;
  total_bytes: number;
  found: number;
  percent: number;
}

export interface ScanResultRow {
  addr: string;
  typecode: string;
  value: string;
  prev: string;
  changed: boolean;
}

export interface ScanSummary {
  mode: 'candidates' | 'unknown_snapshot';
  scan_type: string;
  count: number;
  round: number;
  truncated: boolean;
  can_undo: boolean;
  snapshot_bytes: number;
  rows: ScanResultRow[];
}

export interface PointerChain {
  module: string;
  base_offset: number;
  offsets: number[];
}

export interface CheatItem {
  id: string;
  name: string;
  kind: 'address' | 'pointer';
  addr: string | null;
  pointer: PointerChain | null;
  typecode: string;
  value: string | null;
  original_value: string | null;
  freeze_value: string | null;
  frozen: boolean;
  hotkey: string | null;
  resolved_addr: string | null;
  changed: boolean;
}

export interface CodePatch {
  id: string;
  name: string;
  module: string | null;
  pattern: string;
  patch_offset: number;
  resolved_addr: string | null;
  expected_bytes: string | null;
  patch_bytes: string;
  original_bytes: string | null;
  enabled: boolean;
  hotkey: string | null;
}

export interface AppSettings {
  freeze_interval_ms: number;
  auto_restore_patches_on_exit: boolean;
  auto_resume_on_exit: boolean;
  beginner_mode: boolean;
  cli_enabled: boolean;
}

export interface ActivityEntry {
  time: string;
  source: string;
  message: string;
}

export interface EngineSnapshot {
  version: string;
  attached: boolean;
  pid: number | null;
  process_name: string | null;
  window_title: string | null;
  arch: string | null;
  readonly: boolean;
  suspended: boolean;
  engine_hint: EngineDetection | null;
  module_count: number;
  frozen_count: number;
  active_patch_count: number;
  scan: ScanSummary | null;
  scan_progress: ScanProgress;
  cheats: CheatItem[];
  patches: CodePatch[];
  settings: AppSettings;
  recent_logs: ActivityEntry[];
}

export interface HexLine {
  addr: string;
  rel_offset: string;
  hex: string;
  ascii: string;
}

export interface DecodedSlot {
  addr: string;
  offset: number;
  offset_label: string;
  i4: number | null;
  u4: number | null;
  f4: string | null;
  i8: number | null;
  f8: string | null;
  changed: boolean;
}

export interface PeekResult {
  center_addr: string;
  start_addr: string;
  size: number;
  hex_lines: HexLine[];
  slots: DecodedSlot[];
}

export interface PointerResolveResult {
  ok: boolean;
  final_addr: string | null;
  expr: string;
  steps: { label: string; addr: string; deref_value: string | null }[];
  error: string | null;
}

export interface NvHit {
  name: string;
  name_obj: string;
  entry: string;
  value_obj: string;
  value_chars: number;
  value: string;
  utf16_len: number;
}

export interface SaveFieldHit {
  path: string;
  value: unknown;
  value_type: string;
}

export interface SaveInspectResult {
  file_path: string;
  format: string;
  total_fields: number;
  matches: SaveFieldHit[];
}

export interface SaveBackupInfo {
  id: string;
  original_path: string;
  backup_path: string;
  created_at: string;
  size_bytes: number;
}

export interface PlayerPrefEntry {
  name: string;
  kind: string;
  value: string;
}

export interface HotkeyStatus {
  target_id: string;
  target_name: string;
  kind: string;
  shortcut: string;
  registered: boolean;
  error: string | null;
}

export interface ControlInfo {
  port: number;
  elevated: boolean;
  ctl_path: string;
  runtime_path: string;
  data_dir: string;
  backups_dir: string;
  hotkeys: HotkeyStatus[];
}

export const gtApi = {
  getSnapshot: () => invoke<EngineSnapshot>('gt_get_snapshot'),
  listProcesses: (windowsOnly = true, filter = '') =>
    invoke<ProcessInfo[]>('gt_list_processes', { windowsOnly, filter }),
  attach: (opts: { pid?: number; query?: string }) => invoke<EngineSnapshot>('gt_attach', opts),
  detach: () => invoke<EngineSnapshot>('gt_detach'),
  pause: () => invoke<EngineSnapshot>('gt_pause'),
  resume: () => invoke<EngineSnapshot>('gt_resume'),
  getModules: () => invoke<ModuleInfo[]>('gt_get_modules'),

  scanFirst: (payload: Record<string, unknown>) => invoke<EngineSnapshot>('gt_scan_first', { payload }),
  scanNext: (payload: Record<string, unknown>) => invoke<EngineSnapshot>('gt_scan_next', { payload }),
  scanUndo: () => invoke<EngineSnapshot>('gt_scan_undo'),
  scanReset: () => invoke<EngineSnapshot>('gt_scan_reset'),
  scanCancel: () => invoke<void>('gt_scan_cancel'),
  scanRefreshRows: (limit = 200) => invoke<ScanResultRow[]>('gt_scan_refresh_rows', { limit }),
  scanAob: (opts: { pattern: string; module?: string; writableOnly?: boolean; executableOnly?: boolean }) =>
    invoke<{ count: number; addresses: string[] }>('gt_scan_aob', opts),

  memPeek: (addr: string, before = 64, after = 192) => invoke<PeekResult>('gt_mem_peek', { addr, before, after }),
  memWrite: (addr: string, typecode: string, value: string) =>
    invoke<string>('gt_mem_write', { addr, typecode, value }),

  pointerResolve: (expr: string) => invoke<PointerResolveResult>('gt_pointer_resolve', { expr }),
  pointerScan: (addr: string, maxOffset = 0x1000, maxDepth = 2) =>
    invoke<{ expr: string; chain: PointerChain }[]>('gt_pointer_scan', { addr, maxOffset, maxDepth }),

  cheatAdd: (opts: {
    name: string;
    addr?: string;
    pointerExpr?: string;
    typecode: string;
    freeze?: boolean;
    hotkey?: string;
  }) => invoke<CheatItem>('gt_cheat_add', opts),
  cheatSet: (id: string, value: string) => invoke<CheatItem>('gt_cheat_set', { id, value }),
  cheatUndo: (id: string) => invoke<CheatItem>('gt_cheat_undo', { id }),
  cheatFreeze: (id: string, frozen: boolean, value?: string) =>
    invoke<CheatItem>('gt_cheat_freeze', { id, frozen, value }),
  cheatUpdate: (id: string, name?: string, hotkey?: string | null) =>
    invoke<CheatItem>('gt_cheat_update', { id, name, hotkey }),
  cheatRemove: (id: string) => invoke<void>('gt_cheat_remove', { id }),

  patchAdd: (opts: {
    name: string;
    module?: string;
    pattern: string;
    patchOffset?: number;
    expectedBytes?: string;
    patchBytes: string;
    enableNow?: boolean;
    hotkey?: string;
  }) => invoke<CodePatch>('gt_patch_add', opts),
  patchToggle: (id: string, enable: boolean) => invoke<CodePatch>('gt_patch_toggle', { id, enable }),
  patchRestoreAll: () => invoke<number>('gt_patch_restore_all'),
  patchRemove: (id: string) => invoke<void>('gt_patch_remove', { id }),

  packSaveProfile: () => invoke<string>('gt_pack_save_profile'),
  packExportDialog: (notes?: string, author?: string) =>
    invoke<string | null>('gt_pack_export_dialog', { notes, author }),
  packImportDialog: (merge = false) => invoke<EngineSnapshot | null>('gt_pack_import_dialog', { merge }),
  pickSaveFileDialog: () => invoke<string | null>('gt_pick_save_file_dialog'),

  naninovelFind: (name: string) => invoke<NvHit | null>('gt_naninovel_find', { name }),
  naninovelWrite: (name: string, value: string) => invoke<string>('gt_naninovel_write', { name, value }),

  saveInspect: (path: string, query: string) => invoke<SaveInspectResult>('gt_save_inspect', { path, query }),
  saveEdit: (path: string, pointer: string, value: unknown) =>
    invoke<SaveBackupInfo>('gt_save_edit', { path, pointer, value }),
  saveBackups: () => invoke<SaveBackupInfo[]>('gt_save_backups'),
  saveRestore: (id: string) => invoke<string>('gt_save_restore', { id }),

  playerprefsGames: (filter = '') => invoke<string[]>('gt_playerprefs_games', { filter }),
  playerprefsRead: (subkey: string) => invoke<PlayerPrefEntry[]>('gt_playerprefs_read', { subkey }),
  playerprefsWrite: (subkey: string, name: string, value: string, kind: string) =>
    invoke<string>('gt_playerprefs_write', { subkey, name, value, kind }),

  updateSettings: (settings: AppSettings) => invoke<AppSettings>('gt_update_settings', { settings }),
  getControlInfo: () => invoke<ControlInfo>('gt_get_control_info'),
  reportUiReady: () => invoke<void>('gt_report_ui_ready'),
  updateUiSnapshot: (snapshot: {
    active_tab: string;
    beginner_mode: boolean;
    busy: boolean;
    status_text: string;
  }) => invoke<void>('gt_update_ui_snapshot', { snapshot }),
  completeRemoteUiRequest: (reqId: string, result: unknown) =>
    invoke<void>('gt_complete_remote_ui_request', { reqId, result }),
};

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}
