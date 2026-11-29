function New-ActionResult($action, $path, $effect, $verified, $message, $code, $delivery, $windowId) {
    $accepted = $null -eq $code -and $path -ne 'none' -and $effect -ne 'suspected_noop'
    return @{
        text              = $message
        action            = $action
        path              = $path
        effect            = $effect
        verified          = $verified
        delivery_accepted = $accepted
        goal_verified     = $verified
        code              = $code
        delivery          = $delivery
        window_id         = $windowId
    }
}

function Get-VerifiedEffect($verified) {
    if ($verified) { return 'confirmed' }
    return 'unverifiable'
}

function Background-Unavailable($action, $message, $windowId, $code = 'background_unavailable', [bool]$mayHaveExecuted = $false) {
    $result = New-ActionResult $action 'none' 'suspected_noop' $false $message $code 'background' $windowId
    if ($mayHaveExecuted) {
        $result.delivery_accepted = $null
        $result.effect = 'unverifiable'
        $result.input_may_have_executed = $true
    }
    return $result
}

function Invoke-BackgroundWindow($target, [scriptblock]$operation) {
    $foregroundBefore = [MixWin32]::Foreground()
    $inputBefore = [MixInputObservation]::Read()
    $result = $null
    # Restoring focus after the fact needs foreground rights Windows may refuse,
    # so a window that would activate itself is held disabled for the call: the
    # steal never happens instead of being undone.
    # A foreground operation brings its target forward on purpose and keeps it
    # there for its next step; the host gives the user's window back once, when
    # the turn ends. Guarding or restoring the user's window around one of its
    # semantic steps would bounce focus target -> user -> target between steps.
    $foregroundDelivery = $script:CurrentRequest.delivery -eq 'foreground'
    $userElsewhere = -not $foregroundDelivery -and $target -ne [IntPtr]::Zero -and $foregroundBefore -ne $target
    $shielded = $userElsewhere -and [MixWin32]::SelfActivatesOnSemanticInput($target)
    $wasEnabled = $false
    # Held through the steal watch below. A target that accepts the no-activate
    # style declines activation, including one its host queues for when the
    # shield lifts; a target that refuses the style (higher integrity) is not
    # held, and the watch and restore below are then its only protection.
    $inactive = [MixWin32]::HoldInactive($target)
    # Neither the style nor the shield stops a target that calls
    # SetForegroundWindow itself after the call returns, and a restore after
    # the fact lets the user's keystrokes reach the target in between. The
    # foreground lock refuses that call. Its hold is counted from acquisition
    # and ends on its own, even while the call below still blocks; a
    # self-activating host gets longer, since a Chromium renderer acts on the
    # call only after it returns. The caller finished any pointer travel before
    # this, so the hold starts with the action itself. The lock does not stop
    # an activation Windows itself performs: on a Chromium window a UIA pattern
    # call can raise it during the call and lift the lock, which the watch
    # below then answers with the one restore.
    $lockMs = if ($shielded) { 250 } else { 100 }
    $locked = $false
    $sinceDispatch = $null
    $canRestore = -not $foregroundDelivery -and $inputBefore.Ready -and
    $foregroundBefore -ne [IntPtr]::Zero -and
    $foregroundBefore -ne $target -and
    [MixWin32]::IsWindowHandle($foregroundBefore)
    $restored = 'not_needed'
    try {
        if ($userElsewhere) {
            $locked = [MixForegroundLock]::Acquire($lockMs, [long]$script:CurrentRequest.id)
            # The host's answer can take a moment, and the user may act in it: a
            # restore must not later undo a choice made before the action began.
            if ($locked -and $canRestore) {
                $superseded = Test-RestoreBaseline $inputBefore $target
                if (-not $superseded -and [MixWin32]::Foreground() -ne $foregroundBefore) { $superseded = 'foreground_moved' }
                if ($superseded) {
                    $canRestore = $false
                    $restored = "skipped:$superseded"
                }
            }
            [MixForegroundLock]::Mark('dispatched_at')
        }
        $sinceDispatch = [System.Diagnostics.Stopwatch]::StartNew()
        if ($shielded) { $wasEnabled = [MixWin32]::SetWindowEnabled($target, $false) }
        $result = & $operation
        if ($userElsewhere) { [MixForegroundLock]::Mark('returned_at') }
    }
    finally {
        try {
            # A XAML host honours the shield outright. A Chromium host activates itself
            # once the window is enabled again, after the call has returned; only the
            # foreground lock held through the watch below refuses that.
            if ($shielded -and $wasEnabled) { [void][MixWin32]::SetWindowEnabled($target, $true) }
            $tookFocus = { Test-TargetWindow ([MixWin32]::Foreground()) $target }
            # Measured on Windows 11 Settings: the frame raised itself 5-30 ms after
            # the accessibility call returned, disabled or not, so one check made
            # right away saw nothing to restore. Every restorable target, shielded
            # or not and Chromium included, is watched for that short window, and
            # a steal is answered with one restore attempt at most. The watch lasts
            # at least as long as the hold from dispatch, whether or not the lock
            # was granted or lasted, so a steal after a refused or lifted lock
            # still gets the restore; and at least 100 ms after the call.
            $watching = $canRestore -or [MixForegroundLock]::Held
            $watch = [System.Diagnostics.Stopwatch]::StartNew()
            while ($true) {
                if ($canRestore -and (& $tookFocus)) {
                    [MixForegroundLock]::Mark('steal_seen_at')
                    $restored = Restore-UserForeground $target $foregroundBefore $inputBefore $tookFocus
                    break
                }
                if (-not $watching) { break }
                $settled = $null -eq $sinceDispatch -or $sinceDispatch.ElapsedMilliseconds -ge $lockMs
                if ($settled -and $watch.ElapsedMilliseconds -ge 100 -and -not [MixForegroundLock]::Held) { break }
                Start-Sleep -Milliseconds 10
            }
        }
        finally {
            # Unconditional, failures and cancellation included; a second call
            # after the restore's own release only reads how that one ended.
            try { $null = [MixForegroundLock]::Release() }
            finally { [MixWin32]::ReleaseInactive($inactive) }
        }
    }
    # Who took the lock, or why nobody could, and how the hold and any restore
    # ended: the reply proves it rather than leaving it to be inferred.
    if ($userElsewhere -and $result -is [System.Collections.IDictionary]) {
        [MixForegroundLock]::Note('restore', $restored)
        $result.foreground_lock = [MixForegroundLock]::LastFacts
    }
    # Without the lock the target could take the foreground from the user's
    # window, so delivered input must not read as protected from that.
    if ($userElsewhere -and -not $locked -and $result -is [System.Collections.IDictionary] -and
        $result.delivery_accepted -eq $true) {
        $result.activation_protection = 'unavailable'
        $result.text = "$($result.text); the foreground lock was unavailable, so background delivery had less protection against the target taking the foreground"
    }
    return $result
}

