import { useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { IconCalendar } from '@tabler/icons-react';
import { dateInputText, parseDateInput } from '../i18n';

/**
 * Date in the UI language's format (dd.mm.yyyy in Ukrainian), typed or picked from the system calendar.
 * The WebView's own date input follows the OS locale (often mm/dd/yyyy), so it is only used as the picker.
 */
export function DateField({ value, onChange, label }: { value: string | null; onChange: (iso: string) => void; label?: string }) {
  const { t, i18n } = useTranslation();
  const picker = useRef<HTMLInputElement>(null);
  const [bad, setBad] = useState(false);
  const shown = dateInputText(value);
  const commit = (el: HTMLInputElement) => {
    const iso = parseDateInput(el.value);
    if (iso === null) { setBad(true); return; }
    setBad(false);
    if (iso !== (value ?? '')) onChange(iso);
    else el.value = shown;
  };
  return (
    <span className={`date-field ${bad ? 'bad' : ''}`}>
      <input
        key={`${shown}|${i18n.language}`}
        defaultValue={shown}
        placeholder={t('date.placeholder')}
        aria-label={label}
        aria-invalid={bad || undefined}
        title={bad ? t('date.invalid') : undefined}
        onBlur={(e) => commit(e.currentTarget)}
        onKeyDown={(e) => {
          if (e.key === 'Enter') e.currentTarget.blur();
          if (e.key === 'Escape') { e.currentTarget.value = shown; setBad(false); e.currentTarget.blur(); }
        }}
      />
      <button type="button" className="icon-btn" aria-label={t('date.pick')} title={t('date.pick')}
        onClick={() => { const p = picker.current; if (p) { try { p.showPicker(); } catch { p.focus(); } } }}>
        <IconCalendar size={14} />
      </button>
      <input ref={picker} type="date" className="date-native" tabIndex={-1} aria-hidden="true" value={value ?? ''}
        onChange={(e) => { setBad(false); onChange(e.target.value); }} />
    </span>
  );
}
