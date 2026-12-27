import { hostname } from 'node:os';

export function hostDeviceName(): string {
  return hostname().trim() || 'Main PC';
}