# Why the user's window must not be put back, or '' when nothing says so: the
# observation is lost or replaced, or input since it could have reached the
# target or moved the pointer. A click anywhere, or keys that reached the
# target, may be the user choosing it, and a restore must not fight that; keys
# the user typed into their own window say the opposite, so they do not count.
function Test-RestoreBaseline($inputBefore, $target) {
    try { [MixInputObservation]::BeginRestore($inputBefore.Generation, $inputBefore.Sequence, $target) }
    catch {
        if ($_.Exception.Message -match '(user_input_active|input_observation_unavailable)') { return $Matches[1] }
        throw
    }
    [MixInputObservation]::End()
    return ''
}

# One guarded attempt to give the user back the window the target took. The
# lock comes off first, whatever else happens, so it cannot refuse the restore
# too. It runs only if that release neither failed nor went unanswered by the
# host (which may then still hold the lock; an unknown end means no lock is held
# any more, a false unlock being Windows having lifted it) and nothing says the
# user moved on: the observation still holds, the user's window still exists,
# and the target, not a third window the user picked meanwhile, is in front. No
# retry: a retrying focus would sleep and relax the system-wide foreground lock
# timeout with no input check in between.
function Restore-UserForeground($target, $foregroundBefore, $inputBefore, [scriptblock]$tookFocus) {
    $superseded = ''
    try { $superseded = Test-RestoreBaseline $inputBefore $target }
    finally { $released = [MixForegroundLock]::Release() }
    if ($superseded) { return "skipped:$superseded" }
    if ($released -eq 'failed' -or $released -eq 'no_ack') { return "skipped:release_$released" }
    if (-not [MixWin32]::IsWindowHandle($foregroundBefore)) { return 'skipped:window_gone' }
    try { [MixInputObservation]::BeginRestore($inputBefore.Generation, $inputBefore.Sequence, $target) }
    catch {
        if ($_.Exception.Message -match '(user_input_active|input_observation_unavailable)') { return "skipped:$($Matches[1])" }
        throw
    }
    try {
        if (-not (& $tookFocus)) { return 'skipped:foreground_moved' }
        if ([MixWin32]::RestoreForeground($foregroundBefore)) { return 'restored' }
        return 'refused'
    }
    finally { [MixInputObservation]::End() }
}

