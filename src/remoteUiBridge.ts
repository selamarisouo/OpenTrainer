import { listen } from '@tauri-apps/api/event';
import { gtApi, TabId } from './api';

interface RemoteUiRequest {
  req_id: string;
  kind: string;
  payload: Record<string, any>;
}

const VALID_TABS: TabId[] = ['home', 'scan', 'cheats', 'inspector', 'engines', 'settings'];

function isElementVisible(el: HTMLElement): boolean {
  const rect = el.getBoundingClientRect();
  if (rect.width === 0 || rect.height === 0) return false;
  const style = window.getComputedStyle(el);
  return style.display !== 'none' && style.visibility !== 'hidden' && style.opacity !== '0';
}

function collectUiTree() {
  const nodes = Array.from(
    document.querySelectorAll<HTMLElement>(
      'button, input, select, textarea, [role="tab"], [data-ui-id]'
    )
  );
  return nodes
    .filter(isElementVisible)
    .slice(0, 120)
    .map((el) => {
      const tag = el.tagName.toLowerCase();
      const id = el.getAttribute('data-ui-id') || el.id || '';
      const label = (
        el.getAttribute('aria-label') ||
        el.innerText ||
        (el as HTMLInputElement).placeholder ||
        ''
      )
        .trim()
        .slice(0, 60);
      const value =
        tag === 'input' || tag === 'select' || tag === 'textarea'
          ? (el as HTMLInputElement).type === 'checkbox'
            ? (el as HTMLInputElement).checked
            : (el as HTMLInputElement).value
          : undefined;
      return {
        tag,
        id: id || undefined,
        label: label || undefined,
        disabled: (el as HTMLButtonElement).disabled || undefined,
        value,
      };
    });
}

function findTargetElement(payload: Record<string, any>): HTMLElement | null {
  if (payload.id) {
    const byData = document.querySelector<HTMLElement>(`[data-ui-id="${CSS.escape(payload.id)}"]`);
    if (byData && isElementVisible(byData)) return byData;
    const byId = document.getElementById(payload.id);
    if (byId && isElementVisible(byId)) return byId;
  }
  if (payload.selector) {
    try {
      const bySel = document.querySelector<HTMLElement>(payload.selector);
      if (bySel && isElementVisible(bySel)) return bySel;
    } catch {
      return null;
    }
  }
  if (payload.text) {
    const needle = String(payload.text).trim().toLowerCase();
    const candidates = Array.from(
      document.querySelectorAll<HTMLElement>('button, [role="tab"], label, a')
    ).filter(isElementVisible);
    const exact = candidates.find((el) => el.innerText.trim().toLowerCase() === needle);
    if (exact) return exact;
    return candidates.find((el) => el.innerText.trim().toLowerCase().includes(needle)) ?? null;
  }
  return null;
}

// 挂载本机控制桥远程 UI 指令监听器（响应 gt-ctl navigate / ui tree / ui click / ui set）
export function setupRemoteUiBridge(onNavigate: (tab: TabId) => void): () => void {
  let unlisten: (() => void) | null = null;
  let disposed = false;

  listen<RemoteUiRequest>('remote-ui-request', async (event) => {
    const { req_id, kind, payload } = event.payload;
    try {
      if (kind === 'navigate') {
        const tab = String(payload?.tab || 'home').toLowerCase() as TabId;
        if (!VALID_TABS.includes(tab)) {
          await gtApi.completeRemoteUiRequest(req_id, {
            ok: false,
            error: `未知页签 ${tab}，可选: ${VALID_TABS.join(', ')}`,
          });
          return;
        }
        onNavigate(tab);
        await gtApi.completeRemoteUiRequest(req_id, { ok: true, tab });
        return;
      }

      if (kind === 'tree') {
        await gtApi.completeRemoteUiRequest(req_id, {
          ok: true,
          controls: collectUiTree(),
        });
        return;
      }

      if (kind === 'click') {
        const el = findTargetElement(payload || {});
        if (!el) {
          await gtApi.completeRemoteUiRequest(req_id, {
            ok: false,
            error: '未找到匹配的可见控件',
          });
          return;
        }
        el.click();
        await gtApi.completeRemoteUiRequest(req_id, {
          ok: true,
          clicked: el.getAttribute('data-ui-id') || el.id || el.innerText.trim().slice(0, 40),
        });
        return;
      }

      if (kind === 'set') {
        const el = findTargetElement(payload || {});
        if (!el) {
          await gtApi.completeRemoteUiRequest(req_id, {
            ok: false,
            error: '未找到匹配的可见输入控件',
          });
          return;
        }
        const val = String(payload?.value ?? '');
        if (el instanceof HTMLInputElement && el.type === 'checkbox') {
          const desired = val === 'true' || val === '1';
          if (el.checked !== desired) el.click();
        } else if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
          const proto =
            el instanceof HTMLTextAreaElement
              ? HTMLTextAreaElement.prototype
              : HTMLInputElement.prototype;
          const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
          setter?.call(el, val);
          el.dispatchEvent(new Event('input', { bubbles: true }));
          el.dispatchEvent(new Event('change', { bubbles: true }));
        } else if (el instanceof HTMLSelectElement) {
          el.value = val;
          el.dispatchEvent(new Event('change', { bubbles: true }));
        }
        await gtApi.completeRemoteUiRequest(req_id, { ok: true, value: val });
        return;
      }

      await gtApi.completeRemoteUiRequest(req_id, {
        ok: false,
        error: `未知远程 UI 指令: ${kind}`,
      });
    } catch (e) {
      await gtApi.completeRemoteUiRequest(req_id, { ok: false, error: String(e) });
    }
  }).then((fn) => {
    if (disposed) {
      fn();
    } else {
      unlisten = fn;
    }
  });

  return () => {
    disposed = true;
    unlisten?.();
  };
}
