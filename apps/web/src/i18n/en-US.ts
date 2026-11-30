// English strings (G33). Keep the keys in sync with zh-CN.ts;
// scripts/check-i18n.sh fails when the two files disagree.

import type { MessageKey } from './zh-CN';

export const enUS: Record<MessageKey, string> = {
  'nav.devices': 'Devices',
  'nav.history': 'History',
  'nav.diagnostics': 'Diagnostics',
  'nav.clipboard': 'Clipboard',
  'nav.settings': 'Settings',
  'nav.account': 'Account',
  'settings.title': 'Settings',
  'settings.language': 'Language',
  'settings.language.hint': 'Applies immediately and is remembered on this device.',
  'settings.theme': 'Theme',
  'settings.theme.light': 'Light',
  'settings.theme.dark': 'Dark',
  'settings.reset': 'Reset',
  'settings.reset.description': 'Restore local preferences. Server data is untouched.',
};