# The window itself, a window inside it, or one it owns or hosts in its process.
function Test-TargetWindow($window, $target) {
    return $target -ne [IntPtr]::Zero -and (
        [MixWin32]::IsWithinTopLevel($window, $target) -or
        [MixWin32]::IsContainedSameProcess($window, $target) -or
        [MixWin32]::IsOwnedBy($window, $target)
    )
}

# Forgets windows that are gone, or whose handle now names another window.
function Get-ValueWriteActivators {
    $known = (Get-CurrentSession).ValueWriteActivators
    foreach ($key in @($known.Keys)) {
        $identity = [MixWin32]::WindowOwnerIdentity([IntPtr][int64]$key)
        if (-not [string]::Equals([string]$known[$key], $identity, [StringComparison]::Ordinal)) { $known.Remove($key) }
    }
    return $known
}

function Register-ValueWriteActivation($root) {
    $identity = [MixWin32]::WindowOwnerIdentity($root)
    if (-not $identity) { return }
    (Get-ValueWriteActivators)[[int64]$root] = $identity
}

function Unregister-ValueWriteActivation($root) {
    (Get-ValueWriteActivators).Remove([int64]$root)
}

function Test-ValueWriteActivates($root) {
    return (Get-ValueWriteActivators).ContainsKey([int64]$root)
}

function Show-ReferencePointer($ref, $phase) {
    if ($null -eq [MixWin32]::PointerProgress) { return }
    try {
        $point = Get-ElPoint $ref $false
        [MixWin32]::ReportPointer($point[0], $point[1], $false, $phase)
        return $point
    }
    catch {
        # Missing visual bounds must not replay or block an otherwise valid semantic action.
        [MixWin32]::PointerEventsFailed++
    }
}

function Invoke-BackgroundSemantic($ref, [scriptblock]$operation, $effect = 'release') {
    $record = Get-RefRecord $ref
    $target = Get-RefTopHandle $record
    $point = Show-ReferencePointer $ref 'prepare'
    # The presented pointer travels to the announced target before the worker acts
    # there, so the visible effect lands where and when the action really happens.
    # The wait follows that travel rather than always paying for the longest one.
    if ($null -ne $point) { Start-Sleep -Milliseconds ([MixWin32]::LastGlideWaitMs) }
    $result = Invoke-BackgroundWindow $target $operation
    if ($null -ne $point -and $result.delivery_accepted -eq $true) {
        # The action can close or relayout its element. Keep the point actually acted on.
        [MixWin32]::ReportPointer($point[0], $point[1], $false, $effect)
    }
    return $result
}

