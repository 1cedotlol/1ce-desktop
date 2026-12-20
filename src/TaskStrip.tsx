import { useCallback, useEffect, useRef, useState, type PointerEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Check, ChevronUp, Plus } from 'lucide-react';
import { DAILY_TASKS, localDate, readTaskDay, saveTaskDay, type DailyTask, type TaskDay } from './daily-tasks';
import './task-strip.css';

type ExportJob = { folder: string; state: string; output: string | null; delivery?: { finalName?: string } | null };
type ExportStatus = { jobs: ExportJob[] };
type DragState = { pointerId: number; moved: boolean; startX: number; delta: number; chain: Promise<unknown> };
const SEEN_KEY = 'onece.tasks.seen-completions';
const readSeen = () => {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(SEEN_KEY) || '[]');
    return new Set(Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : []);
  } catch { return new Set<string>(); }
};
const taskId = (job: ExportJob) => job.output || job.folder + '|' + (job.delivery?.finalName || '');
const taskName = (job: ExportJob) => job.delivery?.finalName || job.folder.split(/[\\/]/).filter(Boolean).at(-1) || 'Exported beat';
const native = '__TAURI_INTERNALS__' in window;

export function TaskStrip() {
  const [expanded, setExpanded] = useState(false);
  const [day, setDay] = useState(readTaskDay);
  const [draft, setDraft] = useState('');
  const [notice, setNotice] = useState('');
  const [error, setError] = useState('');
  const panelRef = useRef<HTMLElement>(null);
  const expandedRef = useRef(false);
  const generation = useRef(0);
  const dragRef = useRef<DragState | null>(null);
  const dayRef = useRef(day);
  const heightRef = useRef(320);
  const resizeChain = useRef<Promise<unknown>>(Promise.resolve());
  const noticeTimer = useRef<number | undefined>(undefined);
  const seenRef = useRef<Set<string> | null>(null);
  if (seenRef.current === null) seenRef.current = readSeen();

  const queueSize = useCallback((open: boolean, heightOnly = false) => {
    const revision = heightOnly ? generation.current : ++generation.current;
    if (!native) return;
    resizeChain.current = resizeChain.current.then(async () => {
      if (revision === generation.current) await invoke('task_overlay_set_expanded', {
        expanded: open, height: heightRef.current, heightOnly,
      });
    }).catch(cause => setError(String(cause)));
  }, []);

  const resize = useCallback((open: boolean, fromNative = false) => {
    if (expandedRef.current === open && !fromNative) return;
    expandedRef.current = open;
    setExpanded(open);
    if (!open) {
      window.clearTimeout(noticeTimer.current);
      setNotice('');
      (document.activeElement as HTMLElement | null)?.blur();
    }
    if (fromNative) ++generation.current;
    else queueSize(open);
  }, [queueSize]);

  const showNotice = useCallback((title: string) => {
    if (!expandedRef.current) return;
    setNotice(title);
    window.clearTimeout(noticeTimer.current);
    noticeTimer.current = window.setTimeout(() => setNotice(''), 4500);
  }, []);

  const commitDay = (next: TaskDay) => {
    try {
      saveTaskDay(next);
      dayRef.current = next;
      setDay(next);
      setError('');
      return true;
    } catch { setError('Could not save tasks. Please try again.'); return false; }
  };
  const toggleTask = (task: DailyTask) => {
    const current = dayRef.current.date === localDate() ? dayRef.current : readTaskDay();
    const checked = current.completed.includes(task.id);
    if (commitDay({ ...current, completed: checked ? current.completed.filter(id => id !== task.id) : [...current.completed, task.id] }) && !checked) showNotice(task.title);
  };
  const addTask = () => {
    const title = draft.trim();
    const current = dayRef.current.date === localDate() ? dayRef.current : readTaskDay();
    if (!title || current.custom.length >= 50) return;
    if (commitDay({ ...current, custom: [...current.custom, { id: 'custom-' + crypto.randomUUID(), title, category: 'custom' }] })) setDraft('');
  };

  const startDrag = (event: PointerEvent<HTMLElement>) => {
    if (event.button !== 0 || dragRef.current) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    const chain = native ? invoke('task_overlay_drag', { phase: 'start', deltaX: 0 }) : Promise.resolve();
    dragRef.current = { pointerId: event.pointerId, moved: false, startX: event.screenX, delta: 0, chain: chain.catch(cause => setError(String(cause))) };
  };
  const finishDrag = useCallback((pointerId: number, cancelled: boolean) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== pointerId) return;
    dragRef.current = null;
    const end = native ? drag.chain.then(() => invoke('task_overlay_drag', { phase: 'end', deltaX: drag.delta })) : Promise.resolve();
    void end.catch(cause => setError(String(cause)));
    if (!drag.moved && !cancelled) resize(true);
  }, [resize]);
  const moveDrag = (event: PointerEvent<HTMLElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    const delta = event.screenX - drag.startX;
    if (Math.abs(delta) < 3 && !drag.moved) return;
    drag.moved = true;
    drag.delta = delta;
    if (native) drag.chain = drag.chain.then(() => invoke('task_overlay_drag', { phase: 'move', deltaX: delta })).catch(cause => setError(String(cause)));
  };
  const endDrag = (event: PointerEvent<HTMLElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    if (event.type === 'pointerup' && drag.moved) drag.delta = event.screenX - drag.startX;
    finishDrag(event.pointerId, event.type !== 'pointerup');
    if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
  };
  useEffect(() => {
    const onBlur = () => {
      const drag = dragRef.current;
      if (drag) finishDrag(drag.pointerId, true);
    };
    window.addEventListener('blur', onBlur);
    return () => window.removeEventListener('blur', onBlur);
  }, [finishDrag, resize]);

  useEffect(() => {
    let disposed = false;
    let pending = false;
    let seeded = false;
    const poll = async () => {
      if (disposed || pending) return;
      const today = localDate();
      if (dayRef.current.date !== today) {
        const next = readTaskDay(today); dayRef.current = next; setDay(next); setDraft('');
      }
      if (!native) return;
      pending = true;
      const revision = generation.current;
      try {
        const { jobs } = await invoke<ExportStatus>('export_status');
        if (disposed) return;
        const completed = jobs.filter(job => job.state === 'delivered' && (job.output || job.delivery?.finalName));
        for (const job of completed) {
          const id = taskId(job);
          if (seenRef.current!.has(id)) continue;
          seenRef.current!.add(id);
          if (seeded && revision === generation.current) showNotice(taskName(job));
        }
        seeded = true;
        try { localStorage.setItem(SEEN_KEY, JSON.stringify([...seenRef.current!].slice(-100))); } catch { /* Notifications still work in this process. */ }
      } catch { /* The next poll retries the native export status. */ }
      finally { pending = false; }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 1000);
    let stop: (() => void) | undefined;
    if (native) void listen('task-overlay-collapsed', () => {
      resize(false, true);
    }).then(unlisten => { if (disposed) unlisten(); else stop = unlisten; });
    return () => {
      disposed = true; window.clearInterval(timer); stop?.();
      window.clearTimeout(noticeTimer.current);
    };
  }, [showNotice, resize]);

  useEffect(() => {
    if (!expanded || !panelRef.current) return;
    const updateHeight = () => {
      const height = Math.min(390, Math.ceil(panelRef.current?.scrollHeight || 320) + 2);
      if (height === heightRef.current) return;
      heightRef.current = height;
      if (expandedRef.current) queueSize(true, true);
    };
    const observer = new ResizeObserver(updateHeight);
    observer.observe(panelRef.current);
    updateHeight();
    return () => observer.disconnect();
  }, [expanded, queueSize]);

  const tasks = [...DAILY_TASKS, ...day.custom];
  const done = tasks.filter(task => day.completed.includes(task.id)).length;
  return <main className={'task-dock' + (expanded ? ' is-expanded' : '')}
    onKeyDown={event => { if (event.key === 'Escape') { (document.activeElement as HTMLElement)?.blur(); resize(false); } }}>
    <div className="task-dock-grab" role="button" tabIndex={0}
      aria-expanded={expanded} aria-label="Today Tasks, drag left or right" title="Drag left or right"
      onPointerDown={startDrag} onPointerMove={moveDrag} onPointerUp={endDrag} onPointerCancel={endDrag} onLostPointerCapture={endDrag}
      onKeyDown={event => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); resize(!expandedRef.current); } }}>
      <span className="task-dock-handle-grip" /><span className="task-dock-label" aria-hidden="true">Today Tasks</span>
    </div>
    {expanded && <section ref={panelRef} className="task-dock-panel" aria-label="Today's tasks">
      <header className="task-dock-heading" onPointerDown={event => { if (!(event.target as HTMLElement).closest('button, input')) startDrag(event); }} onPointerMove={moveDrag} onPointerUp={endDrag} onPointerCancel={endDrag} onLostPointerCapture={endDrag}>
        <div><span className="task-dock-kicker">1CE · Daily rhythm</span><strong>Today</strong></div>
        <span className="task-dock-count" aria-label={done + ' of ' + tasks.length + ' tasks completed'}><b>{done}</b>/{tasks.length}</span>
        <button className="task-dock-collapse" type="button" aria-label="Collapse Tasks" onClick={() => resize(false)}><ChevronUp size={13} /></button>
      </header>
      <p className="task-dock-sub">{done === tasks.length && tasks.length ? 'All done for today' : 'Resets at midnight'}</p>
      <div className="task-dock-progress" role="progressbar" aria-label="Daily task progress" aria-valuemin={0} aria-valuemax={tasks.length} aria-valuenow={done}><i style={{ width: (done / Math.max(1, tasks.length) * 100) + '%' }} /></div>
      <div className="task-dock-list">
        {tasks.map(task => <label className={'task-dock-row' + (day.completed.includes(task.id) ? ' is-done' : '')} key={task.id}>
          <input type="checkbox" checked={day.completed.includes(task.id)} onChange={() => toggleTask(task)} />
          <span className="task-dock-checkbox" aria-hidden="true">{day.completed.includes(task.id) && <Check size={10} />}</span>
          <span className="task-dock-task-title">{task.title}</span>
          <span className={'task-dock-category ' + task.category} aria-hidden="true" />
        </label>)}
      </div>
      <form className="task-dock-add" onSubmit={event => { event.preventDefault(); addTask(); }}>
        <input aria-label="Add a task for today" placeholder="Add a task for today" value={draft} maxLength={160}
          disabled={day.custom.length >= 50} onChange={event => setDraft(event.target.value)} />
        <button type="submit" aria-label="Add task" disabled={!draft.trim() || day.custom.length >= 50}><Plus size={14} /></button>
      </form>
      {notice && <div className="task-dock-completion" role="status"><Check size={12} /><span><small>Task completed</small><strong title={notice}>{notice}</strong></span></div>}
      {error && <p className="task-dock-error" role="alert">{error}</p>}
    </section>}
  </main>;
}
