import { useEffect, useState } from 'react';
import {
  Database,
  FileJson,
  FolderOpen,
  History,
  RotateCcw,
  Search,
  Sparkles,
} from 'lucide-react';
import {
  EngineSnapshot,
  gtApi,
  NvHit,
  PlayerPrefEntry,
  SaveBackupInfo,
  SaveInspectResult,
} from '../api';

interface Props {
  snap: EngineSnapshot | null;
  showToast: (m: string) => void;
}

export default function EnginesPage({ snap, showToast }: Props) {
  const attached = !!snap?.attached;
  const [subTab, setSubTab] = useState<'save' | 'playerprefs' | 'naninovel'>('save');

  // 存档助手状态
  const [savePath, setSavePath] = useState('');
  const [saveQuery, setSaveQuery] = useState('');
  const [saveRes, setSaveRes] = useState<SaveInspectResult | null>(null);
  const [backups, setBackups] = useState<SaveBackupInfo[]>([]);
  const [editField, setEditField] = useState<{ path: string; raw: string } | null>(null);

  // Unity PlayerPrefs 状态
  const [ppFilter, setPpFilter] = useState('');
  const [ppGames, setPpGames] = useState<string[]>([]);
  const [ppSelected, setPpSelected] = useState('');
  const [ppEntries, setPpEntries] = useState<PlayerPrefEntry[]>([]);
  const [ppEdit, setPpEdit] = useState<{ name: string; kind: string; val: string } | null>(null);

  // Naninovel 状态
  const [nvName, setNvName] = useState('');
  const [nvHit, setNvHit] = useState<NvHit | null>(null);
  const [nvVal, setNvVal] = useState('');
  const [nvBusy, setNvBusy] = useState(false);

  const loadBackups = () => {
    gtApi.saveBackups().then(setBackups).catch(() => {});
  };

  useEffect(() => {
    loadBackups();
  }, []);

  const pickSaveFile = async () => {
    try {
      const picked = await gtApi.pickSaveFileDialog();
      if (picked) {
        setSavePath(picked);
        const r = await gtApi.saveInspect(picked, saveQuery);
        setSaveRes(r);
      }
    } catch (e) {
      showToast(String(e));
    }
  };

  const inspectSave = async () => {
    if (!savePath.trim()) return showToast('请先选择一个存档文件');
    try {
      const r = await gtApi.saveInspect(savePath.trim(), saveQuery);
      setSaveRes(r);
    } catch (e) {
      showToast(String(e));
    }
  };

  const commitSaveEdit = async () => {
    if (!editField || !savePath.trim()) return;
    let parsed: unknown = editField.raw;
    try {
      parsed = JSON.parse(editField.raw);
    } catch {
      parsed = editField.raw;
    }
    try {
      const bk = await gtApi.saveEdit(savePath.trim(), editField.path, parsed);
      showToast(`已自动备份 (${bk.id}) 并写入存档`);
      setEditField(null);
      loadBackups();
      inspectSave();
    } catch (e) {
      showToast(String(e));
    }
  };

  const restoreBackup = async (id: string) => {
    try {
      const restored = await gtApi.saveRestore(id);
      showToast(`已还原原存档：${restored}`);
      if (savePath) inspectSave();
    } catch (e) {
      showToast(String(e));
    }
  };

  const searchPlayerPrefs = async () => {
    try {
      const list = await gtApi.playerprefsGames(ppFilter);
      setPpGames(list);
      showToast(`扫描到 ${list.length} 个 Unity 游戏注册表存档`);
    } catch (e) {
      showToast(String(e));
    }
  };

  const openPlayerPref = async (subkey: string) => {
    setPpSelected(subkey);
    try {
      const rows = await gtApi.playerprefsRead(subkey);
      setPpEntries(rows);
    } catch (e) {
      showToast(String(e));
    }
  };

  const commitPpEdit = async () => {
    if (!ppEdit || !ppSelected) return;
    try {
      await gtApi.playerprefsWrite(ppSelected, ppEdit.name, ppEdit.val, ppEdit.kind);
      showToast(`已备份并写入 ${ppEdit.name}`);
      setPpEdit(null);
      openPlayerPref(ppSelected);
    } catch (e) {
      showToast(String(e));
    }
  };

  const findNv = async () => {
    if (!attached) return showToast('请先附加游戏进程');
    if (!nvName.trim()) return showToast('请输入变量名（如 PlayerMoney）');
    setNvBusy(true);
    try {
      const hit = await gtApi.naninovelFind(nvName.trim());
      setNvHit(hit);
      if (hit) {
        setNvVal(hit.value);
        showToast(`找到变量 ${hit.name} = ${hit.value}`);
      } else {
        showToast('未找到该变量（确认游戏运行中且变量已赋值）');
      }
    } catch (e) {
      showToast(String(e));
    } finally {
      setNvBusy(false);
    }
  };

  const writeNv = async () => {
    if (!nvHit) return;
    setNvBusy(true);
    try {
      const back = await gtApi.naninovelWrite(nvHit.name, nvVal);
      setNvHit({ ...nvHit, value: back });
      showToast(`已写入并回读验证：${back}`);
    } catch (e) {
      showToast(String(e));
    } finally {
      setNvBusy(false);
    }
  };

  return (
    <div className="h-full flex flex-col gap-4">
      <div className="flex items-center gap-2 border-b border-[var(--border)]">
        <button
          type="button"
          className="nav-tab"
          aria-selected={subTab === 'save'}
          onClick={() => setSubTab('save')}
        >
          <FileJson size={15} /> 安全存档助手 (JSON / .rpgsave)
        </button>
        <button
          type="button"
          className="nav-tab"
          aria-selected={subTab === 'playerprefs'}
          onClick={() => setSubTab('playerprefs')}
        >
          <Database size={15} /> Unity PlayerPrefs
        </button>
        <button
          type="button"
          className="nav-tab"
          aria-selected={subTab === 'naninovel'}
          onClick={() => setSubTab('naninovel')}
        >
          <Sparkles size={15} /> Naninovel / Unity 变量
        </button>
      </div>

      {/* 子页 1：安全存档助手 */}
      {subTab === 'save' && (
        <div className="flex-1 flex flex-col gap-3 overflow-hidden">
          <div className="card p-3.5 flex flex-wrap items-center gap-2">
            <button type="button" className="btn btn-primary btn-sm" onClick={pickSaveFile}>
              <FolderOpen size={14} /> 选择存档文件
            </button>
            <input
              className="flex-1 min-w-[200px] mono"
              placeholder="存档路径（支持 .json / RPG Maker .rpgsave）"
              value={savePath}
              onChange={(e) => setSavePath(e.target.value)}
            />
            <input
              className="w-44"
              placeholder="搜字段或数值，如 gold"
              value={saveQuery}
              onChange={(e) => setSaveQuery(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && inspectSave()}
            />
            <button type="button" className="btn btn-sm" onClick={inspectSave}>
              <Search size={14} /> 搜索字段
            </button>
          </div>

          <div className="flex-1 grid grid-cols-[1fr_300px] gap-4 overflow-hidden">
            <div className="card table-wrap" tabIndex={0} role="region" aria-label="存档字段表">
              <table className="gt-table">
                <thead>
                  <tr>
                    <th>字段路径 (JSON Pointer)</th>
                    <th className="w-20">类型</th>
                    <th className="w-44 text-right">值（双击修改）</th>
                  </tr>
                </thead>
                <tbody>
                  {saveRes?.matches.map((m) => (
                    <tr key={m.path}>
                      <td className="mono text-[12px]">{m.path}</td>
                      <td className="text-[12px] text-[var(--muted)]">{m.value_type}</td>
                      <td
                        className="mono text-right cursor-text"
                        onDoubleClick={() =>
                          setEditField({ path: m.path, raw: JSON.stringify(m.value) })
                        }
                      >
                        {editField?.path === m.path ? (
                          <input
                            autoFocus
                            className="w-40 mono text-right py-1"
                            value={editField.raw}
                            onChange={(e) => setEditField({ path: m.path, raw: e.target.value })}
                            onBlur={commitSaveEdit}
                            onKeyDown={(e) => e.key === 'Enter' && commitSaveEdit()}
                          />
                        ) : (
                          JSON.stringify(m.value)
                        )}
                      </td>
                    </tr>
                  ))}
                  {!saveRes && (
                    <tr>
                      <td colSpan={3} className="text-center text-[var(--muted)] py-12">
                        选择任意明文 JSON 或 RPG Maker MV (.rpgsave) 存档，搜索如 gold / hp / money，双击即可修改；写入前自动留存备份。
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>

            <div className="card p-3.5 flex flex-col gap-2 overflow-hidden">
              <div className="flex items-center gap-1.5 text-[13px] font-medium">
                <History size={15} className="text-[var(--accent)]" />
                自动备份箱（随时一键还原）
              </div>
              <div className="flex-1 overflow-auto flex flex-col gap-2">
                {backups.map((b) => (
                  <div
                    key={b.id}
                    className="p-2.5 rounded-lg bg-[var(--surface-2)] flex flex-col gap-1"
                  >
                    <div className="mono text-[11px] truncate" title={b.original_path}>
                      {b.original_path}
                    </div>
                    <div className="flex items-center justify-between text-[11px] text-[var(--muted)]">
                      <span>{b.created_at.slice(0, 19).replace('T', ' ')}</span>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => restoreBackup(b.id)}
                      >
                        <RotateCcw size={12} /> 还原
                      </button>
                    </div>
                  </div>
                ))}
                {backups.length === 0 && (
                  <div className="text-[12px] text-[var(--muted)] py-6 text-center">
                    暂无备份。每次修改存档都会自动先备份原文件。
                  </div>
                )}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 子页 2：Unity PlayerPrefs */}
      {subTab === 'playerprefs' && (
        <div className="flex-1 flex flex-col gap-3 overflow-hidden">
          <div className="card p-3.5 flex items-center gap-2">
            <input
              className="w-64"
              placeholder="筛选游戏/开发商名（可留空扫全部）"
              value={ppFilter}
              onChange={(e) => setPpFilter(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && searchPlayerPrefs()}
            />
            <button type="button" className="btn btn-primary btn-sm" onClick={searchPlayerPrefs}>
              <Search size={14} /> 扫描本机 Unity 游戏
            </button>
          </div>
          <div className="flex-1 grid grid-cols-[280px_1fr] gap-4 overflow-hidden">
            <div className="card p-2 overflow-auto flex flex-col gap-1">
              {ppGames.map((g) => (
                <button
                  key={g}
                  type="button"
                  className={`text-left px-2.5 py-2 rounded-lg text-[12px] mono cursor-pointer border-0 ${
                    ppSelected === g
                      ? 'bg-[var(--accent-soft)] text-[var(--accent)]'
                      : 'bg-transparent text-[var(--text)] hover:bg-[var(--surface-2)]'
                  }`}
                  onClick={() => openPlayerPref(g)}
                >
                  {g.replace(/^Software\\/, '')}
                </button>
              ))}
              {ppGames.length === 0 && (
                <div className="text-[12px] text-[var(--muted)] p-4 text-center">
                  点击上方按钮扫描 HKCU\Software 下的 Unity PlayerPrefs
                </div>
              )}
            </div>

            <div className="card table-wrap" tabIndex={0} role="region" aria-label="PlayerPrefs 键值表">
              <table className="gt-table">
                <thead>
                  <tr>
                    <th>键名</th>
                    <th className="w-20">类型</th>
                    <th className="text-right">值（双击编辑）</th>
                  </tr>
                </thead>
                <tbody>
                  {ppEntries.map((e) => (
                    <tr key={e.name}>
                      <td className="mono text-[12px]">{e.name}</td>
                      <td className="text-[12px] text-[var(--muted)]">{e.kind}</td>
                      <td
                        className="mono text-right cursor-text"
                        onDoubleClick={() => setPpEdit({ name: e.name, kind: e.kind, val: e.value })}
                      >
                        {ppEdit?.name === e.name ? (
                          <input
                            autoFocus
                            className="w-40 mono text-right py-1"
                            value={ppEdit.val}
                            onChange={(ev) => setPpEdit({ ...ppEdit, val: ev.target.value })}
                            onBlur={commitPpEdit}
                            onKeyDown={(ev) => ev.key === 'Enter' && commitPpEdit()}
                          />
                        ) : (
                          e.value
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      {/* 子页 3：Naninovel */}
      {subTab === 'naninovel' && (
        <div className="card p-5 max-w-2xl flex flex-col gap-4">
          <div>
            <h2 className="text-[15px] font-medium m-0">Naninovel / Unity Mono 变量改写</h2>
            <p className="text-[12px] text-[var(--muted)] mt-1 mb-0">
              直接按变量名定位内存中的 .NET 字符串字典（支持中文变量名），严格校验 UTF-16 码元同长度防止破坏堆内存。
            </p>
          </div>
          <div className="flex items-center gap-2">
            <input
              className="w-60 mono"
              placeholder="变量名，如 PlayerMoney"
              value={nvName}
              onChange={(e) => setNvName(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && findNv()}
            />
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={!attached || nvBusy}
              onClick={findNv}
            >
              {nvBusy ? '扫描中…' : '查找变量'}
            </button>
          </div>
          {nvHit && (
            <div className="flex flex-wrap items-center gap-2 p-3 rounded-lg bg-[var(--surface-2)]">
              <span className="text-[12px] text-[var(--muted)]">
                条目 <code className="mono">{nvHit.entry}</code> · 当前值{' '}
                <strong className="mono text-[var(--text)]">{nvHit.value}</strong>（{nvHit.utf16_len} UTF-16 码元）
              </span>
              <input
                className="w-40 mono"
                value={nvVal}
                onChange={(e) => setNvVal(e.target.value)}
              />
              <button type="button" className="btn btn-primary btn-sm" disabled={nvBusy} onClick={writeNv}>
                同长度写入
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