function Native-BackgroundFailure($action, $exception, $windowId, [bool]$priorInput = $false) {
    $detail = [string]$exception.Message
    if ($detail.Contains('input_cleanup_unconfirmed:')) {
        if ($detail.Contains('background_target_gone|')) {
            throw 'input_cleanup_unconfirmed: background_target_gone|the target window closed before it acknowledged a background input release; do not replay input'
        }
        throw 'input_cleanup_unconfirmed: background input release was not acknowledged; do not replay input'
    }
    $code = 'background_unavailable'
    foreach ($candidate in @(
            'background_target_hung',
            'background_blocked_uipi',
            'background_message_rejected',
            'background_target_ambiguous',
            'background_unsupported',
            'target_mismatch',
            'stale_target'
        )) {
        if ($detail.Contains($candidate + '|')) {
            $code = $candidate
            $detail = $detail.Substring($detail.IndexOf($candidate + '|') + $candidate.Length + 1)
            $detail = $detail.Trim('"')
            break
        }
    }
    # Only complete preflight rejection proves that no input was attempted.
    return Background-Unavailable $action $detail $windowId $code ($priorInput -or $code -ne 'background_unsupported')
}

function Get-ObservableElementState($el, $action) {
    if ($null -eq $el) { return $null }
    try {
        $parts = New-Object System.Collections.ArrayList
        $pat = $null
        if ($action -in @('click', 'double_click', 'right_click', 'middle_click', 'triple_click')) {
            if ($el.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pat)) {
                [void]$parts.Add('toggle=' + [string]$pat.Current.ToggleState)
            }
            $pat = $null
            if ($el.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pat)) {
                [void]$parts.Add('selected=' + ([bool]$pat.Current.IsSelected).ToString().ToLowerInvariant())
            }
            $pat = $null
            if ($el.TryGetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$pat)) {
                [void]$parts.Add('expanded=' + [string]$pat.Current.ExpandCollapseState)
            }
        }
        if ($action -in @('key', 'type')) {
            $pat = $null
            if ($el.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$pat)) {
                [void]$parts.Add('value=' + [string]$pat.Current.Value)
            }
        }
        if ($action -eq 'drag') {
            $pat = $null
            if ($el.TryGetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern, [ref]$pat)) {
                [void]$parts.Add('range=' + [string]$pat.Current.Value)
            }
        }
        if ($action -eq 'scroll') {
            $pat = $null
            if ($el.TryGetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern, [ref]$pat)) {
                [void]$parts.Add('scroll=' + [string]$pat.Current.HorizontalScrollPercent + ',' + [string]$pat.Current.VerticalScrollPercent)
            }
        }
        $nativeHandle = Get-NativeElementHandle $el
        $native = [MixWin32]::NativeObservableState($nativeHandle, $action)
        if ($native) { [void]$parts.Add($native) }
        if ($parts.Count -eq 0) { return $null }
        return [string]($parts -join '|')
    }
    catch {
        return $null
    }
}

function Complete-NativeAction($action, $messageTarget, $windowId, $before, $targetState, $message) {
    $stateChanged = $false
    if ($null -ne $before) {
        Start-Sleep -Milliseconds 40
        $after = Get-ObservableTargetState $targetState $action
        $stateChanged = $null -ne $after -and $after -ne $before
    }
    $suffix = if ($stateChanged) {
        '; target state changed, but the requested goal is not verified'
    }
    else {
        '; refresh state before treating it as complete'
    }
    $result = New-ActionResult $action 'win32_message' 'unverifiable' $false ($message + $suffix) $null 'background' $windowId
    $result.state_changed = $stateChanged
    return $result
}

