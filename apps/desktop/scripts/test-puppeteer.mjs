// `puppeteer-core` as desktop test processes see it (test-env.mjs): the same module, whose browsers have a PC's mouse and
// are leased from the runner's pool where it has one (scripts/lib/test-browser-pool.mjs).
import puppeteer from 'puppeteer-core';
import { leaseLaunches } from '../../../scripts/lib/test-browser-pool.mjs';

export * from 'puppeteer-core';
export default puppeteer;

// Chrome tells a page of the machine's own pointers, and a CI machine has none: (hover: hover) and (pointer: fine) by
// Blink's numbers. A page with touch emulated is told of a finger all the same.
const MOUSE = '--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4';

leaseLaunches(puppeteer, import.meta.resolve('puppeteer-core'));
const start = puppeteer.launch.bind(puppeteer);
puppeteer.launch = (options = {}) => start({ ...options, args: [MOUSE, ...(options.args ?? [])] });

export const launch = (...args) => puppeteer.launch(...args);
