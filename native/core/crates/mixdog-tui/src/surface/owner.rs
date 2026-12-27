//! The owning layer of the bottom panels.
//!
//! [`PanelSurface`] holds the picker, the context panel and the usage panel, the supersession counter and the Enter latch.
//! The only way to write a panel is a claim taken at the user action that is allowed to own the screen:
//!
//! ```text
//! let mut own = surface.claim();
//! own.paint(&mut surface, Some(panel));  // guarded write; None clears but keeps the flow
//! own.close(&mut surface);               // Esc: clear and hand ownership back for good
//! let later = own.defer();               // a callback that may settle much later
//! own.run_deferred(&surface, later, f);  // runs `f` only while the claim still holds
//! ```
//!
//! A claim carries the panel epoch it was taken at and every write re-validates it, so a late async result (an Esc that came
//! first, a newer panel that replaced it) is dropped instead of painted. The caller feeds the results in the order they settle.
//!
//! Two rules: a paint can itself be the handover (a panel identity change), so a successful write re-arms the claim on the surface it just took; and `close` drops ownership for
//! good, which stops a late ack from re-opening a panel the user dismissed. Use `paint(None)`, not `close`, when the same flow
//! clears the picker and goes on (Enter to prompt).

use super::epoch::{PanelEpoch, PanelValue, should_supersede_panel_epoch};
use super::latch::{EnterLatch, IndexModePanel, resolve_picker_state};
use super::{SurfaceClaim, SurfaceKind};

/// A write the surface made, in the order it made them: what the view has to repaint.
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceEvent<P, C, U> {
    Picker(Option<P>),
    Context(Option<C>),
    Usage(Option<U>),
}

/// The bottom panels and who owns them. `P` is the picker panel, `C` the context panel, `U` the usage dashboard.
#[derive(Debug)]
pub struct PanelSurface<P, C, U> {
    epoch: PanelEpoch,
    /// The panel on screen as the state holds it (resolved: the index mode is carried over).
    picker: Option<P>,
    /// `livePickerRef`: updated synchronously by every write, so an in-flight guard sees the panel that is on screen at call
    /// time, including one opened by another factory, before the next render commits.
    live_picker: Option<P>,
    context: Option<C>,
    usage: Option<U>,
    usage_generation: u64,
    latch: EnterLatch,
    events: Vec<SurfaceEvent<P, C, U>>,
}

impl<P, C, U> Default for PanelSurface<P, C, U> {
    fn default() -> Self {
        Self {
            epoch: PanelEpoch::new(),
            picker: None,
            live_picker: None,
            context: None,
            usage: None,
            usage_generation: 0,
            latch: EnterLatch::new(),
            events: Vec::new(),
        }
    }
}

