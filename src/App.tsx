import { useCallback, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import {
  Compass,
  Eye,
  Gamepad2,
  ListChecks,
  Pause,
  Play,
  PowerOff,
  Search,
  Settings,
  Wrench,
} from 'lucide-react';
import { EngineSnapshot, gtApi, ProcessInfo, ScanProgress, TabId } from './api';
import { setupRemoteUiBridge } from './remoteUiBridge';
import ProcessPicker from './components/ProcessPicker';
import HomeWizard from './pages/HomeWizard';
import ScanPage from './pages/Scan';
import CheatsPage from './pages/Cheats';
import InspectorPage from './pages/Inspector';
import EnginesPage from './pages/Engines';
import SettingsPage from './pages/Settings';

const NAV_TABS: { id: TabId; label: string; icon: typeof Compass }[] = [
  { id: 'home', label: '向导首页', icon: Compass },
  { id: 'scan', label: '数值扫描', icon: Search },
  { id: 'cheats', label: '作弊表', icon: ListChecks },
  { id: 'inspector', label: '窥视与补丁', icon: Eye },
  { id: 'engines', label: '引擎与存档', icon: Wrench },
  { id: 'settings', label: '设置', icon: Settings },
];

export default function App() {
  const [tab, setTab] = useState<TabId>('home');
  const [snap, setSnap] = useState<EngineSnapshot | null>(null);
  const [progress, setProgress] = useState<ScanProgress>({
    active: false,
    phase: '',
    scanned_bytes: 0,
    total_bytes: 0,
    found: 0,
    percent: 0,
  });
  const [pickerOpen, setPickerOpen] = useState(false);
  const [toast, setToast] = useState('');
  const [peekJumpAddr, setPeekJumpAddr] = useState('');
  const [scanPreset, setScanPreset] = useState<'number' | 'unknown' | null>(null);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => {
      setToast((cur) => (cur === msg ? '' : cur));
    }, 3200);
  }, []);

  const beginnerMode = snap?.settings.beginner_mode ?? true;

  // 启动加载初始快照 + 订阅 Rust 后端实时事件广播（实现与 gt-ctl.exe 100% 实时同步）
  useEffect(() => {
    gtApi.getSnapshot().then(setSnap).catch(() => {});
    gtApi.reportUiReady().catch(() => {});

    let unState: (() => void) | null = null;
    let unProg: (() => void) | null = null;
    let unToast: (() => void) | null = null;

    listen<EngineSnapshot>('gt-state-changed', (ev) => {
      setSnap(ev.payload);
      if (!ev.payload.scan_progress.active) {
        setProgress((p) => (p.active ? { ...p, active: false } : p));
      }
    }).then((fn) => {
      unState = fn;
    });

    listen<ScanProgress>('gt-scan-progress', (ev) => {
      setProgress(ev.payload);
    }).then((fn) => {
      unProg = fn;
    });

    listen<string>('gt-toast', (ev) => {
      showToast(ev.payload);
    }).then((fn) => {
      unToast = fn;
    });

    const unBridge = setupRemoteUiBridge((targetTab) => setTab(targetTab));

    return () => {
      unState?.();
      unProg?.();
      unToast?.();
      unBridge();
    };
  }, [showToast]);

  // 同步 UI 上下文镜像给 gt-ctl status 查询
  useEffect(() => {
    gtApi
      .updateUiSnapshot({
        active_tab: tab,
        beginner_mode: beginnerMode,
        busy: progress.active,
        status_text: snap?.attached
          ? `${snap.window_title || snap.process_name} (PID ${snap.pid})`
          : '未附加游戏',
      })
      .catch(() => {});
  }, [tab, beginnerMode, progress.active, snap?.attached, snap?.pid, snap?.process_name, snap?.window_title]);

  const handleSelectProcess = async (proc: ProcessInfo) => {
    const next = await gtApi.attach({ pid: proc.pid });
    setSnap(next);
    showToast(`已附加 ${proc.window_title || proc.name}`);
  };

  const handleDetach = async () => {
    try {
      const next = await gtApi.detach();
      setSnap(next);
      showToast('已安全断开进程');
    } catch (e) {
      showToast(String(e));
    }
  };

  const handleTogglePause = async () => {
    try {
      const next = snap?.suspended ? await gtApi.resume() : await gtApi.pause();
      setSnap(next);
      showToast(next.suspended ? '已暂停游戏' : '已恢复游戏运行');
    } catch (e) {
      showToast(String(e));
    }
  };

  const handleToggleMode = async () => {
    if (!snap) return;
    try {
      await gtApi.updateSettings({
        ...snap.settings,
        beginner_mode: !snap.settings.beginner_mode,
      });
    } catch (e) {
      showToast(String(e));
    }
  };

  const handlePeekAddr = (addr: string) => {
    setPeekJumpAddr(addr);
    setTab('inspector');
  };

  const handleQuickMode = (mode: 'number' | 'unknown') => {
    setScanPreset(mode);
    setTab('scan');
  };

  const attached = !!snap?.attached;

  return (
    <div className="h-full flex flex-col">
      {/* 顶栏 */}
      <header className="flex flex-wrap items-center gap-2.5 px-4 py-2.5 bg-[var(--surface)] border-b border-[var(--border)]">
        <div className="flex items-center gap-2 mr-2">
          <div className="w-7 h-7 rounded-lg bg-[var(--accent)] text-white grid place-items-center text-[12px] font-medium">
            OT
          </div>
          <span className="text-[15px] font-medium">游改工坊</span>
          <span className="text-[11px] text-[var(--muted)] mono">OpenTrainer</span>
        </div>

        <button
          type="button"
          data-ui-id="topbar-select-process"
          className={`btn btn-sm ${attached ? '' : 'btn-primary'}`}
          onClick={() => setPickerOpen(true)}
        >
          <Gamepad2 size={15} />
          {attached
            ? `${snap?.window_title || snap?.process_name} (${snap?.pid})`
            : '选择游戏进程…'}
        </button>

        {attached && (
          <>
            <button
              type="button"
              data-ui-id="topbar-pause-toggle"
              className="btn btn-sm"
              title="暂停或恢复目标游戏进程，方便精准抓取瞬时数值"
              onClick={handleTogglePause}
            >
              {snap?.suspended ? <Play size={14} /> : <Pause size={14} />}
              {snap?.suspended ? '恢复游戏' : '暂停游戏'}
            </button>
            <button
              type="button"
              data-ui-id="topbar-detach"
              className="btn btn-sm"
              onClick={handleDetach}
            >
              <PowerOff size={14} /> 断开
            </button>
          </>
        )}

        <div className="flex-1" />

        {attached && (
          <div className="hidden md:flex items-center gap-2 text-[12px] text-[var(--muted)]">
            {snap?.readonly && (
              <span className="text-[var(--warn)] font-medium">只读(需管理员)</span>
            )}
            <span className="nums">锁定 {snap?.frozen_count ?? 0}</span>
            <span>·</span>
            <span className="nums">补丁 {snap?.active_patch_count ?? 0}</span>
          </div>
        )}

        <button
          type="button"
          data-ui-id="topbar-mode-toggle"
          className="btn btn-sm"
          onClick={handleToggleMode}
        >
          {beginnerMode ? '当前：新手模式' : '当前：专家模式'}
        </button>
      </header>

      {/* 单行导航页签（保持全部页面挂载，切换不丢扫描/窥视状态） */}
      <nav
        className="flex items-center gap-1 px-4 bg-[var(--surface)] border-b border-[var(--border)] overflow-x-auto"
        role="tablist"
        aria-label="主功能导航"
      >
        {NAV_TABS.map((t) => {
          const Icon = t.icon;
          const badge =
            t.id === 'cheats' && (snap?.cheats.length ?? 0) > 0
              ? snap!.cheats.length
              : t.id === 'inspector' && (snap?.patches.length ?? 0) > 0
              ? snap!.patches.length
              : null;
          return (
            <button
              key={t.id}
              type="button"
              role="tab"
              data-ui-id={`nav-${t.id}`}
              aria-selected={tab === t.id}
              className="nav-tab"
              onClick={() => setTab(t.id)}
            >
              <Icon size={15} />
              <span>{t.label}</span>
              {badge !== null && (
                <span className="mono text-[11px] px-1.5 py-0.2 rounded-full bg-[var(--surface-2)] text-[var(--muted)]">
                  {badge}
                </span>
              )}
            </button>
          );
        })}
      </nav>

      {/* 主内容区（条件 hidden 保活所有子页状态） */}
      <main className="flex-1 overflow-hidden p-4">
        <div className={tab === 'home' ? 'h-full' : 'hidden'}>
          <HomeWizard
            snap={snap}
            onOpenPicker={() => setPickerOpen(true)}
            onNavigate={setTab}
            onStartQuickMode={handleQuickMode}
            showToast={showToast}
          />
        </div>
        <div className={tab === 'scan' ? 'h-full' : 'hidden'}>
          <ScanPage
            snap={snap}
            progress={progress}
            beginnerMode={beginnerMode}
            presetMode={scanPreset}
            onClearPreset={() => setScanPreset(null)}
            onPeekAddr={handlePeekAddr}
            showToast={showToast}
          />
        </div>
        <div className={tab === 'cheats' ? 'h-full' : 'hidden'}>
          <CheatsPage snap={snap} onPeekAddr={handlePeekAddr} showToast={showToast} />
        </div>
        <div className={tab === 'inspector' ? 'h-full' : 'hidden'}>
          <InspectorPage snap={snap} initialPeekAddr={peekJumpAddr} showToast={showToast} />
        </div>
        <div className={tab === 'engines' ? 'h-full' : 'hidden'}>
          <EnginesPage snap={snap} showToast={showToast} />
        </div>
        <div className={tab === 'settings' ? 'h-full' : 'hidden'}>
          <SettingsPage snap={snap} showToast={showToast} />
        </div>
      </main>

      <ProcessPicker
        open={pickerOpen}
        onClose={() => setPickerOpen(false)}
        onSelect={handleSelectProcess}
      />

      {toast && (
        <div
          role="status"
          aria-live="polite"
          className="fixed bottom-5 left-1/2 -translate-x-1/2 px-4 py-2.5 rounded-lg bg-[var(--surface)] border border-[var(--border)] shadow-lg text-[13px] z-50"
        >
          {toast}
        </div>
      )}
    </div>
  );
}
