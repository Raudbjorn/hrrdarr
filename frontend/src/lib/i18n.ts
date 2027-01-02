import { getContext, setContext } from 'svelte';
import type { InterfaceLanguage } from './api.generated';
import icelandic from './is.json' with { type: 'json' };
import danish from './locales/da.json' with { type: 'json' };
import norwegian from './locales/nb.json' with { type: 'json' };
import swedish from './locales/sv.json' with { type: 'json' };
import finnish from './locales/fi.json' with { type: 'json' };
import german from './locales/de.json' with { type: 'json' };
import spanish from './locales/es.json' with { type: 'json' };
import french from './locales/fr.json' with { type: 'json' };
import italian from './locales/it.json' with { type: 'json' };
import dutch from './locales/nl.json' with { type: 'json' };
import polish from './locales/pl.json' with { type: 'json' };
import portugueseBrazil from './locales/pt-br.json' with { type: 'json' };
import japanese from './locales/ja.json' with { type: 'json' };
import korean from './locales/ko.json' with { type: 'json' };
import chineseSimplified from './locales/zh-cn.json' with { type: 'json' };

export type InterfaceLanguageOption = {
  code: InterfaceLanguage;
  nativeName: string;
};

export const INTERFACE_LANGUAGES: readonly InterfaceLanguageOption[] = [
  { code: 'en', nativeName: 'English' },
  { code: 'is', nativeName: 'Íslenska' },
  { code: 'da', nativeName: 'Dansk' },
  { code: 'nb', nativeName: 'Norsk bokmål' },
  { code: 'sv', nativeName: 'Svenska' },
  { code: 'fi', nativeName: 'Suomi' },
  { code: 'de', nativeName: 'Deutsch' },
  { code: 'es', nativeName: 'Español' },
  { code: 'fr', nativeName: 'Français' },
  { code: 'it', nativeName: 'Italiano' },
  { code: 'nl', nativeName: 'Nederlands' },
  { code: 'pl', nativeName: 'Polski' },
  { code: 'pt-br', nativeName: 'Português (Brasil)' },
  { code: 'ja', nativeName: '日本語' },
  { code: 'ko', nativeName: '한국어' },
  { code: 'zh-cn', nativeName: '中文（简体）' },
];

export const INTERFACE_LANGUAGE_CODES: readonly InterfaceLanguage[] = INTERFACE_LANGUAGES.map(
  option => option.code,
);

const LANGUAGE_SET = new Set<string>(INTERFACE_LANGUAGE_CODES);

export const CATALOGS: Readonly<Record<Exclude<InterfaceLanguage, 'en'>, Readonly<Record<string, string>>>> = {
  is: icelandic,
  da: danish,
  nb: norwegian,
  sv: swedish,
  fi: finnish,
  de: german,
  es: spanish,
  fr: french,
  it: italian,
  nl: dutch,
  pl: polish,
  'pt-br': portugueseBrazil,
  ja: japanese,
  ko: korean,
  'zh-cn': chineseSimplified,
};

type Values = Record<string, string | number>;
type Language = () => InterfaceLanguage | undefined;
export const languageKey = 'hrrdarr.interfaceLanguage';

export function isInterfaceLanguage(value: unknown): value is InterfaceLanguage {
  return typeof value === 'string' && LANGUAGE_SET.has(value);
}

function matchInterfaceLanguage(raw?: string): InterfaceLanguage | undefined {
  if (!raw) return undefined;
  const normalized = raw.trim().toLowerCase().replaceAll('_', '-');
  if (isInterfaceLanguage(normalized)) return normalized;
  const base = normalized.split('-')[0];
  if (base === 'no') return 'nb';
  if (base === 'pt') return 'pt-br';
  if (base === 'zh') return 'zh-cn';
  return isInterfaceLanguage(base) ? base : undefined;
}

export function detectInterfaceLanguage(
  raw?: string | readonly (string | undefined)[],
): InterfaceLanguage {
  if (Array.isArray(raw)) {
    for (const candidate of raw) {
      const matched = matchInterfaceLanguage(candidate);
      if (matched) return matched;
    }
    return 'en';
  }
  return matchInterfaceLanguage(typeof raw === 'string' ? raw : undefined) ?? 'en';
}

export function translate(language: InterfaceLanguage | undefined, text: string, values?: Values): string {
  const catalog = language && language !== 'en' && Object.hasOwn(CATALOGS, language)
    ? CATALOGS[language]
    : undefined;
  const candidate = catalog && Object.hasOwn(catalog, text) ? catalog[text] : undefined;
  const message = candidate && candidate.length > 0 ? candidate : text;
  return values ? message.replace(/\{(\w+)\}/g, (token, key) =>
    Object.hasOwn(values, key) ? String(values[key]) : token) : message;
}

// Read the active library at render time, including after a domain switch or preference save.
export function provideLanguage(language: Language) {
  setContext(languageKey, language);
  return useTranslation();
}

export function useTranslation() {
  const language = getContext<Language | undefined>(languageKey);
  return (text: string, values?: Values) => translate(language?.(), text, values);
}
