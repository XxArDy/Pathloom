import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { IconX, IconChevronDown, IconChevronRight, IconExternalLink, IconCheck, IconFileDiff, IconCircleCheck } from '@tabler/icons-react';
import { useApp } from '../store';
import type { StageView } from '@pathloom/canvas';
import type { InboxItem } from '../api';
import { errorText } from '../api';
import { agentText, ago } from '../agents';
import { decideProposal, type Proposal } from '../agentSync';
import { ApprovalBox, DecisionBox, taskKind } from './ApprovalCard';

const KINDS: InboxItem['kind'][] = ['approval', 'decision', 'owner'];

/** "Waiting for me", the one place for everything that needs the owner: approvals, decisions, agent proposals and owner
 * tasks, grouped by kind. Decisions start unfolded; approvals unfold on click (decide, or write to the agent); the arrow
 * button and owner tasks open the task on the board. */
export function InboxDialog() {
  const { t } = useTranslation();
  const { inbox, inboxOpen, stages, proposals, set } = useApp();
  // Ids whose fold state the owner flipped (decisions start open, approvals closed).
  const [flipped, setFlipped] = useState<Set<string>>(new Set());
  const close = () => set({ inboxOpen: false });
  const flip = (id: string) => setFlipped((x) => { const n = new Set(x); if (!n.delete(id)) n.add(id); return n; });
  useEffect(() => {
    if (!inboxOpen) return;
    const onKey = (e: KeyboardEvent) => { if (e.code === 'Escape') close(); };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });
  if (!inboxOpen) return null;
  const open = (i: InboxItem) => set({ inboxOpen: false, selectedStage: i.stage, selectedTask: i.task_id });
  return (
    <div className="modal-back" onMouseDown={(e) => { if (e.target === e.currentTarget) close(); }}>
      <div className="modal" style={{ width: 'min(560px, 94vw)' }} role="dialog" aria-modal="true" aria-label={t('inbox.title')}>
        <div className="modal-head">
          <h2>{t('inbox.title')}</h2>
          <button className="icon-btn push" aria-label={t('inspector.close')} onClick={close}><IconX size={16} /></button>
        </div>
        <div className="inbox-body">
          {inbox.length + proposals.length === 0 && (
            <div className="empty-state">
              <IconCircleCheck size={28} />
              <p><b>{t('inbox.emptyTitle')}</b></p>
              <p className="muted">{t('inbox.empty')}</p>
            </div>
          )}
          {KINDS.map((k) => {
            const items = inbox.filter((i) => i.kind === k);
            if (!items.length) return null;
            return (
              <section key={k}>
                <div className="i-h"><span>{t(`inbox.kinds.${k}`)}</span><span>{items.length}</span></div>
                <ul className="inbox-list">
                  {items.map((i) => (
                    <InboxRow key={i.task_id} item={i} expanded={(k === 'decision') !== flipped.has(i.task_id)}
                      onToggle={() => flip(i.task_id)} onOpen={() => open(i)}
                      stage={stages.find((s) => s.key === i.stage)} />
                  ))}
                </ul>
              </section>
            );
          })}
          {proposals.length > 0 && (
            <section>
              <div className="i-h"><span>{t('inbox.proposals')}</span><span>{proposals.length}</span></div>
              <ul className="inbox-props">
                {proposals.map((p) => <ProposalRow key={p.id} p={p} onDiff={() => set({ inboxOpen: false, proposalsOpen: true, proposalFocus: p.id })} />)}
              </ul>
            </section>
          )}
        </div>
      </div>
    </div>
  );
}

function InboxRow({ item, expanded, onToggle, onOpen, stage }: {
  item: InboxItem; expanded: boolean; onToggle: () => void; onOpen: () => void; stage: StageView | undefined;
}) {
  const { t } = useTranslation();
  const kind = item.kind === 'owner' && stage ? taskKind(stage, item.task_id) : item.kind;
  if (kind === 'owner' || !kind || !stage) {
    return <li><button className="inbox-row" onClick={onOpen}><span className="tid">{item.task_id}</span> {item.title}</button></li>;
  }
  const Chevron = expanded ? IconChevronDown : IconChevronRight;
  return (
    <li className="inbox-item">
      <div className="inbox-open">
        <button className="inbox-row" aria-expanded={expanded} onClick={onToggle}><Chevron size={13} /> <span className="tid">{item.task_id}</span> {item.title}</button>
        <button className="icon-btn" aria-label={t('inbox.openTask')} title={t('inbox.openTask')} onClick={onOpen}><IconExternalLink size={14} /></button>
      </div>
      {expanded && (kind === 'approval' ? <ApprovalBox stage={stage} taskId={item.task_id} /> : <DecisionBox stage={stage} taskId={item.task_id} />)}
    </li>
  );
}

/** A pending proposal: who, which stages (key and title) it creates or changes; approve, reject (asks once more) or
 * view the changes. */
function ProposalRow({ p, onDiff }: { p: Proposal; onDiff: () => void }) {
  const { t } = useTranslation();
  const { set, stages, agents } = useApp();
  const [busy, setBusy] = useState(false);
  const [rejecting, setRejecting] = useState(false);
  const decide = async (ok: boolean) => {
    setBusy(true);
    try { await decideProposal(p.id, ok); } catch (e) { set({ error: errorText(e) }); } finally { setBusy(false); }
  };
  const title = (k: string) => p.spec.stages?.find((x) => x.id === k)?.title ?? stages.find((x) => x.key === k)?.title;
  const named = (keys: string[]) => keys.map((k) => (title(k) ? `${k} «${title(k)}»` : k)).join(', ');
  const what = [
    p.preview.created.length ? `${t('proposals.creates')}: ${named(p.preview.created)}` : '',
    p.preview.updated.length ? `${t('proposals.updates')}: ${named(p.preview.updated)}` : '',
  ].filter(Boolean);
  return (
    <li className="inbox-prop">
      <div className="grow">
        <div>{t('agent.proposal', { author: agentText(p.author, agents), count: p.preview.created.length + p.preview.updated.length })} <span className="muted">· {ago(p.created_at, t)}</span></div>
        {what.map((w) => <div key={w} className="ip-what" title={w}>{w}</div>)}
        <button className="link-btn" onClick={onDiff}><IconFileDiff size={13} />{t('inbox.diff')}</button>
      </div>
      {rejecting ? (
        <>
          <button className="btn sm danger-solid" disabled={busy} onClick={() => void decide(false)}>{t('approval.confirmReject')}</button>
          <button className="btn sm" disabled={busy} onClick={() => setRejecting(false)}>{t('proposals.cancel')}</button>
        </>
      ) : (
        <>
          <button className="btn sm" disabled={busy} onClick={() => setRejecting(true)}>{t('proposals.reject')}</button>
          <button className="btn sm pri" disabled={busy} onClick={() => void decide(true)}><IconCheck size={13} />{t('proposals.approve')}</button>
        </>
      )}
    </li>
  );
}
