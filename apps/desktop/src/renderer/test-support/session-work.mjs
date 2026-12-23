import React from 'react';
import { TurnEndWorkContext } from '../transcript-status.tsx';

/** A lane's fields for a session with this many shell jobs and agents at work. */
export const workOf = ({ shell = 0, agent = 0 } = {}) => ({
  shellJobs: { count: shell, jobs: [] },
  agentWorkers: Array.from({ length: agent }, (_, index) => ({ tag: `agent-${index}`, status: 'running' })),
});

/** `children` as rows of a conversation whose last turn end is `latest`, over a session whose lane holds `facts`. */
export const withSessionWork = (latest, facts, ...children) =>
  React.createElement(TurnEndWorkContext.Provider, { value: { sessionId: '', of: () => facts, latest } }, ...children);