function Do-Invoke($ref, [bool]$allowNativeClick = $false) {
    $record = Get-RefRecord $ref
    if ($record.Kind -eq 'msaa') {
        if (-not $record.Msaa.Enabled) {
            return Background-Unavailable 'invoke' "element $ref is disabled; no input was sent" $record.WindowId 'element_disabled'
        }
        try {
            $defaultAction = [string]$record.Msaa.DefaultAction
            if ($allowNativeClick -and [string]::IsNullOrWhiteSpace($defaultAction)) { return $null }
            Assert-ExecutionAuthorization $script:CurrentRequest
            $record.Msaa.DoDefaultAction()
            return New-ActionResult 'invoke' 'msaa_default_action' 'unverifiable' $false "invoked $ref through MSAA default action: $defaultAction" $null 'background' $record.WindowId
        }
        catch {
            $message = 'MSAA default action failed for {0}: {1}' -f $ref, $_.Exception.Message
            return Background-Unavailable 'invoke' $message $record.WindowId 'msaa_action_failed' $true
        }
    }
    $el = $record.Element
    if (-not $el.Current.IsEnabled) {
        return Background-Unavailable 'invoke' "element $ref is disabled; no input was sent" $record.WindowId 'element_disabled'
    }
    $pat = $null
    if ($el.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pat)) {
        $before = [string]$pat.Current.ToggleState
        Assert-ExecutionAuthorization $script:CurrentRequest
        $pat.Toggle()
        $after = [string]$pat.Current.ToggleState
        $verified = $before -ne $after
        return New-ActionResult 'invoke' 'uia_toggle' (Get-VerifiedEffect $verified) $verified "activated $ref through UIA toggle from $before to $after" $null 'background' (Get-TopWindowId $el)
    }
    $pat = $null
    if ($el.TryGetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$pat)) {
        $before = [string]$pat.Current.ExpandCollapseState
        if ($before -in @('Collapsed', 'PartiallyExpanded', 'Expanded')) {
            $expected = if ($before -eq 'Expanded') { 'Collapsed' } else { 'Expanded' }
            Assert-ExecutionAuthorization $script:CurrentRequest
            if ($expected -eq 'Expanded') { $pat.Expand() } else { $pat.Collapse() }
            $after = [string]$pat.Current.ExpandCollapseState
            $verified = $after -eq $expected
            return New-ActionResult 'invoke' 'uia_expand_collapse' (Get-VerifiedEffect $verified) $verified "activated $ref through UIA expand/collapse from $before to $after" $null 'background' $record.WindowId
        }
    }
    $pat = $null
    if ($el.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$pat)) {
        Assert-ExecutionAuthorization $script:CurrentRequest
        $pat.Invoke()
        return New-ActionResult 'invoke' 'uia_invoke' 'unverifiable' $false "invoked $ref through UIA" $null 'background' (Get-TopWindowId $el)
    }
    if ($el.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pat)) {
        Assert-ExecutionAuthorization $script:CurrentRequest
        $pat.Select()
        return New-ActionResult 'invoke' 'uia_selection' 'unverifiable' $false "selected $ref through UIA" $null 'background' (Get-TopWindowId $el)
    }
    $top = New-Object IntPtr((Get-TopWindow $el).Current.NativeWindowHandle)
    if ($allowNativeClick) { return $null }
    return Background-Unavailable 'invoke' "element $ref exposes no semantic toggle/invoke/select action; no physical fallback was attempted" ([MixWin32]::WindowId($top))
}

# A XAML/WinUI/UWP host consumes only system-queue input, so posted characters
# reach nothing there. The native guard decides, and its refusal runs before any
# delivery, so a false answer means no input was sent.
function Test-BackgroundKeyboardRoute($top, $preferred) {
    try {
        [MixWin32]::ValidateBackgroundInput($top, $preferred, 'type', '')
        return $true
    }
    catch { return $false }
}

# A value-settable element accepts text through its own pattern, so background
# text input does not need an exact native keyboard target on that element.
function Test-BackgroundValueTarget($record) {
    if ($record.Kind -eq 'msaa') { return $true }
    $el = $record.Element
    $pat = $null
    if (-not $el.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$pat)) { return $false }
    # This route replaces the whole value, which is not typing. On a Chromium or
    # Electron field it could destroy a draft, and a contenteditable (not
    # distinguishable from a native input through UIA; measured on Chrome: same
    # control type, patterns and framework) takes the write through
    # setInnerText without input events, so its readback proves nothing about
    # the page's editor. set_value is the explicit way to replace there.
    $top = New-Object IntPtr((Get-TopWindow $el).Current.NativeWindowHandle)
    return -not [MixWin32]::IsWebContentHost($top) -and -not (Test-IgnoredValueWrite $el)
}

