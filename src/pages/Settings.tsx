import { useEffect, useState } from 'react';
import { Copy, Keyboard, ShieldCheck, Terminal } from 'lucide-react';
import { AppSettings, ControlInfo, EngineSnapshot, gtApi } from '../api';

interface Props {
  snap: EngineSnapshot | null;
  showToast: (m: string) => void;
}

export default function SettingsPage({ snap, showToast }: Props) {
  const [form, setForm] = useState<AppSettings>({
    freeze_interval_ms: 50,
    auto_restore_patches_on_exit: true,
    auto_resume_on_exit: true,
    beginner_mode: true,
    cli_enabled: true,
  });
  const [ctl, setCtl] = useState<ControlInfo | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (snap?.settings) setForm(snap.settings);
  }, [snap?.settings]);

  useEffect(() => {
    gtApi.getControlInfo().then(setCtl).catch(() => {});
  }, [snap?.cheats, snap?.patches]);

  const save = async (next: AppSettings) => {
    setForm(next);
    setSaving(true);
    try {
      await gtApi.updateSettings(next);
      showToast('设置已保存');
    } catch (e) {
      showToast(String(e));
    } finally {
      setSaving(false);
    }
  };

  const copyText = (text: string, label: string) => {
    navigator.clipboard?.writeText(text);
    showToast(`已复制${label}`);
  };

  return (
    <div className="h-full overflow-auto">
      <div className="max-w-[860px] mx-auto flex flex-col gap-5 pb-8">
        {/* 通用与安全设置 */}
        <section className="card p-5 flex flex-col gap-4">
          <h2 className="text-[15px] font-medium m-0">运行与安全保护</h2>

          <div className="flex items-center justify-between gap-4">
            <div>
              <div className="text-[14px]">新手引导模式</div>
              <div className="text-[12px] text-[var(--muted)]">
                隐藏字节对齐、内存区段等专业参数，默认提供“智能匹配”和“血条模式”
              </div>
            </div>
            <input
              type="checkbox"
              checked={form.beginner_mode}
              disabled={saving}
              onChange={(e) => save({ ...form, beginner_mode: e.target.checked })}
            />
          </div>

          <div className="flex items-center justify-between gap-4">
            <div>
              <div className="text-[14px]">断开或退出时自动还原全部代码补丁</div>
              <div className="text-[12px] text-[var(--muted)]">
                将已修改的游戏指令恢复为原字节，避免关闭修改器后游戏状态异常
              </div>
            </div>
            <input
              type="checkbox"
              checked={form.auto_restore_patches_on_exit}
              disabled={saving}
              onChange={(e) => save({ ...form, auto_restore_patches_on_exit: e.target.checked })}
            />
          </div>

          <div className="flex items-center justify-between gap-4">
            <div>
              <div className="text-[14px]">断开或退出时自动恢复被暂停的游戏</div>
              <div className="text-[12px] text-[var(--muted)]">
                防止修改器关闭后游戏仍停留在冻结挂起状态
              </div>
            </div>
            <input
              type="checkbox"
              checked={form.auto_resume_on_exit}
              disabled={saving}
              onChange={(e) => save({ ...form, auto_resume_on_exit: e.target.checked })}
            />
          </div>

          <div className="flex items-center justify-between gap-4">
            <div>
              <div className="text-[14px]">数值冻结回写间隔（毫秒）</div>
              <div className="text-[12px] text-[var(--muted)]">
                范围 10~2000ms，默认 50ms；间隔越小抗游戏改写越强，但 CPU 占用略高
              </div>
            </div>
            <div className="flex items-center gap-2">
              <input
                type="number"
                min={10}
                max={2000}
                className="w-24 mono text-right"
                value={form.freeze_interval_ms}
                onChange={(e) =>
                  setForm({ ...form, freeze_interval_ms: Number(e.target.value) || 50 })
                }
              />
              <button
                type="button"
                className="btn btn-sm"
                disabled={saving}
                onClick={() => save(form)}
              >
                应用
              </button>
            </div>
          </div>
        </section>

        {/* AI / CLI 接管控制 */}
        <section className="card p-5 flex flex-col gap-3">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2">
              <Terminal size={16} className="text-[var(--accent)]" />
              <h2 className="text-[15px] font-medium m-0">CLI / AI 副驾驶接管（gt-ctl.exe）</h2>
            </div>
            <label className="flex items-center gap-2 text-[13px] cursor-pointer">
              <input
                type="checkbox"
                checked={form.cli_enabled}
                disabled={saving}
                onChange={(e) => save({ ...form, cli_enabled: e.target.checked })}
              />
              允许本机 gt-ctl 控制
            </label>
          </div>
          <p className="text-[12px] text-[var(--muted)] m-0">
            仅监听本机回环 127.0.0.1（端口 {ctl?.port || '初始化中'}），使用 256-bit 随机令牌并拦截一切浏览器跨域访问；你不需要手工拼任何 HTTP 请求，直接让 AI 调用 gt-ctl.exe 即可。
          </p>
          {ctl && (
            <div className="flex flex-col gap-2 text-[12px]">
              <div className="flex items-center justify-between gap-2 p-2.5 rounded-lg bg-[var(--surface-2)]">
                <span className="mono truncate">CLI 路径：{ctl.ctl_path}</span>
                <button
                  type="button"
                  className="btn btn-sm shrink-0"
                  onClick={() => copyText(ctl.ctl_path, 'CLI 路径')}
                >
                  <Copy size={12} /> 复制
                </button>
              </div>
              <div className="flex items-center justify-between gap-2 p-2.5 rounded-lg bg-[var(--surface-2)]">
                <span className="mono truncate">存档备份目录：{ctl.backups_dir}</span>
                <button
                  type="button"
                  className="btn btn-sm shrink-0"
                  onClick={() => copyText(ctl.backups_dir, '备份目录')}
                >
                  <Copy size={12} /> 复制
                </button>
              </div>
              <div className="text-[var(--muted)]">
                运行权限：{ctl.elevated ? '管理员权限（已具备完整读写能力）' : '普通用户权限（遇提权游戏请右键管理员运行）'}
              </div>
            </div>
          )}
        </section>

        {/* 全局热键状态 */}
        <section className="card p-5 flex flex-col gap-3">
          <div className="flex items-center gap-2">
            <Keyboard size={16} className="text-[var(--accent)]" />
            <h2 className="text-[15px] font-medium m-0">已绑定全局热键</h2>
          </div>
          {ctl?.hotkeys && ctl.hotkeys.length > 0 ? (
            <table className="gt-table">
              <thead>
                <tr>
                  <th>条目</th>
                  <th>类型</th>
                  <th>快捷键</th>
                  <th>注册状态</th>
                </tr>
              </thead>
              <tbody>
                {ctl.hotkeys.map((h) => (
                  <tr key={`${h.kind}_${h.target_id}`}>
                    <td>{h.target_name}</td>
                    <td className="text-[12px] text-[var(--muted)]">
                      {h.kind === 'patch' ? '补丁' : '锁值'}
                    </td>
                    <td className="mono">{h.shortcut}</td>
                    <td className={h.registered ? 'text-[var(--accent)]' : 'text-[var(--danger)]'}>
                      {h.registered ? '已生效' : h.error || '注册失败'}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : (
            <p className="text-[12px] text-[var(--muted)] m-0">
              尚未绑定热键。可在「作弊表」或「代码补丁」中双击热键列绑定（如 F1、Ctrl+F1）。
            </p>
          )}
        </section>

        {/* 开源安全承诺 */}
        <section className="card p-5 flex items-start gap-3">
          <ShieldCheck size={18} className="text-[var(--accent)] shrink-0 mt-0.5" />
          <div className="text-[12px] text-[var(--muted)] leading-relaxed">
            <strong className="text-[var(--text)]">游改工坊 · OpenTrainer v{snap?.version || '0.3.0'}</strong>
            <br />
            100% 开源纯用户态工具 · 零联网、零遥测、零加壳、内置网游反作弊熔断 · 仅接受零脚本 `.gtpack.json` 分享格式 · 仅供离线单机游戏个人学习与体验调整。
          </div>
        </section>
      </div>
    </div>
  );
}
