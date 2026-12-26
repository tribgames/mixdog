
function Do-ListWindows {
    $lines = New-Object System.Collections.ArrayList
    $windows = New-Object System.Collections.ArrayList
    foreach ($info in [MixWin32]::Windows()) {
        $focus = if ($info.Focused) { ' focused' } else { '' }
        $state = if ($info.Minimized) { ' minimized' } elseif ($info.Maximized) { ' maximized' } else { '' }
        $owner = if ($info.OwnerId) { " owner=$($info.OwnerId)" } else { '' }
        $title = if ($info.Title) { $info.Title } else { '<untitled>' }
        [void]$lines.Add(('{0} | app={1} pid={2} class={3}{4}{5}{6} | "{7}" | {8}x{9} at {10},{11}' -f
                $info.Id, $info.App, $info.Pid, $info.ClassName, $owner, $focus, $state, $title,
                $info.Width, $info.Height, $info.X, $info.Y))
        [void]$windows.Add([ordered]@{
                id          = [string]$info.Id
                title       = [string]$info.Title
                class_name  = [string]$info.ClassName
                app         = [string]$info.App
                pid         = [long]$info.Pid
                parent_pid  = [long]$info.ParentPid
                content_pid = [long]$info.ContentPid
                owner_id    = [string]$info.OwnerId
                focused     = [bool]$info.Focused
                minimized   = [bool]$info.Minimized
                maximized   = [bool]$info.Maximized
                x           = [int]$info.X
                y           = [int]$info.Y
                width       = [int]$info.Width
                height      = [int]$info.Height
            })
    }
    if ($lines.Count -eq 0) { return @{ text = 'No windows found.'; windows = @() } }
    return @{
        text    = ('Windows:' + [Environment]::NewLine + ($lines -join [Environment]::NewLine))
        windows = @($windows)
    }
}

function Do-WindowSnapshot {
    $windows = New-Object System.Collections.ArrayList
    foreach ($info in [MixWin32]::WindowSnapshot()) {
        [void]$windows.Add([ordered]@{
                id          = [string]$info.Id
                title       = [string]$info.Title
                class_name  = [string]$info.ClassName
                app         = ''
                pid         = [long]$info.Pid
                parent_pid  = [long]$info.ParentPid
                content_pid = [long]$info.ContentPid
                owner_id    = [string]$info.OwnerId
                focused     = [bool]$info.Focused
                minimized   = [bool]$info.Minimized
                maximized   = [bool]$info.Maximized
                x           = [int]$info.X
                y           = [int]$info.Y
                width       = [int]$info.Width
                height      = [int]$info.Height
            })
    }
    return @{ windows = @($windows) }
}

function Do-RelatedWindows($req) {
    $info = Resolve-WindowInfo $req.window $req.window_id
    return @{ window_ids = @([MixWin32]::RelatedWindowIds($info.Handle)) }
}

function Get-ContinuationFingerprint($value) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes([string]$value)
        $hash = $sha.ComputeHash($bytes)
        return ([System.BitConverter]::ToString($hash).Replace('-', '').Substring(0, 16).ToLower())
    }
    finally {
        $sha.Dispose()
    }
}

function Get-ElementPage($total, $offset, $max, $generation, $fingerprint) {
    $end = [math]::Min([int]$total, [int]$offset + [int]$max)
    return @{
        End          = $end
        Continuation = $(if ($end -lt [int]$total) {
                '{0}:{1}:{2}:{3}' -f $generation, $end, $fingerprint, $total
            }
            else { $null })
    }
}

# Secrets are hidden before a text is cut or reworded: a part of one is no longer known as one.
function Hide-Secrets([string]$text) {
    if ($null -eq $script:Secrets) { return $text }
    return [MixBoundedUia]::Hide($text, $text.Length, $script:Secrets)
}

function Format-ObservationValue($value, $maximum = 120) {
    $text = (Hide-Secrets ([string]$value)) -replace '[\r\n\t]+', ' '
    $text = $text.Trim()
    if ($text.Length -gt [int]$maximum) { return $text.Substring(0, [int]$maximum) }
    return $text
}