# Excel's cells take a value write through UIA and echo it back on every later
# read, while the sheet, the formula bar and the saved workbook keep the old
# value: the readback confirms data that was never entered.
function Test-IgnoredValueWrite($el) {
    try { return [string]$el.Current.ClassName -eq 'XLSpreadsheetCell' } catch { return $false }
}

# A field inside a selectable item (File Explorer's name cell) edits the
# selection, not the item it sits in: with two files selected, writing one
# name renamed both. The owning item becomes the only selection first. Returns
# $null when the write is scoped to that item alone, or why it is not.
function Select-OwningItemAlone($el) {
    $selection = $null
    if (-not $el.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selection)) {
        $item = $null
        try { $item = $Walker.GetParent($el) } catch { return $null }
        if ($null -eq $item -or
            -not $item.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selection)) {
            return $null
        }
    }
    try {
        $container = $selection.Current.SelectionContainer
        $containerSelection = $null
        $selectedCount = { @($containerSelection.Current.GetSelection()).Count }
        if ($null -eq $container -or
            -not $container.TryGetCurrentPattern([System.Windows.Automation.SelectionPattern]::Pattern, [ref]$containerSelection)) {
            return 'its container does not report the selection'
        }
        # Only a multi-selection can widen the write; a radio group or a
        # single-select list keeps its state untouched.
        if (-not $containerSelection.Current.CanSelectMultiple) { return $null }
        if ($selection.Current.IsSelected -and (& $selectedCount) -eq 1) { return $null }
        $selection.Select()
        for ($attempt = 0; $attempt -lt 10; $attempt++) {
            if ($selection.Current.IsSelected -and (& $selectedCount) -eq 1) { return $null }
            Start-Sleep -Milliseconds 20
        }
        return "$(& $selectedCount) items stay selected"
    }
    catch { return 'selection could not be read' }
}

# Values are text: a readback that differs only in letter case is a different value.
function Test-SameValue($actual, $expected) {
    return [string]::Equals([string]$actual, [string]$expected, [StringComparison]::Ordinal)
}

# A typed line break is an Enter key, which each editor stores in its own form
# (CR LF or CR alone); the text is the same either way.
function ConvertTo-TypedLineBreaks($value) {
    return ([string]$value).Replace("`r`n", "`n").Replace("`r", "`n")
}

# A UIA provider may publish a written value after the write returns (Chromium
# updates its accessibility tree asynchronously), so the readback waits out the
# same short settle window. $Compare judges the readback; the default is the
# exact value.
function Read-ValueUntil($pattern, $expected, [scriptblock]$Compare = { param($actual) Test-SameValue $actual $expected }) {
    $actual = ''
    for ($attempt = 0; $attempt -lt 8; $attempt++) {
        $actual = [string]$pattern.Current.Value
        if (& $Compare $actual) { return @{ Value = $actual; Equal = $true } }
        Start-Sleep -Milliseconds 25
    }
    return @{ Value = $actual; Equal = $false }
}

