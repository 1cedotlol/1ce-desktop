import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { emit, listen } from '@tauri-apps/api/event';
import { confirm, open } from '@tauri-apps/plugin-dialog';
import { loadSmartRenamePreference, saveSmartRenamePreference, smartRenamePreview } from './smart-rename-preview';
import { QueueTitle } from './QueueTitle';
import { BeatReview } from './BeatReview';
import { readReviewPreference, writeReviewPreference, type Outcome } from './beat-review-model';
import { DeliveryPanel, DeliveryRecovery, type DeliveryReceipt } from './DeliveryPanel';
import { ProductionTimerHistory, type TimerSnapshot } from './ProductionTimer';
import { BEAT_QUEUE_EVENT, QUEUE_ACTION, QUEUE_ACTION_STATE, analyzableBeat, exportableBeat, isAudioBeat, receiveBeatQueue, mergeQueuePaths, canRunQueueAction, publishBeatQueue, readBeatQueue, type BeatFolder, type BeatQueueUpdate } from './beat-queue-state';
import { reviewedKey, type KeyAnalysis, type AudioStatus, type AudioRenameResult } from './audio-queue';
import { beatStatus } from './beat-status';
import { DropDisc, FilaRow } from './FilaView';
import { StudioSwitch, openedOnPurpose } from './StudioSwitch';
import { UPLOAD_DESTINATIONS, queueUploadItem, readQueueMode, uploadJobLabel, writeQueueMode, type QueueMode, type UploadDraft, type UploadJob } from './queue-upload';
import {
  CircleHelp, CloudUpload, FolderClosed,
  Clock3, Headphones, HardDrive, ListMusic, Settings2, Timer,
} from 'lucide-react';

type Section = 'organize' | 'timer' | 'review' | 'settings';
const sectionIds: Section[] = ['organize', 'timer', 'review', 'settings'];
// Reopen the last section; the queue is the first-run default.
function readLastSection(): Section {
  const asked = new URLSearchParams(window.location.search).get('section') as Section | null;
  if (asked && sectionIds.includes(asked)) return asked;
  try {
    const value = window.localStorage.getItem('onece.lastSection') as Section | null;
    return value && sectionIds.includes(value) ? value : 'organize';
  } catch { return 'organize'; }
}
type AudioFormat = 'wav' | 'mp3' | 'both';
type ScanState = BeatFolder['state'];
type AppStatus = { version: string; scanOnly: boolean; exportEngineReady: boolean };
type RenamePlan = { id: string; oldFolder: string; newFolder: string; oldFile: string; newFile: string };
type ExportConfig = { executable: string; mp3Folder: string; stemsFolder: string; projectsFolder: string; compatibilityMode: boolean };
type ExportJob = { folder: string; state: string; message: string; output: string | null; audioExported: boolean; uploadReady: boolean; keyAnalysis?: KeyAnalysis | null; keyProgress?: number | null; delivery?: DeliveryReceipt | null };
type ExportStatus = { jobs: ExportJob[]; running: boolean };
type ExplorerRequest = { action: 'export' | 'upload'; path: string };
type ExplorerSelection = { folder: string; project: string; audio: string | null };
const defaultTemplate = '{name} {bpm} {key} {producer}';

const browserPreview = typeof window !== 'undefined' && !('__TAURI_INTERNALS__' in window);

const designSamples = (browserPreview && new URLSearchParams(window.location.search).get('samples') !== '0') || (() => { try { return window.localStorage.getItem('onece.designSamples') === '1'; } catch { return false; } })();
const sampleFolders: BeatFolder[] = [
  { folder: 'preview/night', folderName: 'Night 140', displayName: 'Night 140', keyHint: '', bpm: 140, projectFile: 'Night 140.flp', projectCount: 1, state: 'ready', detail: 'Example' },
  { folder: 'preview/sunset', folderName: 'Sunset Drill 142', displayName: 'Sunset Drill 142', keyHint: '', bpm: 142, projectFile: 'Sunset Drill 142.flp', projectCount: 1, state: 'ready', detail: 'Example' },
  { folder: 'preview/ghost', folderName: 'Ghost Keys 138', displayName: 'Ghost Keys 138', keyHint: '', bpm: 138, projectFile: 'Ghost Keys 138.flp', projectCount: 1, state: 'ready', detail: 'Example' },
  { folder: 'preview/moon', folderName: 'Full Moon 95', displayName: 'Full Moon 95', keyHint: 'Dm', bpm: 95, projectFile: 'Full Moon 95.flp', projectCount: 1, state: 'ready', detail: 'Example' },
];
const sampleRows: Record<string, { tone: 'render' | 'validate' | 'key' | 'disk'; label: string; progress: number | 'run' | null; sub: string; keyText: string }> = {
  'preview/night': { tone: 'render', label: 'Rendering · 62%', progress: 62, sub: 'FLP · WAV + MP3 + stems', keyText: 'key not read yet' },
  'preview/sunset': { tone: 'validate', label: 'Find Key · 48%', progress: 48, sub: 'Audio validated · next one rendering', keyText: 'analyzing' },
  'preview/ghost': { tone: 'key', label: 'Needs key', progress: null, sub: 'Audio preserved · analysis was inconclusive', keyText: 'no key set' },
  'preview/moon': { tone: 'disk', label: 'Ready on disk', progress: null, sub: 'Master verified · delivery folder', keyText: 'Dm' },
};

const sections = [
  { id: 'organize', label: 'Queue', Icon: ListMusic },
  { id: 'timer', label: 'Produce', Icon: Timer },
  { id: 'review', label: 'Review', Icon: Headphones },
  { id: 'settings', label: 'Settings', Icon: Settings2 },
] as const;

function prettyState(state: ScanState) {
  return state === 'ready' ? 'Ready' : state === 'missing' ? 'No FLP' :
    state === 'multiple' ? 'Multiple FLPs' : 'Invalid folder';
}

function KeyResult({ result }: { result: KeyAnalysis }) {
  return <div className="queue-key-result">
    <span>{result.candidate ? `Key estimate: ${result.candidate.root} ${result.candidate.mode} · review` : 'Key inconclusive'}</span>
    <details><summary>Details</summary><span>{result.reason}. Experimental; confidence is not calibrated.</span>
      {result.alternatives.length > 0 && <span>Alternatives: {result.alternatives.map(c => `${c.root} ${c.mode}`).join(' / ')}</span>}
      <span>Audio: {result.audioPath}</span>
    </details>
  </div>;
}

