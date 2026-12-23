export const LEFT_OUT = 'is left out of the test page';

/** esbuild plugin: the editor, terminal, diagram, chart and PDF libraries, which only panes and cards the page never
 *  opens load, are left out: they would be most of the script every page parses. A case that reaches one fails at once
 *  with a page error naming it. */
export const leftOutLibraries = {
  name: 'left-out',
  setup(builder) {
    builder.onResolve({ filter: /^(monaco-editor|mermaid|echarts|unpdf|@xterm\/[^/]+)(\/|$)/ }, (args) => ({
      path: args.path,
      namespace: 'left-out',
    }));
    builder.onLoad({ filter: /.*/, namespace: 'left-out' }, (args) => ({
      contents: `const error = new Error(${JSON.stringify(`${args.path} ${LEFT_OUT}`)});
        setTimeout(() => { throw error; });
        throw error;`,
      loader: 'js',
    }));
  },
};