# Replaces the value through the control's keyboard: the same sent messages
# background type uses, handled by the control as typing, so its read-only
# state, length limit and change notifications all apply. No key that deletes
# is sent until the control itself reports its whole text selected, and nothing
# is typed until it reports itself empty; the one readback after the send must
# equal the requested text, and anything else is reported unverified and never
# written again. Returns $null when the selection could not be proven: only
# selection messages were sent, so the caller may write another way.
function Write-ValueByKeys($ref, $pattern, $top, $preferred, [string]$text) {
    $windowId = [MixWin32]::WindowId($top)
    $before = $null
    try { $before = [string]$pattern.Current.Value }
    catch { return Background-Unavailable 'set_value' "the value of $ref cannot be read, so its replacement could not be verified; no input was sent" $windowId 'background_unsupported' }
    # Delivery and verification share one form: a bare CR would be dropped by the
    # keyboard route, so every line break is sent as the Enter it stands for.
    $typed = ConvertTo-TypedLineBreaks $text
    $deleted = $false
    try {
        $inactive = [MixWin32]::BeginInactive($top)
        try {
            $end = [MixWin32]::BackgroundSelectAll($top, $preferred, ($before.Length -gt 0))
            # Unproven selection, and only selection messages were sent (the control's
            # own selection is already put back): the accessibility write runs instead.
            if ($end -lt 0) { return $null }
            if ($end -gt 0) {
                $deleted = $true
                [void][MixWin32]::BackgroundKeys($top, $preferred, '{DELETE}')
                # A selected range can still refuse deletion (protected text, a key
                # filter); typing would then edit what is left. Empty is proven in the
                # same selection units: the end of the text is position 0.
                if ([MixWin32]::BackgroundTextEnd($top, $preferred) -ne 0) {
                    $kept = New-ActionResult 'set_value' 'win32_message' 'unverifiable' $false "sent Delete to the selected text of $ref, but the control still holds text, so nothing was typed; refresh state before writing again" $null 'background' $windowId
                    $kept.input_may_have_executed = $true
                    return $kept
                }
            }
            if ($typed.Length -gt 0) { [void][MixWin32]::BackgroundText($top, $preferred, $typed) }
        }
        finally { [MixWin32]::EndInactive($inactive) }
    }
    catch {
        return Native-BackgroundFailure 'set_value' $_.Exception $windowId $deleted
    }
    $verified = $false
    try { $verified = Test-SameValue (ConvertTo-TypedLineBreaks ([string]$pattern.Current.Value)) $typed } catch {}
    $readback = if ($verified) { 'readback=True' } else { 'it does not read back as the requested text; refresh state before treating it as complete' }
    return New-ActionResult 'set_value' 'win32_message' (Get-VerifiedEffect $verified) $verified "replaced $ref value with native keyboard messages; $readback" $null 'background' $windowId
}

