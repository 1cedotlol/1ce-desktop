import React from 'react';
import ReactDOM from 'react-dom/client';
import App from './App';
import { ProductionTimerPopover } from './ProductionTimer';
import { TaskStrip } from './TaskStrip';
import { Startup } from './Startup';
import './styles.css';
import './shell.css';

const timerView = new URLSearchParams(window.location.search).get('view') === 'timer';
const tasksView = new URLSearchParams(window.location.search).get('view') === 'tasks';
// Inside the app the main window only shows the startup screen until 1CE Desktop's engine
// opens; the old screen stays as a browser-only design preview.
const inApp = '__TAURI_INTERNALS__' in window;
if (timerView) document.documentElement.classList.add('timer-view');
if (tasksView) document.documentElement.classList.add('task-strip-view');
ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    {tasksView ? <TaskStrip /> : timerView ? <ProductionTimerPopover /> : inApp ? <Startup /> : <App />}
  </React.StrictMode>,
);
