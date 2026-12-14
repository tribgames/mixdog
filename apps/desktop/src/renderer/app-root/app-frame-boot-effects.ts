import {
  useAppAgentRailPreload,
  useAppModuleWarmup,
  useAppSessionRailPreload,
  useAppThemePreference,
  useStartupCommitMeasurement,
} from '../use-app-boot';

/** Startup-only side effects with no render output: lazy sidebar module
 *  warmup, first-commit timing, agent rail data and the theme. */
export function useAppFrameBootEffects(startupSettled: boolean) {
  useAppModuleWarmup(startupSettled);
  useStartupCommitMeasurement();
  useAppSessionRailPreload();
  useAppAgentRailPreload();
  useAppThemePreference();
}
