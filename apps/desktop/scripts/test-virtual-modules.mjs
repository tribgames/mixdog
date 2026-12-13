// The build-time modules of electron.vite.config.ts as tests see them, for the Node loader (test-env.mjs) and for
// esbuild bundles alike.
export const TEST_VIRTUAL_MODULES = {
  // The build fills the pane prefetch lists (scripts/chunk-prefetch.ts); under test, as on the dev server, they are empty.
  'virtual:mixdog-chunk-prefetch': 'export const chunkFiles = {};',
};

/** esbuild plugin: each module of TEST_VIRTUAL_MODULES from its test source. */
export const testVirtualModules = {
  name: 'test-virtual-modules',
  setup(builder) {
    builder.onResolve({ filter: /^virtual:mixdog-/ }, (args) =>
      Object.hasOwn(TEST_VIRTUAL_MODULES, args.path) ? { path: args.path, namespace: 'test-virtual-module' } : null
    );
    builder.onLoad({ filter: /.*/, namespace: 'test-virtual-module' }, (args) => ({
      contents: TEST_VIRTUAL_MODULES[args.path],
      loader: 'js',
    }));
  },
};
