// Build-time module of electron.vite.config.ts (scripts/chunk-prefetch.ts):
// per name, the built files a lazy module's first import needs.
declare module 'virtual:mixdog-chunk-prefetch' {
  export const chunkFiles: Readonly<Record<string, readonly string[]>>;
}

// The packages' prebuilt, self-contained ESM builds: the bundler takes them as
// a few modules instead of re-transforming thousands of source files.
declare module 'mermaid/dist/mermaid.esm.min.mjs' {
  export { default } from 'mermaid';
}
declare module 'echarts/dist/echarts.esm.min' {
  export * from 'echarts';
}