function Do-SetValue($ref, $text) {
    $record = Get-RefRecord $ref
    if ($record.Kind -eq 'msaa') {
        # The accessible's own state, as just refreshed by Get-RefRecord: a value
        # write would otherwise land in a field the user cannot edit.
        if (-not $record.Msaa.Enabled) {
            return Background-Unavailable 'set_value' "element $ref is disabled; no input was sent" $record.WindowId 'element_disabled'
        }
        if ($record.Msaa.ReadOnly) {
            return Background-Unavailable 'set_value' "element $ref is read-only; no input was sent" $record.WindowId 'element_read_only'
        }
        try {
            Assert-ExecutionAuthorization $script:CurrentRequest
            $actual = [string]$record.Msaa.SetValue([string]$text)
            $verified = Test-SameValue $actual $text
            $effect = Get-VerifiedEffect $verified
            return New-ActionResult 'set_value' 'msaa_value' $effect $verified "set $ref value through MSAA; readback=$verified" $null 'background' $record.WindowId
        }
        catch {
            $message = 'MSAA value set failed for {0}: {1}' -f $ref, $_.Exception.Message
            return Background-Unavailable 'set_value' $message $record.WindowId 'msaa_value_failed' $true
        }
    }
    $el = $record.Element
    $pat = $null
    if ($el.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$pat)) {
        if (Test-IgnoredValueWrite $el) {
            return Background-Unavailable 'set_value' "element $ref is an Excel cell, which echoes an accessibility value write without entering it; select the cell and type with explicit foreground delivery; no value was set" $record.WindowId 'value_write_ignored'
        }
        # This window raised itself over the user's during an earlier accessibility
        # value write here, so the write goes through its keyboard instead. A
        # control refuses keyboard edits on its own, but a refusal is only proven
        # before anything is sent, so the element's own state is honoured first.
        $top = Get-RefTopHandle $record
        $byKeys = Test-ValueWriteActivates $top
        $preferred = [IntPtr]::Zero
        if ($byKeys) {
            if (-not $el.Current.IsEnabled) {
                return Background-Unavailable 'set_value' "element $ref is disabled; no input was sent" $record.WindowId 'element_disabled'
            }
            if ($pat.Current.IsReadOnly) {
                return Background-Unavailable 'set_value' "element $ref is read-only; no input was sent" $record.WindowId 'element_read_only'
            }
            # No keyboard target of its own, or one that drops sent keys: nothing was
            # sent, so the accessibility write runs once, as for a failed selection
            # proof, and its observation keeps or forgets this window.
            $preferred = Get-ExactNativeElementHandle $el
            if ($preferred -eq [IntPtr]::Zero -or -not (Test-BackgroundKeyboardRoute $top $preferred)) { $byKeys = $false }
        }
        Assert-ExecutionAuthorization $script:CurrentRequest
        $scope = Select-OwningItemAlone $el
        if ($null -ne $scope) {
            return Background-Unavailable 'set_value' "element $ref belongs to an item that could not be made the only selection, and the write would apply to every selected item ($scope); no value was set" $record.WindowId 'selection_not_exclusive'
        }
        if ($byKeys) {
            $keyed = Write-ValueByKeys $ref $pat $top $preferred ([string]$text)
            if ($null -ne $keyed) { return $keyed }
        }
        # The observer brackets the foreground reads, so user input anywhere
        # between the two baselines shows up as a changed sequence.
        $inputBefore = [MixInputObservation]::Read()
        $foregroundBefore = [MixWin32]::Foreground()
        $pat.SetValue($text)
        $foregroundAfter = [MixWin32]::Foreground()
        $inputAfter = [MixInputObservation]::Read()
        # Only a call the user stayed out of, made while they were in another
        # window, tells whether the write raised this one: remembered when it did,
        # forgotten when it did not (a replacement window behind a reused handle
        # returns to this route). A later change is never attributed to the write.
        if ($inputBefore.Ready -and $inputAfter.Ready -and
            [string]::Equals([string]$inputBefore.Generation, [string]$inputAfter.Generation, [StringComparison]::Ordinal) -and
            $inputBefore.Sequence -eq $inputAfter.Sequence -and
            [MixWin32]::IsWindowHandle($foregroundBefore) -and
            -not (Test-TargetWindow $foregroundBefore $top)) {
            if (Test-TargetWindow $foregroundAfter $top) { Register-ValueWriteActivation $top }
            else { Unregister-ValueWriteActivation $top }
        }
        $verified = (Read-ValueUntil $pat $text).Equal
        $effect = Get-VerifiedEffect $verified
        return New-ActionResult 'set_value' 'uia_value' $effect $verified "set $ref value through UIA; readback=$verified" $null 'background' (Get-TopWindowId $el)
    }
    $topHandle = New-Object IntPtr((Get-TopWindow $el).Current.NativeWindowHandle)
    return Background-Unavailable 'set_value' "element $ref exposes no ValuePattern; no keystroke fallback was attempted" ([MixWin32]::WindowId($topHandle))
}

function Do-Toggle($ref) {
    $record = Get-RefRecord $ref
    if ($record.Kind -eq 'msaa') {
        $result = Do-Invoke $ref
        $result.action = 'toggle'
        return $result
    }
    $el = $record.Element
    $pat = $null
    if ($el.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pat)) {
        $before = $pat.Current.ToggleState
        Assert-ExecutionAuthorization $script:CurrentRequest
        $pat.Toggle()
        $after = $before
        for ($attempt = 0; $attempt -lt 10 -and $before -eq $after; $attempt++) {
            Start-Sleep -Milliseconds 25
            $freshPattern = $null
            try {
                if ($el.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$freshPattern)) {
                    $after = $freshPattern.Current.ToggleState
                }
            }
            catch {}
        }
        $verified = $before -ne $after
        return New-ActionResult 'toggle' 'uia_toggle' (Get-VerifiedEffect $verified) $verified "toggled $ref from $before to $after" $null 'background' (Get-TopWindowId $el)
    }
    $result = Do-Invoke $ref
    $result.action = 'toggle'
    return $result
}

