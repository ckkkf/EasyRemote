// 界面语言（G33）：两份资源 key 一致、缺 key 有回落、本机偏好可读可校验。
//
// 为什么测纯函数而不是渲染：vitest 环境是 node（没有 DOM），
// 装 jsdom + testing-library 只为了验十几条文案不划算。
// React 那层只是把 translate 接到 context 上，逻辑都在这里。

import { beforeEach, describe, expect, it } from 'vitest';
import { LANGUAGES, storedLanguage, tableKeys, translate } from '../src/i18n';

describe('界面语言', () => {
  beforeEach(() => {
    delete (globalThis as { window?: unknown }).window;
  });

  it('两份资源的 key 完全一致', () => {
    expect(tableKeys('en-US')).toEqual(tableKeys('zh-CN'));
    expect(tableKeys('zh-CN').length).toBeGreaterThan(0);
  });

  it('按语言取文案', () => {
    expect(translate('zh-CN', 'nav.devices')).toBe('设备');
    expect(translate('en-US', 'nav.devices')).toBe('Devices');
  });

  it('未知 key 回落到 key 本身（漏翻一眼能看出来）', () => {
    expect(translate('en-US', 'nope.missing' as never)).toBe('nope.missing');
  });

  it('没存过偏好时回落到中文', () => {
    expect(storedLanguage()).toBe('zh-CN');
  });

  it('读到合法偏好就用它，读到非法值回落中文', () => {
    const store = new Map<string, string>();
    (globalThis as { window?: unknown }).window = {
      localStorage: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => void store.set(k, v),
      },
    };

    store.set('er.web.language', 'en-US');
    expect(storedLanguage()).toBe('en-US');

    store.set('er.web.language', 'xx-YY');
    expect(storedLanguage()).toBe('zh-CN');
  });

  it('两种语言都可选（英文不再是禁用占位）', () => {
    expect(LANGUAGES.map((l) => l.value)).toEqual(['zh-CN', 'en-US']);
  });
});
