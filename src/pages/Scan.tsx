import { useEffect, useState } from 'react';
import {
  ArrowDown,
  ArrowUp,
  Eye,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Square,
  Undo2,
} from 'lucide-react';
import {
  EngineSnapshot,
  formatBytes,
  gtApi,
  ModuleInfo,
  ScanProgress,
  ScanResultRow,
} from '../api';

const SCAN_TYPES = [
  { v: 'auto', label: '智能匹配 (整数+浮点)' },
  { v: 'i4', label: '整数 4字节 (i4)' },
  { v: 'f4', label: '单精度浮点 (f4)' },
  { v: 'f8', label: '双精度浮点 (f8)' },
  { v: 'i8', label: '整数 8字节 (i8)' },
  { v: 'i2', label: '整数 2字节 (i2)' },
  { v: 'i1', label: '整数 1字节 (i1)' },
  { v: 'u4', label: '无符号 4字节 (u4)' },
  { v: 'u8', label: '无符号 8字节 (u8)' },
  { v: 'utf8', label: 'UTF-8 文本' },
  { v: 'utf16', label: 'UTF-16 文本' },
];

const FIRST_CONDS = [
  { v: 'exact', label: '精确 / 近似值' },
  { v: 'between', label: '范围介于' },
  { v: 'bigger', label: '大于' },
  { v: 'smaller', label: '小于' },
  { v: 'unknown', label: '未知初始值 (血条模式)' },
];

const NEXT_CONDS = [
  { v: 'exact', label: '等于新值' },
  { v: 'decreased', label: '变小了' },
  { v: 'increased', label: '变大了' },
  { v: 'changed', label: '发生变化' },
  { v: 'unchanged', label: '没有变化' },
  { v: 'between', label: '范围介于' },
  { v: 'bigger', label: '大于' },
  { v: 'smaller', label: '小于' },
];

interface Props {
  snap: EngineSnapshot | null;
  progress: ScanProgress;
  beginnerMode: boolean;
  presetMode: 'number' | 'unknown' | null;
  onClearPreset: () => void;
  onPeekAddr: (addr: string) => void;
  showToast: (m: string) => void;
}

