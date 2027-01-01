import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import './startup.css';

type StudioStatus = { state: 'off' | 'starting' | 'ready' | 'failed' | 'updating'; url: string; error: string | null };

// The main window opens here only while 1CE Desktop starts its local engine; everything
// else lives in that engine's screen. When it cannot start, this screen says why.
export function Startup() {
  const [status, setStatus] = useState<StudioStatus | null>(null);
  const opened = useRef(false);
  const open = () => {
    if (opened.current) return;
    opened.current = true;
    void invoke<StudioStatus>('studio_open').then(value => {
      setStatus(value);
      if (value.state !== 'ready') opened.current = false;
    }).catch(error => {
      opened.current = false;
      setStatus({ state: 'failed', url: '', error: String(error) });
    });
  };
  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    let later: number | undefined;
    const take = (value: StudioStatus) => {
      if (disposed) return;
      setStatus(value);
      // The engine may be ready before this page loaded; then the app's own switch
      // happened too early, so ask again. A short wait avoids a double load otherwise.
      if (value.state === 'ready') {
        window.clearTimeout(later);
        later = window.setTimeout(open, 900);
      } else if (value.state === 'off') open();
    };
    void invoke<StudioStatus>('studio_status').then(take).catch(() => undefined);
    void listen<StudioStatus>('studio-status', ({ payload }) => take(payload))
      .then(unlisten => { if (disposed) unlisten(); else stop = unlisten; });
    return () => { disposed = true; window.clearTimeout(later); stop?.(); };
  }, []);
  const failed = status?.state === 'failed';
  const retry = () => {
    opened.current = false;
    setStatus(current => ({ state: 'starting', url: current?.url || '', error: null }));
    open();
  };
  return <main className="boot" aria-busy={!failed}>
    <img className="boot-logo" src="/logo.png" alt="1CE" />
    <div className="boot-name">Desktop</div>
    {failed
      ? <div className="boot-error" role="alert">
        <strong>1CE Desktop could not start</strong>
        <p>{status?.error || 'Unknown error.'}</p>
        <button type="button" onClick={retry}>Try again</button>
      </div>
      : <div className="boot-status" role="status"><span className="boot-bar"><i /></span>{status?.state === 'updating' ? 'Installing the update…' : 'Starting…'}</div>}
  </main>;
}
