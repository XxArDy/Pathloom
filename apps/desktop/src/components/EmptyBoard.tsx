import { useTranslation } from 'react-i18next';
import { IconTemplate, IconSparkles } from '@tabler/icons-react';
import { useApp } from '../store';
import { CopyLine } from './SettingsDialog';

/** A brand-new board: three ways to start (draw a stage, a template, or ask the agent with a ready prompt). */
export function EmptyBoard() {
  const { t } = useTranslation();
  const { board, exec, set } = useApp();
  if (!board || exec || board.elements.length > 0) return null;
  return (
    <div className="empty-board">
      <section className="empty-card" aria-labelledby="empty-board-h">
        <h2 id="empty-board-h">{t('empty.title')}</h2>
        <ol className="empty-steps">
          <li><span className="step-n">1</span><span>{t('empty.draw')}</span></li>
          <li>
            <span className="step-n">2</span>
            <span>{t('empty.template')}</span>
            <button className="btn sm" onClick={() => set({ templateDialog: 'add' })}><IconTemplate size={14} />{t('tpl.add')}</button>
          </li>
          <li>
            <span className="step-n">3</span>
            <div className="grow">
              <span>{t('empty.agent')}</span>
              <CopyLine text={t('empty.prompt')} />
              <button className="link-btn" onClick={() => set({ settingsTab: 'agents' })}><IconSparkles size={13} />{t('empty.connect')}</button>
            </div>
          </li>
        </ol>
      </section>
    </div>
  );
}