# Pattern availability and the pattern values a snapshot reports ride the same
# CacheRequest as the element properties, so one FindAll round trip carries
# everything instead of several cross-process pattern queries per element.
function Get-ObservationCacheProperties {
    return @(
        $AE::IsValuePatternAvailableProperty
        $AE::IsTogglePatternAvailableProperty
        $AE::IsSelectionItemPatternAvailableProperty
        $AE::IsExpandCollapsePatternAvailableProperty
        $AE::IsRangeValuePatternAvailableProperty
        $AE::IsInvokePatternAvailableProperty
        $AE::IsScrollPatternAvailableProperty
        [System.Windows.Automation.ValuePattern]::ValueProperty
        [System.Windows.Automation.TogglePattern]::ToggleStateProperty
        [System.Windows.Automation.SelectionItemPattern]::IsSelectedProperty
        [System.Windows.Automation.ExpandCollapsePattern]::ExpandCollapseStateProperty
        [System.Windows.Automation.RangeValuePattern]::ValueProperty
        $AE::IsTextPatternAvailableProperty
        $AE::IsKeyboardFocusableProperty
        $AE::ClassNameProperty
    )
}

# The on-screen lines of a text surface that has no value: a terminal buffer or
# a document body exposes its content only through TextPattern.
function Get-VisibleTextLines($el, $deadline = $null) {
    $lines = New-Object System.Collections.ArrayList
    $ranges = [MixBoundedUia]::VisibleText($deadline, $el, $script:Secrets)
    if ($null -eq $ranges) { return $null }
    foreach ($range in $ranges) {
        foreach ($line in ([string]$range -split "\r?\n")) {
            $text = ($line -replace '\s+', ' ').Trim()
            if ($text) { [void]$lines.Add($text) }
        }
    }
    return , $lines
}

function Get-CachedFlag($el, $property) {
    try { return [bool]$el.GetCachedPropertyValue($property) } catch { return $false }
}

# A pattern property the provider actually serves, or $null. Some providers
# (Chromium, shell views) serve a pattern while reporting it unavailable, so a
# supported value proves the pattern on its own.
function Get-CachedSupported($el, $property) {
    try {
        $value = $el.GetCachedPropertyValue($property, $true)
        # Reference test: -eq would coerce the sentinel to the value's type,
        # so a cached $true would compare equal to NotSupported.
        if ([object]::ReferenceEquals($value, $AE::NotSupported)) { return $null }
        return $value
    }
    catch { return $null }
}

function Get-ElementObservation($el, [bool]$readText = $false, $deadline = $null) {
    $observation = @{
        Name         = [string]$el.Cached.Name
        AutomationId = [string]$el.Cached.AutomationId
        # The shortcut the app itself advertises: reaching a command by its own
        # accelerator beats travelling to the control that carries it.
        Accelerator  = [string]$el.Cached.AcceleratorKey
        AccessKey    = [string]$el.Cached.AccessKey
        Value        = ''
        Toggle       = ''
        Selected     = ''
        Expanded     = ''
        Range        = ''
        CanInvoke    = $false
        CanSetValue  = $false
        CanToggle    = $false
        CanScroll    = $false
    }
    $value = Get-CachedSupported $el ([System.Windows.Automation.ValuePattern]::ValueProperty)
    if ($null -ne $value -or (Get-CachedFlag $el $AE::IsValuePatternAvailableProperty)) {
        $observation.Value = [string]$value
        # An Excel cell echoes a value write it never enters (Test-IgnoredValueWrite).
        $observation.CanSetValue = [string](Get-CachedSupported $el $AE::ClassNameProperty) -ne 'XLSpreadsheetCell'
    }
    $value = Get-CachedSupported $el ([System.Windows.Automation.TogglePattern]::ToggleStateProperty)
    if ($null -ne $value -or (Get-CachedFlag $el $AE::IsTogglePatternAvailableProperty)) {
        $observation.Toggle = [string]$value
        $observation.CanToggle = $true
    }
    $value = Get-CachedSupported $el ([System.Windows.Automation.SelectionItemPattern]::IsSelectedProperty)
    $selectable = $null -ne $value -or (Get-CachedFlag $el $AE::IsSelectionItemPatternAvailableProperty)
    if ($selectable -and $null -ne $value) { $observation.Selected = ([bool]$value).ToString().ToLowerInvariant() }
    $value = Get-CachedSupported $el ([System.Windows.Automation.ExpandCollapsePattern]::ExpandCollapseStateProperty)
    if ($null -ne $value -or (Get-CachedFlag $el $AE::IsExpandCollapsePatternAvailableProperty)) {
        $observation.Expanded = [string]$value
    }
    $value = Get-CachedSupported $el ([System.Windows.Automation.RangeValuePattern]::ValueProperty)
    if ($null -ne $value -or (Get-CachedFlag $el $AE::IsRangeValuePatternAvailableProperty)) {
        $observation.Range = [string]$value
    }
    $observation.CanInvoke = $selectable -or (Get-CachedFlag $el $AE::IsInvokePatternAvailableProperty)
    $observation.CanScroll = Get-CachedFlag $el $AE::IsScrollPatternAvailableProperty
    if ($readText -and -not $observation.CanSetValue -and
        (Get-CachedFlag $el $AE::IsKeyboardFocusableProperty) -and
        (Get-CachedFlag $el $AE::IsTextPatternAvailableProperty)) {
        $lines = Get-VisibleTextLines $el $deadline
        if ($null -ne $lines -and $lines.Count -gt 0) {
            # Reported values keep their start, but a terminal's newest output is
            # its last line, so a long surface is shown from its end.
            $text = $lines -join "`n"
            if ($text.Length -gt 299) { $text = [char]0x2026 + $text.Substring($text.Length - 298) }
            $observation.Value = $text
        }
    }
    return [pscustomobject]$observation
}

