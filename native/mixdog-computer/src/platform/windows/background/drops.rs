//! Window classes whose input stack takes a posted message without acting on
//! it: the post still succeeds, so delivery would be reported that never
//! reached the control.

/// What a posted message would have been.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Key,
    /// Literal text, posted as characters.
    Text,
    Click,
    Move,
}

struct Family {
    toolkit: &'static str,
    owns: fn(&str) -> bool,
    drops: &'static [Kind],
    /// The toolkit reads posted keys while its window is the foreground one.
    keys_in_foreground: bool,
    why: &'static str,
}

const FAMILIES: [Family; 3] = [
    Family {
        toolkit: "WPF",
        owns: |class| class.starts_with("HwndWrapper"),
        drops: &[Kind::Key, Kind::Text, Kind::Click, Kind::Move],
        keys_in_foreground: true,
        why: "reads pointer input only from the live system cursor, keys only while it is the foreground window, and no posted characters",
    },
    Family {
        toolkit: "GTK",
        owns: |class| class.starts_with("gdkWindow") || class.starts_with("gdkSurface"),
        drops: &[Kind::Click],
        keys_in_foreground: false,
        why: "button widgets ignore posted clicks",
    },
    Family {
        toolkit: "VCL (LibreOffice)",
        owns: |class| class.starts_with("SAL"),
        drops: &[Kind::Key],
        keys_in_foreground: false,
        // Posted characters still reach its document widgets.
        why: "reads accelerator keys from the key state, which posted keys do not set",
    },
];

/// The refusal for a posted `kind` to a window of `class`, if that class
/// would drop it; `foreground` is whether the target's top window is the
/// foreground window.
pub(super) fn refusal(class: &str, kind: Kind, foreground: bool) -> Option<String> {
    let family = FAMILIES.iter().find(|family| (family.owns)(class))?;
    if !family.drops.contains(&kind) || (kind == Kind::Key && family.keys_in_foreground && foreground) {
        return None;
    }
    let what = match kind {
        Kind::Key => "keys",
        Kind::Text => "text",
        Kind::Click => "clicks",
        Kind::Move => "pointer moves",
    };
    Some(format!("background_unsupported|a {} window drops posted {what} ({}); use explicit foreground delivery; no input sent", family.toolkit, family.why))
}
