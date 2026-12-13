// `puppeteer-core` as desktop test processes see it under the runner (test-env.mjs): the same module, whose launches
// lease a browser from the runner's pool (scripts/lib/test-browser-pool.mjs).
import puppeteer from 'puppeteer-core';
import { leaseLaunches } from '../../../scripts/lib/test-browser-pool.mjs';

export * from 'puppeteer-core';
export default puppeteer;

leaseLaunches(puppeteer, import.meta.resolve('puppeteer-core'));

export const launch = (...args) => puppeteer.launch(...args);
