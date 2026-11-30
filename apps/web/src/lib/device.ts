/** 设备连接策略的中文文案与色调。
 *
 * 为什么单独抽出来：`DeviceDto.policy` 一直随接口返回，但**网页端从来没显示过**——
 * 用户看不出哪台机器现在免密可连（2026-11-30 发现）。Flutter 客户端有等价实现
 * （`DeviceSummary.statusLabel`），两边文案要对得上。
 */
import type { BadgeTone } from '../components/ui';

export type DevicePolicy = 'approval' | 'password' | 'unattended';

const LABELS: Record<DevicePolicy, string> = {
  approval: '需批准',
  password: '连接码',
  unattended: '免密',
};

/** 策略文案；未知值原样返回，不猜。 */
export function devicePolicyLabel(policy: string): string {
  return LABELS[policy as DevicePolicy] ?? policy;
}

/** 策略色调：免密风险最高用 warning，连接码居中，需批准最保守用 neutral。 */
export function devicePolicyTone(policy: string): BadgeTone {
  switch (policy) {
    case 'unattended':
      return 'warning';
    case 'password':
      return 'accent';
    default:
      return 'neutral';
  }
}

/** 免密但被控端没做过本地确认——服务端会把它当「需批准」，界面上要说明。 */
export function unattendedPendingLabel(device: { policy: string; unattended: boolean }): string | null {
  if (device.policy !== 'unattended' || device.unattended) return null;
  return '免密未确认';
}
