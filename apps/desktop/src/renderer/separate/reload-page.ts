/** Starts this window's page over. A separate window keeps what its content has (main/separate). */
export function reloadPage(): void {
  const self = window.mixdogDesktop?.separate?.self;
  if (self) self.reload();
  else window.location.reload();
}
