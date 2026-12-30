import { useEffect, useState } from 'react';
import {
  Code2,
  Eye,
  GitBranch,
  Plus,
  RefreshCw,
  RotateCcw,
  Trash2,
} from 'lucide-react';
import {
  EngineSnapshot,
  gtApi,
  PeekResult,
  PointerChain,
  PointerResolveResult,
} from '../api';

interface Props {
  snap: EngineSnapshot | null;
  initialPeekAddr: string;
  showToast: (m: string) => void;
}

export default function InspectorPage({ snap, initialPeekAddr, showToast }: Props) {
  const attached = !!snap?.attached;
  const patches = snap?.patches ?? [];

  const [subTab, setSubTab] = useState<'peek' | 'pointer' | 'patch'>('peek');

  // 邻近内存窥视状态
  const [peekAddr, setPeekAddr] = useState('');
  const [peekRes, setPeekRes] = useState<PeekResult | null>(null);
  const [showHex, setShowHex] = useState(false);

  // 指针解析与扫描状态
  const [ptrExpr, setPtrExpr] = useState('');
  const [ptrTrace, setPtrTrace] = useState<PointerResolveResult | null>(null);
  const [ptrScanTarget, setPtrScanTarget] = useState('');
  const [ptrHits, setPtrHits] = useState<{ expr: string; chain: PointerChain }[]>([]);
  const [ptrBusy, setPtrBusy] = useState(false);

  // AOB 代码补丁表单
  const [pName, setPName] = useState('');
  const [pModule, setPModule] = useState('');
  const [pPattern, setPPattern] = useState('');
  const [pExpected, setPExpected] = useState('');
  const [pBytes, setPBytes] = useState('90 90 90 90');
  const [pHotkey, setPHotkey] = useState('');
  const [pBusy, setPBusy] = useState(false);

  useEffect(() => {
    if (initialPeekAddr) {
      setPeekAddr(initialPeekAddr);
      setPtrScanTarget(initialPeekAddr);
      setSubTab('peek');
      doPeek(initialPeekAddr);
    }
  }, [initialPeekAddr]);

  const doPeek = async (target = peekAddr) => {
    if (!target.trim()) return showToast('请输入十六进制地址');
    try {
      const res = await gtApi.memPeek(target.trim(), 64, 192);
      setPeekRes(res);
    } catch (e) {
      showToast(String(e));
    }
  };

  const addNeighbor = async (addr: string, offsetLabel: string, typecode: string) => {
    try {
      await gtApi.cheatAdd({
        name: `邻近 ${offsetLabel} (${typecode})`,
        addr,
        typecode,
      });
      showToast(`已将 ${addr} (${typecode}) 加入作弊表`);
    } catch (e) {
      showToast(String(e));
    }
  };

  const resolvePtr = async () => {
    if (!ptrExpr.trim()) return;
    try {
      const res = await gtApi.pointerResolve(ptrExpr.trim());
      setPtrTrace(res);
    } catch (e) {
      showToast(String(e));
    }
  };

  const scanPtr = async () => {
    if (!ptrScanTarget.trim()) return showToast('请输入需要找静态指针的目标地址');
    setPtrBusy(true);
    try {
      const hits = await gtApi.pointerScan(ptrScanTarget.trim(), 0x1000, 2);
      setPtrHits(hits);
      showToast(`静态指针扫描完成：命中 ${hits.length} 条候选指针链`);
    } catch (e) {
      showToast(String(e));
    } finally {
      setPtrBusy(false);
    }
  };

  const addPatch = async () => {
    if (!pPattern.trim() || !pBytes.trim()) return showToast('请填写 AOB 特征码和替换字节');
    setPBusy(true);
    try {
      await gtApi.patchAdd({
        name: pName.trim() || '代码补丁',
        module: pModule.trim() || undefined,
        pattern: pPattern.trim(),
        expectedBytes: pExpected.trim() || undefined,
        patchBytes: pBytes.trim(),
        enableNow: true,
        hotkey: pHotkey.trim() || undefined,
      });
      showToast('补丁已校验并生效（原字节已自动备份）');
      setPName('');
      setPPattern('');
      setPExpected('');
    } catch (e) {
      showToast(String(e));
    } finally {
      setPBusy(false);
    }
  };

  return (
    <div className="h-full flex flex-col gap-4">
      <div className="flex items-center gap-2 border-b border-[var(--border)]">
        <button
          type="button"
          className="nav-tab"
          aria-selected={subTab === 'peek'}
          onClick={() => setSubTab('peek')}
        >
          <Eye size={15} /> 邻近内存窥视 (结构体雷达)
        </button>
        <button
          type="button"
          className="nav-tab"
          aria-selected={subTab === 'pointer'}
          onClick={() => setSubTab('pointer')}
        >
          <GitBranch size={15} /> 模块指针链
        </button>
        <button
          type="button"
          className="nav-tab"
          aria-selected={subTab === 'patch'}
          onClick={() => setSubTab('patch')}
        >
          <Code2 size={15} /> AOB 代码补丁 ({patches.length})
        </button>
      </div>

      {/* 子页 1：邻近内存窥视 */}
      {subTab === 'peek' && (
        <div className="flex-1 flex flex-col gap-3 overflow-hidden">
          <div className="card p-3.5 flex flex-wrap items-center gap-2">
            <input
              className="w-52 mono"
              placeholder="输入中心地址，如 0x1A2B3C"
              value={peekAddr}
              onChange={(e) => setPeekAddr(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && doPeek()}
            />
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={!attached}
              onClick={() => doPeek()}
            >
              <RefreshCw size={14} /> 窥视 / 刷新差分
            </button>
            <label className="flex items-center gap-1.5 text-[12px] text-[var(--muted)] cursor-pointer ml-2">
              <input
                type="checkbox"
                checked={showHex}
                onChange={(e) => setShowHex(e.target.checked)}
              />
              显示原始 Hex 视图
            </label>
            <div className="flex-1" />
            <span className="text-[12px] text-[var(--muted)]">
              连点“刷新差分”会用红色标出正在跳动的邻近属性，方便顺手找蓝量/体力/金币
            </span>
          </div>

          {showHex && peekRes && (
            <div className="card p-3 max-h-44 overflow-auto mono text-[12px]">
              {peekRes.hex_lines.map((l) => (
                <div key={l.addr} className="flex gap-4 whitespace-pre">
                  <span className="text-[var(--muted)]">{l.addr}</span>
                  <span className="w-12 text-[var(--muted)]">{l.rel_offset}</span>
                  <span>{l.hex}</span>
                  <span className="text-[var(--muted)]">{l.ascii}</span>
                </div>
              ))}
            </div>
          )}

          <div className="card flex-1 table-wrap" tabIndex={0} role="region" aria-label="邻近内存解码表">
            <table className="gt-table">
              <thead>
                <tr>
                  <th className="w-24">相对偏移</th>
                  <th className="w-40">绝对地址</th>
                  <th className="w-28 text-right">i4 (整数)</th>
                  <th className="w-28 text-right">f4 (单精度)</th>
                  <th className="w-28 text-right">f8 (双精度)</th>
                  <th className="text-right">快速加入作弊表</th>
                </tr>
              </thead>
              <tbody>
                {peekRes?.slots.map((s) => (
                  <tr
                    key={s.addr}
                    className={s.offset === 0 ? 'bg-[var(--accent-soft)]/30' : ''}
                  >
                    <td className="mono text-[12px] font-medium">{s.offset_label}</td>
                    <td className="mono text-[12px] text-[var(--muted)]">{s.addr}</td>
                    <td className={`mono text-right ${s.changed ? 'text-[var(--danger)] font-medium' : ''}`}>
                      {s.i4 ?? '—'}
                    </td>
                    <td className={`mono text-right ${s.changed ? 'text-[var(--danger)] font-medium' : ''}`}>
                      {s.f4 ?? '—'}
                    </td>
                    <td className="mono text-right text-[var(--muted)]">{s.f8 ?? '—'}</td>
                    <td className="text-right">
                      <div className="inline-flex gap-1">
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => addNeighbor(s.addr, s.offset_label, 'i4')}
                        >
                          <Plus size={12} /> i4
                        </button>
                        {s.f4 !== null && (
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() => addNeighbor(s.addr, s.offset_label, 'f4')}
                          >
                            <Plus size={12} /> f4
                          </button>
                        )}
                      </div>
                    </td>
                  </tr>
                ))}
                {!peekRes && (
                  <tr>
                    <td colSpan={6} className="text-center text-[var(--muted)] py-12">
                      输入一个已找到的地址（或从扫描/作弊表点「窥视附近」），查看它前后 256 字节内的相邻属性
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 子页 2：模块指针链 */}
      {subTab === 'pointer' && (
        <div className="flex-1 flex flex-col gap-4 overflow-auto">
          <div className="card p-4 flex flex-col gap-3">
            <div className="text-[14px] font-medium">验证多级指针链</div>
            <div className="flex flex-wrap gap-2">
              <input
                className="flex-1 min-w-[260px] mono"
                placeholder="GameAssembly.dll+0x024A1C80 -> +0xB8 -> +0x28"
                value={ptrExpr}
                onChange={(e) => setPtrExpr(e.target.value)}
              />
              <button type="button" className="btn btn-primary btn-sm" disabled={!attached} onClick={resolvePtr}>
                解析验证
              </button>
            </div>
            {ptrTrace && (
              <div className="text-[12px] mono p-3 rounded-lg bg-[var(--surface-2)] flex flex-col gap-1">
                <div>
                  状态：{ptrTrace.ok ? `有效 -> ${ptrTrace.final_addr}` : `失败：${ptrTrace.error}`}
                </div>
                {ptrTrace.steps.map((st, idx) => (
                  <div key={idx} className="text-[var(--muted)]">
                    {st.label}: {st.addr} {st.deref_value ? `=> ${st.deref_value}` : ''}
                  </div>
                ))}
              </div>
            )}
          </div>

          <div className="card p-4 flex-1 flex flex-col gap-3">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-[14px] font-medium">轻量级静态指针扫描（1~2 级）</span>
              <input
                className="w-48 mono"
                placeholder="目标动态地址 0x..."
                value={ptrScanTarget}
                onChange={(e) => setPtrScanTarget(e.target.value)}
              />
              <button
                type="button"
                className="btn btn-primary btn-sm"
                disabled={!attached || ptrBusy}
                onClick={scanPtr}
              >
                {ptrBusy ? '扫描模块静态区中…' : '扫描静态指针'}
              </button>
            </div>
            <div className="table-wrap flex-1" tabIndex={0} role="region" aria-label="指针扫描结果">
              <table className="gt-table">
                <thead>
                  <tr>
                    <th>候选指针链（重启游戏后仍有效）</th>
                    <th className="w-32 text-right">操作</th>
                  </tr>
                </thead>
                <tbody>
                  {ptrHits.map((h, i) => (
                    <tr key={i}>
                      <td className="mono text-[12px]">{h.expr}</td>
                      <td className="text-right">
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={async () => {
                            try {
                              await gtApi.cheatAdd({
                                name: '指针项',
                                pointerExpr: h.expr,
                                typecode: 'i4',
                              });
                              showToast('已作为持久化指针加入作弊表');
                            } catch (e) {
                              showToast(String(e));
                            }
                          }}
                        >
                          <Plus size={12} /> 加作弊表
                        </button>
                      </td>
                    </tr>
                  ))}
                  {ptrHits.length === 0 && (
                    <tr>
                      <td colSpan={2} className="text-center text-[var(--muted)] py-8">
                        输入动态地址开始扫描，可找出模块静态基址指向该地址的持久化指针链
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      {/* 子页 3：AOB 代码补丁 */}
      {subTab === 'patch' && (
        <div className="flex-1 flex flex-col gap-4 overflow-hidden">
          <div className="card p-4 flex flex-col gap-3">
            <div className="flex items-center justify-between">
              <span className="text-[14px] font-medium">新增 AOB 代码补丁（自动校验原字节 + 支持一键还原）</span>
              <button
                type="button"
                className="btn btn-sm btn-danger"
                disabled={!attached || patches.every((p) => !p.enabled)}
                onClick={async () => {
                  try {
                    const n = await gtApi.patchRestoreAll();
                    showToast(`已安全还原 ${n} 项代码补丁`);
                  } catch (e) {
                    showToast(String(e));
                  }
                }}
              >
                <RotateCcw size={13} /> 一键还原全部补丁
              </button>
            </div>
            <div className="grid grid-cols-[repeat(auto-fit,minmax(180px,1fr))] gap-2">
              <input placeholder="补丁名称（如 受击不扣血）" value={pName} onChange={(e) => setPName(e.target.value)} />
              <input className="mono" placeholder="限定模块（可选，如 Game.exe）" value={pModule} onChange={(e) => setPModule(e.target.value)} />
              <input className="mono" placeholder="AOB 特征码，如 F3 0F 5C C1 ??" value={pPattern} onChange={(e) => setPPattern(e.target.value)} />
              <input className="mono" placeholder="预期原字节校验（可选）" value={pExpected} onChange={(e) => setPExpected(e.target.value)} />
              <input className="mono" placeholder="替换字节，如 90 90 90 90" value={pBytes} onChange={(e) => setPBytes(e.target.value)} />
              <div className="flex gap-2">
                <input className="mono w-24" placeholder="热键 F2" value={pHotkey} onChange={(e) => setPHotkey(e.target.value)} />
                <button
                  type="button"
                  className="btn btn-primary btn-sm flex-1"
                  disabled={!attached || pBusy}
                  onClick={addPatch}
                >
                  应用补丁
                </button>
              </div>
            </div>
          </div>

          <div className="card flex-1 table-wrap" tabIndex={0} role="region" aria-label="代码补丁表">
            <table className="gt-table">
              <thead>
                <tr>
                  <th>名称</th>
                  <th>地址</th>
                  <th>原字节 → 补丁字节</th>
                  <th className="w-20">热键</th>
                  <th className="w-20">状态</th>
                  <th className="text-right">操作</th>
                </tr>
              </thead>
              <tbody>
                {patches.map((p) => (
                  <tr key={p.id}>
                    <td className="font-medium">{p.name}</td>
                    <td className="mono text-[12px] text-[var(--muted)]">{p.resolved_addr || '未解析'}</td>
                    <td className="mono text-[12px]">
                      {p.original_bytes || '?'} → {p.patch_bytes}
                    </td>
                    <td className="mono text-[12px] text-[var(--muted)]">{p.hotkey || '—'}</td>
                    <td className={p.enabled ? 'text-[var(--accent)] font-medium' : 'text-[var(--muted)]'}>
                      {p.enabled ? '已生效' : '已还原'}
                    </td>
                    <td className="text-right">
                      <div className="inline-flex gap-1.5">
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={async () => {
                            try {
                              await gtApi.patchToggle(p.id, !p.enabled);
                            } catch (e) {
                              showToast(String(e));
                            }
                          }}
                        >
                          {p.enabled ? '还原' : '启用'}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm btn-danger"
                          onClick={() => gtApi.patchRemove(p.id).catch((e) => showToast(String(e)))}
                        >
                          <Trash2 size={13} />
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
                {patches.length === 0 && (
                  <tr>
                    <td colSpan={6} className="text-center text-[var(--muted)] py-10">
                      暂无代码补丁。补丁写入前必须通过特征码唯一性与原字节校验，退出软件时默认自动还原原字节。
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
          </div>
        </div>
      )}
    </div>
  );
}
