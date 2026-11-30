// 简体中文文案（G33）。新增文案先加到这里，再加到 en-US.ts——
// scripts/check-i18n.sh 会校验两份资源的 key 完全一致。

export const zhCN = {
  'nav.devices': '设备',
  'nav.history': '连接历史',
  'nav.diagnostics': '网络诊断',
  'nav.clipboard': '剪贴板',
  'nav.settings': '设置',
  'nav.account': '用户中心',
  'settings.title': '设置',
  'settings.language': '界面语言',
  'settings.language.hint': '选择后立即生效，并记在本机。',
  'settings.theme': '主题',
  'settings.theme.light': '浅色',
  'settings.theme.dark': '深色',
  'settings.reset': '重置',
  'settings.reset.description': '恢复本机偏好默认值，不影响服务端数据。',
} as const;

export type MessageKey = keyof typeof zhCN;
