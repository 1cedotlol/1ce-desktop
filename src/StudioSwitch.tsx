import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { LayoutDashboard } from 'lucide-react';

type StudioStatus = { state: 'off' | 'starting' | 'ready' | 'failed'; url: string; error: string | null };

// The app opens the 1CE Studio by default; this screen stays reachable for the timer
// history, Beat Review and recovery tools. A ?section= link opens straight to a tab.
export const openedOnPurpose = typeof window !== 'undefined' && new URLSearchParams(window.location.search).has('section');

export function StudioSwitch({ enabled }: { enabled: boolean }) {
  const [status, setStatus] = useState<StudioStatus | null>(null);
  const [startup, setStartup] = useState(!openedOnPurpose);
  useEffect(() => {
    if (!enabled) return;
    let disposed = false;
    let stop: (() => void) | undefined;
    void invoke<StudioStatus>('studio_status').then(value => {
      if (disposed) return;
      setStatus(value);
      if (value.state !== 'starting') setStartup(false);
    }).catch(() => setStartup(false));
    void listen<StudioStatus>('studio-status', ({ payload }) => {
      setStatus(payload);
      if (payload.state !== 'starting') setStartup(false);
    }).then(unlisten => { if (disposed) unlisten(); else stop = unlisten; });
    return () => { disposed = true; stop?.(); };
  }, [enabled]);
  if (!enabled) return null;
  const open = () => {
    setStatus(current => ({ state: 'starting', url: current?.url || '', error: null }));
    void invoke<StudioStatus>('studio_open').then(setStatus)
      .catch(error => setStatus({ state: 'failed', url: '', error: String(error) }));
  };
  const starting = status?.state === 'starting';
  return <>
    <button type="button" className="m-nav-item m-studio" onClick={open} disabled={starting}>
      <LayoutDashboard size={16} strokeWidth={1.8} aria-hidden="true" />{starting ? 'Opening Studio…' : 'Open 1CE Studio'}
    </button>
    {status?.state === 'failed' && status.error && <div className="m-studio-error" role="alert">{status.error}</div>}
    {startup && starting && <div className="m-studio-loading" role="status"><img src="/logo.png" alt="" /><span>Opening 1CE Studio…</span></div>}
  </>;
}
