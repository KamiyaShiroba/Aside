# Aside UI text (English). Shared by the daemon and the settings app.

-brand = Aside

## Tray
tray-idle = Idle
tray-connected = Connected
tray-error = Error
tray-menu-disconnect = Disconnect all
tray-menu-devices = Paired devices
tray-menu-no-devices = (No paired devices yet)
tray-menu-trusted = Trust this device (don't ask when it connects)
tray-menu-unpair = Unpair…
tray-menu-untrusted = untrusted
tray-menu-recall = Bring back windows from the virtual display
tray-menu-settings = Settings…
tray-menu-add-device = Add a device…
tray-menu-logs = Open log folder
tray-menu-quit = Quit { -brand }

## Notifications
notify-connected = Second screen connected
notify-connected-body = { $device } is streaming
notify-adapt-title = Picture quality lowered
adapt-cause-loss = Packet loss rose
adapt-cause-delay = Network delay rose
notify-adapt-bitrate = { $cause } on { $device }. Bitrate is now { $value } Mbps.
notify-adapt-fps = { $cause } on { $device }. Frame rate is now { $value } fps.
notify-adapt-resolution = { $cause } on { $device }. Resolution is now { $value }.
notify-disconnected = Tablet disconnected
notify-session-failed = Couldn't start streaming
notify-mode-added = Virtual display resolution added
notify-mode-added-body = { $mode } is now available for the virtual display. You can switch to it in Windows display settings.
notify-hdr-range = Virtual display brightness range set
notify-hdr-range-body = The virtual display's peak brightness now matches { $device }: { $nits } nits. Windows HDR uses this range.
notify-trust-changed = Device trust updated
notify-trusted = { $device }: trusted
notify-untrusted = { $device }: not trusted, you'll be asked next time it connects
notify-unpaired = Unpaired
notify-paired = New device paired
notify-recall-title = Bring back windows
notify-no-virtual-display = No virtual display found.
notify-recalled = { $count ->
    [0] There are no windows on the virtual display.
    [one] Moved 1 window to the main display. It goes back when the tablet reconnects.
   *[other] Moved { $count } windows to the main display. They go back when the tablet reconnects.
}
notify-hotkey-failed = Couldn't register { $hotkey }
notify-hotkey-failed-body = Another app may be using it. You can pick a different shortcut in Settings.

## Dialogs
dialog-already-running = { -brand } is already running (see its icon in the notification area).
dialog-pin-title = { -brand } - Pairing request
dialog-pin-prompt = "{ $device }" ({ $addr }) wants to pair.
    Enter the 4-digit PIN shown on the tablet:
dialog-pin-ok = Pair
dialog-cancel = Cancel
dialog-connect-title = { -brand } - Connection request
dialog-connect-prompt = The untrusted device "{ $device }" ({ $addr }) wants to connect.
    Allow it to use this PC as a second screen? It will be denied in { $seconds } seconds.
dialog-allow-once = Allow once
dialog-allow-trust = Allow and trust
dialog-deny = Deny
dialog-confirm-unpair = Unpair "{ $device }"?

    The device will have to pair again with a PIN before it can connect.

## Settings app
settings-title = { -brand } Settings
settings-nav-devices = Devices
settings-nav-display = Display
settings-nav-input = Input
settings-nav-shortcuts = Shortcuts
settings-nav-general = General
settings-group-devices = Devices
settings-nav-paired = Paired devices
settings-group-preferences = Preferences
settings-window-minimize = Minimize
settings-window-maximize = Maximize
settings-window-restore = Restore down
settings-window-close = Close
settings-pair-banner-title = Add a tablet
settings-pair-banner-body = Click "Add a device" and scan the QR code with { -brand } on the tablet.
settings-device-group-tablets = Tablets { $count }
settings-device-back = Back
settings-device-untrusted = Not trusted
settings-device-details = Device details
settings-add-device = Add a device
settings-pair-title = Add a tablet
settings-pair-scan = Open { -brand } on the tablet, tap "Add computer" and scan this code.
settings-pair-or-code = Can't scan? Pick this PC on the tablet and enter the pairing code:
settings-pair-expires = Expires in { $time }, works once
settings-pair-renew = New code
settings-pair-code-void = Too many wrong codes; this code no longer works. Make a new one.
settings-pair-expired = Expired. Make a new code.
settings-pair-done = Paired with { $device }
settings-pair-done-body = The tablet is trusted and will connect without asking.
settings-pair-finish = Done
settings-daemon-offline = Can't reach the { -brand } background service. Start { -brand } from the Start menu first.
settings-retry = Retry
settings-saved = Saved

settings-devices-empty = No paired devices yet. Open { -brand } on your tablet and pick this PC to pair.
settings-device-paired-at = Paired { $date }
settings-device-connected = Connected
settings-device-trusted = Trust this device
    .hint = Trusted devices connect without asking
settings-device-block-input = Block input
    .hint = Ignore touch, pen and keyboard from this tablet and only show the screen. The tablet can't turn its own "View only" off while this is on
settings-device-unpair = Unpair
settings-device-unpair-confirm = Unpair "{ $device }"? It will have to pair again to connect.

settings-hdr = HDR on the virtual display
    .hint = Shows the highlights of HDR video and games on the tablet. Turn it off for work and drawing: colours are more accurate
settings-mouse-guard = Keep the mouse off the virtual display while disconnected
    .hint = The virtual display stays when the tablet is gone; this stops the pointer from getting lost on it

settings-trackpad-speed = Trackpad speed
    .hint = Pointer speed when the tablet is used as a trackpad
settings-pen-cursor = While the pen hovers, show
    .system = The mouse cursor
    .windows-pen = The Windows pen cursor
    .hidden = Nothing
    .hint = Cursor shown on the PC while the pen hovers over the tablet
settings-pen-input = Pen input
    .windows-ink = Windows Ink
    .wintab = Wintab
    .hint = For older Photoshop, SAI and other apps that only support Wintab
settings-wintab-not-installed = { -brand }'s Wintab component is not installed. Installing requires administrator approval.
settings-wintab-install = Install Wintab
settings-wintab-installed = { -brand }'s Wintab component is installed. In Wintab mode, the cursor does not turn into a star on contact.
settings-wintab-uninstall = Uninstall Wintab
settings-wintab-conflict = A Wintab driver from { $provider } is already installed. Windows allows only one Wintab provider, so { -brand } will not replace it.
settings-wintab-conflict-unknown = Another Wintab driver is already installed. Windows allows only one Wintab provider, so { -brand } will not replace it.

settings-shortcut-recall = Bring back windows from the virtual display
    .hint = Moves its windows to the main display; they go back when the tablet reconnects
settings-shortcut-record = Record
settings-shortcut-recording = Press a key combination…
settings-shortcut-disabled = Not set
settings-shortcut-clear = Clear
settings-shortcut-failed = Couldn't register this shortcut; another app may be using it.

settings-language = Language
settings-language-auto = Same as Windows
settings-auto-start = Start with Windows
    .hint = Runs in the tray after you sign in to Windows
settings-silent-start = Start minimized to tray
    .hint = Does not open the settings window when { -brand } starts
settings-version = Version { $version }
settings-update-check = Check for updates
settings-update-checking = Checking…
settings-update-latest = Up to date
settings-update-available = Version { $version } available
settings-update-failed = Could not reach the update server
settings-update-download = Open download page
notify-update-title = Update available
notify-update-body = { -brand } { $version } is available. Open Settings to view release notes and download.
tray-menu-update = Update available ({ $version })…
settings-quit = Quit { -brand }
    .hint = Stops the background service and disconnects the virtual display
dialog-route-title = { -brand }
dialog-route-main = USB tethering from the tablet may take over this PC's internet
dialog-route-prompt = Requires administrator approval. Afterwards this PC reaches the internet only through its own network.
dialog-continue = Continue
tray-menu-fix-route = Fix Network Connection…
