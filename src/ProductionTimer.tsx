import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { QueueFooterActions } from './QueueFooterActions';
import { emit, listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { confirm } from '@tauri-apps/plugin-dialog';
import { ArrowDownToLine, ChevronLeft, CloudUpload, ChevronRight, Clock3, FileAudio2, FolderClosed, ListMusic, Pin, PinOff, Plus, Sparkles, Trash2, X } from 'lucide-react';
import { BEAT_QUEUE_EVENT, QUEUE_ACTION, QUEUE_ACTION_STATE, isAudioBeat, receiveBeatQueue, mergeQueuePaths, publishBeatQueue, readBeatQueue, type BeatFolder, type QueueActionState, type BeatQueueUpdate } from './beat-queue-state';
import type { AudioStatus, AudioJob } from './audio-queue';
import { beatStatus } from './beat-status';
import './production-timer.css';

type ExportJob = { folder: string; state: string; uploadReady: boolean; delivery: unknown | null; audioExported?: boolean; keyAnalysis?: { candidate?: unknown } | null; keyProgress?: number | null };
type ExportStatus = { jobs: ExportJob[] };
const processingStates = new Set(['preparing_source', 'rendering', 'validating', 'analyzing', 'preparing_delivery', 'delivering']);

const kindLabels = { beat: 'Beat', loop: 'Loop', mix: 'Mix' } as const;
type Kind = keyof typeof kindLabels;
type ActiveTimer = { id: string; kind: Kind | null; pendingFinishAt: number | null; localDate: string; startedAt: number; activeSeconds: number; running: boolean; interrupted: boolean };
type Session = { id: string; kind: Kind; localDate: string; activeSeconds: number; status: string; source: string; note?: string | null };
type DayTotal = { date: string; beatSeconds: number; loopSeconds: number };
export type TimerSnapshot = {
  enabled: boolean; active: ActiveTimer | null; sessions: Session[]; today: DayTotal; week: DayTotal[];
  beatAverageSeconds: number; beatAverageDays: number; loopAverageSeconds: number; loopAverageDays: number;
};

const empty: TimerSnapshot = { enabled: false, active: null, sessions: [], today: { date: '', beatSeconds: 0, loopSeconds: 0 }, week: [], beatAverageSeconds: 0, beatAverageDays: 0, loopAverageSeconds: 0, loopAverageDays: 0 };
const call = <T,>(command: string, args?: Record<string, unknown>) => invoke<T>(command, args);
const time = (seconds: number) => [Math.floor(seconds / 3600), Math.floor(seconds % 3600 / 60), seconds % 60].map(value => String(value).padStart(2, '0')).join(':');
const minutes = (seconds: number) => Math.round(seconds / 60);


function useTimerSnapshot(poll = false) {
  const [data, setData] = useState<TimerSnapshot>(empty);
  const [error, setError] = useState('');
  const requestVersion = useRef(0);
  const actionPending = useRef(false);
  const [acting, setActing] = useState(false);
  const refresh = async () => {
    if (actionPending.current) return;
    const version = requestVersion.current;
    try {
      const value = await call<TimerSnapshot>('production_timer_snapshot');
      if (version === requestVersion.current) { setData(value); setError(''); }
    }
    catch (cause) { if (version === requestVersion.current) setError(String(cause)); }
  };
  useEffect(() => {
    void refresh();
    if (!poll) return;
    const id = window.setInterval(() => void refresh(), 1000);
    return () => window.clearInterval(id);
  }, [poll]);
  const act = async (command: string, args?: Record<string, unknown>) => {
    if (actionPending.current) return;
    actionPending.current = true;
    setActing(true);
    const version = ++requestVersion.current;
    try {
      const value = await call<TimerSnapshot>(command, args);
      if (version === requestVersion.current) { setData(value); setError(''); }
    }
    catch (cause) { setError(String(cause)); }
    finally { actionPending.current = false; setActing(false); }
  };
  return { data, setData, error, refresh, act, acting };
}

export function ProductionTimerPopover() {
  const { data, error, act, acting } = useTimerSnapshot(true);
  const [pinned, setPinned] = useState(true);
  const [windowError, setWindowError] = useState('');
  const [queueMode, setQueueMode] = useState(false);
  const togglePin = async () => {
    try {
      await getCurrentWindow().setAlwaysOnTop(!pinned);
      setPinned(!pinned);
      setWindowError('');
    } catch (cause) { setWindowError(String(cause)); }
  };
  const [folders, setFolders] = useState<BeatFolder[]>(() => readBeatQueue());
  const [queueBusy, setQueueBusy] = useState(false);
  const [exportJobs, setExportJobs] = useState<ExportJob[] | null>(null);
  const [audioJobs, setAudioJobs] = useState<AudioJob[]>([]);
  const queueBusyRef = useRef(false);
  const nativeBusy = useRef(false);
  useEffect(() => {
    if (!queueMode) return;
    setExportJobs(null);
    let disposed = false; let pending = false;
    const refresh = async () => {
      if (pending) return;
      pending = true;
      try {
        const [exportResult, audioResult] = await Promise.allSettled([call<ExportStatus & { running: boolean }>('export_status'), call<AudioStatus>('audio_analysis_status')]);
        if (disposed) return;
        setExportJobs(exportResult.status === 'fulfilled' ? exportResult.value.jobs : null);
        if (audioResult.status === 'fulfilled') setAudioJobs(audioResult.value.jobs);
        nativeBusy.current = (exportResult.status === 'fulfilled' && exportResult.value.running) || (audioResult.status === 'fulfilled' && audioResult.value.running);
      } catch { if (!disposed) setExportJobs(null); }
      finally { pending = false; }
    };
    void refresh();
    const timer = window.setInterval(() => void refresh(), 1000);
    return () => { disposed = true; window.clearInterval(timer); };
  }, [queueMode]);
  const [queueError, setQueueError] = useState('');
  const [draggingFolders, setDraggingFolders] = useState(false);
  const [queueActions, setQueueActions] = useState<QueueActionState>({ queue: '', rename: false, export: false, exporting: false, error: null });
  useEffect(() => {
    let disposed = false; let stop: (() => void) | undefined;
    void listen<QueueActionState>(QUEUE_ACTION_STATE, ({ payload }) => setQueueActions(payload)).then(unlisten => {
      if (disposed) unlisten(); else { stop = unlisten; void emit(QUEUE_ACTION, { action: 'state', queue: '' }); }
    });
    return () => { disposed = true; stop?.(); };
  }, []);
  const queuePanelRef = useRef<HTMLElement | null>(null);
  const setQueue = (next: BeatFolder[]) => { setFolders(next); void publishBeatQueue(next); };
  const scanFolders = async (picked: string[]) => {
    if (queueBusyRef.current || nativeBusy.current || queueActions.busy || queueActions.analyzing || queueActions.exporting || !picked.length) return;
    const paths = mergeQueuePaths(folders.map(item => item.folder), picked);
    if (paths.length > 250) { setQueueError('The queue supports up to 250 items.'); return; }
    queueBusyRef.current = true;
    setQueueBusy(true); setQueueError('');
    try {
      const template = window.localStorage.getItem('onece.filenameTemplate') || '{name} {bpm} {key} {producer}';
      const scanned = await call<BeatFolder[]>('scan_beat_folders', { paths, template });
      setQueue(scanned);
    } catch (cause) { setQueueError(String(cause)); }
    finally { queueBusyRef.current = false; setQueueBusy(false); }
  };
  const toggleQueueMode = async () => {
    const next = !queueMode;
    try {
      await call('production_timer_set_queue_mode', { enabled: next });
      setQueueMode(next);
      setQueueError('');
    } catch (cause) { setQueueError(String(cause)); }
  };
  useEffect(() => {
    const close = () => void call('production_timer_hide');
    const key = (event: KeyboardEvent) => { if (event.key === 'Escape') close(); };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, []);
  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    void listen<BeatQueueUpdate>(BEAT_QUEUE_EVENT, ({ payload }) => {
      setFolders(current => receiveBeatQueue(current, payload));
    }).then(unlisten => { if (disposed) unlisten(); else stop = unlisten; });
    return () => { disposed = true; stop?.(); };
  }, []);
  useEffect(() => {
    if (!queueMode) return;
    let disposed = false;
    let stop: (() => void) | undefined;
    const contains = (position: { x: number; y: number }) => {
      const rect = queuePanelRef.current?.getBoundingClientRect();
      if (!rect) return false;
      const scale = window.devicePixelRatio || 1;
      const x = position.x / scale, y = position.y / scale;
      return x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
    };
    void getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (payload.type === 'leave') { setDraggingFolders(false); return; }
      if (payload.type === 'drop') {
        setDraggingFolders(false);
        if (contains(payload.position)) void scanFolders(payload.paths);
      } else setDraggingFolders(contains(payload.position));
    }).then(unlisten => { if (disposed) unlisten(); else stop = unlisten; })
      .catch(cause => { if (!disposed) setQueueError(`Drag and drop unavailable: ${String(cause)}`); });
    return () => { disposed = true; stop?.(); setDraggingFolders(false); };
  }, [queueMode, folders, queueBusy, queueActions.busy, queueActions.analyzing, queueActions.exporting]);
  const active = data.active;
  const finalized = folders.length === 0 ? 0 : exportJobs === null ? null : folders.filter(beat => exportJobs.some(job => job.folder === beat.folder && job.uploadReady && !!job.delivery)).length;
  return <main className={`timer-popover${queueMode ? ' queue-mode' : ''}`}>
    <header className="timer-popover-head">
      <strong className="timer-drag" data-tauri-drag-region><i className="timer-live-dot" data-state={active ? active.running ? 'running' : 'paused' : 'idle'} />{queueMode ? 'Beat Queue' : '1CE Tracker'}</strong>
      <div className="timer-window-actions">
        <button type="button" aria-label={queueMode ? 'Show tracker timer' : 'Show beat queue'} title={queueMode ? 'Tracker timer' : 'Beat queue'} onClick={() => void toggleQueueMode()}>{queueMode ? <Clock3 size={13} /> : <ListMusic size={13} />}</button>
        <button type="button" aria-label={pinned ? 'Unpin timer' : 'Pin timer'} aria-pressed={pinned} title={pinned ? 'Unpin' : 'Keep on top'} onClick={() => void togglePin()}>{pinned ? <Pin size={13} /> : <PinOff size={13} />}</button>
        <button type="button" aria-label="Close timer" onClick={() => void call('production_timer_hide')}><X size={13} /></button>
      </div>
    </header>
    {queueMode ? <aside ref={queuePanelRef} className={`beat-queue-panel timer-beat-queue${draggingFolders ? ' is-dragging' : ''}`} aria-labelledby="timer-beat-queue-heading">
      <div className="queue-heading">
        <div className="queue-heading-title">
          <span className="panel-overline">YOUR BEATS</span>
          <h2 id="timer-beat-queue-heading">Beat queue <span className="count-pill">{folders.length}</span></h2>
        </div>
        <div className="queue-heading-status">
          <div className="queue-ready-count" aria-label={finalized === null ? 'Finalized count unavailable' : `${finalized} of ${folders.length} beats finalized in this batch`}>
            <strong>{finalized ?? '?'}</strong><span> / {folders.length} finalized</span>
          </div>
        </div>
      </div>
      <div className="queue-list">
        {folders.length === 0 ? <div className="queue-empty"><div className="empty-art"><FolderClosed size={23} strokeWidth={1.4} /></div><strong>No beats added</strong><span>Drop MP3/WAV files or FL Studio project folders here.</span></div> : folders.map(beat => <div className="queue-row" key={beat.folder}>
          <div className="queue-file-symbol"><ListMusic size={14} strokeWidth={1.6} /></div>
          <div className="queue-item-content"><div className="queue-item-top"><strong title={beat.namePreview || beat.folderName}>{beat.namePreview || beat.folderName}</strong>{(exportJobs?.some(job => job.folder === beat.folder && processingStates.has(job.state)) || audioJobs.some(job => job.path === beat.folder && ['decoding', 'analyzing'].includes(job.state))) && <span className="export-spinner" role="status" aria-label="Processing" title="Processing" />}</div>
            <span className="queue-meta" title={beat.audioFile || beat.projectFile || beat.detail}>{isAudioBeat(beat) ? `${beat.audioFile?.split('.').pop()?.toUpperCase()} · ` : ''}{beat.bpm != null ? `${beat.bpm} BPM` : 'BPM pending'}<span className="queue-meta-separator">·</span>{beat.missingKey === false ? 'Key in title' : 'Key to review'}</span>
            {(() => {
              const job = exportJobs?.find(item => item.folder === beat.folder);
              const audio = audioJobs.find(item => item.path === beat.folder);
              const st = beatStatus(beat, job && { state: job.state, progress: job.keyProgress, audioExported: job.audioExported, delivery: job.delivery, keyAnalysis: job.keyAnalysis }, audio && { state: audio.state, progress: audio.progress });
              return <span className={`beat-status beat-status-${st.tone}`}>{st.label}</span>;
            })()}
            {audioJobs.filter(job => job.path === beat.folder).map(job => <span className="queue-meta" key={job.path}>{job.error || (job.analysis?.candidate ? `${job.analysis.candidate.root} ${job.analysis.candidate.mode} · review` : job.state === 'completed' ? 'Key inconclusive' : job.state === 'title_key' ? 'Key from title · skipped' : job.state)}</span>)}
            {beat.needsTempoReview && <span className="queue-review-note">Review tempo mismatch</span>}
          </div>
          <button type="button" className="remove-button" disabled={queueBusy || queueActions.busy || queueActions.analyzing || queueActions.exporting || nativeBusy.current} aria-label={`Remove ${beat.folderName}`} title="Remove from queue" onClick={() => { if (!queueBusyRef.current && !nativeBusy.current && !queueActions.busy && !queueActions.analyzing && !queueActions.exporting) setQueue(folders.filter(item => item.folder !== beat.folder)); }}><X size={14} /></button>
        </div>)}
      </div>
      <div className="queue-footer">
        <QueueFooterActions actions={<>
          <button type="button" disabled={!queueActions.rename || queueBusy || queueActions.queue !== JSON.stringify(folders)} onClick={() => void emit(QUEUE_ACTION, { action: 'rename', queue: JSON.stringify(folders) })}>
            <Sparkles size={16} aria-hidden="true" /> Rename
          </button>
          <button type="button" disabled={queueBusy || (!queueActions.analyzing && (!queueActions.findKey || queueActions.queue !== JSON.stringify(folders)))} onClick={() => void emit(QUEUE_ACTION, { action: queueActions.analyzing ? 'cancel' : 'findKey', queue: JSON.stringify(folders) })}>
            <FileAudio2 size={16} aria-hidden="true" /> {queueActions.analyzing ? 'Cancel Key' : 'Find Key'}
          </button>
          <button type="button" disabled={queueActions.exporting || queueActions.uploading} onClick={() => void emit(QUEUE_ACTION, { action: 'mode', mode: queueActions.mode === 'upload' ? 'export' : 'upload', queue: '' })}>
            {queueActions.mode === 'upload' ? <ArrowDownToLine size={16} aria-hidden="true" /> : <CloudUpload size={16} aria-hidden="true" />} {queueActions.mode === 'upload' ? 'Switch to Export' : 'Switch to Upload'}
          </button>
        </>}>
          {queueActions.mode === 'upload'
            ? <button className="primary-button" type="button" title="Destination: 1CE Library (private)" disabled={queueBusy || (!queueActions.uploading && queueActions.connected && (!queueActions.upload || queueActions.queue !== JSON.stringify(folders)))} onClick={() => void emit(QUEUE_ACTION, { action: queueActions.uploading ? 'cancel' : queueActions.connected ? 'upload' : 'connect', queue: JSON.stringify(folders) })}>
              <CloudUpload size={16} aria-hidden="true" /> {queueActions.uploading ? 'Cancel' : queueActions.connected ? 'Upload to 1CE' : 'Sign in with 1CE'}
            </button>
            : <button className="primary-button" type="button" disabled={queueBusy || (!queueActions.exporting && (!queueActions.export || queueActions.queue !== JSON.stringify(folders)))} onClick={() => void emit(QUEUE_ACTION, { action: queueActions.exporting ? 'cancel' : 'export', queue: JSON.stringify(folders) })}>
              <ArrowDownToLine size={16} aria-hidden="true" /> {queueActions.exporting ? 'Cancel' : 'Export'}
            </button>}
        </QueueFooterActions>
        {queueBusy && <p role="status">Scanning beats…</p>}
      </div>
      {(queueError || windowError || queueActions.error) && <p className="timer-error" role="alert">{queueError || windowError || queueActions.error}</p>}
    </aside> : <>
    <div className="timer-controls" role="group" aria-label={active?.pendingFinishAt != null ? 'Production type' : 'Timer controls'}>
      {active?.pendingFinishAt != null ? (Object.keys(kindLabels) as Kind[]).map(kind =>
        <button type="button" key={kind} disabled={acting} onClick={() => void act('production_timer_classify', { id: active.id, kind })}>{kindLabels[kind]}</button>
      ) : <>
        <button className="timer-primary" type="button" disabled={acting}
          onClick={() => void act(!active ? 'production_timer_start' : active.running ? 'production_timer_pause' : 'production_timer_resume')}>
          {!active ? 'Start' : active.running ? 'Pause' : 'Resume'}
        </button>
        <button type="button" disabled={acting || !active} onClick={() => active && void act('production_timer_finish', { id: active.id })}>Finish</button>
      </>}
    </div>
    <section className="timer-clock" aria-live="polite">
      <span>{active?.pendingFinishAt != null ? 'Choose production type' : active ? active.running ? 'Tracking now' : active.interrupted ? 'Interrupted · paused' : 'Paused' : 'Ready to create'}</span>
      <strong>{time(active?.activeSeconds || 0)}</strong>
    </section>
    <div className="timer-metrics">
      <section><span>Today average</span><p><i className="metric-dot beat" /><b>{minutes(data.today.beatSeconds / Math.max(1, data.sessions.filter(item => item.localDate === data.today.date && item.kind === 'beat').length))}</b></p><p><i className="metric-dot loop" /><b>{minutes(data.today.loopSeconds / Math.max(1, data.sessions.filter(item => item.localDate === data.today.date && item.kind === 'loop').length))}</b></p></section>
      <section><span>Week average</span><p><i className="metric-dot beat" /><b>{minutes(data.beatAverageSeconds)}</b></p><p><i className="metric-dot loop" /><b>{minutes(data.loopAverageSeconds)}</b></p></section>
    </div>
    {(error || windowError) && <p className="timer-error" role="alert">{error || windowError}</p>}
    <button className="timer-records-link" type="button" onClick={() => void call('production_timer_open_history')}>View history<ChevronRight size={11} /></button>
    </>}
  </main>;
}

