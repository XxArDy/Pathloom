import { useEffect, useMemo } from 'react';
import { useTranslation } from 'react-i18next';
import { IconX, IconMap, IconPlayerPlay, IconHourglassEmpty, IconLayoutBoard, IconListDetails, IconFocus2, IconChartDonut, IconInbox, IconCalendarEvent, IconTimeline, IconPlus } from '@tabler/icons-react';
import { useApp } from '../store';
import { Sidebar } from './Sidebar';
import { CanvasView } from './CanvasView';
import { Inspector } from './Inspector';
import { ListView } from './ListView';
import { SettingsDialog } from './SettingsDialog';
import { ProposalsDialog } from './ProposalsDialog';
import { EmptyBoard } from './EmptyBoard';
import { InboxDialog } from './InboxDialog';
import { AgentBanner } from './AgentBanner';
import { ActiveAgents, GitBadge, UsageMeter } from './LiveBits';
import { OverviewView } from './OverviewView';
import { AgendaView } from './AgendaView';
import { TemplateDialog } from './TemplateDialog';
import { TimelineView } from './TimelineView';
import { PeopleDialogs } from './PeopleDialogs';
import { startReminders } from '../reminders';
import { CommandPalette } from './CommandPalette';
import { startAgentSync } from '../agentSync';
import { effectiveKeymap, label, useAppShortcuts, useKeys } from '../keys';
import { openProject } from '../projectActions';
import { errorText } from '../api';

function TabsBar() {
  const { t } = useTranslation();
  const { openBoards, activeBoard, openBoard, closeBoard, exec, set } = useApp();
  const keys = effectiveKeymap(useKeys((s) => s.overrides));
  return (
    <div className="tabs">
      <div className="tab-list" role="tablist">
        {openBoards.map((b) => (
          <div key={b} role="tab" aria-selected={b === activeBoard} className={`tab ${b === activeBoard ? 'on' : ''}`} onClick={() => void openBoard(b)}>
            <IconMap size={15} />
            {b}
            <button className="tab-x" aria-label="close" onClick={(e) => { e.stopPropagation(); void closeBoard(b); }}>
              <IconX size={12} />
            </button>
          </div>
        ))}
      </div>
      <div className="tab-actions">
        <button className={`btn sm ${exec ? 'on' : ''}`} aria-pressed={exec} title={`${t('exec.hint')} (${label('app.focus', keys)})`} onClick={() => set({ exec: !exec, view: 'board' })}>
          <IconFocus2 size={14} />{t('exec.on')}
        </button>
      </div>
    </div>
  );
}

function StatusBar() {
  const { t } = useTranslation();
  const { stages, save } = useApp();
  const ready = stages
    .filter((s) => s.status === 'ready' || s.status === 'active')
    .reduce((n, s) => n + s.tasks.filter((x) => !(x.sub.length ? x.sub.every((y) => y.done) : x.done)).length, 0);
  const blocked = stages.filter((s) => s.status === 'blocked').length;
  return (
    <div className="status">
      <span><IconPlayerPlay size={13} className="ac" />{t('statusbar.ready', { count: ready })}</span>
      {blocked > 0 && <span><IconHourglassEmpty size={13} />{t('statusbar.blocked', { count: blocked })}</span>}
      <span className="grow" />
      <span className={save.kind === 'error' ? 'bad' : ''}>
        {save.kind === 'saved' ? t('statusbar.saved') : save.kind === 'saving' ? t('statusbar.saving') : t('statusbar.saveError', { message: save.message })}
      </span>
    </div>
  );
}

