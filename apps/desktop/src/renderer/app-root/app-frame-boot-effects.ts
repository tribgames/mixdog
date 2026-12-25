import {
  useAppAgentRailPreload,
  useAppModuleWarmup,
  useAppSessionRailPreload,
  useStartupCommitMeasurement,
} from '../use-app-boot';
import { useAppThemePreference } from '../use-app-theme-preference';

/** Startup-only side effects with no render output: lazy sidebar module
 *  warmup, first-commit timing, agent rail data and the theme. */
export function useAppFrameBootEffects(startupSettled: boolean) {
  useAppModuleWarmup(startupSettled);
  useStartupCommitMeasurement();
  useAppSessionRailPreload();
  useAppAgentRailPreload();
  useAppThemePreference();
}