function Get-MsaaObservation($node) {
    $value = [string]$node.Value
    # A report-view list item names only its first column; the list's MSAA
    # proxy carries the other columns in the description ("Value: ...").
    if ([string]::IsNullOrWhiteSpace($value) -and [string]$node.ControlType -eq 'ListItem') {
        $value = [string]$node.Description
    }
    return [pscustomobject]@{
        Name          = [string]$node.Name
        AutomationId  = ''
        Accelerator   = ''
        AccessKey     = ''
        Value         = $value
        Toggle        = ''
        Selected      = ''
        Expanded      = ''
        Range         = ''
        CanInvoke     = -not [string]::IsNullOrWhiteSpace([string]$node.DefaultAction)
        CanSetValue   = [string]$node.ControlType -in @('Edit', 'ComboBox')
        CanToggle     = $false
        CanScroll     = $false
        Source        = 'msaa'
        Role          = [string]$node.Role
        State         = [string]$node.State
        DefaultAction = [string]$node.DefaultAction
    }
}

function Format-StructuredObservationState($observation, $kind) {
    if ($kind -eq 'msaa') {
        return Format-ObservationValue $observation.State 200
    }
    $parts = New-Object System.Collections.ArrayList
    if ($observation.Toggle) { [void]$parts.Add('toggle=' + $observation.Toggle) }
    if ($observation.Selected) { [void]$parts.Add('selected=' + $observation.Selected) }
    if ($observation.Expanded) { [void]$parts.Add('expanded=' + $observation.Expanded) }
    if ($observation.Range) { [void]$parts.Add('range=' + $observation.Range) }
    return ($parts -join ';')
}

# This UIA client reports standard Win32 controls as plain panes in some
# dialogs (Character Map's buttons, combo boxes and edits), so a window whose
# UIA list looks complete can still hide its real controls; MSAA names them.
function Test-UnproxiedNativeControls($win, $deadline = $null) {
    $classes = foreach ($class in @('Button', 'ComboBox', 'ComboBoxEx32', 'Edit', 'ListBox', 'SysListView32',
            'SysTreeView32', 'SysTabControl32', 'ToolbarWindow32', 'msctls_trackbar32', 'msctls_updown32',
            'SysLink', 'SysDateTimePick32')) {
        New-Object System.Windows.Automation.PropertyCondition($AE::ClassNameProperty, $class)
    }
    $cond = New-Object System.Windows.Automation.AndCondition(
        (New-Object System.Windows.Automation.PropertyCondition($AE::ControlTypeProperty, [System.Windows.Automation.ControlType]::Pane)),
        (New-Object System.Windows.Automation.OrCondition([System.Windows.Automation.Condition[]]$classes)))
    return [MixBoundedUia]::HasFirst($deadline, $win, $TS::Descendants, $cond)
}

function Get-InteractiveControlTypes {
    return @('Button', 'Edit', 'CheckBox', 'RadioButton', 'ComboBox', 'List', 'ListItem',
        'MenuItem', 'TabItem', 'Hyperlink', 'Tree', 'TreeItem', 'Slider', 'Document', 'Spinner', 'SplitButton')
}

