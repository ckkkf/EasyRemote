// 极简 i18n（G33）：一个 React context + 一份持久化偏好。
//
// 为什么不上 i18next：控制台只有两种语言、十几条文案，
// 引一个 40KB 的库换来「复数规则 / 命名空间 / 插值」这些用不上的能力不划算。
// 需要插值时直接用模板字符串拼，键表保持扁平。

import { createContext, useCallback, useContext, useEffect, useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import { zhCN } from './zh-CN';
import type { MessageKey } from './zh-CN';
import { enUS } from './en-US';

export type Language = 'zh-CN' | 'en-US';

export const LANGUAGES: Array<{ value: Language; label: string }> = [
  { value: 'zh-CN', label: '简体中文' },
  { value: 'en-US', label: 'English' },
];

const STORAGE_KEY = 'er.web.language';

const TABLES: Record<Language, Record<MessageKey, string>> = {
  'zh-CN': zhCN,
  'en-US': enUS,
};

/**
 * 纯函数翻译：不做 DOM、不读存储，方便单测。
 *
 * 找不到 key 时**回落到 key 本身**——这样漏翻的地方在界面上一眼能看出来
 * （显示的是 settings.language 这种键名，而不是空白）。
 */
export function translate(language: Language, key: MessageKey): string {
  return TABLES[language][key] ?? key;
}

/** 两份资源是否 key 完全一致（单测与 scripts/check-i18n.sh 都查这个）。 */
export function tableKeys(language: Language): string[] {
  return Object.keys(TABLES[language]).sort();
}

/** 从本机读语言偏好；读不到就回落到中文。 */
export function storedLanguage(): Language {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (raw === 'zh-CN' || raw === 'en-US') return raw;
  } catch {
    // 隐私模式下 localStorage 会抛，忽略即可。
  }
  return 'zh-CN';
}

interface I18nValue {
  language: Language;
  setLanguage: (next: Language) => void;
  t: (key: MessageKey) => string;
}

const I18nContext = createContext<I18nValue | null>(null);

export function I18nProvider({ children }: { children: ReactNode }): JSX.Element {
  const [language, setLanguageState] = useState<Language>(storedLanguage);

  useEffect(() => {
    try {
      window.localStorage.setItem(STORAGE_KEY, language);
    } catch {
      // 存不了就算了，界面已经切了。
    }
    document.documentElement.lang = language;
  }, [language]);

  const setLanguage = useCallback((next: Language) => setLanguageState(next), []);
  const t = useCallback((key: MessageKey) => translate(language, key), [language]);
  const value = useMemo(() => ({ language, setLanguage, t }), [language, setLanguage, t]);

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

/** 取翻译函数；没有 Provider 时回落到中文，避免测试里到处包 Provider。 */
export function useT(): I18nValue {
  const ctx = useContext(I18nContext);
  if (ctx) return ctx;
  return {
    language: 'zh-CN',
    setLanguage: () => undefined,
    t: (key: MessageKey) => translate('zh-CN', key),
  };
}
