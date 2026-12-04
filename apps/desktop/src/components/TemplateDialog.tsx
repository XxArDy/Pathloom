import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { IconX, IconFile } from '@tabler/icons-react';
import { open } from '@tauri-apps/plugin-dialog';
import { api, errorText, type TemplateInfo } from '../api';
import { useApp } from '../store';
import { createProject } from '../projectActions';

const slug = (s: string) => s.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 40);
const folderName = (p: string) => p.split(/[\\/]/).filter(Boolean).pop() ?? p;

/** Built-in templates by who they are for; templates the owner saved go to "Mine". */
const GROUPS: { id: string; ids: string[] }[] = [
  { id: 'software', ids: ['software-feature', 'test-plan', 'design-sprint'] },
  { id: 'content', ids: ['content-plan', 'book', 'course'] },
  { id: 'business', ids: ['product-launch', 'client-project', 'research'] },
  { id: 'home', ids: ['renovation'] },
];
function grouped(list: TemplateInfo[]): { id: string; items: TemplateInfo[] }[] {
  const known = new Set(GROUPS.flatMap((g) => g.ids));
  const out = GROUPS.map((g) => ({ id: g.id, items: g.ids.map((id) => list.find((x) => x.id === id)).filter((x): x is TemplateInfo => !!x) }));
  out.push({ id: 'mine', items: list.filter((x) => !known.has(x.id)) });
  return out.filter((g) => g.items.length > 0);
}

/** Template picker ("new" on the start screen, "add" in a project) and "save plan as template" (docs/m10 §А1). */
export function TemplateDialog({ mode, onClose }: { mode?: 'new'; onClose?: () => void }) {
  const { t, i18n } = useTranslation();
  const { templateDialog, enterProject, setStages, set } = useApp();
  const kind = mode ?? templateDialog;
  const close = () => (onClose ? onClose() : set({ templateDialog: null }));
  const [list, setList] = useState<TemplateInfo[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [title, setTitle] = useState('');
  const lang = i18n.language.startsWith('uk') ? 'uk' : 'en';

  useEffect(() => {
    if (kind && kind !== 'save') api.templatesList(lang).then(setList).catch((e) => setError(errorText(e)));
  }, [kind, lang]);
  useEffect(() => {
    if (!kind) return;
    const onKey = (e: KeyboardEvent) => { if (e.code === 'Escape') close(); };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });
  if (!kind) return null;

  async function pick(tpl: TemplateInfo) {
    setError(null);
    try {
      if (kind === 'new') {
        const dir = await open({ directory: true, title: t('tpl.pickFolder') });
        if (typeof dir !== 'string') return;
        close();
        await enterProject(await api.templateNew(dir, folderName(dir), tpl.id, lang));
      } else {
        setStages(await api.templateApply(tpl.id, lang));
        set({ boards: await api.boardsList() });
        const st = useApp.getState();
        const b = st.activeBoard ?? st.boards[0];
        if (b) await st.openBoard(b);
        close();
      }
    } catch (e) {
      setError(errorText(e));
    }
  }

  async function blank() {
    setError(null);
    try {
      await createProject();
      close();
    } catch (e) {
      setError(errorText(e));
    }
  }

  async function save() {
    setError(null);
    try {
      await api.templateSave(name, title || name);
      close();
    } catch (e) {
      setError(errorText(e));
    }
  }

  return (
    <div className="modal-back" onMouseDown={(e) => { if (e.target === e.currentTarget) close(); }}>
      <div className="modal" style={{ width: kind === 'save' ? 'min(520px, 94vw)' : 'min(760px, 94vw)' }} role="dialog" aria-modal="true" aria-label={t('tpl.title')}>
        <div className="modal-head">
          <h2>{kind === 'save' ? t('tpl.saveTitle') : kind === 'new' ? t('start.newProject') : t('tpl.title')}</h2>
          <button className="icon-btn push" aria-label={t('inspector.close')} onClick={close}><IconX size={16} /></button>
        </div>
        {kind === 'save' ? (
          <form className="tpl-form" onSubmit={(e) => { e.preventDefault(); void save(); }}>
            <input autoFocus placeholder={t('tpl.titleField')} value={title} onChange={(e) => { setTitle(e.target.value); if (!name || name === slug(title)) setName(slug(e.target.value)); }} />
            <input placeholder={t('tpl.name')} value={name} onChange={(e) => setName(e.target.value)} />
            <button className="btn pri" type="submit" disabled={!name}>{t('tpl.ok')}</button>
          </form>
        ) : (
          <div className="inbox-body tpl-body">
            {kind === 'new' && (
              <button className="tpl-tile blank" onClick={() => void blank()}>
                <IconFile size={18} />
                <span><b>{t('tpl.blank')}</b><span className="tpl-d">{t('tpl.blankHint')}</span></span>
              </button>
            )}
            {list.length === 0 && !error && <p className="muted">{t('tpl.empty')}</p>}
            {grouped(list).map((g) => (
              <section key={g.id} aria-labelledby={`tpl-g-${g.id}`}>
                <h3 className="tpl-group" id={`tpl-g-${g.id}`}>{t(`tpl.groups.${g.id}`)}</h3>
                <ul className="tpl-grid">
                  {g.items.map((x) => (
                    <li key={x.id}>
                      <button className="tpl-tile" onClick={() => void pick(x)}>
                        <b>{x.title}</b>
                        <span className="tpl-d">{x.description}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              </section>
            ))}
          </div>
        )}
        {error && <p className="err" role="alert" style={{ padding: '0 18px 14px' }}>{error}</p>}
      </div>
    </div>
  );
}
