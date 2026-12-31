import { getContext, setContext } from 'svelte';
import type { InterfaceLanguage } from './api.generated';
import icelandic from './is.json' with { type: 'json' };

const catalog: Readonly<Record<string, string>> = icelandic;
type Values = Record<string, string | number>;
type Language = () => InterfaceLanguage | undefined;
export const languageKey = 'hrrdarr.interfaceLanguage';

export function translate(language: InterfaceLanguage | undefined, text: string, values?: Values): string {
  const message = language === 'is' && Object.hasOwn(catalog, text) ? catalog[text] : text;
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
