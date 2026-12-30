import { useEffect, useRef, useState } from 'react';
import { RefreshCw, Search, ShieldAlert, X } from 'lucide-react';
import { gtApi, ProcessInfo } from '../api';

interface Props {
  open: boolean;
  onClose: () => void;
  onSelect: (proc: ProcessInfo) => Promise<void>;
}

export default function ProcessPicker({ open, onClose, onSelect }: Props) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const [procs, setProcs] = useState<ProcessInfo[]>([]);
  const [query, setQuery] = useState('');
  const [windowsOnly, setWindowsOnly] = useState(true);
  const [loading, setLoading] = useState(false);
  const [attachingPid, setAttachingPid] = useState<number | null>(null);
  const [err, setErr] = useState('');

  const load = async (wOnly = windowsOnly, q = query) => {
    setLoading(true);
    setErr('');
    try {
      const list = await gtApi.listProcesses(wOnly, q);
      setProcs(list);
    } catch (e) {
      setErr(String(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    const dlg = dialogRef.current;
    if (!dlg) return;
    if (open) {
      if (!dlg.open) dlg.showModal();
      load(windowsOnly, query);
    } else if (dlg.open) {
      dlg.close();
    }
  }, [open]);

  const handleToggleWindows = (next: boolean) => {
    setWindowsOnly(next);
    load(next, query);
  };

  const handlePick = async (p: ProcessInfo) => {
    if (p.anticheat) return;
    setAttachingPid(p.pid);
    setErr('');
    try {
      await onSelect(p);
      onClose();
    } catch (e) {
      setErr(String(e));
    } finally {
      setAttachingPid(null);
    }
  };

  return (
    <dialog
      ref={dialogRef}
      className="gt-dialog"
      aria-labelledby="proc-picker-title"
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
    >
      <div className="flex flex-col max-h-[78vh]">
        <div className="flex items-center justify-between px-5 py-4 border-b border-[var(--border)]">
          <div>
            <h1 id="proc-picker-title" className="text-[15px] font-medium m-0">
              选择正在运行的单机游戏
            </h1>
            <p className="text-[12px] text-[var(--muted)] mt-0.5 mb-0">
              默认只显示可见窗口；含网游反作弊的进程会自动屏蔽防误封
            </p>
          </div>
          <button
            type="button"
            className="btn btn-sm"
            aria-label="关闭窗口"
            onClick={onClose}
          >
            <X size={16} />
          </button>
        </div>

        <div className="px-5 py-3 flex flex-wrap items-center gap-2 border-b border-[var(--border)]">
          <div className="relative flex-1 min-w-[200px]">
            <Search
              size={14}
              className="absolute left-3 top-1/2 -translate-y-1/2 text-[var(--muted)] pointer-events-none"
            />
            <input
              autoFocus
              className="w-full pl-8"
              placeholder="搜游戏窗口名、进程名或 PID…"
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                load(windowsOnly, e.target.value);
              }}
            />
          </div>
          <label className="flex items-center gap-1.5 text-[12px] text-[var(--muted)] cursor-pointer select-none">
            <input
              type="checkbox"
              checked={windowsOnly}
              onChange={(e) => handleToggleWindows(e.target.checked)}
            />
            只看窗口应用
          </label>
          <button
            type="button"
            className="btn btn-sm"
            disabled={loading}
            onClick={() => load(windowsOnly, query)}
          >
            <RefreshCw size={14} className={loading ? 'animate-spin' : ''} />
            刷新
          </button>
        </div>

        {err && (
          <div className="mx-5 mt-3 px-3 py-2 rounded-lg text-[12px] border border-[var(--danger)] text-[var(--danger)]">
            {err}
          </div>
        )}

        <div className="table-wrap flex-1 min-h-[260px]" tabIndex={0} role="region" aria-label="进程列表">
          <table className="gt-table">
            <thead>
              <tr>
                <th>窗口标题 / 游戏名</th>
                <th className="w-40">进程名</th>
                <th className="w-20 text-right">PID</th>
                <th className="w-20 text-right">操作</th>
              </tr>
            </thead>
            <tbody>
              {procs.map((p) => (
                <tr
                  key={p.pid}
                  className={p.anticheat ? 'opacity-60' : 'cursor-pointer'}
                  onDoubleClick={() => handlePick(p)}
                >
                  <td>
                    <div className="font-medium text-[13px] truncate max-w-[230px]" title={p.window_title ?? p.name}>
                      {p.window_title || p.name}
                    </div>
                    {p.anticheat && (
                      <div className="flex items-center gap-1 text-[11px] text-[var(--danger)] mt-0.5">
                        <ShieldAlert size={12} />
                        检测到 {p.anticheat}（已拦截）
                      </div>
                    )}
                  </td>
                  <td className="mono text-[12px] text-[var(--muted)] truncate max-w-[160px]" title={p.name}>
                    {p.name}
                    {p.is_wow64 === true && <span className="ml-1 text-[11px]">(32位)</span>}
                  </td>
                  <td className="mono text-[12px] text-right">{p.pid}</td>
                  <td className="text-right">
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      disabled={!!p.anticheat || attachingPid === p.pid}
                      onClick={() => handlePick(p)}
                    >
                      {attachingPid === p.pid ? '附加中' : '选择'}
                    </button>
                  </td>
                </tr>
              ))}
              {!loading && procs.length === 0 && (
                <tr>
                  <td colSpan={4} className="text-center text-[var(--muted)] py-10">
                    未找到匹配进程，可取消“只看窗口应用”或点击刷新重试
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
      </div>
    </dialog>
  );
}