export default function App() {
  const [section, setSection] = useState<Section>(readLastSection);
  const [uploadBusy, setUploadBusy] = useState(false);
  const [queueMode, setQueueModeState] = useState<QueueMode>(readQueueMode);
  const [uploadJobs, setUploadJobs] = useState<Record<string, UploadJob>>({});
  const [queueUploading, setQueueUploading] = useState(false);
  const [reviewNotice, setReviewNotice] = useState('');
  const uploadCancel = useRef(false);
  const setQueueMode = (mode: QueueMode) => { setQueueModeState(mode); writeQueueMode(mode); };
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [accountId, setAccountId] = useState<number | null>(null);
  const [explorerSignal, setExplorerSignal] = useState(0);
  const [folders, setFolders] = useState<BeatFolder[]>(() => readBeatQueue());
  const [selectedPath, setSelectedPath] = useState(() => readReviewPreference('selectedPath', ''));
  const [reviewIds, setReviewIds] = useState(() => readReviewPreference<Record<string, string>>('identities', {}));
  const [manualNames, setManualNames] = useState<Record<string, string>>({});
  const renameName = (beat: BeatFolder) => manualNames[beat.folder] || (smartRename ? beat.namePreview : null);
  const [showExamples] = useState(designSamples);
  const [nameTemplate, setNameTemplate] = useState(() => {
    try { return window.localStorage.getItem('onece.filenameTemplate') || defaultTemplate; }
    catch { return defaultTemplate; }
  });
  const [templateDraft, setTemplateDraft] = useState(nameTemplate);
  // Draft format/stems preferences are visual only until the Rust renderer is ready.
  const [audioFormat, setAudioFormat] = useState<AudioFormat>(() => {
    try {
      const value = window.localStorage.getItem('onece.previewAudioFormat');
      return value === 'wav' || value === 'mp3' || value === 'both' ? value : 'both';
    } catch { return 'both'; }
  });
  const [includeStems, setIncludeStems] = useState(() => {
    try { return window.localStorage.getItem('onece.previewStems') !== 'false'; }
    catch { return false; }
  });
  // Editing previews never writes files; Rename explicitly applies the queue names.
  const [smartRename, setSmartRename] = useState(() => {
    try { return loadSmartRenamePreference(window.localStorage); }
    catch { return false; }
  });
  const toggleSmartRename = () => {
    const next = !smartRename;
    setSmartRename(next);
    try { saveSmartRenamePreference(window.localStorage, next); }
    catch { /* Keep the current selection when local storage is unavailable. */ }
  };
  const [templateMessage, setTemplateMessage] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<AppStatus | null>(null);
  const [draggingFolders, setDraggingFolders] = useState(false);
  const [renameMessage, setRenameMessage] = useState<string | null>(null);
  const [recoveries, setRecoveries] = useState<RenamePlan[]>([]);
  const [exportConfig, setExportConfig] = useState<ExportConfig>({ executable: '', mp3Folder: '', stemsFolder: '', projectsFolder: '', compatibilityMode: true });
  const [exportJobs, setExportJobs] = useState<ExportJob[]>([]);
  const [exportBusy, setExportBusy] = useState(false);
  const [audioStatus, setAudioStatus] = useState<AudioStatus>({ running: false, jobs: [] });
  const [audioBusy, setAudioBusy] = useState(false);
  const audioRef = useRef(false);
  const audioEpoch = useRef(0);
  const [timerSettings, setTimerSettings] = useState<TimerSnapshot | null>(null);
  const [timerHistoryVersion, setTimerHistoryVersion] = useState(0);
  const exportRef = useRef(false);
  const exportEpoch = useRef(0);
  const renameBatchRef = useRef(false);
  const renameFailures = useRef<string[]>([]);
  const receivedQueue = useRef<string | null>(null);
  const queuePanelRef = useRef<HTMLElement | null>(null);
  const scanningRef = useRef(false);
  function deliveryBusy(value: boolean) { scanningRef.current = value; setBusy(value); }

  useEffect(() => {
    if (browserPreview) return;
    let disposed = false;
    let stop: (() => void) | undefined;
    let stopStudio: (() => void) | undefined;
    const bump = () => { if (!disposed) setExplorerSignal(value => value + 1); };
    // While the Studio is starting or open, it takes the Explorer requests; this screen only takes them
    // when it was opened on purpose or the Studio could not start.
    const bumpUnlessStudio = () => {
      if (openedOnPurpose) { bump(); return; }
      void invoke<{ state: string }>('studio_status')
        .then(status => { if (status.state === 'failed' || status.state === 'off') bump(); })
        .catch(bump);
    };
    void listen('explorer-request', bumpUnlessStudio).then(unlisten => {
      if (disposed) { unlisten(); return; }
      stop = unlisten;
      bumpUnlessStudio();
    }).catch(() => setError('The Explorer menu is unavailable.'));
    if (!openedOnPurpose) {
      void listen<{ state: string }>('studio-status', ({ payload }) => { if (payload.state === 'failed') bump(); })
        .then(unlisten => { if (disposed) unlisten(); else stopStudio = unlisten; })
        .catch(() => {});
    }
    return () => { disposed = true; stop?.(); stopStudio?.(); };
  }, []);

  const processedExplorerSignal = useRef(0);
  useEffect(() => {
    if (browserPreview || explorerSignal === processedExplorerSignal.current || busy || exportBusy || audioBusy || uploadBusy ||
        scanningRef.current || exportRef.current || audioRef.current || renameBatchRef.current) return;
    processedExplorerSignal.current = explorerSignal;
    scanningRef.current = true;
    setBusy(true);
    void (async () => {
      try {
        const requests = await invoke<ExplorerRequest[]>('take_explorer_requests');
        let queue = folders;
        for (const request of requests) {
          setSection('organize');
          try {
            const selection = await invoke<ExplorerSelection>('resolve_explorer_selection', { path: request.path });
            {
              // Upload from Explorer: the exported project goes to the Queue in Upload mode; without an export, its rendered audio does.
              const delivered = exportJobs.some(job => job.folder.toLowerCase() === selection.folder.toLowerCase() && job.delivery?.uploadReady);
              const useAudio = request.action === 'upload' && !delivered && !!selection.audio;
              const [beat] = await invoke<BeatFolder[]>('scan_beat_folders', { paths: [useAudio ? selection.audio : selection.folder], template: nameTemplate });
              if (!beat || (!useAudio && beat.projectFile !== selection.project)) throw new Error('The project selection changed. Open it from Explorer again.');
              if (request.action === 'upload') setQueueMode('upload');
              const same = (item: BeatFolder) => item.folder.toLowerCase() === beat.folder.toLowerCase();
              if (queue.length >= 250 && !queue.some(same)) throw new Error('The Beat Queue is full. Remove a beat and try again.');
              queue = queue.some(same) ? queue.map(item => same(item) ? beat : item) : [...queue, beat];
              setFolders(queue);
              setSelectedPath(beat.folder);
            }
            setError(null);
          } catch (cause) {
            setError(String(cause));
          }
        }
      } catch (cause) { setError(String(cause)); }
      finally { scanningRef.current = false; setBusy(false); }
    })();
  }, [explorerSignal, busy, exportBusy, audioBusy, uploadBusy, exportJobs, folders, nameTemplate]);

  useEffect(() => {
    if (browserPreview) return;
    let disposed = false, pending = false;
    const poll = async () => {
      if (pending || scanningRef.current) return;
      pending = true;
      const epoch = audioEpoch.current;
      try {
        const snapshot = await invoke<AudioStatus>('audio_analysis_status');
        if (disposed || epoch !== audioEpoch.current) return;
        setAudioStatus(snapshot); audioRef.current = snapshot.running; setAudioBusy(snapshot.running);
      } catch (cause) {
        if (!disposed && audioRef.current) setError(`Find Key status unavailable: ${String(cause)}`);
      } finally { pending = false; }
    };
    void poll(); const timer = window.setInterval(() => void poll(), 500);
    return () => { disposed = true; window.clearInterval(timer); };
  }, []);

  async function findAudioKeys() {
    if (browserPreview || scanningRef.current || renameBatchRef.current || exportRef.current || audioRef.current) return;
    const selected = folders.filter(analyzableBeat);
    if (!selected.length) return;
    audioEpoch.current++; scanningRef.current = true; setBusy(true); setError(null);
    try {
      await invoke('start_audio_analysis', { inputs: selected.map(beat => ({ path: beat.folder, title: manualNames[beat.folder] || beat.folderName })), template: nameTemplate });
      audioRef.current = true; setAudioBusy(true);
    } catch (cause) { setError(String(cause)); }
    finally { scanningRef.current = false; setBusy(false); }
  }

  async function cancelAudioAnalysis() {
    try { await invoke('cancel_audio_analysis'); }
    catch (cause) { setError(`Could not cancel Find Key: ${String(cause)}`); }
  }

  async function useAudioKey(beat: BeatFolder, analysis: KeyAnalysis) {
    if (audioRef.current || exportRef.current || renameBatchRef.current || scanningRef.current || beat.missingKey === false) return;
    const key = reviewedKey(analysis);
    if (!key) return;
    scanningRef.current = true; setBusy(true); setError(null);
    try {
      const preview = await invoke<{ proposed: string }>('preview_audio_name', { title: manualNames[beat.folder] || beat.folderName, detectedKey: key, template: nameTemplate });
      setManualNames(current => ({ ...current, [beat.folder]: preview.proposed }));
      setRenameMessage('Key estimate added to the preview. Review the name, then use Rename to apply it.');
    } catch (cause) { setError(String(cause)); }
    finally { scanningRef.current = false; setBusy(false); }
  }

  useEffect(() => {
    if (browserPreview) return;
    let disposed = false;
    let pending = false;
    const poll = async () => {
      if (pending || scanningRef.current) return;
      pending = true;
      const epoch = exportEpoch.current;
      try {
        const snapshot = await invoke<ExportStatus>('export_status');
        if (disposed || epoch !== exportEpoch.current) return;
        setExportJobs(snapshot.jobs);
        exportRef.current = snapshot.running; setExportBusy(snapshot.running);
      } catch { /* Older native binary may still be rebuilding. */ }
      finally { pending = false; }
    };
    void poll(); const timer = window.setInterval(() => void poll(), 1000);
    return () => { disposed = true; window.clearInterval(timer); };
  }, []);

  useEffect(() => {
    if (receivedQueue.current === JSON.stringify(folders)) { receivedQueue.current = null; return; }
    void publishBeatQueue(folders);
  }, [folders]);

  useEffect(() => {
    if (browserPreview) return;
    let disposed = false;
    let stop: (() => void) | undefined;
    void listen<BeatQueueUpdate>(BEAT_QUEUE_EVENT, ({ payload }) => {
      setFolders(current => {
        const next = receiveBeatQueue(current, payload);
        if (next !== current) receivedQueue.current = JSON.stringify(next);
        return next;
      });
    }).then(unlisten => { if (disposed) unlisten(); else stop = unlisten; });
    return () => { disposed = true; stop?.(); };
  }, []);

  useEffect(() => {
    if (browserPreview) return;
    void invoke<TimerSnapshot>('production_timer_snapshot').then(setTimerSettings).catch(cause => setError(String(cause)));
    let stop: undefined | (() => void);
    void listen('open-production-history', () => { setTimerHistoryVersion(value => value + 1); setSection('timer'); }).then(unlisten => { stop = unlisten; });
    return () => stop?.();
  }, []);

  async function startExport() {
    if (browserPreview || scanningRef.current || renameBatchRef.current || exportRef.current || audioRef.current) return;
    const selected = folders.filter(exportableBeat);
    if (!selected.length) return;
    exportEpoch.current++;
    scanningRef.current = true; setBusy(true); setError(null);
    try {
      await invoke('start_export', { inputs: selected.map(beat => ({ folder: beat.folder, expectedFile: beat.projectFile, title: manualNames[beat.folder] || beat.folderName })), format: audioFormat, stems: includeStems, template: nameTemplate });
      exportRef.current = true; setExportBusy(true);
    } catch (cause) { setError(String(cause)); }
    finally { scanningRef.current = false; setBusy(false); }
  }

  async function cancelExport() {
    try { await invoke('cancel_export'); }
    catch (cause) { setError(`Could not cancel: ${String(cause)}`); }
  }

  useEffect(() => {
    invoke<AppStatus>('get_app_status').then(setStatus).catch(() => {
      // Browser is only a design preview. Native commands require Tauri.
    });
  }, []);

  async function loadRecoveries() {
    if (browserPreview) return;
    try { setRecoveries(await invoke<RenamePlan[]>('pending_smart_renames')); }
    catch (cause) { setError(`Rename recovery needs attention: ${String(cause)}`); }
  }
  useEffect(() => { void loadRecoveries(); }, []);

  useEffect(() => {
    if (!browserPreview) void invoke<ExportConfig>('get_export_config').then(setExportConfig).catch(cause => setError(`Export configuration: ${String(cause)}`));
  }, []);

  async function chooseExportPath(kind: Exclude<keyof ExportConfig, 'compatibilityMode'>) {
    if (browserPreview || scanningRef.current || audioRef.current || exportRef.current) return;
    scanningRef.current = true; setBusy(true); setError(null);
    try {
      const picked = kind === 'executable'
        ? await open({ title: 'Select FL Studio FL64.exe', multiple: false, filters: [{ name: 'FL Studio', extensions: ['exe'] }] })
        : await open({ title: `Select ${kind === 'mp3Folder' ? 'MP3' : kind === 'stemsFolder' ? 'Stems + master WAV' : 'Projects'} destination`, directory: true, multiple: false });
      if (!picked || Array.isArray(picked)) return;
      setExportConfig(await invoke<ExportConfig>('save_export_config', { config: { ...exportConfig, [kind]: picked } }));
    } catch (cause) { setError(String(cause)); }
    finally { scanningRef.current = false; setBusy(false); }
  }

  async function renameProject(beat: BeatFolder, queue: BeatFolder[]): Promise<BeatFolder[] | null> {
    const proposed = renameName(beat);
    if (exportRef.current || audioRef.current || scanningRef.current || browserPreview || !proposed || (!isAudioBeat(beat) && !beat.projectFile)) return null;
    scanningRef.current = true;
    setBusy(true); setError(null); setRenameMessage(null);
    try {
      if (isAudioBeat(beat)) {
        const [result] = await invoke<AudioRenameResult[]>('rename_audio_files', { inputs: [{ path: beat.folder, newName: proposed }] });
        if (!result?.newPath || result.error) throw new Error(result?.error || 'Audio rename returned no destination');
        const audioFile = result.newPath.split(/[\\/]/).pop()!;
        const updated = queue.map(item => item.folder === beat.folder ? { ...item, folder: result.newPath!, folderName: proposed, audioFile } : item);
        // Publish the new identity before rescanning, even if a later scan fails.
        setFolders(updated);
        setManualNames(items => { const next = { ...items }; delete next[beat.folder]; return next; });
        try {
          const scanned = await invoke<BeatFolder[]>('scan_beat_folders', { paths: updated.map(item => item.folder), template: nameTemplate });
          setFolders(scanned); return scanned;
        } catch (cause) { setError(`Renamed successfully; rescan failed: ${String(cause)}`); return updated; }
      }
      const plan = await invoke<RenamePlan>('prepare_smart_rename', {
        folder: beat.folder, expectedFile: beat.projectFile, proposed, template: nameTemplate, manual: !!manualNames[beat.folder],
      });
      const newFolder = await invoke<string>('execute_smart_rename', { id: plan.id });
      preserveReviewIdentity(beat.folder, newFolder);
      // Retain the new path even if the follow-up scanner fails.
      setFolders(items => items.map(item => item.folder === beat.folder ? { ...item, folder: newFolder, folderName: proposed, projectFile: plan.newFile } : item));
      setManualNames(items => { const next = { ...items }; delete next[beat.folder]; next[newFolder] = proposed; return next; });
      const scanned = await invoke<BeatFolder[]>('scan_beat_folders', { paths: queue.map(item => item.folder === beat.folder ? newFolder : item.folder), template: nameTemplate });
      setFolders(scanned);
      return scanned;
    } catch (cause) { renameFailures.current.push(`${beat.folderName}: ${String(cause)}`); setError(String(cause)); return null; }
    finally { await loadRecoveries(); scanningRef.current = false; setBusy(renameBatchRef.current); }
  }

  const needsRename = (beat: BeatFolder) => beat.state === 'ready' && !!renameName(beat) &&
    (isAudioBeat(beat) ? beat.folderName !== renameName(beat) : !!beat.projectFile && (beat.folderName !== renameName(beat) || beat.projectFile !== `${renameName(beat)}.flp`));

  async function renameQueue() {
    if (exportRef.current || audioRef.current || scanningRef.current || renameBatchRef.current || browserPreview || recoveries.length > 0) return;
    renameBatchRef.current = true; renameFailures.current = []; setBusy(true);
    let queue = folders;
    const selected = folders.filter(needsRename).map(beat => beat.folder);
    try {
      for (const path of selected) {
        const beat = queue.find(item => item.folder === path);
        if (!beat || !needsRename(beat)) continue;
        const updated = await renameProject(beat, queue);
        if (!updated) { if (isAudioBeat(beat)) continue; break; }
        queue = updated;
      }
    } finally {
      renameBatchRef.current = false; setBusy(false);
      if (renameFailures.current.length) setError(renameFailures.current.join('\n'));
    }
  }

  function queueBeatTitle(beat: BeatFolder) {
    const job = exportJobs.find(item => item.folder === beat.folder);
    return job?.delivery?.finalName || manualNames[beat.folder] || (smartRename && (isAudioBeat(beat) ? beat.namePreview : smartRenamePreview(true, beat.projectFile, beat.namePreview))) || beat.displayName || beat.folderName;
  }
  const uploadable = folders.flatMap(beat => {
    const item = queueUploadItem(beat, queueBeatTitle(beat), exportJobs.find(job => job.folder === beat.folder)?.delivery);
    return item && uploadJobs[beat.folder]?.state !== 'done' ? [{ beat, item }] : [];
  });
  async function uploadFromReview(folder: string, draft: UploadDraft) {
    if (browserPreview || queueUploading || uploadBusy || !draft.audio || !draft.title.trim()) return;
    const account = accountId ?? await invoke<number | null>('desktop_upload_account').catch(() => null);
    if (!account) { setError('Connect your 1CE account first (Settings or the Queue in Upload mode).'); return; }
    setError(null); setReviewNotice('Uploading to your 1CE Library…'); setUploadBusy(true);
    setUploadJobs(jobs => ({ ...jobs, [folder]: { state: 'uploading', message: '' } }));
    try {
      const result = await invoke<{ id: string; reused: boolean }>('upload_private_beat', { account, title: draft.title.trim(), audioPath: draft.audio, stemsPath: draft.stems || null });
      setUploadJobs(jobs => ({ ...jobs, [folder]: { state: 'done', message: result.reused ? 'Already in 1CE Library' : 'In 1CE Library' } }));
      setReviewNotice(result.reused ? 'This audio is already in your private 1CE Library. The existing beat was kept.' : 'Beat saved to your private 1CE Library.');
    } catch (cause) {
      setUploadJobs(jobs => ({ ...jobs, [folder]: { state: 'error', message: String(cause) } }));
      setReviewNotice(''); setError(String(cause));
      if (/reconnect/i.test(String(cause))) setAccountId(null);
    } finally { setUploadBusy(false); }
  }
  async function disconnectUpload() {
    if (browserPreview || uploadBusy) return;
    try { await invoke('disconnect_desktop_upload'); setAccountId(null); } catch (cause) { setError(String(cause)); }
  }
  async function connectUpload() {
    if (browserPreview) return;
    try { setError(null); setAccountId(await invoke<number>('authorize_desktop_upload')); } catch (cause) { setError(String(cause)); }
  }
  async function uploadQueue() {
    if (browserPreview || queueUploading || busy || exportBusy || audioBusy || uploadBusy) return;
    const account = accountId ?? await invoke<number | null>('desktop_upload_account').catch(() => null);
    if (!account) { setError('Connect your 1CE account before uploading.'); return; }
    const pending = uploadable;
    if (!pending.length) return;
    uploadCancel.current = false; setQueueUploading(true); setUploadBusy(true); setError(null);
    setUploadJobs(jobs => ({ ...jobs, ...Object.fromEntries(pending.map(({ beat }) => [beat.folder, { state: 'queued', message: '' } as UploadJob])) }));
    const failures: string[] = [];
    try {
      for (const { beat, item } of pending) {
        if (uploadCancel.current) { setUploadJobs(jobs => { const next = { ...jobs }; if (next[beat.folder]?.state === 'queued') delete next[beat.folder]; return next; }); continue; }
        setUploadJobs(jobs => ({ ...jobs, [beat.folder]: { state: 'uploading', message: '' } }));
        try {
          const result = await invoke<{ id: string; reused: boolean }>('upload_private_beat', { account, title: item.title, audioPath: item.audio, stemsPath: item.stems });
          setUploadJobs(jobs => ({ ...jobs, [beat.folder]: { state: 'done', message: result.reused ? 'Already in 1CE Library' : 'In 1CE Library' } }));
        } catch (cause) {
          failures.push(`${item.title}: ${String(cause)}`);
          setUploadJobs(jobs => ({ ...jobs, [beat.folder]: { state: 'error', message: String(cause) } }));
          if (/reconnect/i.test(String(cause))) { uploadCancel.current = true; setAccountId(null); }
        }
      }
    } finally {
      setQueueUploading(false); setUploadBusy(false);
      if (failures.length) setError(failures.join('\n'));
    }
  }
  const queueActionState = { queue: JSON.stringify(folders), busy, rename: !busy && !exportBusy && !audioBusy && !queueUploading && !browserPreview && recoveries.length === 0 && folders.some(needsRename), export: !busy && !audioBusy && !queueUploading && !browserPreview && !!status?.exportEngineReady && recoveries.length === 0 && folders.some(exportableBeat), exporting: exportBusy, findKey: !busy && !exportBusy && !audioBusy && !queueUploading && !browserPreview && folders.some(analyzableBeat), analyzing: audioBusy, mode: queueMode, upload: !busy && !exportBusy && !audioBusy && !uploadBusy && !browserPreview && !!accountId && uploadable.length > 0, uploading: queueUploading, connected: !!accountId, error };
  const queueActionRef = useRef({ queueActionState, renameQueue, startExport, cancelExport, findAudioKeys, cancelAudioAnalysis, uploadQueue, connectUpload, setQueueMode });
  queueActionRef.current = { queueActionState, renameQueue, startExport, cancelExport, findAudioKeys, cancelAudioAnalysis, uploadQueue, connectUpload, setQueueMode };
  useEffect(() => { if (!browserPreview) void emit(QUEUE_ACTION_STATE, queueActionState); });
  useEffect(() => {
    if (browserPreview) return;
    let disposed = false; let stop: (() => void) | undefined;
    void listen<{ action: string; queue: string; mode?: QueueMode }>(QUEUE_ACTION, ({ payload }) => {
      const current = queueActionRef.current;
      if (payload.action === 'state') void emit(QUEUE_ACTION_STATE, current.queueActionState);
      else if (payload.action === 'mode' && (payload.mode === 'export' || payload.mode === 'upload') && !current.queueActionState.exporting && !current.queueActionState.uploading) current.setQueueMode(payload.mode);
      else if (payload.action === 'connect' && !current.queueActionState.connected) void current.connectUpload();
      else if (payload.action === 'upload' && canRunQueueAction('upload', current.queueActionState, payload.queue)) void current.uploadQueue();
      else if (payload.action === 'rename' && canRunQueueAction('rename', current.queueActionState, payload.queue)) void current.renameQueue();
      else if (payload.action === 'export' && canRunQueueAction('export', current.queueActionState, payload.queue)) void current.startExport();
      else if (payload.action === 'findKey' && canRunQueueAction('findKey', current.queueActionState, payload.queue)) void current.findAudioKeys();
      else if (payload.action === 'cancel' && canRunQueueAction('cancel', current.queueActionState, payload.queue)) { if (current.queueActionState.uploading) uploadCancel.current = true; else void (current.queueActionState.analyzing ? current.cancelAudioAnalysis() : current.cancelExport()); }
    }).then(unlisten => { if (disposed) unlisten(); else stop = unlisten; });
    return () => { disposed = true; stop?.(); };
  }, []);

  async function recoverRename(plan: RenamePlan) {
    if (exportRef.current || audioRef.current || scanningRef.current) return;
    scanningRef.current = true; setBusy(true); setError(null);
    try {
      const yes = await confirm(`Restore the original names?\n\nFolder: ${plan.oldFolder}\nFLP: ${plan.oldFile}\n\nCurrent destination: ${plan.newFolder}\nFLP: ${plan.newFile}\n\nRecovery stops if files changed or either name would overwrite something.`, { title: 'Recover interrupted rename', kind: 'warning', okLabel: 'Restore original names', cancelLabel: 'Cancel' });
      if (!yes) return;
      const original = await invoke<string>('recover_smart_rename', { id: plan.id });
      setRenameMessage('Original folder and FLP names restored.');
      const paths = [...new Set([...folders.map(item => item.folder === plan.newFolder ? original : item.folder), original])];
      setFolders(await invoke<BeatFolder[]>('scan_beat_folders', { paths, template: nameTemplate }));
    } catch (cause) { setError(String(cause)); }
    finally { await loadRecoveries(); scanningRef.current = false; setBusy(false); }
  }

  const usingExamples = designSamples && showExamples && folders.length === 0;
  const displayedFolders = usingExamples ? sampleFolders : folders;
  // Beat Review opens only after the producer picks a beat; nothing is selected by default.
  const activeBeat = displayedFolders.find(beat => beat.folder === selectedPath);
  const existingNames = useMemo(() => displayedFolders.map(beat => beat.folderName), [displayedFolders]);
  const activePath = activeBeat?.folder;
  const projectsToRender = useMemo(() => displayedFolders.filter(exportableBeat), [displayedFolders]);
  const statusFor = (beat: BeatFolder) => {
    const job = exportJobs.find(item => item.folder === beat.folder);
    const audio = audioStatus.jobs.find(item => item.path === beat.folder);
    return beatStatus(beat,
      job && { state: job.state, progress: job.keyProgress, audioExported: job.audioExported, delivery: job.delivery, keyAnalysis: job.keyAnalysis },
      audio && { state: audio.state, progress: audio.progress });
  };

  useEffect(() => {
    try { window.localStorage.setItem('onece.lastSection', section); }
    catch { /* keep the section in memory when storage is unavailable */ }
  }, [section]);

  useEffect(() => {
    if (!activePath) return;
    writeReviewPreference('selectedPath', activePath);
    setSelectedPath(activePath);
    if (reviewIds[activePath]) return;
    const next = { ...reviewIds, [activePath]: crypto.randomUUID() };
    setReviewIds(next);
    writeReviewPreference('identities', next);
  }, [activePath, reviewIds]);

  function preserveReviewIdentity(oldPath: string, newPath: string) {
    setSelectedPath(current => current === oldPath ? newPath : current);
    setReviewIds(current => {
      if (oldPath === newPath || !current[oldPath]) return current;
      const next = { ...current, [newPath]: current[oldPath] };
      delete next[oldPath];
      writeReviewPreference('identities', next);
      return next;
    });
  }

  async function reviewRenamed(oldBeat: BeatFolder, outcome: Outcome, title: string) {
    const newPath = outcome.newPath!;
    const withinOldFolder = (path: string) => path.slice(0, oldBeat.folder.length).toLowerCase() === oldBeat.folder.toLowerCase()
      && /^[\\/]/.test(path.slice(oldBeat.folder.length));
    const updated = folders.map(item => {
      if (item.folder === oldBeat.folder) {
        preserveReviewIdentity(item.folder, newPath);
        return { ...item, folder: newPath, folderName: title, namePreview: title,
          audioFile: item.kind === 'audio' ? newPath.split(/[\\/]/).at(-1) : item.audioFile,
          projectFile: outcome.newFile };
      }
      if (oldBeat.kind === 'audio' || !withinOldFolder(item.folder)) return item;
      const replaced = outcome.oldAudio?.toLowerCase() === item.folder.toLowerCase() && outcome.newAudio;
      const path = replaced || newPath + item.folder.slice(oldBeat.folder.length);
      preserveReviewIdentity(item.folder, path);
      return { ...item, folder: path, audioFile: path.split(/[\\/]/).at(-1), folderName: replaced ? title : item.folderName };
    });
    setFolders(updated);
    setManualNames(current => {
      const next = { ...current };
      for (const [index, beat] of folders.entries()) {
        if (beat.folder !== updated[index].folder) delete next[beat.folder];
      }
      delete next[oldBeat.folder];
      return next;
    });
    try { setFolders(await invoke<BeatFolder[]>('scan_beat_folders', { paths: updated.map(item => item.folder), template: nameTemplate })); }
    catch (cause) { setError(`Renamed successfully; rescan failed: ${String(cause)}`); }
  }
  // Counts only projects that will be rendered; audio files and stale folders are not part of this total.
  const exported = useMemo(() => projectsToRender.filter(item => exportJobs.some(job => job.folder === item.folder && job.uploadReady && !!job.delivery)).length, [projectsToRender, exportJobs]);

  useEffect(() => {
    try {
      window.localStorage.setItem('onece.previewAudioFormat', audioFormat);
      window.localStorage.setItem('onece.previewStems', String(includeStems));
    } catch { /* Storage may be unavailable in embedded previews. */ }
  }, [audioFormat, includeStems]);

  async function scanFolders(picked: string[]) {
    if (exportRef.current || audioRef.current || renameBatchRef.current || scanningRef.current || picked.length === 0) return;
    scanningRef.current = true;
    setError(null);
    setBusy(true);
    try {
      const paths = mergeQueuePaths(folders.map(item => item.folder), picked);
      if (paths.length > 250) {
        setError('The queue supports up to 250 items. Remove some beats before adding more.');
        return;
      }
      const scanned = await invoke<BeatFolder[]>('scan_beat_folders', { paths, template: nameTemplate });
      setFolders(scanned);
    } catch (cause) {
      setError(`Couldn't scan beats. ${String(cause)}`);
    } finally {
      scanningRef.current = false;
      setBusy(false);
    }
  }

  useEffect(() => {
    if (browserPreview || section !== 'organize') return;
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
    }).then((unlisten) => { if (disposed) unlisten(); else stop = unlisten; })
      .catch(() => { if (!disposed) setError('Drag and drop is unavailable.'); });
    return () => { disposed = true; stop?.(); setDraggingFolders(false); };
  }, [section, folders, nameTemplate]);

  async function applyTemplate() {
    if (exportRef.current || audioRef.current || renameBatchRef.current || scanningRef.current) return;
    const draft = templateDraft.trim();
    const unsafe = '<>:"/\\|?*';
    const outsideFields = draft.replace(/\{(?:name|bpm|key|producer)\}/g, '');
    const foundFields = draft.match(/\{(?:name|bpm|key|producer)\}/g) || [];
    if (!draft.includes('{name}') || draft.length > 200 ||
      [...draft].some((char) => unsafe.includes(char) || char.charCodeAt(0) < 32) ||
      outsideFields.includes('{') || outsideFields.includes('}') ||
      new Set(foundFields).size !== foundFields.length) {
      setTemplateMessage('Use {name}, {bpm}, {key} and {producer}. Avoid invalid filename characters.');
      return;
    }
    try {
      if (!browserPreview) {
        await invoke('preview_beat_name', { title: 'test 140 e @producer', flpBpm: 140, detectedKey: null, template: draft });
      }
      window.localStorage.setItem('onece.filenameTemplate', draft);
      setNameTemplate(draft);
      setTemplateMessage(browserPreview ? 'Saved for visual preview. Native renaming is not enabled.' : 'Template saved; future folder scans will use it.');
      if (!browserPreview && folders.length > 0) {
        const scanned = await invoke<BeatFolder[]>('scan_beat_folders', { paths: folders.map((folder) => folder.folder), template: draft });
        setFolders(scanned);
      }
    } catch (cause) {
      setTemplateMessage(`Template rejected: ${String(cause)}`);
    }
  }

  useEffect(() => {
    if (browserPreview) return;
    void invoke<number | null>('desktop_upload_account').then(setAccountId).catch(() => setAccountId(null));
  }, [section]);

  const wavOn = audioFormat !== 'mp3', mp3On = audioFormat !== 'wav';
  const toggleFormat = (kind: 'wav' | 'mp3') => {
    const wav = kind === 'wav' ? !wavOn : wavOn, mp3 = kind === 'mp3' ? !mp3On : mp3On;
    if (wav || mp3) setAudioFormat(wav && mp3 ? 'both' : wav ? 'wav' : 'mp3');
  };
  const formatLabel = audioFormat === 'both' ? 'WAV + MP3' : audioFormat.toUpperCase();
  async function pickToQueue(kind: 'folder' | 'audio') {
    try {
      const chosen = await open(kind === 'folder' ? { directory: true, multiple: true } : { directory: false, multiple: true, filters: [{ name: 'Audio', extensions: ['wav', 'mp3'] }] });
      const paths = Array.isArray(chosen) ? chosen : typeof chosen === 'string' ? [chosen] : [];
      if (paths.length) await scanFolders(paths);
    } catch { setError('Could not open the file picker.'); }
  }
  async function openCompactQueue() {
    try { await invoke('production_timer_set_queue_mode', { enabled: true }); await invoke('production_timer_show'); }
    catch (cause) { setError(String(cause)); }
  }
  const goReview = (beat: BeatFolder) => { if (usingExamples) return; setError(null); setSelectedPath(beat.folder); setSection('review'); };
  const toggleExpanded = (folder: string) => setExpanded(items => ({ ...items, [folder]: !items[folder] }));

  function filaRow(beat: BeatFolder) {
    const sample = usingExamples ? sampleRows[beat.folder] : undefined;
    const job = exportJobs.find(item => item.folder === beat.folder);
    const audioJob = audioStatus.jobs.find(item => item.path === beat.folder);
    const uploadJob = !sample && queueMode === 'upload' ? uploadJobs[beat.folder] : undefined;
    const st = sample ?? (uploadJob ? uploadJobLabel(uploadJob) : statusFor(beat));
    const tone = st.tone;
    const label = st.label;
    const isAudio = isAudioBeat(beat);
    const progress: number | 'run' | null = sample ? sample.progress
      : tone === 'validate' ? (job?.state === 'analyzing' ? job.keyProgress ?? 0 : audioJob?.progress ?? 0)
      : tone === 'render' ? 'run' : null;
    const sub = sample?.sub ?? (isAudio ? `${beat.audioFile?.split('.').pop()?.toUpperCase() ?? 'Audio'} · standalone audio` : `FLP · ${formatLabel}${includeStems ? ' + stems' : ''}`);
    const deliveredKey = job?.delivery?.key ? `${job.delivery.key.root}${job.delivery.key.mode === 'minor' ? 'm' : ''}` : '';
    const keyText = sample?.keyText ?? (tone === 'validate' ? 'analyzing' : tone === 'key' ? 'no key set' : deliveredKey || beat.keyHint || (beat.missingKey === false ? 'key in title' : 'key not read yet'));
    const open = !!expanded[beat.folder];
    const action = tone === 'render'
      ? <button type="button" className="m-btn m-btn-quiet m-btn-sm" disabled={!usingExamples && !exportBusy} onClick={() => { if (!usingExamples) void cancelExport(); }}>Cancel</button>
      : tone === 'key' ? <button type="button" className="m-btn m-btn-primary m-btn-sm" onClick={() => toggleExpanded(beat.folder)}>Set key</button>
      : tone === 'disk' ? <button type="button" className="m-btn m-btn-sm" onClick={() => goReview(beat)}>Prepare upload</button>
      : tone === 'idle' ? <button type="button" className="m-btn m-btn-quiet m-btn-sm" disabled={usingExamples || busy} onClick={() => goReview(beat)}>Review</button>
      : <button type="button" className="m-btn m-btn-quiet m-btn-sm" onClick={() => toggleExpanded(beat.folder)}>View details</button>;
    const pendingPanel = !usingExamples && job && job.audioExported && job.output && !['key_queued', 'analyzing'].includes(job.state);
    const hasExtras = !usingExamples && (!!audioJob || !!job || beat.needsTempoReview || beat.state !== 'ready' || uploadJob?.state === 'error');
    const extras = hasExtras ? <>
      {beat.state !== 'ready' && <span>{prettyState(beat.state)} · {beat.detail}</span>}
      {beat.needsTempoReview && <span>Check the BPM difference between the FLP and the name.</span>}
      {audioJob && <div className="queue-key-result" role="status">
        {['queued', 'analyzing', 'decoding'].includes(audioJob.state) ? <span>{audioJob.state === 'queued' ? 'Waiting for Find Key' : 'Finding key…'}</span> : <span>{audioJob.error || (audioJob.state === 'cancelled' ? 'Find Key cancelled' : audioJob.state === 'title_key' ? 'Key from title preserved; analysis skipped.' : '')}</span>}
        {audioJob.analysis && <><KeyResult result={audioJob.analysis} />{beat.missingKey !== false && reviewedKey(audioJob.analysis) && <button type="button" disabled={busy || audioBusy || exportBusy} onClick={() => void useAudioKey(beat, audioJob.analysis!)}>Use estimate in name preview</button>}{beat.missingKey === false && <span>Key from title preserved.</span>}</>}
      </div>}
      {job?.keyAnalysis && <KeyResult result={job.keyAnalysis} />}
      {job && <span title={job.output ? `${job.message}\n${job.output}` : job.message}>{job.message}</span>}
      {uploadJob?.state === 'error' && <span>{uploadJob.message}</span>}
      {pendingPanel && <DeliveryPanel key={JSON.stringify([job!.output, manualNames[beat.folder] || beat.namePreview || beat.folderName, nameTemplate])}
        attempt={job!.output!} title={manualNames[beat.folder] || beat.namePreview || beat.folderName} template={nameTemplate}
        candidate={job!.keyAnalysis?.candidate} disabled={browserPreview || busy || exportBusy || audioBusy} onBusy={deliveryBusy} delivered={job!.delivery} />}
    </> : undefined;
    return <FilaRow key={beat.folder} tone={tone} label={label} progress={progress} sub={sub} keyText={keyText} expanded={open} extras={extras}
      bpm={beat.bpm != null ? String(beat.bpm) : '—'} action={action}
      title={<QueueTitle value={job?.delivery?.finalName || manualNames[beat.folder] || (smartRename && (isAudio ? beat.namePreview : smartRenamePreview(true, beat.projectFile, beat.namePreview))) || beat.displayName || beat.folderName}
        disabled={usingExamples || busy || exportBusy || audioBusy || beat.state !== 'ready'} onSave={name => setManualNames(items => ({ ...items, [beat.folder]: name }))} />}
      remove={usingExamples ? undefined : () => { setFolders(items => items.filter(item => item.folder !== beat.folder)); setManualNames(items => { const next = { ...items }; delete next[beat.folder]; return next; }); }}
      removeLabel={`Remove ${beat.folderName}`} />;
  }

  const reviewNode = activeBeat && reviewIds[activeBeat.folder] ? <BeatReview key={activeBeat.folder}
    beat={activeBeat} beatId={reviewIds[activeBeat.folder]} existingNames={existingNames}
    initialName={manualNames[activeBeat.folder] || activeBeat.folderName}
    smartRename={smartRename} toggleSmartRename={toggleSmartRename} template={nameTemplate}
    browserPreview={browserPreview} busy={busy || exportBusy || audioBusy || uploadBusy} setBusy={deliveryBusy}
    delivery={exportJobs.find(job => job.folder === activeBeat.folder && job.delivery?.uploadReady)?.delivery}
    onUpload={draft => void uploadFromReview(activeBeat.folder, draft)}
    onRenamed={(outcome, title) => reviewRenamed(activeBeat, outcome, title)} onRecovery={loadRecoveries} />
    : <section className="beat-review-panel" aria-labelledby="beat-review-heading">
      <h2 id="beat-review-heading">No beat selected</h2>
      <p>Pick a beat in the Queue and use its Review button to open it here.</p>
      <button type="button" className="secondary-button" onClick={() => setSection('organize')}>Go to Queue</button>
    </section>;

  return (
    <div className="m-app">
      <aside className="m-side">
        <div className="m-brand" aria-label="1CE Desktop"><div className="m-brand-mark"><img src="/logo.png" alt="1CE" /></div><span className="m-brand-name">Desktop</span></div>
        <div className="m-nav-label">Sections</div>
        <nav className="m-nav" aria-label="Sections">
          {sections.map(({ id, label, Icon }) => (
            <button key={id} type="button" className={`m-nav-item${section === id ? ' active' : ''}`} aria-current={section === id ? 'page' : undefined} onClick={() => { setError(null); setSection(id); }}>
              <Icon size={16} strokeWidth={1.8} aria-hidden="true" />{label}
            </button>
          ))}
          <StudioSwitch enabled={!browserPreview} />
        </nav>
        <div className="m-side-bottom">
          <span><span className={`m-dot${accountId ? '' : ' off'}`} />{accountId ? 'Account connected' : 'Account not connected'}</span>
          <span>Version {status?.version || '0.2.0-alpha.5'}</span>
        </div>
      </aside>

      <main className={`m-main${section === 'organize' ? '' : ' m-scroll'}${usingExamples ? ' samples' : ''}`}>
        {section === 'organize' ? (
          <>
            <header className="m-head">
              <div className="m-overline">Queue · {displayedFolders.length} {displayedFolders.length === 1 ? 'item' : 'items'}</div>
              <h1 className="m-title">Queue</h1>
              <p className="m-desc">{displayedFolders.length === 0
                ? 'Drop FL project folders or WAV/MP3 audio to get started. Nothing goes to the 1CE Library without your confirmation.'
                : queueMode === 'upload'
                  ? `${uploadable.length} of ${displayedFolders.length} ready to upload to the 1CE Library as private. Export FL projects first; WAV/MP3 files go as they are.`
                  : `${exported} of ${projectsToRender.length} ready on disk. Find Key analyzes the validated beat while the next one renders, with progress per beat.`}</p>
            </header>
            {error && <div className="m-notice err" role="alert"><span>{error}</span><button type="button" onClick={() => setError(null)}>Dismiss</button></div>}
            {renameMessage && <div className="m-notice" role="status"><span>{renameMessage}</span></div>}
            {recoveries.map(plan => <div className="m-notice" role="alert" key={plan.id}>
              <span>Interrupted rename: {plan.oldFolder} → {plan.newFolder}</span>
              <button type="button" disabled={busy || exportBusy || audioBusy} onClick={() => void recoverRename(plan)}>Recover</button>
            </div>)}

            {displayedFolders.length === 0 ? (
              <section ref={queuePanelRef} className={`m-card m-drop${draggingFolders ? ' is-dragging' : ''}`} aria-label="Beat queue">
                <DropDisc />
                <h2>Drop here</h2>
                <p>Folders with .flp or WAV/MP3 files</p>
                <div className="m-row" style={{ marginTop: 8 }}>
                  <button type="button" className="m-btn" disabled={busy || browserPreview} onClick={() => void pickToQueue('folder')}>Choose folder</button>
                  <button type="button" className="m-btn" disabled={busy || browserPreview} onClick={() => void pickToQueue('audio')}>Choose audio</button>
                </div>
              </section>
            ) : (
              <section ref={queuePanelRef} className={`m-card m-list${draggingFolders ? ' is-dragging' : ''}`} aria-label="Beat queue">
                <div className="m-grid m-lhead"><span>Project</span><span>BPM · Key</span><span>Status</span><span style={{ textAlign: 'right' }}>Action</span></div>
                {displayedFolders.map(filaRow)}
              </section>
            )}

            <footer className="m-bar">
              <div className="m-row">
              <div className="m-seg" role="radiogroup" aria-label="Queue mode">
                {(['export', 'upload'] as const).map(mode => <button key={mode} type="button" role="radio" aria-checked={queueMode === mode} className={`m-seg-item${queueMode === mode ? ' on' : ''}`} disabled={exportBusy || queueUploading} onClick={() => setQueueMode(mode)}>{mode === 'export' ? 'Export' : 'Upload'}</button>)}
              </div>
              <span className="m-sep" />
              {queueMode === 'upload' ? (
                <div className="m-row">
                  <span className="m-muted">Destination</span>
                  {UPLOAD_DESTINATIONS.map(dest => <span key={dest.id} className="m-chip on" title="More destinations will come later">{dest.label} · {dest.detail}</span>)}
                  <span className="m-sep" />
                  {accountId ? <span className="m-muted">Account connected</span> : <button type="button" className="m-chip" disabled={browserPreview || queueUploading} onClick={() => void connectUpload()}>Connect 1CE</button>}
                </div>
              ) : displayedFolders.length === 0 ? (
                <div className="m-row">
                  <span className="m-muted">Format</span>
                  <button type="button" className={`m-chip${wavOn ? ' on' : ''}`} aria-pressed={wavOn} disabled={exportBusy} onClick={() => toggleFormat('wav')}>WAV</button>
                  <button type="button" className={`m-chip${mp3On ? ' on' : ''}`} aria-pressed={mp3On} disabled={exportBusy} onClick={() => toggleFormat('mp3')}>MP3</button>
                  <span className="m-sep" />
                  <span className="m-muted">Include stems with this delivery</span>
                  <button type="button" role="switch" aria-label="Include stems with this delivery" aria-checked={includeStems} disabled={exportBusy} className={`m-toggle${includeStems ? ' on' : ''}`} onClick={() => setIncludeStems(current => !current)} />
                </div>
              ) : (
                <div className="m-row">
                  <span className="m-muted">Batch actions</span>
                  <button type="button" className="m-chip" disabled={!audioBusy && !queueActionState.findKey} onClick={() => void (audioBusy ? cancelAudioAnalysis() : findAudioKeys())} title="Analyze all WAV/MP3 files without exporting or renaming">{audioBusy ? 'Cancel Find Key' : 'Find Key'}</button>
                  <button type="button" className="m-chip" disabled={!queueActionState.rename} onClick={() => void renameQueue()} title="Apply the reviewed names to projects and audio files">Rename</button>
                  <button type="button" className={`m-chip${smartRename ? ' on' : ''}`} aria-pressed={smartRename} disabled={busy || exportBusy || audioBusy} onClick={toggleSmartRename} title="Preview smart names">Smart Rename</button>
                  <span className="m-sep" />
                  <button type="button" className={`m-chip${wavOn ? ' on' : ''}`} aria-pressed={wavOn} disabled={exportBusy} onClick={() => toggleFormat('wav')}>WAV</button>
                  <button type="button" className={`m-chip${mp3On ? ' on' : ''}`} aria-pressed={mp3On} disabled={exportBusy} onClick={() => toggleFormat('mp3')}>MP3</button>
                  <button type="button" className={`m-chip${includeStems ? ' on' : ''}`} aria-pressed={includeStems} disabled={exportBusy} onClick={() => setIncludeStems(current => !current)}>{includeStems ? 'Stems: automatic ZIP' : 'No stems'}</button>
                </div>
              )}
              </div>
              <div className="m-row">
                {displayedFolders.length > 0 && <button type="button" className="m-btn m-btn-quiet" disabled={browserPreview} onClick={() => void openCompactQueue()}>Open compact queue</button>}
                {queueMode === 'upload'
                  ? <button type="button" className="m-btn m-btn-primary" disabled={usingExamples || (!queueUploading && !queueActionState.upload)} onClick={() => { if (queueUploading) uploadCancel.current = true; else void uploadQueue(); }} title={queueUploading ? 'Stop after the current beat' : !accountId ? 'Connect your 1CE account first' : uploadable.length ? 'Upload the ready beats to your 1CE Library as private' : 'Export FL projects first or add WAV/MP3 files'}>{queueUploading ? 'Cancel' : uploadable.length ? `Upload ${uploadable.length} to 1CE` : 'Upload to 1CE'}</button>
                  : <button type="button" className="m-btn m-btn-primary" disabled={usingExamples || (!exportBusy && !queueActionState.export)} onClick={() => void (exportBusy ? cancelExport() : startExport())} title={exportBusy ? 'Cancel this batch' : 'Export the FL projects in the queue'}>{exportBusy ? 'Cancel' : displayedFolders.length === 0 ? 'Export' : 'Export pending'}</button>}
              </div>
            </footer>
          </>
        ) : section === 'review' ? (
          <div className="page-content review-page">
            <header className="page-heading"><div><span className="overline">REVIEW</span><h1>Review</h1><p className="page-description">Listen, check the key and the name before uploading. Only the beat you pick opens here.</p></div></header>
            {error && <div className="error-banner" role="alert">{error}</div>}
            {reviewNotice && <div className="m-notice" role="status"><span>{reviewNotice}</span><button type="button" onClick={() => setReviewNotice('')}>Dismiss</button></div>}
            <div className="beat-review-column">{reviewNode}</div>
          </div>
        ) : section === 'timer' ? (
          <div className="page-content"><ProductionTimerHistory key={timerHistoryVersion} /></div>
        ) : (
          <div className="page-content">
            <header className="page-heading"><div><span className="overline">YOUR PREFERENCES</span><h1>Settings</h1><p className="page-description">A few essentials for your desktop workflow.</p></div></header>
            <section className="settings-surface" aria-label="Desktop settings">
              <div className="quick-export-preferences" aria-label="Naming template and export destinations">
                <div className="quick-template">
                  <label htmlFor="top-filename-template">Naming template</label>
                  <div className="template-editor"><input id="top-filename-template" aria-label="Export filename template" type="text" value={templateDraft} onChange={(e) => setTemplateDraft(e.target.value)} spellCheck={false} /><button type="button" disabled={busy || exportBusy || audioBusy} onClick={applyTemplate}>Save</button></div>
                  <span>Variables: {'{name}'}, {'{bpm}'}, {'{key}'}, {'{producer}'}</span>
                  {templateMessage && <span role="status" className="template-feedback">{templateMessage}</span>}
                </div>
                <div className="quick-destinations">
                  <strong>Destinations</strong>
                  {([
                    ['mp3Folder', 'MP3'],
                    ['projectsFolder', 'Projects'],
                  ] as const).map(([key, label]) => <div className="quick-destination" key={key}>
                    <span>{label}</span><span className="destination-path" title={exportConfig[key]}>{exportConfig[key] || 'Choose folder'}</span>
                    <button type="button" className="quiet-button" aria-label={`Choose ${label} destination`} disabled={browserPreview || busy || exportBusy} onClick={() => void chooseExportPath(key)}>Choose</button>
                  </div>)}
                </div>
              </div>
              <div className="setting-row"><div className="setting-icon"><CloudUpload size={19} /></div><div className="setting-copy"><strong>1CE account</strong><span>{accountId ? 'Connected. Uploads from the Queue and Review go to your 1CE Library as private.' : 'Connect to upload beats to your 1CE Library from the Queue or Review.'}</span></div><button type="button" className="quiet-button" disabled={browserPreview || uploadBusy} onClick={() => void (accountId ? disconnectUpload() : connectUpload())}>{accountId ? 'Disconnect' : 'Connect'}</button></div>
              <div className="setting-row"><div className="setting-icon"><HardDrive size={19} /></div><div className="setting-copy"><strong>FL Studio</strong><span title={exportConfig.executable}>{exportConfig.executable || 'Select your installed FL Studio executable.'}</span></div><button type="button" className="quiet-button" disabled={browserPreview || busy || exportBusy} onClick={() => void chooseExportPath('executable')}>Choose</button></div>
              <div className="setting-row"><button type="button" className="setting-icon setting-icon-button" aria-label="Open timer history" title="Open timer history" onClick={() => { setError(null); setSection('timer'); }}><Clock3 size={19} /></button><div className="setting-copy"><strong>Production Timer — Show in Windows tray</strong><span>Track Beat, Loop, and Mix sessions. Closing the compact window keeps the current session available.</span></div><button className="stems-switch" type="button" role="switch" aria-label="Show Production Timer in Windows tray" aria-checked={timerSettings?.enabled || false} disabled={browserPreview || !timerSettings} onClick={() => {
                void invoke<TimerSnapshot>('set_production_timer_enabled', { enabled: !timerSettings?.enabled }).then(setTimerSettings).catch(cause => setError(String(cause)));
              }}><span /></button></div>
              <div className="setting-row"><div className="setting-icon"><HardDrive size={19} /></div><div className="setting-copy"><strong>Render compatibility mode</strong><span>Recommended for FL Studio 24. Its window may appear. Off uses experimental isolated rendering.</span></div><button className="stems-switch" type="button" role="switch" aria-label="Render compatibility mode" aria-checked={exportConfig.compatibilityMode} disabled={browserPreview || busy || exportBusy} onClick={() => {
                void invoke<ExportConfig>('save_export_config', { config: { ...exportConfig, compatibilityMode: !exportConfig.compatibilityMode } }).then(setExportConfig).catch(cause => setError(String(cause)));
              }}><span /></button></div>
              <div className="setting-row"><div className="setting-icon"><FolderClosed size={19} /></div><div className="setting-copy"><strong>Delivery recovery</strong><span>Verify or resume an export from its private recovery records. Music destinations remain unchanged.</span><DeliveryRecovery disabled={browserPreview || busy || exportBusy} onBusy={deliveryBusy} defaultPath={exportConfig.stemsFolder} /></div></div>
              <div className="setting-row"><div className="setting-icon"><CircleHelp size={19} /></div><div className="setting-copy"><strong>About 1CE Desktop</strong><span>{status?.version || '0.2.0-alpha.5'} · Windows-first · Local by design</span></div><span className="setting-state">Alpha</span></div>
            </section>
            {error && <div className="error-banner" role="alert">{error}</div>}
          </div>
        )}
      </main>
    </div>
  );
}
