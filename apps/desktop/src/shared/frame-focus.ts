/** Chromium's permissions policy that lets no frame take the focus by itself: not by its focus(), window.focus(), autofocus
 *  or showModal(). A press, a Tab or the page around it gives it one, and while it has it, it moves it as it likes.
 *  Browsers know it since Chromium 158; the Chromium 150 of our Electron only with this feature on. */
export const FRAME_FOCUS_FEATURE = 'BlockingFocusWithoutUserActivation';
/** For the `allow` of a frame that shows a page beside what the user types in. */
export const FRAME_TAKES_NO_FOCUS = "focus-without-user-activation 'none'";
