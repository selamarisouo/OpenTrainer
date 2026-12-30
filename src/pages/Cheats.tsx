import { useRef, useState } from 'react';
import {
  Download,
  Eye,
  Lock,
  Plus,
  RotateCcw,
  Save,
  Trash2,
  Unlock,
  Upload,
} from 'lucide-react';
import { CheatItem, EngineSnapshot, gtApi } from '../api';

interface Props {
  snap: EngineSnapshot | null;
  onPeekAddr: (addr: string) => void;
  showToast: (m: string) => void;
}

export default function CheatsPage({ snap, onPeekAddr, showToast }: Props) {
  const cheats = snap?.cheats ?? [];
  const attached = !!snap?.attached;

  const [editingVal, setEditingVal] = useState<{ id: string; value: string } | null>(null);
  const [editingName, setEditingName] = useState<{ id: string; name: string } | null>(null);
  const [editingHk, setEditingHk] = useState<{ id: string; hotkey: string } | null>(null);

  // 手动添加地址/指针链弹窗
  const addDlgRef = useRef<HTMLDialogElement>(null);
  const [addName, setAddName] = useState('');
  const [addTarget, setAddTarget] = useState('');
  const [addType, setAddType] = useState('i4');
  const [addHotkey, setAddHotkey] = useState('');

  const openAddDialog = () => {
    setAddName('');
    setAddTarget('');
    setAddType('i4');
    setAddHotkey('');
    addDlgRef.current?.showModal();
  };

  const submitManualAdd = async () => {
    if (!addTarget.trim()) return showToast('请填写十六进制地址或指针链');
    const isPointer = addTarget.includes('+') || addTarget.includes('->');
    try {
      await gtApi.cheatAdd({
        name: addName.trim() || addTarget.trim(),
        addr: isPointer ? undefined : addTarget.trim(),
        pointerExpr: isPointer ? addTarget.trim() : undefined,
        typecode: addType,
        hotkey: addHotkey.trim() || undefined,
      });
      addDlgRef.current?.close();
      showToast('已添加到作弊表');
    } catch (e) {
      showToast(String(e));
    }
  };

  const commitValue = async () => {
    if (!editingVal) return;
    const { id, value } = editingVal;
    setEditingVal(null);
    if (!value.trim()) return;
    try {
      await gtApi.cheatSet(id, value.trim());
    } catch (e) {
      showToast(String(e));
    }
  };

  const commitName = async () => {
    if (!editingName) return;
    const { id, name } = editingName;
    setEditingName(null);
    try {
      await gtApi.cheatUpdate(id, name, undefined);
    } catch (e) {
      showToast(String(e));
    }
  };

  const commitHotkey = async () => {
    if (!editingHk) return;
    const { id, hotkey } = editingHk;
    setEditingHk(null);
    try {
      await gtApi.cheatUpdate(id, undefined, hotkey.trim() || null);
      showToast(hotkey.trim() ? `已绑定全局热键 ${hotkey.trim()}` : '已清除热键');
    } catch (e) {
      showToast(String(e));
    }
  };

  const toggleFreeze = async (c: CheatItem) => {
    try {
      await gtApi.cheatFreeze(c.id, !c.frozen);
    } catch (e) {
      showToast(String(e));
    }
  };

  const undoValue = async (c: CheatItem) => {
    try {
      await gtApi.cheatUndo(c.id);
      showToast(`已还原「${c.name}」为原值 ${c.original_value}`);
    } catch (e) {
      showToast(String(e));
    }
  };

  const removeItem = async (id: string) => {
    try {
      await gtApi.cheatRemove(id);
    } catch (e) {
      showToast(String(e));
    }
  };

  const handleSaveProfile = async () => {
    try {
      await gtApi.packSaveProfile();
      showToast('已保存本游戏配置（下次附加自动载入）');
    } catch (e) {
      showToast(String(e));
    }
  };

  const handleExportPack = async () => {
    try {
      const path = await gtApi.packExportDialog('由 游改工坊 OpenTrainer 导出（零脚本安全格式）', 'local');
      if (path) showToast(`已导出安全修改包：${path}`);
    } catch (e) {
      showToast(String(e));
    }
  };

  const handleImportPack = async () => {
    try {
      const res = await gtApi.packImportDialog(false);
      if (res) showToast(`已导入 ${res.cheats.length} 条数值、${res.patches.length} 条补丁`);
    } catch (e) {
      showToast(String(e));
    }
  };

  return (
    <div className="h-full flex flex-col gap-4">
      <div className="card p-3.5 flex flex-wrap items-center gap-2">
        <button
          type="button"
          data-ui-id="cheat-add-manual"
          className="btn btn-primary btn-sm"
          disabled={!attached}
          onClick={openAddDialog}
        >
          <Plus size={14} /> 手动添加地址/指针
        </button>
        <button
          type="button"
          data-ui-id="cheat-save-profile"
          className="btn btn-sm"
          disabled={!attached || cheats.length === 0}
          onClick={handleSaveProfile}
        >
          <Save size={14} /> 保存配置
        </button>
        <button
          type="button"
          className="btn btn-sm"
          disabled={!attached || cheats.length === 0}
          onClick={handleExportPack}
        >
          <Upload size={14} /> 导出 .gtpack
        </button>
        <button type="button" className="btn btn-sm" onClick={handleImportPack}>
          <Download size={14} /> 导入 .gtpack
        </button>
        <div className="flex-1" />
        <span className="text-[12px] text-[var(--muted)]">
          双击名称、数值或热键可直接编辑；每项均记录修改前原值，随时可一键还原
        </span>
      </div>

      <div className="card flex-1 table-wrap" tabIndex={0} role="region" aria-label="作弊表">
        <table className="gt-table">
          <thead>
            <tr>
              <th className="w-40">名称</th>
              <th>地址 / 指针链</th>
              <th className="w-16">类型</th>
              <th className="w-32 text-right">当前值</th>
              <th className="w-24">原值</th>
              <th className="w-28">全局热键</th>
              <th className="w-20 text-center">锁定</th>
              <th className="text-right">操作</th>
            </tr>
          </thead>
          <tbody>
            {cheats.map((c) => {
              const targetLabel =
                c.kind === 'pointer' && c.pointer
                  ? `${c.pointer.module}+0x${c.pointer.base_offset.toString(16).toUpperCase()}${c.pointer.offsets
                      .map((o) => ` -> [${o >= 0 ? '+' : '-'}0x${Math.abs(o).toString(16).toUpperCase()}]`)
                      .join('')}`
                  : c.addr || '—';

              return (
                <tr key={c.id}>
                  <td onDoubleClick={() => setEditingName({ id: c.id, name: c.name })}>
                    {editingName?.id === c.id ? (
                      <input
                        autoFocus
                        className="w-full py-1"
                        value={editingName.name}
                        onChange={(e) => setEditingName({ id: c.id, name: e.target.value })}
                        onBlur={commitName}
                        onKeyDown={(e) => e.key === 'Enter' && commitName()}
                      />
                    ) : (
                      <span className="font-medium cursor-text">{c.name}</span>
                    )}
                  </td>

                  <td className="mono text-[12px]">
                    <div>{targetLabel}</div>
                    {c.kind === 'pointer' && (
                      <div className="text-[11px] text-[var(--muted)]">
                        实时解析：{c.resolved_addr || '等待游戏初始化'}
                      </div>
                    )}
                  </td>

                  <td className="text-[12px] text-[var(--muted)]">{c.typecode}</td>

                  <td
                    className="mono text-right cursor-text"
                    onDoubleClick={() => setEditingVal({ id: c.id, value: c.value ?? '' })}
                  >
                    {editingVal?.id === c.id ? (
                      <input
                        autoFocus
                        className="w-28 mono text-right py-1"
                        value={editingVal.value}
                        onChange={(e) => setEditingVal({ id: c.id, value: e.target.value })}
                        onBlur={commitValue}
                        onKeyDown={(e) => e.key === 'Enter' && commitValue()}
                      />
                    ) : (
                      <span className={c.changed ? 'text-[var(--danger)] font-medium' : ''}>
                        {c.value ?? '—'}
                      </span>
                    )}
                  </td>

                  <td className="mono text-[12px] text-[var(--muted)]">
                    {c.original_value ?? '—'}
                  </td>

                  <td onDoubleClick={() => setEditingHk({ id: c.id, hotkey: c.hotkey ?? '' })}>
                    {editingHk?.id === c.id ? (
                      <input
                        autoFocus
                        className="w-24 mono py-1"
                        placeholder="如 F1 / Ctrl+1"
                        value={editingHk.hotkey}
                        onChange={(e) => setEditingHk({ id: c.id, hotkey: e.target.value })}
                        onBlur={commitHotkey}
                        onKeyDown={(e) => e.key === 'Enter' && commitHotkey()}
                      />
                    ) : (
                      <span className="mono text-[12px] text-[var(--muted)] cursor-text">
                        {c.hotkey || '双击绑定'}
                      </span>
                    )}
                  </td>

                  <td className="text-center">
                    <button
                      type="button"
                      className={`btn btn-sm ${c.frozen ? 'btn-primary' : ''}`}
                      onClick={() => toggleFreeze(c)}
                    >
                      {c.frozen ? <Lock size={13} /> : <Unlock size={13} />}
                    </button>
                  </td>

                  <td className="text-right">
                    <div className="inline-flex items-center gap-1">
                      {c.original_value && c.value !== c.original_value && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          title={`一键还原到原值 ${c.original_value}`}
                          onClick={() => undoValue(c)}
                        >
                          <RotateCcw size={13} /> 还原
                        </button>
                      )}
                      {(c.resolved_addr || c.addr) && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          title="窥视该地址附近内存"
                          onClick={() => onPeekAddr((c.resolved_addr || c.addr)!)}
                        >
                          <Eye size={13} />
                        </button>
                      )}
                      <button
                        type="button"
                        className="btn btn-sm btn-danger"
                        title="删除条目"
                        onClick={() => removeItem(c.id)}
                      >
                        <Trash2 size={13} />
                      </button>
                    </div>
                  </td>
                </tr>
              );
            })}
            {cheats.length === 0 && (
              <tr>
                <td colSpan={8} className="text-center text-[var(--muted)] py-12">
                  作弊表为空。你可以在「扫描」页双击结果加入，点上方「导入 .gtpack」，或让 AI 通过 gt-ctl.exe 添加。
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>

      {/* 原生 <dialog>：手动添加地址或指针链 */}
      <dialog ref={addDlgRef} className="gt-dialog" aria-labelledby="add-cheat-title">
        <div className="p-5 flex flex-col gap-4">
          <h1 id="add-cheat-title" className="text-[16px] font-medium m-0">
            手动添加地址或指针链
          </h1>
          <div className="flex flex-col gap-3">
            <label className="flex flex-col gap-1 text-[12px] text-[var(--muted)]">
              名称（如 生命值 / 金币）
              <input value={addName} onChange={(e) => setAddName(e.target.value)} placeholder="生命值" />
            </label>
            <label className="flex flex-col gap-1 text-[12px] text-[var(--muted)]">
              地址或模块指针链（例：0x1A2B3C 或 Game.exe+0x1234 -&gt; +0x10 -&gt; +0x28）
              <input
                className="mono"
                value={addTarget}
                onChange={(e) => setAddTarget(e.target.value)}
                placeholder="0x7FF... 或 GameAssembly.dll+0x1234 -> +0x10"
              />
            </label>
            <div className="grid grid-cols-2 gap-3">
              <label className="flex flex-col gap-1 text-[12px] text-[var(--muted)]">
                数据类型
                <select value={addType} onChange={(e) => setAddType(e.target.value)}>
                  {['i4', 'f4', 'f8', 'i8', 'i2', 'i1', 'u4', 'u8'].map((t) => (
                    <option key={t} value={t}>
                      {t}
                    </option>
                  ))}
                </select>
              </label>
              <label className="flex flex-col gap-1 text-[12px] text-[var(--muted)]">
                全局热键（可选）
                <input
                  className="mono"
                  value={addHotkey}
                  onChange={(e) => setAddHotkey(e.target.value)}
                  placeholder="F1 或 Ctrl+F1"
                />
              </label>
            </div>
          </div>
          <div className="flex justify-end gap-2">
            <button type="button" className="btn" onClick={() => addDlgRef.current?.close()}>
              取消
            </button>
            <button type="button" className="btn btn-primary" onClick={submitManualAdd}>
              添加
            </button>
          </div>
        </div>
      </dialog>
    </div>
  );
}