# An elevated window hides its controls from lower processes: UIA and MSAA
# both return bare window panes (Task Scheduler showed one list and nothing
# else), which would read as a window with nothing to act on.
function Assert-AccessibleIntegrity($info) {
    $integrity = [MixWin32]::WindowIntegrity($info.Handle)
    if ($integrity.Known -and $integrity.Higher) {
        throw "accessibility_blocked_by_integrity: this window runs at $($integrity.TargetName) integrity, above this host ($($integrity.OwnName)), and Windows hides its controls from lower processes; read it with pixels or OCR, and act on frame coordinates with explicit foreground delivery, which asks for elevation"
    }
}

# Readiness only: does the window expose any interactive element? FindFirst
# stops at the first match instead of walking the whole tree the way a
# snapshot does, and the session's refs and generation are left untouched.
function Probe-WindowAccessibility($req) {
    $info = Resolve-WindowInfo $req.window $req.window_id
    Assert-AccessibleIntegrity $info
    $win = Find-Window $req.window $req.window_id
    $conds = foreach ($t in (Get-InteractiveControlTypes)) {
        New-Object System.Windows.Automation.PropertyCondition($AE::ControlTypeProperty, [System.Windows.Automation.ControlType]::$t)
    }
    $cond = New-Object System.Windows.Automation.OrCondition([System.Windows.Automation.Condition[]]$conds)
    if ($null -ne $win.FindFirst($TS::Descendants, $cond)) { return @{ interactive = $true; source = 'uia' } }
    # Legacy controls that only publish MSAA still count.
    $interactive = Get-InteractiveControlTypes
    foreach ($node in @([MixMsaa]::Snapshot($info.Handle, $info.Id, 200))) {
        if ($interactive -contains [string]$node.ControlType) { return @{ interactive = $true; source = 'msaa' } }
    }
    return @{ interactive = $false }
}

function Get-ElementStructure($el, $deadline = $null) {
    $read = [MixBoundedUia]::Structure($deadline, $el)
    $ancestors = @(foreach ($ancestor in $read.Ancestors) {
            [ordered]@{
                runtime_id = [string]$ancestor.RuntimeId
                role       = [string]$ancestor.Role
                name       = (Format-ObservationValue $ancestor.Name 200)
            }
        })
    return [ordered]@{
        runtime_id         = [string]$read.RuntimeId
        parent_runtime_id  = [string]$read.ParentRuntimeId
        class_name         = [string]$read.ClassName
        has_keyboard_focus = [bool]$read.HasKeyboardFocus
        in_document        = [bool]$read.InDocument
        ancestors          = $ancestors
    }
}

# Whether an observed element hides what is typed into it, read as the typing
# guard reads it (Test-FocusMasked): a UIA record by IsPassword, then MSAA's
# protected state of its window; an MSAA record by its own state (PROTECTED
# means password, a readable state without it does not). Anything unreadable
# counts as a password.
function Test-RecordMasked($record) {
    try {
        if ($record.Kind -eq 'msaa') { return [bool]$record.Msaa.IsProtected() }
        if ([bool]$record.Element.Current.IsPassword) { return $true }
        $nativeHandle = [int]$record.Element.Current.NativeWindowHandle
        if ($nativeHandle -eq 0) { return $false }
        return [bool][MixMsaa]::IsProtectedInput([IntPtr]$nativeHandle)
    }
    catch { return $true }
}