export function Workspace() {
  const { t } = useTranslation();
  const { project, activeBoard, selectedStage, error, view, proposals, inbox, simple, set } = useApp();
  const waiting = inbox.length + proposals.length;
  const keys = effectiveKeymap(useKeys((s) => s.overrides));

  const handlers = useMemo(() => ({
    'app.focus': () => { const s = useApp.getState(); s.set({ exec: !s.exec, view: 'board' }); },
    'app.toggleView': () => { const s = useApp.getState(); s.set({ view: s.view === 'board' ? 'list' : 'board' }); },
    'app.openFolder': () => { openProject().catch((e) => useApp.getState().set({ error: errorText(e) })); },
    'app.settings': () => useApp.getState().set({ settingsTab: 'general' }),
    'app.palette': () => useApp.getState().set({ paletteOpen: true }),
    'app.quickAdd': () => useApp.getState().set({ peopleDialog: 'quickAdd' }),
  }), []);
  useAppShortcuts(handlers);

  const root = project?.root;
  useEffect(() => {
    if (!root) return;
    let stop: (() => void) | undefined;
    let alive = true;
    startAgentSync().then((un) => { if (alive) stop = un; else un(); }).catch(() => undefined);
    return () => { alive = false; stop?.(); };
  }, [root]);

  useEffect(() => startReminders(), []);

  return (
    <div className="ws">
      <Sidebar />
      <section className="main">
        <TabsBar />
        <div className="crumbs">
          {project?.name} <span className="sep">/</span> <b>{activeBoard ?? ''}</b>
          <ActiveAgents />
          {!simple && <GitBadge />}
          {!simple && <UsageMeter />}
          <div className="views" role="tablist">
            <button role="tab" aria-selected={view === 'board'} className={`btn sm ${view === 'board' ? 'on' : ''}`} title={t('views.board')} onClick={() => set({ view: 'board' })}><IconLayoutBoard size={14} /><span className="lbl">{t('views.board')}</span></button>
            <button role="tab" aria-selected={view === 'list'} className={`btn sm ${view === 'list' ? 'on' : ''}`} title={t('views.list')} onClick={() => set({ view: 'list' })}><IconListDetails size={14} /><span className="lbl">{t('views.list')}</span></button>
            <button role="tab" aria-selected={view === 'overview'} className={`btn sm ${view === 'overview' ? 'on' : ''}`} title={t('views.overview')} onClick={() => set({ view: 'overview' })}><IconChartDonut size={14} /><span className="lbl">{t('views.overview')}</span></button>
            <button role="tab" aria-selected={view === 'agenda'} className={`btn sm ${view === 'agenda' ? 'on' : ''}`} title={t('views.agenda')} onClick={() => set({ view: 'agenda' })}><IconCalendarEvent size={14} /><span className="lbl">{t('views.agenda')}</span></button>
            <button role="tab" aria-selected={view === 'timeline'} className={`btn sm ${view === 'timeline' ? 'on' : ''}`} title={t('views.timeline')} onClick={() => set({ view: 'timeline' })}><IconTimeline size={14} /><span className="lbl">{t('views.timeline')}</span></button>
          </div>
          <button className="btn sm" title={`${t('people.quick.title')} (${label('app.quickAdd', keys)})`} onClick={() => set({ peopleDialog: 'quickAdd' })}><IconPlus size={14} /><span className="lbl">{t('people.quick.button')}</span></button>
          {/* The one place for approvals, decisions, proposals and owner tasks; filled only when something waits. */}
          <button className={`btn sm waiting ${waiting ? 'pri' : ''}`} title={t('inbox.hint', { count: waiting })} aria-label={t('inbox.button', { count: waiting })} onClick={() => set({ inboxOpen: true })}>
            <IconInbox size={14} /><span className="lbl">{t('inbox.title')}</span>{waiting > 0 && <span className="count">{waiting}</span>}
          </button>
        </div>
        <AgentBanner />
        <div className="area">
          {activeBoard ? <CanvasView key={activeBoard} /> : null}
          {view === 'list' && <div className="overlay-page"><ListView /></div>}
          {view === 'overview' && <div className="overlay-page"><OverviewView /></div>}
          {view === 'agenda' && <div className="overlay-page"><AgendaView /></div>}
          {view === 'timeline' && <div className="overlay-page"><TimelineView /></div>}
          {view === 'board' && <EmptyBoard />}
          {error && (
            <div className="toast" role="alert" onClick={() => set({ error: null })}>{error}</div>
          )}
        </div>
        <StatusBar />
      </section>
      {selectedStage && <Inspector stageKey={selectedStage} />}
      <SettingsDialog />
      <ProposalsDialog />
      <InboxDialog />
      <TemplateDialog />
      <PeopleDialogs />
      <CommandPalette />
    </div>
  );
}