function startOfWeek(date: Date) {
  const value = new Date(date); const day = (value.getDay() + 6) % 7;
  value.setHours(12, 0, 0, 0); value.setDate(value.getDate() - day); return value;
}
const isoDate = (date: Date) => {
  const year = date.getFullYear(), month = String(date.getMonth() + 1).padStart(2, '0'), day = String(date.getDate()).padStart(2, '0');
  return `${year}-${month}-${day}`;
};

export function ProductionTimerHistory() {
  const { data, error, act } = useTimerSnapshot();
  const [openError, setOpenError] = useState('');
  const [weekOffset, setWeekOffset] = useState(0);
  const [kind, setKind] = useState<Kind>('beat');
  const [date, setDate] = useState(isoDate(new Date()));
  const [manualMinutes, setManualMinutes] = useState('30');
  const [note, setNote] = useState('');
  const weekStart = useMemo(() => { const value = startOfWeek(new Date()); value.setDate(value.getDate() + weekOffset * 7); return value; }, [weekOffset]);
  const weekEnd = useMemo(() => { const value = new Date(weekStart); value.setDate(value.getDate() + 6); return value; }, [weekStart]);
  const visible = data.sessions.filter(session => session.localDate >= isoDate(weekStart) && session.localDate <= isoDate(weekEnd)).sort((a, b) => b.localDate.localeCompare(a.localDate));
  const add = () => {
    const parsed = Math.round(Number(manualMinutes) * 60);
    if (parsed > 0) void act('production_timer_add_manual', { kind, localDate: date, activeSeconds: parsed, note: note.trim() || null });
  };
  const edit = (session: Session) => {
    const value = window.prompt('Minutes', String(minutes(session.activeSeconds)));
    if (value == null || Number(value) <= 0) return;
    void act('production_timer_update', { id: session.id, kind: session.kind, localDate: session.localDate, activeSeconds: Math.round(Number(value) * 60), note: session.note || null });
  };
  const remove = async (session: Session) => {
    if (await confirm(`Delete ${minutes(session.activeSeconds)} minutes of ${session.kind} from ${session.localDate}?`, { title: 'Delete production record', kind: 'warning', okLabel: 'Delete', cancelLabel: 'Keep' })) {
      await act('production_timer_delete', { id: session.id });
    }
  };
  const total = (target: Kind) => visible.filter(item => item.kind === target).reduce((sum, item) => sum + item.activeSeconds, 0);
  return <div className="timer-history">
    <header className="page-heading timer-history-heading"><div><span className="overline">PRODUCTION / TIME</span><h1>Time Tracker</h1><p className="page-description">Beat, loop, and mix production records stored locally.</p></div><button type="button" onClick={() => void call('production_timer_show').then(() => setOpenError('')).catch(cause => setOpenError(String(cause)))}><Clock3 size={17} /> Open compact timer</button></header>
    <section className="timer-history-summary">
      <button type="button" aria-label="Previous week" onClick={() => setWeekOffset(value => value - 1)}><ChevronLeft size={18} /></button>
      <div><strong>{new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' }).format(weekStart)} – {new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' }).format(weekEnd)}</strong><span>{minutes(total('beat'))} min beat · {minutes(total('loop'))} min loop · {minutes(total('mix'))} min mix</span></div>
      <button type="button" aria-label="Next week" disabled={weekOffset >= 0} onClick={() => setWeekOffset(value => value + 1)}><ChevronRight size={18} /></button>
    </section>
    <section className="timer-manual-entry" aria-label="Add manual record">
      <select aria-label="Production type" value={kind} onChange={event => setKind(event.target.value as Kind)}><option value="beat">Beat</option><option value="loop">Loop</option><option value="mix">Mix</option></select>
      <input aria-label="Date" type="date" value={date} onChange={event => setDate(event.target.value)} />
      <input aria-label="Minutes" type="number" min="1" step="1" value={manualMinutes} onChange={event => setManualMinutes(event.target.value)} />
      <input aria-label="Note" placeholder="Optional note" value={note} onChange={event => setNote(event.target.value)} />
      <button type="button" onClick={add}><Plus size={15} /> Add</button>
    </section>
    <section className="timer-history-list" aria-label="Production records">
      {visible.length === 0 ? <p>No records in this week.</p> : visible.map(session => <article key={session.id}>
        <i className={session.kind} /><div><strong>{kindLabels[session.kind]} · {minutes(session.activeSeconds)} min</strong><span>{session.localDate}{session.note ? ` · ${session.note}` : ''} · {session.source}</span></div>
        <button type="button" onClick={() => edit(session)}>Edit</button><button type="button" aria-label="Delete record" onClick={() => void remove(session)}><Trash2 size={15} /></button>
      </article>)}
    </section>
    {(error || openError) && <div className="error-banner" role="alert">{error || openError}</div>}
  </div>;
}