impl<P, C, U> PanelSurface<P, C, U>
where
    P: PanelValue + IndexModePanel + Clone,
    C: Clone,
    U: Clone,
{
    pub fn new() -> Self {
        Self::default()
    }

    /// The picker panel on screen.
    pub fn picker(&self) -> Option<&P> {
        self.picker.as_ref()
    }

    /// `livePickerRef.current`.
    pub fn live_picker(&self) -> Option<&P> {
        self.live_picker.as_ref()
    }

    pub fn context(&self) -> Option<&C> {
        self.context.as_ref()
    }

    pub fn usage(&self) -> Option<&U> {
        self.usage.as_ref()
    }

    pub fn epoch(&self) -> &PanelEpoch {
        &self.epoch
    }

    /// `supersedePanelEpoch()`: the user took the surface back (a cancelled text-entry prompt, a newer submit of the same
    /// prompt); every deferred paint issued before it is stale.
    pub fn supersede(&mut self) -> u64 {
        self.epoch.supersede()
    }

    pub fn latch(&self) -> &EnterLatch {
        &self.latch
    }

    /// The latch expiry timer fired.
    pub fn tick(&mut self, now_ms: u64) {
        self.latch.tick(now_ms);
    }

    /// `withPickerEnterLatch(action)`: runs `action` with the latch armed and re-arms the expiry after it.
    pub fn with_enter_latch<R>(&mut self, now_ms: u64, action: impl FnOnce(&mut Self) -> R) -> R {
        self.latch.arm();
        let result = action(self);
        self.latch.finish(now_ms);
        result
    }

    /// The picker setter of `usePanelOwnership`: `update` maps the panel it is given to the next one (a plain value ignores
    /// its argument). It is applied to the live panel (synchronously, for the guards) and to the committed one.
    ///
    /// A real handover (a close, or a replacement by a different panel) gives the surface to what the user is looking at
    /// now and supersedes every deferred paint issued before it. Rebuilding the same panel keeps ownership, and a redundant
    /// null to null (or a first open) is not a handover.
    pub fn update_picker(&mut self, update: impl Fn(Option<&P>) -> Option<P>) {
        let previous = self.live_picker.take();
        self.live_picker = update(previous.as_ref());
        if should_supersede_panel_epoch(previous.as_ref(), self.live_picker.as_ref()) {
            self.epoch.supersede();
        }
        let resolved = resolve_picker_state(self.picker.as_ref(), update(self.picker.as_ref()), &mut self.latch);
        self.picker = resolved;
        self.events.push(SurfaceEvent::Picker(self.picker.clone()));
    }

    /// `setPicker(panel)`.
    pub fn set_picker(&mut self, panel: Option<P>) {
        self.update_picker(|_| panel.clone());
    }

    fn set_context(&mut self, panel: Option<C>) {
        self.context = panel.clone();
        self.events.push(SurfaceEvent::Context(panel));
    }

    fn set_usage(&mut self, dashboard: Option<U>) {
        self.usage = dashboard.clone();
        self.events.push(SurfaceEvent::Usage(dashboard));
    }

    /// The writes made since the last call.
    pub fn take_events(&mut self) -> Vec<SurfaceEvent<P, C, U>> {
        std::mem::take(&mut self.events)
    }

    /// `surface.claim()`: this action takes the surface.
    pub fn claim(&self) -> PanelClaim {
        PanelClaim { token: self.epoch.current(), released: false }
    }

    /// The claim of a panel of `kind` as the application's context passes it around.
    pub fn surface_claim(&self, kind: SurfaceKind) -> SurfaceClaim {
        SurfaceClaim { kind, epoch: self.epoch.current() }
    }

    /// `surface.claimUsage()`: the usage dashboard is not a picker and a streaming update is not a handover, so the picker
    /// epoch cannot express its ownership. It has its own generation, bumped by [`close_usage`](Self::close_usage) (Esc, or a
    /// newer `/usage`) and by every new claim.
    pub fn claim_usage(&mut self) -> UsageClaim {
        self.usage_generation += 1;
        UsageClaim { generation: self.usage_generation }
    }

    /// `surface.closeUsage()`: closing the usage overlay invalidates every dashboard update in flight.
    pub fn close_usage(&mut self) {
        self.usage_generation += 1;
        self.set_usage(None);
    }
}

/// A claim on the picker and context panels, taken at a user action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelClaim {
    token: u64,
    released: bool,
}

/// A callback bound to the epoch of the claim at the moment it was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deferred {
    token: u64,
}

impl PanelClaim {
    /// Whether this claim still holds the surface.
    pub fn owns<P, C, U>(&self, surface: &PanelSurface<P, C, U>) -> bool {
        !self.released && surface.epoch.is_current(self.token)
    }

    /// `own.paint(panel)`: a guarded write of the picker; `None` clears it. False when the claim no longer holds.
    pub fn paint<P, C, U>(&mut self, surface: &mut PanelSurface<P, C, U>, panel: Option<P>) -> bool
    where
        P: PanelValue + IndexModePanel + Clone,
        C: Clone,
        U: Clone,
    {
        if !self.owns(surface) {
            return false;
        }
        surface.set_picker(panel);
        self.token = surface.epoch.current();
        true
    }