function Snapshot-Window($req) {
    $snapshotClock = [System.Diagnostics.Stopwatch]::StartNew()
    # With a deadline every provider call below shares one budget on
    # MixBoundedUia, so a stalled provider abandons the read, not the worker.
    $deadline = if ($null -ne $req.deadline_ms -and [int]$req.deadline_ms -gt 0) {
        New-Object MixUiaDeadline ([int]$req.deadline_ms)
    }
    else { $null }
    $info = Resolve-WindowInfo $req.window $req.window_id
    Assert-AccessibleIntegrity $info
    $win = if ($null -ne $deadline) { $null } else { Find-Window $req.window $req.window_id }
    $state = Get-CurrentSession
    $expectedContinuation = $state.Continuation
    $state.Continuation = $null
    # A ref named by the request is read before the map is cleared: the
    # element it points at is marked in the reply (bound_ref, is_password) by an
    # identity that survives this snapshot's new refs.
    $boundKey = $null
    if ($req.ref -and $state.Map.ContainsKey([string]$req.ref)) { $boundKey = [string]$state.Map[[string]$req.ref].RuntimeId }
    $state.Generation = [int]$state.Generation + 1
    $state.Map.Clear()
    $generation = $state.Generation
    $visibleOnly = if ($null -ne $req.visible_only) { [bool]$req.visible_only } else { $true }
    $includeNoninteractive = $null -ne $req.include_noninteractive -and [bool]$req.include_noninteractive
    $includeStructure = $null -ne $req.include_structure -and [bool]$req.include_structure
    $bounded = $null -ne $req.bounded -and [bool]$req.bounded
    $max = if ($null -ne $req.max_elements) { [int]$req.max_elements } else { 200 }
    if ($max -lt 1 -or $max -gt 1000) { throw 'max_elements must be 1..1000' }
    $query = ([string]$req.query).Trim().ToLower()
    $role = ([string]$req.role).Trim().ToLower()
    $fingerprintInput = ConvertTo-Json -Compress -InputObject @(
        $info.Id, $max, $visibleOnly, $includeNoninteractive, $includeStructure,
        $bounded, $query, $role
    )
    $continuationFingerprint = Get-ContinuationFingerprint $fingerprintInput
    $offset = 0
    $continuationTotal = $null
    if ($req.continuation) {
        $parts = ([string]$req.continuation).Split(':')
        [int]$tokenGeneration = 0
        [int]$tokenOffset = 0
        [int]$tokenTotal = 0
        $valid = $parts.Count -eq 4 -and
        [int]::TryParse($parts[0], [ref]$tokenGeneration) -and
        [int]::TryParse($parts[1], [ref]$tokenOffset) -and
        [int]::TryParse($parts[3], [ref]$tokenTotal) -and
        $tokenGeneration -eq ($generation - 1) -and
        $tokenOffset -ge 0 -and
        $tokenTotal -ge 0 -and
        $tokenOffset -le $tokenTotal -and
        [string]$expectedContinuation -eq [string]$req.continuation -and
        $parts[2] -eq $continuationFingerprint
        if (-not $valid) {
            throw 'continuation is stale or incompatible; capture the first page again'
        }
        $offset = $tokenOffset
        $continuationTotal = $tokenTotal
    }
    # Fetch the selected control classes once with cached properties, then filter
    # and page locally. The broader observation view is explicit so ordinary
    # snapshots do not flood the model with layout-only nodes.
    $interactiveCtTypes = Get-InteractiveControlTypes
    $ctTypes = @($interactiveCtTypes)
    if ($includeNoninteractive) {
        $ctTypes += @('Text', 'Custom', 'Group', 'Pane', 'Image', 'DataGrid', 'DataItem', 'Header',
            'HeaderItem', 'Table', 'ProgressBar', 'StatusBar', 'ToolBar', 'TitleBar', 'Separator')
    }
    $ctTypes = @($ctTypes | Select-Object -Unique)
    $conds = @(foreach ($t in $ctTypes) {
            New-Object System.Windows.Automation.PropertyCondition($AE::ControlTypeProperty, [System.Windows.Automation.ControlType]::$t)
        })
    # A focusable text surface is where a terminal or editor takes input, even
    # when its control type reads as static text.
    $conds += New-Object System.Windows.Automation.AndCondition(
        (New-Object System.Windows.Automation.PropertyCondition($AE::IsTextPatternAvailableProperty, $true)),
        (New-Object System.Windows.Automation.PropertyCondition($AE::IsKeyboardFocusableProperty, $true)))
    $cond = New-Object System.Windows.Automation.OrCondition([System.Windows.Automation.Condition[]]$conds)
    $cr = New-Object System.Windows.Automation.CacheRequest
    [void]$cr.Add($AE::NameProperty)
    [void]$cr.Add($AE::AutomationIdProperty)
    [void]$cr.Add($AE::AcceleratorKeyProperty)
    [void]$cr.Add($AE::AccessKeyProperty)
    [void]$cr.Add($AE::ControlTypeProperty)
    [void]$cr.Add($AE::BoundingRectangleProperty)
    [void]$cr.Add($AE::IsEnabledProperty)
    [void]$cr.Add($AE::IsOffscreenProperty)
    foreach ($property in (Get-ObservationCacheProperties)) { [void]$cr.Add($property) }
    $uiaFindStarted = $snapshotClock.Elapsed.TotalMilliseconds
    if ($null -ne $deadline) {
        $uiaRead = [MixBoundedUia]::FindAll($deadline, $info.Handle, "$($info.Id) $($info.Title)", $TS::Descendants, $cond, $cr)
        $win = $uiaRead.Root
        $els = $uiaRead.Elements
    }
    else {
        $act = $cr.Activate()
        try { $els = $win.FindAll($TS::Descendants, $cond) } finally { $act.Dispose() }
    }
    $uiaFindMs = $snapshotClock.Elapsed.TotalMilliseconds - $uiaFindStarted
    if ($els.Count -gt 5000) {
        throw "accessibility candidate limit exceeded: $($els.Count) > 5000; narrow the role/query or use the interactive view"
    }
    $modernChromium = ([string]$info.ClassName) -like 'Chrome_WidgetWin*'
    $found = New-Object System.Collections.ArrayList
    $seen = @{}
    $uiaByIdentity = @{}
    $uiaFormatStarted = $snapshotClock.Elapsed.TotalMilliseconds
    foreach ($el in $els) {
        $r = $el.Cached.BoundingRectangle
        if ([double]::IsInfinity($r.Width) -or $r.Width -le 0 -or $r.Height -le 0) { continue }
        if ($visibleOnly) {
            if ($el.Cached.IsOffscreen) { continue }
            if ($r.X + $r.Width -le $info.X -or $r.X -ge $info.X + $info.Width -or
                $r.Y + $r.Height -le $info.Y -or $r.Y -ge $info.Y + $info.Height) { continue }
        }
        $ct = $el.Cached.ControlType.ProgrammaticName -replace 'ControlType\.', ''
        if ($role -and $ct.ToLower() -ne $role) { continue }
        $observation = Get-ElementObservation $el (-not $modernChromium) $deadline
        $search = @(
            $observation.Name
            $observation.AutomationId
            $observation.Value
            $ct
        ) -join ' '
        if ($query -and -not $search.ToLower().Contains($query)) { continue }
        $dedupeKey = '{0}|{1}|{2}|{3}|{4}|{5}' -f
        [math]::Round($r.X), [math]::Round($r.Y), [math]::Round($r.Width), [math]::Round($r.Height),
        ([string]$observation.Name).ToLower(), $ct.ToLower()
        $record = @{
            Kind        = 'uia'
            Element     = $el
            Observation = $observation
            ControlType = $ct
            X           = [double]$r.X
            Y           = [double]$r.Y
            Width       = [double]$r.Width
            Height      = [double]$r.Height
            Enabled     = [bool]$el.Cached.IsEnabled
            DedupeKey   = $dedupeKey
        }
        [void]$found.Add($record)
        $seen[$dedupeKey] = $record
        $identityKey = ([string]$observation.Name).ToLower() + '|' + $ct.ToLower()
        if (-not $uiaByIdentity.ContainsKey($identityKey)) { $uiaByIdentity[$identityKey] = New-Object System.Collections.ArrayList }
        [void]$uiaByIdentity[$identityKey].Add($record)
    }
    $uiaFormatMs = $snapshotClock.Elapsed.TotalMilliseconds - $uiaFormatStarted
    $candidateCount = $els.Count
    $msaaWarning = ''
    $msaaSnapshotStarted = $snapshotClock.Elapsed.TotalMilliseconds
    $msaaMaximum = if ($bounded) {
        [math]::Min(5000, [math]::Max(200, ([int]$offset + [int]$max) * 8))
    }
    else {
        5000
    }
    # Chromium draws its own controls, so its large tree is never searched for
    # native ones.
    if ($bounded -and ($modernChromium -or ($found.Count -gt 0 -and -not (Test-UnproxiedNativeControls $win $deadline)))) {
        $msaaNodes = @()
        $msaaCandidates = 0
        if ($found.Count -eq 0) {
            $msaaWarning = 'MSAA enrichment skipped: Chromium capture will use pixels or OCR'
        }
    }
    else {
        # The combined candidate limit is checked inside, before any refresh;
        # only the nodes that answered their refresh come back.
        $msaaRead = [MixBoundedUia]::MsaaSnapshot($deadline, $info.Handle, $info.Id, $msaaMaximum, $candidateCount)
        $msaaNodes = @($msaaRead.Nodes)
        $msaaCandidates = $msaaRead.Candidates
    }
    $msaaSnapshotMs = $snapshotClock.Elapsed.TotalMilliseconds - $msaaSnapshotStarted
    $candidateCount += $msaaCandidates
    foreach ($node in $msaaNodes) {
        if ($visibleOnly) {
            if ($node.Offscreen) { continue }
            if ($node.X + $node.Width -le $info.X -or $node.X -ge $info.X + $info.Width -or
                $node.Y + $node.Height -le $info.Y -or $node.Y -ge $info.Y + $info.Height) { continue }
        }
        $ct = [string]$node.ControlType
        if ($ct -in @('Window', 'Client')) { continue }
        if (-not $includeNoninteractive -and -not ($interactiveCtTypes -contains $ct)) { continue }
        if ($role -and $ct.ToLower() -ne $role) { continue }
        $observation = Get-MsaaObservation $node
        $search = @(
            $observation.Name
            $observation.Value
            $observation.Role
            $observation.State
            $observation.DefaultAction
            $ct
        ) -join ' '
        if ($query -and -not $search.ToLower().Contains($query)) { continue }
        $dedupeKey = '{0}|{1}|{2}|{3}|{4}|{5}' -f
        $node.X, $node.Y, $node.Width, $node.Height,
        ([string]$node.Name).ToLower(), $ct.ToLower()
        $existing = $seen[$dedupeKey]
        if ($null -eq $existing) {
            # UIA bounds a native control by its window rect and MSAA by its
            # client area, a border apart; the same named control inside that
            # border is one element, not two.
            foreach ($candidate in @($uiaByIdentity[([string]$node.Name).ToLower() + '|' + $ct.ToLower()])) {
                if ($null -eq $candidate) { continue }
                if ($node.X -ge $candidate.X - 1 -and $node.Y -ge $candidate.Y - 1 -and
                    $node.X + $node.Width -le $candidate.X + $candidate.Width + 1 -and
                    $node.Y + $node.Height -le $candidate.Y + $candidate.Height + 1 -and
                    $candidate.Width - $node.Width -le 8 -and $candidate.Height - $node.Height -le 8) {
                    $existing = $candidate
                    break
                }
            }
        }
        $addsCapability = $null -ne $existing -and (
            ($observation.CanInvoke -and -not $existing.Observation.CanInvoke) -or
            ($observation.CanSetValue -and -not $existing.Observation.CanSetValue)
        )
        if ($null -ne $existing -and -not $addsCapability) { continue }
        $record = @{
            Kind        = 'msaa'
            Msaa        = $node
            Observation = $observation
            ControlType = $ct
            X           = [double]$node.X
            Y           = [double]$node.Y
            Width       = [double]$node.Width
            Height      = [double]$node.Height
            Enabled     = [bool]$node.Enabled
            DedupeKey   = $dedupeKey
        }
        [void]$found.Add($record)
        if ($null -eq $existing) { $seen[$dedupeKey] = $record }
    }
    if ($null -ne $continuationTotal -and $found.Count -ne $continuationTotal) {
        throw 'continuation is stale because the observed tree changed; capture the first page again'
    }
    $lines = New-Object System.Collections.ArrayList
    $elementsOut = New-Object System.Collections.ArrayList
    [void]$lines.Add("Window: $($info.Title) [$($info.Id)]")
    $view = if ($includeNoninteractive) { 'all' } else { 'interactive' }
    [void]$lines.Add("Elements: total=$($found.Count) candidates=$candidateCount view=$view offset=$offset max=$max generation=$generation")
    if ($msaaWarning) { [void]$lines.Add("Warning: $msaaWarning") }
    $page = Get-ElementPage $found.Count $offset $max $generation $continuationFingerprint
    $end = $page.End
    for ($i = $offset; $i -lt $end; $i++) {
        $record = $found[$i]
        $observation = $record.Observation
        $ct = $record.ControlType
        $ref = 's{0}:e{1}' -f $generation, ($i - $offset)
        if ($record.Kind -eq 'msaa') {
            Set-MsaaRef $state $ref $record.Msaa $info.Id $generation
        }
        else {
            Set-ElRef $state $ref $record.Element $info.Id $generation
        }
        $mark = ($i - $offset) + 1
        $nm = Format-ObservationValue $observation.Name 80
        $cx = [math]::Round($record.X + $record.Width / 2); $cy = [math]::Round($record.Y + $record.Height / 2)
        $en = if ($record.Enabled) { '' } else { ' (disabled)' }
        $details = New-Object System.Collections.ArrayList
        if ($record.Kind -eq 'msaa') { [void]$details.Add('source=msaa') }
        if ($observation.AutomationId) { [void]$details.Add('id="' + (Format-ObservationValue $observation.AutomationId 80) + '"') }
        if ($observation.Accelerator) { [void]$details.Add('accelerator="' + (Format-ObservationValue $observation.Accelerator 40) + '"') }
        if ($observation.AccessKey) { [void]$details.Add('access_key="' + (Format-ObservationValue $observation.AccessKey 40) + '"') }
        if ($observation.Value) { [void]$details.Add('value="' + (Format-ObservationValue $observation.Value 120) + '"') }
        if ($observation.Toggle) { [void]$details.Add('toggle=' + $observation.Toggle) }
        if ($observation.Selected) { [void]$details.Add('selected=' + $observation.Selected) }
        if ($observation.Expanded) { [void]$details.Add('expanded=' + $observation.Expanded) }
        if ($observation.Range) { [void]$details.Add('range=' + $observation.Range) }
        if ($record.Kind -eq 'msaa' -and $observation.Role) {
            [void]$details.Add('role="' + (Format-ObservationValue $observation.Role 80) + '"')
        }
        if ($record.Kind -eq 'msaa' -and $observation.State) {
            [void]$details.Add('state="' + (Format-ObservationValue $observation.State 120) + '"')
        }
        if ($record.Kind -eq 'msaa' -and $observation.DefaultAction) {
            [void]$details.Add('default_action="' + (Format-ObservationValue $observation.DefaultAction 80) + '"')
        }
        $actions = New-Object System.Collections.ArrayList
        if ($record.Enabled) { [void]$actions.Add('click') }
        if ($observation.CanInvoke) { [void]$actions.Add('invoke') }
        if ($observation.CanSetValue) { [void]$actions.Add('set_value') }
        if ($observation.CanToggle) { [void]$actions.Add('toggle') }
        if ($observation.CanScroll) { [void]$actions.Add('scroll') }
        $elementOut = [ordered]@{
            mark     = [int]$mark
            ref      = [string]$ref
            source   = $(if ($record.Kind -eq 'msaa') { 'msaa' } else { 'uia' })
            role     = [string]$ct
            name     = (Format-ObservationValue $observation.Name 200)
            value    = (Format-ObservationValue $observation.Value 300)
            state    = (Format-StructuredObservationState $observation $record.Kind)
            enabled  = [bool]$record.Enabled
            x        = [int][math]::Round($record.X)
            y        = [int][math]::Round($record.Y)
            width    = [int][math]::Round($record.Width)
            height   = [int][math]::Round($record.Height)
            center_x = [int]$cx
            center_y = [int]$cy
            actions  = @($actions)
        }
        if ($observation.Accelerator) { $elementOut.accelerator = (Format-ObservationValue $observation.Accelerator 40) }
        if ($observation.AccessKey) { $elementOut.access_key = (Format-ObservationValue $observation.AccessKey 40) }
        if ($boundKey) {
            $recordKey = if ($record.Kind -eq 'msaa') { [string]$record.Msaa.Key } else { [string](Get-ElRuntimeKey $record.Element) }
            if ($recordKey -eq $boundKey) {
                $elementOut.bound_ref = $true
                $elementOut.is_password = Test-RecordMasked $record
            }
        }
        if ($includeStructure -and $record.Kind -eq 'uia') {
            $structure = Get-ElementStructure $record.Element $deadline
            $elementOut.runtime_id = $structure.runtime_id
            $elementOut.parent_runtime_id = $structure.parent_runtime_id
            $elementOut.class_name = $structure.class_name
            $elementOut.has_keyboard_focus = $structure.has_keyboard_focus
            $elementOut.in_document = $structure.in_document
            $elementOut.ancestors = @($structure.ancestors)
        }
        [void]$elementsOut.Add($elementOut)
        $detailText = if ($details.Count) { ' ' + ($details -join ' ') } else { '' }
        [void]$lines.Add(('[{0}] {1} "{2}"{3}{4} @{5},{6}' -f $ref, $ct, $nm, $en, $detailText, $cx, $cy))
    }
    if ($found.Count -eq 0) { [void]$lines.Add('(no matching elements found)') }
    if ($null -ne $page.Continuation) { [void]$lines.Add("Continuation: $($page.Continuation)") }
    $state.Continuation = $page.Continuation
    return @{
        text           = ($lines -join [Environment]::NewLine)
        window_id      = $info.Id
        generation     = $generation
        total_elements = $found.Count
        continuation   = $page.Continuation
        elements       = @($elementsOut)
        timings_ms     = @{
            uia_find_ms      = [math]::Round($uiaFindMs, 2)
            uia_format_ms    = [math]::Round($uiaFormatMs, 2)
            msaa_snapshot_ms = [math]::Round($msaaSnapshotMs, 2)
            total_ms         = [math]::Round($snapshotClock.Elapsed.TotalMilliseconds, 2)
        }
    }
}