export default function ScanPage({
  snap,
  progress,
  beginnerMode,
  presetMode,
  onClearPreset,
  onPeekAddr,
  showToast,
}: Props) {
  const [scanType, setScanType] = useState('auto');
  const [cond, setCond] = useState('exact');
  const [value, setValue] = useState('');
  const [value2, setValue2] = useState('');
  const [approx, setApprox] = useState('0.5');
  const [alignment, setAlignment] = useState('4');
  const [writableOnly, setWritableOnly] = useState(true);
  const [moduleName, setModuleName] = useState('');
  const [modules, setModules] = useState<ModuleInfo[]>([]);
  const [busy, setBusy] = useState(false);
  const [liveRows, setLiveRows] = useState<ScanResultRow[]>([]);

  const scan = snap?.scan ?? null;
  const attached = !!snap?.attached;
  const hasActiveScan = scan !== null;

  useEffect(() => {
    if (scan?.rows) {
      setLiveRows(scan.rows);
    } else {
      setLiveRows([]);
    }
  }, [scan]);

  useEffect(() => {
    if (attached && !beginnerMode) {
      gtApi.getModules().then(setModules).catch(() => {});
    }
  }, [attached, beginnerMode, snap?.pid]);

  useEffect(() => {
    if (!presetMode) return;
    if (presetMode === 'unknown') {
      setScanType('auto');
      setCond('unknown');
    } else {
      setScanType('auto');
      setCond('exact');
    }
    onClearPreset();
  }, [presetMode, onClearPreset]);

  const parseScalar = (s: string) => {
    const t = s.trim();
    if (scanType === 'utf8' || scanType === 'utf16') return t;
    const n = Number(t);
    return Number.isFinite(n) ? n : t;
  };

  const runFirst = async (overrideCond?: string) => {
    if (!attached) return showToast('请先在顶栏选择并附加一个单机游戏');
    const c = overrideCond ?? cond;
    const payload: Record<string, unknown> = {
      type: beginnerMode ? (c === 'unknown' ? 'i4' : 'auto') : scanType,
      condition: c,
      unknown: c === 'unknown',
      approx: Number(approx) || 0,
      alignment: Number(alignment) || 4,
      writable_only: writableOnly,
      module: moduleName || undefined,
    };

    if (c === 'exact' || c === 'approx' || c === 'bigger' || c === 'smaller') {
      if (!value.trim()) return showToast('请先输入你在游戏里看到的当前数字');
      payload.value = parseScalar(value);
    } else if (c === 'between') {
      if (!value.trim() || !value2.trim()) return showToast('范围扫描请填写最小值和最大值');
      payload.range = [parseScalar(value), parseScalar(value2)];
    }

    setBusy(true);
    try {
      const next = await gtApi.scanFirst(payload);
      if (next.scan?.mode === 'unknown_snapshot') {
        showToast(`未知初值快照已建立（${formatBytes(next.scan.snapshot_bytes)}），请回游戏变动数值后点击“变小了/变大了”`);
        setCond('decreased');
      } else {
        showToast(`首扫完成：找到 ${next.scan?.count ?? 0} 个候选地址`);
        setCond('exact');
      }
    } catch (e) {
      showToast(String(e));
    } finally {
      setBusy(false);
    }
  };

  const runNext = async (overrideCond?: string) => {
    if (!hasActiveScan) return showToast('请先做首次扫描');
    const c = overrideCond ?? cond;
    const payload: Record<string, unknown> = {
      condition: c,
      approx: Number(approx) || 0,
    };
    if (c === 'exact' || c === 'approx' || c === 'bigger' || c === 'smaller') {
      if (!value.trim()) return showToast('请填入变动后的新数字');
      payload.value = parseScalar(value);
    } else if (c === 'between') {
      if (!value.trim() || !value2.trim()) return showToast('请填写范围的最小值和最大值');
      payload.range = [parseScalar(value), parseScalar(value2)];
    }
    setBusy(true);
    try {
      const next = await gtApi.scanNext(payload);
      showToast(`第 ${next.scan?.round ?? 2} 轮筛选完成：剩余 ${next.scan?.count ?? 0} 个候选`);
    } catch (e) {
      showToast(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleUndo = async () => {
    try {
      await gtApi.scanUndo();
      showToast('已撤回上一轮筛选');
    } catch (e) {
      showToast(String(e));
    }
  };

  const handleReset = async () => {
    await gtApi.scanReset();
    setCond('exact');
    setValue('');
    setValue2('');
  };

  const handleRefreshRows = async () => {
    try {
      const rows = await gtApi.scanRefreshRows(200);
      setLiveRows(rows);
    } catch (e) {
      showToast(String(e));
    }
  };

  const addToCheats = async (row: ScanResultRow) => {
    try {
      await gtApi.cheatAdd({
        name: `数值 (${row.typecode})`,
        addr: row.addr,
        typecode: row.typecode,
      });
      showToast(`已加入作弊表：${row.addr}`);
    } catch (e) {
      showToast(String(e));
    }
  };

  const needValueInput = ['exact', 'approx', 'bigger', 'smaller', 'between'].includes(cond);

  return (
    <div className="h-full flex flex-col gap-4">
      {/* 扫描控制卡片 */}
      <div className="card p-4 flex flex-col gap-3">
        {beginnerMode ? (
          <div className="flex flex-wrap items-center gap-2">
            {!hasActiveScan ? (
              <>
                <input
                  data-ui-id="scan-value-input"
                  className="w-44 mono"
                  placeholder="输入屏幕上的数字，如 100"
                  value={value}
                  onChange={(e) => setValue(e.target.value)}
                  onKeyDown={(e) => e.key === 'Enter' && runFirst('exact')}
                />
                <button
                  type="button"
                  data-ui-id="scan-first-smart"
                  className="btn btn-primary"
                  disabled={busy || !attached}
                  onClick={() => runFirst('exact')}
                >
                  <Search size={15} />
                  智能搜索数字
                </button>
                <button
                  type="button"
                  data-ui-id="scan-first-unknown"
                  className="btn"
                  disabled={busy || !attached}
                  onClick={() => runFirst('unknown')}
                >
                  没数字？建血条快照
                </button>
              </>
            ) : (
              <>
                <input
                  data-ui-id="scan-value-input"
                  className="w-40 mono"
                  placeholder="变动后的新数字"
                  value={value}
                  onChange={(e) => setValue(e.target.value)}
                  onKeyDown={(e) => e.key === 'Enter' && runNext('exact')}
                />
                <button
                  type="button"
                  data-ui-id="scan-next-exact"
                  className="btn btn-primary"
                  disabled={busy}
                  onClick={() => runNext('exact')}
                >
                  筛选新数字
                </button>
                <button type="button" className="btn" disabled={busy} onClick={() => runNext('decreased')}>
                  <ArrowDown size={14} /> 变小了
                </button>
                <button type="button" className="btn" disabled={busy} onClick={() => runNext('increased')}>
                  <ArrowUp size={14} /> 变大了
                </button>
                <button type="button" className="btn" disabled={busy} onClick={() => runNext('changed')}>
                  变了
                </button>
                <button type="button" className="btn" disabled={busy} onClick={() => runNext('unchanged')}>
                  没变
                </button>
              </>
            )}

            <div className="flex-1" />
            {scan?.can_undo && (
              <button type="button" className="btn btn-sm" disabled={busy} onClick={handleUndo}>
                <Undo2 size={14} /> 撤回一步
              </button>
            )}
            {hasActiveScan && (
              <button type="button" className="btn btn-sm" disabled={busy} onClick={handleReset}>
                <RotateCcw size={14} /> 重新开始
              </button>
            )}
          </div>
        ) : (
          <div className="flex flex-col gap-2.5">
            <div className="flex flex-wrap items-center gap-2">
              <select
                data-ui-id="scan-type-select"
                value={scanType}
                disabled={hasActiveScan}
                onChange={(e) => setScanType(e.target.value)}
              >
                {SCAN_TYPES.map((t) => (
                  <option key={t.v} value={t.v}>
                    {t.label}
                  </option>
                ))}
              </select>

              <select
                data-ui-id="scan-cond-select"
                value={cond}
                onChange={(e) => setCond(e.target.value)}
              >
                {(hasActiveScan ? NEXT_CONDS : FIRST_CONDS).map((c) => (
                  <option key={c.v} value={c.v}>
                    {c.label}
                  </option>
                ))}
              </select>

              {needValueInput && (
                <input
                  data-ui-id="scan-value-input"
                  className="w-40 mono"
                  placeholder={cond === 'between' ? '最小值' : '目标值'}
                  value={value}
                  onChange={(e) => setValue(e.target.value)}
                  onKeyDown={(e) => e.key === 'Enter' && (hasActiveScan ? runNext() : runFirst())}
                />
              )}
              {cond === 'between' && (
                <input
                  className="w-36 mono"
                  placeholder="最大值"
                  value={value2}
                  onChange={(e) => setValue2(e.target.value)}
                />
              )}

              {!hasActiveScan ? (
                <button
                  type="button"
                  data-ui-id="scan-first-btn"
                  className="btn btn-primary"
                  disabled={busy || !attached}
                  onClick={() => runFirst()}
                >
                  <Search size={15} /> 首次扫描
                </button>
              ) : (
                <button
                  type="button"
                  data-ui-id="scan-next-btn"
                  className="btn btn-primary"
                  disabled={busy}
                  onClick={() => runNext()}
                >
                  再次筛选
                </button>
              )}

              {busy && (
                <button
                  type="button"
                  className="btn btn-danger btn-sm"
                  onClick={() => gtApi.scanCancel()}
                >
                  <Square size={13} /> 中断
                </button>
              )}

              <div className="flex-1" />
              {scan?.can_undo && (
                <button type="button" className="btn btn-sm" disabled={busy} onClick={handleUndo}>
                  <Undo2 size={14} /> 撤销筛选
                </button>
              )}
              {hasActiveScan && (
                <button type="button" className="btn btn-sm" disabled={busy} onClick={handleReset}>
                  <RotateCcw size={14} /> 重置
                </button>
              )}
            </div>

            {!hasActiveScan && (
              <div className="flex flex-wrap items-center gap-3 text-[12px] text-[var(--muted)]">
                <label className="flex items-center gap-1.5">
                  浮点容差
                  <input
                    className="w-16 mono py-1"
                    value={approx}
                    onChange={(e) => setApprox(e.target.value)}
                  />
                </label>
                <label className="flex items-center gap-1.5">
                  对齐
                  <select
                    className="py-1"
                    value={alignment}
                    onChange={(e) => setAlignment(e.target.value)}
                  >
                    {['1', '2', '4', '8'].map((a) => (
                      <option key={a} value={a}>
                        {a}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="flex items-center gap-1.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={writableOnly}
                    onChange={(e) => setWritableOnly(e.target.checked)}
                  />
                  仅扫可写内存
                </label>
                <label className="flex items-center gap-1.5">
                  限定模块
                  <select
                    className="py-1 max-w-[200px]"
                    value={moduleName}
                    onChange={(e) => setModuleName(e.target.value)}
                  >
                    <option value="">全部内存区域</option>
                    {modules.map((m) => (
                      <option key={m.base_hex} value={m.name}>
                        {m.name}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
            )}
          </div>
        )}

        {/* 进度条或当前轮次摘要 */}
        {busy || progress.active ? (
          <div className="flex flex-col gap-1.5">
            <div className="flex items-center justify-between text-[12px] text-[var(--muted)]">
              <span>{progress.phase || '正在扫描…'}</span>
              <span className="mono">
                {progress.percent}% · 命中 {progress.found.toLocaleString()}
              </span>
            </div>
            <div className="progress-track">
              <div className="progress-fill" style={{ width: `${progress.percent}%` }} />
            </div>
          </div>
        ) : (
          <div className="flex items-center justify-between text-[12px] text-[var(--muted)]">
            <span>
              {!scan
                ? '提示：先在游戏里看一眼当前数值，搜索后回游戏变动一次，再回来筛选即可快速收敛。'
                : scan.mode === 'unknown_snapshot'
                ? `未知初值快照已就绪（${formatBytes(scan.snapshot_bytes)}）：请回游戏触发数值变化，然后点「变小了 / 变大了 / 变了」。`
                : `第 ${scan.round} 轮 · 类型 ${scan.scan_type} · 共 ${scan.count.toLocaleString()} 个候选${
                    scan.truncated ? '（已达 200 万上限，建议继续筛选）' : ''
                  }`}
            </span>
            {scan?.mode === 'candidates' && scan.count > 0 && (
              <button type="button" className="btn btn-sm" onClick={handleRefreshRows}>
                <RefreshCw size={13} /> 刷新数值
              </button>
            )}
          </div>
        )}
      </div>

      {/* 结果表 */}
      <div
        className="card flex-1 table-wrap"
        tabIndex={0}
        role="region"
        aria-label="扫描候选结果表"
      >
        <table className="gt-table">
          <thead>
            <tr>
              <th className="w-44">内存地址</th>
              <th className="w-20">类型</th>
              <th className="w-36 text-right">当前值</th>
              <th className="w-36 text-right">上轮值</th>
              <th className="text-right">操作</th>
            </tr>
          </thead>
          <tbody>
            {liveRows.map((r) => (
              <tr
                key={`${r.addr}_${r.typecode}`}
                onDoubleClick={() => addToCheats(r)}
              >
                <td className="mono">{r.addr}</td>
                <td className="text-[12px] text-[var(--muted)]">{r.typecode}</td>
                <td
                  className={`mono text-right ${
                    r.changed ? 'text-[var(--danger)] font-medium' : ''
                  }`}
                >
                  {r.value}
                </td>
                <td className="mono text-right text-[var(--muted)]">{r.prev}</td>
                <td className="text-right">
                  <div className="inline-flex items-center gap-1.5">
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      onClick={() => addToCheats(r)}
                    >
                      <Plus size={13} /> 作弊表
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      title="查看该地址前后邻近内存，顺藤摸瓜找蓝量/金币"
                      onClick={() => onPeekAddr(r.addr)}
                    >
                      <Eye size={13} /> 窥视附近
                    </button>
                  </div>
                </td>
              </tr>
            ))}
            {liveRows.length === 0 && (
              <tr>
                <td colSpan={5} className="text-center text-[var(--muted)] py-12">
                  {scan?.mode === 'unknown_snapshot'
                    ? '快照已就绪，请回游戏让血条/体力变化后，点击上方「变小了」或「变大了」'
                    : '首扫结果将显示在这里（双击任意行加入作弊表，或点「窥视附近」看周围属性）'}
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
