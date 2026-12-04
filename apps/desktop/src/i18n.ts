import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import en from './locales/en.json';
import uk from './locales/uk.json';

const LANG_KEY = 'pathloom.lang';

function savedLang(): string {
  try {
    return localStorage.getItem(LANG_KEY) ?? (navigator.language.startsWith('uk') ? 'uk' : 'en');
  } catch {
    return 'en';
  }
}

void i18n.use(initReactI18next).init({
  resources: { en: { translation: en }, uk: { translation: uk } },
  lng: savedLang(),
  fallbackLng: 'en',
  interpolation: { escapeValue: false },
});

export function setLanguage(lang: 'en' | 'uk'): void {
  void i18n.changeLanguage(lang);
  try {
    localStorage.setItem(LANG_KEY, lang);
  } catch {
    // Preference only; ignore storage failures.
  }
}

const isUk = () => i18n.language.startsWith('uk');

/** Date for reading: 04.12.2026 in Ukrainian, Dec 4, 2026 in English. Accepts ISO dates and date-times. */
export function fmtDate(iso: string | null | undefined): string {
  if (!iso) return '';
  const [y, m, d] = iso.slice(0, 10).split('-');
  if (!y || !m || !d) return iso;
  if (isUk()) return `${d}.${m}.${y}`;
  return new Date(Number(y), Number(m) - 1, Number(d)).toLocaleDateString('en', { year: 'numeric', month: 'short', day: 'numeric' });
}

/** Date and time in the UI language (04.12.2026, 14:05 in Ukrainian). */
export function fmtDateTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(isUk() ? 'uk-UA' : 'en', { year: 'numeric', month: isUk() ? '2-digit' : 'short', day: '2-digit', hour: '2-digit', minute: '2-digit' });
}

/** Date as typed in a field: dd.mm.yyyy in Ukrainian, yyyy-mm-dd in English. */
export const dateInputText = (iso: string | null | undefined): string => {
  if (!iso) return '';
  const [y, m, d] = iso.slice(0, 10).split('-');
  return isUk() && d ? `${d}.${m}.${y}` : iso.slice(0, 10);
};

/** Typed date (dd.mm.yyyy, d.m.yyyy, dd/mm/yyyy or yyyy-mm-dd) to ISO; '' for empty, null when not a real date. */
export function parseDateInput(text: string): string | null {
  const s = text.trim();
  if (!s) return '';
  let y: number, m: number, d: number;
  let r = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(s);
  if (r) { y = +r[1]; m = +r[2]; d = +r[3]; } else {
    r = /^(\d{1,2})[./](\d{1,2})[./](\d{4})$/.exec(s);
    if (!r) return null;
    d = +r[1]; m = +r[2]; y = +r[3];
  }
  const dt = new Date(y, m - 1, d);
  if (dt.getFullYear() !== y || dt.getMonth() !== m - 1 || dt.getDate() !== d) return null;
  return `${y}-${String(m).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
}

export default i18n;
