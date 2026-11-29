#!/usr/bin/env node
// Runs the named npm scripts of this package at once; each script's output is printed whole when it ends, so two
// compilers' diagnostics never interleave. Fails when any of them fails.
import { spawn } from 'node:child_process';

const npmCli = process.env.npm_execpath;
if (!npmCli) throw new Error('run-scripts-parallel must be run from npm.');

const codes = await Promise.all(
  process.argv.slice(2).map(
    (name) =>
      new Promise((resolve) => {
        const child = spawn(process.execPath, [npmCli, 'run', name], {
          stdio: ['ignore', 'pipe', 'pipe'],
          windowsHide: true,
        });
        const output = [];
        child.stdout.on('data', (chunk) => output.push(chunk));
        child.stderr.on('data', (chunk) => output.push(chunk));
        child.on('close', (code) => {
          process.stdout.write(Buffer.concat(output));
          resolve(code ?? 1);
        });
      })
  )
);
process.exitCode = codes.find((code) => code !== 0) ?? 0;
