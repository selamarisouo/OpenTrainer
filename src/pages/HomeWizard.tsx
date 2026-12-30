import {
  Activity,
  Cpu,
  Download,
  FileJson,
  Gamepad2,
  HeartPulse,
  Search,
  ShieldCheck,
  Terminal,
} from 'lucide-react';
import { EngineSnapshot, gtApi, TabId } from '../api';

interface Props {
  snap: EngineSnapshot | null;
  onOpenPicker: () => void;
  onNavigate: (tab: TabId) => void;
  onStartQuickMode: (mode: 'number' | 'unknown') => void;
  showToast: (msg: string) => void;
}

export default function HomeWizard({
  snap,
  onOpenPicker,
  onNavigate,
  onStartQuickMode,
  showToast,
}: Props) {
  const attached = !!snap?.attached;
  const hint = snap?.engine_hint;

  const handleImportPack = async () => {
    try {
      const res = await gtApi.packImportDialog(false);
      if (res) {
        showToast('已导入安全修改包');
        onNavigate('cheats');
      }
    } catch (e) {
      showToast(String(e));
    }
  };

  return (
    <div className="h-full overflow-auto">
      <div className="max-w-[1080px] mx-auto flex flex-col gap-6 pb-8">
        {/* 顶部主状态卡 */}
        <section className="card p-6 flex flex-wrap items-center justify-between gap-4">
          <div className="flex items-start gap-4 min-w-[260px] flex-1">
            <div className="w-11 h-11 rounded-xl bg-[var(--accent-soft)] text-[var(--accent)] grid place-items-center shrink-0">
              <Gamepad2 size={22} />
            </div>
            <div>
              <h1 className="text-[20px] font-medium m-0">
                {attached
                  ? `已连接：${snap?.window_title || snap?.process_name}`
                  : '欢迎使用 游改工坊 · OpenTrainer'}
              </h1>
              <p className="text-[13px] text-[var(--muted)] mt-1 mb-0">
                {attached
                  ? `${snap?.process_name} (PID ${snap?.pid}) · ${snap?.arch?.toUpperCase() || 'X64'} · ${
                      hint?.label || '单机进程'
                    }${snap?.readonly ? ' · 只读权限（建议管理员重启以开启改值）' : ''}`
                  : '开源、零加壳、仅用于单机游戏。选好游戏后按向导操作，或直接叫 AI 通过 gt-ctl.exe 帮你改。'}
              </p>
            </div>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              data-ui-id="home-pick-game"
              className="btn btn-primary"
              onClick={onOpenPicker}
            >
              <Gamepad2 size={16} />
              {attached ? '切换游戏' : '第一步：选择正在玩的游戏'}
            </button>
            <button type="button" className="btn" onClick={handleImportPack}>
              <Download size={16} />
              导入安全修改包
            </button>
          </div>
        </section>

        {/* 引擎自动识别与推荐路线 */}
        {attached && hint && (
          <section className="card p-5 flex flex-col gap-3">
            <div className="flex items-center gap-2">
              <Cpu size={16} className="text-[var(--accent)]" />
              <h2 className="text-[15px] font-medium m-0">
                自动识别引擎：{hint.label}
              </h2>
            </div>
            <p className="text-[13px] text-[var(--muted)] m-0">{hint.summary}</p>
            <ul className="m-0 pl-5 text-[13px] flex flex-col gap-1">
              {hint.recommended_methods.map((m, i) => (
                <li key={i}>{m}</li>
              ))}
            </ul>
            {hint.save_hints.length > 0 && (
              <div className="text-[12px] text-[var(--muted)] mono">
                参考存档位置：{hint.save_hints.join(' ｜ ')}
              </div>
            )}
          </section>
        )}

        {/* 四大修改入口（覆盖 99% 单机场景） */}
        <section>
          <h2 className="text-[15px] font-medium mb-3 mt-0">你想怎么修改当前游戏？</h2>
          <div className="grid grid-cols-[repeat(auto-fit,minmax(230px,1fr))] gap-4">
            <button
              type="button"
              data-ui-id="wizard-number-scan"
              className="card p-5 text-left cursor-pointer hover:border-[var(--accent)] transition-colors flex flex-col gap-2"
              onClick={() => onStartQuickMode('number')}
            >
              <Search size={18} className="text-[var(--accent)]" />
              <div className="text-[15px] font-medium">看得到数字 · 智能找值</div>
              <p className="text-[12px] text-[var(--muted)] m-0 leading-relaxed">
                适合金币、血量、子弹、经验。同时自动匹配整数与近似小数，不用管字节类型。
              </p>
            </button>

            <button
              type="button"
              data-ui-id="wizard-unknown-scan"
              className="card p-5 text-left cursor-pointer hover:border-[var(--accent)] transition-colors flex flex-col gap-2"
              onClick={() => onStartQuickMode('unknown')}
            >
              <HeartPulse size={18} className="text-[var(--accent)]" />
              <div className="text-[15px] font-medium">只有血条没数字 · 未知初值</div>
              <p className="text-[12px] text-[var(--muted)] m-0 leading-relaxed">
                先拍内存快照，回游戏掉点血点“变小了”，回血点“变大了”，3 轮锁定血条地址。
              </p>
            </button>

            <button
              type="button"
              data-ui-id="wizard-save-editor"
              className="card p-5 text-left cursor-pointer hover:border-[var(--accent)] transition-colors flex flex-col gap-2"
              onClick={() => onNavigate('engines')}
            >
              <FileJson size={18} className="text-[var(--accent)]" />
              <div className="text-[15px] font-medium">直接改存档 · 强制自动备份</div>
              <p className="text-[12px] text-[var(--muted)] m-0 leading-relaxed">
                支持 JSON、RPG Maker (.rpgsave)、Unity PlayerPrefs 与 Naninovel 变量，改坏随时还原。
              </p>
            </button>

            <button
              type="button"
              data-ui-id="wizard-import-pack"
              className="card p-5 text-left cursor-pointer hover:border-[var(--accent)] transition-colors flex flex-col gap-2"
              onClick={handleImportPack}
            >
              <ShieldCheck size={18} className="text-[var(--accent)]" />
              <div className="text-[15px] font-medium">导入零脚本安全修改包</div>
              <p className="text-[12px] text-[var(--muted)] m-0 leading-relaxed">
                只接受纯数据声明（.gtpack.json），严禁任何脚本或命令执行，彻底告别有毒修改器。
              </p>
            </button>
          </div>
        </section>

        {/* AI 协作提示 + 实时操作动态 */}
        <section className="grid grid-cols-[repeat(auto-fit,minmax(320px,1fr))] gap-4">
          <div className="card p-5 flex flex-col gap-2">
            <div className="flex items-center gap-2">
              <Terminal size={16} className="text-[var(--accent)]" />
              <h2 className="text-[15px] font-medium m-0">不会操作？让 AI 用 CLI 直接帮你改</h2>
            </div>
            <p className="text-[13px] text-[var(--muted)] m-0 leading-relaxed">
              保持本窗口打开，直接告诉 AI：“帮我把现在开着的 XX 游戏金币 500 改成 99999 并锁定”。AI 会通过{' '}
              <code className="mono text-[var(--accent)]">gt-ctl.exe</code> 执行扫描与锁值，所有过程和结果都会实时同步在本窗口，你可以随时点“解锁”或“一键还原”。
            </p>
          </div>

          <div className="card p-5 flex flex-col gap-2">
            <div className="flex items-center gap-2">
              <Activity size={16} className="text-[var(--accent)]" />
              <h2 className="text-[15px] font-medium m-0">最近操作动态</h2>
            </div>
            {snap?.recent_logs && snap.recent_logs.length > 0 ? (
              <ul className="m-0 p-0 list-none flex flex-col gap-1.5 max-h-36 overflow-auto">
                {snap.recent_logs.slice(0, 8).map((log, i) => (
                  <li key={i} className="text-[12px] flex items-baseline gap-2">
                    <span className="mono text-[var(--muted)] shrink-0">{log.time}</span>
                    <span className="px-1.5 py-0.5 rounded text-[11px] bg-[var(--surface-2)] text-[var(--muted)] shrink-0">
                      {log.source === 'cli' ? 'AI/CLI' : log.source === 'hotkey' ? '热键' : '手动'}
                    </span>
                    <span className="truncate" title={log.message}>
                      {log.message}
                    </span>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-[12px] text-[var(--muted)] m-0">
                暂无记录。附加游戏并执行扫描、改值或导入修改包后，每一步都会透明记录在这里。
              </p>
            )}
          </div>
        </section>
      </div>
    </div>
  );
}