    /// `own.context(panel)`: clearing the context panel hands the surface back exactly as closing a picker does, so it
    /// supersedes: a context open still in flight cannot repaint "Context Usage" after the user pressed Esc. Re-reading the
    /// token keeps this flow (Esc inside a settings picker, which clears context and carries on) working.
    pub fn context<P, C, U>(&mut self, surface: &mut PanelSurface<P, C, U>, panel: Option<C>) -> bool
    where
        P: PanelValue + IndexModePanel + Clone,
        C: Clone,
        U: Clone,
    {
        if !self.owns(surface) {
            return false;
        }
        let clears = panel.is_none();
        surface.set_context(panel);
        if clears {
            surface.epoch.supersede();
        }
        self.token = surface.epoch.current();
        true
    }

    /// `own.close()`: Esc clears the picker and hands ownership back for good.
    pub fn close<P, C, U>(&mut self, surface: &mut PanelSurface<P, C, U>) -> bool
    where
        P: PanelValue + IndexModePanel + Clone,
        C: Clone,
        U: Clone,
    {
        if !self.owns(surface) {
            return false;
        }
        surface.set_picker(None);
        self.released = true;
        true
    }

    /// `own.defer(fn)`: binds a callback that may settle much later to the epoch the claim holds now.
    pub fn defer(&self) -> Deferred {
        Deferred { token: self.token }
    }

    /// Runs `run` when the deferred callback settles, but only while the claim was not released and the epoch it was bound
    /// to is still current.
    pub fn run_deferred<P, C, U, R>(&self, surface: &PanelSurface<P, C, U>, deferred: Deferred, run: impl FnOnce() -> R) -> Option<R> {
        (!self.released && surface.epoch.is_current(deferred.token)).then(run)
    }
}

/// A claim on the usage dashboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageClaim {
    generation: u64,
}

impl UsageClaim {
    pub fn owns<P, C, U>(&self, surface: &PanelSurface<P, C, U>) -> bool {
        self.generation == surface.usage_generation
    }

    /// `own.paint(dashboard)`: a guarded write of the usage panel.
    pub fn paint<P, C, U>(&self, surface: &mut PanelSurface<P, C, U>, dashboard: Option<U>) -> bool
    where
        P: PanelValue + IndexModePanel + Clone,
        C: Clone,
        U: Clone,
    {
        if !self.owns(surface) {
            return false;
        }
        surface.set_usage(dashboard);
        true
    }
}

#[cfg(test)]
mod tests {
    use mixdog_tui_widgets::picker::IndexMode;

    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    struct Panel {
        kind: &'static str,
        title: &'static str,
        mode: Option<IndexMode>,
    }

    impl PanelValue for Panel {
        fn kind(&self) -> &str {
            self.kind
        }
        fn title(&self) -> &str {
            self.title
        }
    }

    impl IndexModePanel for Panel {
        fn index_mode(&self) -> Option<IndexMode> {
            self.mode
        }
        fn with_index_mode(self, mode: IndexMode) -> Self {
            Self { mode: Some(mode), ..self }
        }
    }

    const fn titled(title: &'static str) -> Panel {
        Panel { kind: "", title, mode: None }
    }

    type Surface = PanelSurface<Panel, &'static str, u32>;

    #[test]
    fn a_claim_paints_while_nothing_replaced_it() {
        let mut surface = Surface::new();
        let mut own = surface.claim();
        assert!(own.paint(&mut surface, Some(titled("Settings"))));
        assert_eq!(surface.picker().map(|panel| panel.title), Some("Settings"));
        assert!(own.paint(&mut surface, Some(titled("Settings"))), "a rebuild of the same panel keeps the claim");
    }

    #[test]
    fn a_context_open_still_in_flight_cannot_reopen_what_esc_dismissed() {
        let mut surface = Surface::new();
        let mut opening = surface.claim();
        assert!(opening.context(&mut surface, Some("Context Usage")));

        assert!(surface.claim().context(&mut surface, None));

        assert!(!opening.context(&mut surface, Some("Context Usage")), "a late context paint was accepted");
        assert_eq!(surface.take_events(), vec![SurfaceEvent::Context(Some("Context Usage")), SurfaceEvent::Context(None)]);

        let mut reopening = surface.claim();
        assert!(reopening.context(&mut surface, Some("Context Usage")));
        assert_eq!(surface.context(), Some(&"Context Usage"));
    }
}
