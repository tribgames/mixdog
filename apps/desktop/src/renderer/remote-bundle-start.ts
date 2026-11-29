// The first static import of main.tsx, so a phone's cold-start timeline is marked before the rest of the bundle runs.
import { installConnectionTimeline } from './remote-connection-timeline';

installConnectionTimeline();
