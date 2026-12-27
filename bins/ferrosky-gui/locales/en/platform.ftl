## platform: notifications, site and time sync, planetarium target, live stack, MCP address

platform-cancel = Cancel
platform-copied = Copied.
platform-loading = Loading ...
platform-working = Working ...
platform-retry = Try again
platform-keep-as-is = Keep as it is
platform-connect-first = Connect to Ferrosky first.
platform-tab-notifications = Notifications
platform-capture-frames = Frames
platform-capture-live = Live stack

## Notifications

platform-notify-intro = Ferrosky sends a short message to your phone when something needs you: a finished or failed sequence, a lost device, an unsafe sky. Ferrosky stores secrets and never shows them again.
platform-notify-unavailable = This Ferrosky cannot send notifications. Update it to use them.
platform-notify-channels = Channels
platform-notify-no-channels = No channel yet. Add one to get messages while you sleep.
platform-notify-add = Add channel
platform-notify-add-title = Add notification channel
platform-notify-edit-title = Edit notification channel
platform-notify-edit = Edit
platform-notify-delete = Delete
platform-notify-keep = Keep channel
platform-notify-delete-title = Delete this channel?
platform-notify-delete-body = Messages to { $channel } stop at once. Its stored secrets are deleted with it.
platform-notify-save = Save channel
platform-notify-test = Send test
platform-notify-test-hint = Sends one test message to this channel and shows whether it arrived.
platform-notify-testing = Sending a test message to { $channel } ...
platform-notify-test-ok = The test message reached { $channel }.
platform-notify-enabled = On
platform-notify-disabled = Off
platform-notify-enabled-check = Send messages to this channel
platform-notify-name = Name
platform-notify-name-invalid = Enter a name of 1 to 64 characters.
platform-notify-required = This field is required.
platform-notify-kind = Service
platform-notify-server = Server
platform-notify-server-hint = https://ntfy.sh
platform-notify-topic = Topic
platform-notify-token = Access token (optional)
platform-notify-api-url = API address (optional)
platform-notify-api-url-hint = https://api.pushover.net
platform-notify-app-token = Application token
platform-notify-user-key = User key
platform-notify-device = Device name (optional)
platform-notify-webhook-url = Webhook address
platform-notify-secret-kept = Set. Leave empty to keep it.
platform-notify-secret-clear = Delete the stored value
platform-notify-rules = Rules
platform-notify-rules-hint = Each channel chooses its rules when you edit it.
platform-notify-rule-channels = { $count ->
    [one] 1 channel
   *[other] { $count } channels
}
platform-notify-deliveries = Recent deliveries
platform-notify-counters = { $delivered } delivered, { $failed } failed, { $coalesced } merged, { $dropped } dropped since Ferrosky started.
platform-notify-no-deliveries = Nothing has been sent yet.
platform-notify-delivered = Delivered
platform-notify-failed = Failed
platform-rule-sequence-finished = Sequence finished
platform-rule-sequence-failed = Sequence failed
platform-rule-job-failed = A job failed
platform-rule-device-lost = A device was lost
platform-rule-safety-unsafe = The sky became unsafe
platform-rule-guiding-lost = Guiding lost its star
platform-rule-flip-failed = Meridian flip failed
platform-rule-prompt-opened = Ferrosky asks for your input
platform-rule-save-failed = An image could not be saved
platform-rule-session-report = Session report at the end of the night

## Session reports

platform-report-title = Session reports
platform-report-hint = One report per night: frames and exposure per target and filter, guiding, focus runs and faults.
platform-report-close = Close the session now
platform-report-close-hint = Writes the report of the session that is open and starts a new one with the next frame.
platform-report-closed = The session report was written.
platform-report-none = No report yet. The first one appears when a sequence ends.
platform-report-line = { $images } images, { $exposure } of exposure, { $reason }. { $targets }
platform-report-open = Open report
platform-report-view = Session report
platform-report-send = Send to channels
platform-report-send-hint = Sends a summary to every enabled channel.
platform-report-sent = Delivered to { $delivered } channels, { $failed } failed.
platform-close-finished = sequence finished
platform-close-failed = sequence failed
platform-close-stopped = sequence stopped
platform-close-manual = closed by hand
platform-close-dawn = closed at dawn

## Site and time

platform-site-title = Take over a position
platform-site-current = Now: latitude { $latitude }°, longitude { $longitude }°, elevation { $elevation } m
platform-site-use-gnss = Take the site from GNSS
platform-site-use-planetarium = Take the site from the planetarium
platform-site-changed = Site updated, { $distance } km from the old one: latitude { $latitude }, longitude { $longitude }.
platform-site-unchanged = The site already had this position.
platform-far-title = Move the site far away?
platform-far-body = The new site is { $distance } km from the current one (limit { $limit } km). A wrong position moves every altitude and rise time. Apply it only if the site really changed.
platform-far-apply = Apply the new site
platform-gnss-title = GNSS receiver
platform-gnss-off = Off
platform-gnss-searching = Searching
platform-gnss-fix = Fix
platform-gnss-error = Error
platform-gnss-waiting = Waiting for the first fix. A receiver needs a view of the sky.
platform-gnss-position = Last fix: latitude { $latitude }, longitude { $longitude }, elevation { $elevation } m.
platform-gnss-satellites = { $count ->
    [one] 1 satellite
   *[other] { $count } satellites
}
platform-gnss-age = Fix age: { $age }
platform-gnss-reason-host-invalid = The gpsd address is not valid.
platform-gnss-reason-connect-failed = The receiver cannot be reached.
platform-gnss-reason-device-not-found = No receiver was found on the serial ports.
platform-gnss-reason-link-lost = The connection to the receiver was lost.
platform-gnss-reason-no-fix = The receiver sends no position yet.
platform-time-title = Clock of Ferrosky
platform-time-now = Ferrosky time { $utc }, clock { $source }.
platform-time-source-system = of the computer
platform-time-source-offset = corrected by an offset
platform-time-offset = The clock of Ferrosky runs { $offset } s from the computer clock. The offset is lost when Ferrosky restarts.
platform-time-last-sync = Last sync { $at }.
platform-time-hint = Without internet the computer clock can be minutes off. Set the clock of Ferrosky before you shoot, so file times and the sky are right.
platform-time-from-device = Set from this computer
platform-time-from-gnss = Set from GNSS
platform-time-gnss-needs-fix = Needs a GNSS fix.
platform-time-applied-host = The computer clock was set ({ $delta } s).
platform-time-applied-offset = The clock of Ferrosky now runs with an offset of { $offset } s (it was { $delta } s behind).
platform-time-applied-none = Nothing changed: the clocks differ by only { $delta } s.
platform-time-fallback = The computer clock cannot be set from here, so Ferrosky uses an offset instead.
platform-clock-ahead = The clock of Ferrosky is { $time } ahead, so file times and gotos are wrong.
platform-clock-behind = The clock of Ferrosky is { $time } behind, so file times and gotos are wrong.
platform-clock-minutes = { $n } min
platform-clock-hours = { $n } h
platform-clock-days = about { $n } days
platform-clock-later = Later
platform-force-title = Sync during an exposure?
platform-force-body = An exposure or a sequence is running. Changing the clock now can shift the timestamps of the running frames.
platform-force-apply = Sync anyway

## Planetarium target

platform-planetarium-title = From planetarium
platform-planetarium-intro = Reads the object you selected in your planetarium program. Nothing runs in the background.
platform-planetarium-program = Program
platform-planetarium-preferred = Preferred program of the profile
platform-planetarium-get = Get target from planetarium
platform-planetarium-asking = Asking the planetarium ...
platform-planetarium-centre = Centre of the chart
platform-planetarium-rotation = Rotation { $rotation }° from the field frame.
platform-planetarium-no-frame = The program shows no field frame, so there is no rotation.
platform-planetarium-no-rotation = This program does not report a rotation.
platform-planetarium-match = Catalogue match: { $object } ({ $separation } arcmin away).
platform-planetarium-no-match = No catalogue object within 1 arcmin.

## Live stack

platform-live-sessions = Live stack sessions
platform-live-intro = Stacks the frames the camera saves while the night runs. A session is one stack per target and filter.
platform-live-none = No session yet. Start one before the first frame.
platform-live-any = all
platform-live-session-line = { $target }, filter { $filter }, { $frames } frames
platform-live-new = New session
platform-live-target = Target
platform-live-filter = Filter
platform-live-binning = Binning
platform-live-combine = Combine
platform-live-mean = Mean
platform-live-kappa = Kappa-sigma
platform-live-start = Start session
platform-live-start-hint = Stacks every saved light that matches the target and filter. Empty fields match all.
platform-live-waiting = Waiting for a frame
platform-live-running = Stacking
platform-live-stopped = Stopped
platform-live-failed = Failed
platform-live-stack = Stack
platform-live-frames = Frames
platform-live-rejected = Rejected
platform-live-dropped = Dropped
platform-live-reasons = Not stacked:
platform-live-reason-too-few-stars = Too few stars
platform-live-reason-no-match = Star pattern does not match
platform-live-reason-hfr = Stars too soft
platform-live-reason-geometry = Different image size
platform-live-reason-unreadable = File not readable
platform-live-reason-memory = Not enough memory
platform-live-reason-other = Other reason
platform-live-memory = Memory: { $used } for this stack, { $total } of { $budget } in use.
platform-live-no-stack = The preview appears with the first stacked frame.
platform-live-preview-loading = Loading the preview ...
platform-live-preview-alt = Stretched live stack
platform-live-stop = Stop
platform-live-stop-title = Stop this session?
platform-live-stop-body = Stopping frees the stack from memory. Save it first if you want to keep it.
platform-live-keep-running = Keep stacking
platform-live-restart = Start again
platform-live-save = Save stack
platform-live-save-hint = Writes the stack as FITS and registers it as an image.
platform-live-saved = Saved { $images } images from { $frames } frames.
platform-live-stopped-note = The session stopped and its stack was freed.
platform-live-started-note = The session is running.
platform-live-removed-note = The session was removed.
platform-live-remove = Remove
platform-live-remove-title = Remove this session?
platform-live-remove-body = The session and its stack disappear. Saved images stay.
platform-live-keep = Keep session
platform-live-composite = RGB composite
platform-live-composite-hint = Combines up to three mono stacks of the same size into one colour picture.
platform-live-composite-need = Needs two mono sessions, for example one per filter.
platform-live-composite-none = none
platform-live-composite-build = Build composite
platform-live-composite-alt = RGB composite of the live stacks
platform-live-red = Red
platform-live-green = Green
platform-live-blue = Blue

## MCP

platform-mcp-title = AI programs (MCP)
platform-mcp-intro = AI programs such as Claude or VS Code can look at Ferrosky and, if you want, operate it: they answer questions about the night, plan targets or start a sequence.
platform-mcp-enabled = AI programs may connect.
platform-mcp-disabled = No AI program can connect.
platform-mcp-turn-on = Turn on
platform-mcp-turn-off = Turn off
platform-mcp-not-installed = This installation of Ferrosky does not include the interface for AI programs.
platform-mcp-unsupported = The connected Ferrosky is older than this program and does not have this switch yet. Please update it.
platform-mcp-rights = What AI programs may do
platform-mcp-scope = Programs on this computer may
platform-mcp-scope-help = Applies without an access token. Programs on other computers always need a token.
platform-mcp-scope-read = Only look
platform-mcp-scope-control = Look and operate
platform-mcp-scope-admin = Everything, settings included
platform-mcp-scope-warning = An AI program can then move the mount and start exposures.
platform-mcp-tools-sequencer = Build sequences step by step
platform-mcp-tools-sequencer-hint = One tool for every building block of a sequence.
platform-mcp-tools-operations = Every function of Ferrosky as its own tool
platform-mcp-tools-operations-hint = For large AI models only: the long list makes small models slow and inaccurate.
platform-mcp-connect = Connect a program
platform-mcp-client = Program
platform-mcp-generic = Other
platform-mcp-command-hint = This command prints the finished settings for the program. Run it in a terminal.
platform-mcp-copy-command = Copy command for { $client }
platform-mcp-address = Address
platform-mcp-copy-address = Copy address
platform-mcp-token-hint = Other computers need a token: Remote connection, show access.

## Web interface

platform-web-title = Web server
platform-web-intro = The web interface shows Ferrosky in a browser, for example on a phone at the telescope. It is optional: this program works without it.
platform-web-on = The web server is on.
platform-web-off = The web server is off.
platform-web-turn-on = Turn web server on
platform-web-turn-off = Turn web server off
platform-web-off-hint = Turning it off disconnects every device that came in through the web server.
platform-web-not-installed = The web interface is not installed with this Ferrosky.
platform-web-network = Let other devices on the network in (phone, tablet)
platform-web-network-hint = Without this only the computer that runs Ferrosky can open the web interface.
platform-web-network-hint-windows = Without this only this computer can open the web interface. Windows may ask once whether ferroskyd may be reached: allow it for private networks.
platform-web-network-always = The configuration of Ferrosky already accepts connections from the network.
platform-web-network-busy = Changing the network access ...
platform-web-network-error = Other devices cannot connect: { $error }
platform-web-here = On this computer
platform-web-here-hint = Opens the web interface in the browser of this computer.
platform-web-here-hint-remote = Opens the web interface in the browser of this computer. Sign in there with the password.
platform-web-password-first = Set the password first.
platform-web-password-busy = Setting the password ...
platform-web-open-browser = Open in browser
platform-web-devices = Phone or tablet
platform-web-address = Address
platform-web-address-help = Choose the network that the phone is in.
platform-web-copy = Copy address
platform-web-qr-show = Show QR code
platform-web-qr-hide = Hide QR code
platform-web-qr-hint = Scan it with the camera of the phone and sign in there with the password.
platform-web-qr-alt = QR code for the web interface
platform-web-qr-failed = The address is too long for a QR code. Copy the address instead.
platform-web-plain-http = Without HTTPS the connection is not encrypted. Use it only in your own network.
platform-web-unsupported = This Ferrosky is older than this program and has no switch for the web interface. Update it.

## Updates

platform-update-available = Ferrosky { $version } is available
platform-update-connected = Connected computer: { $title }
platform-update-here = This program: { $title }
platform-update-installed = Installed is { $version }.
platform-update-published = Published on { $date }.
platform-update-published-size = Published on { $date }. Download: { $size }.
platform-update-current = Ferrosky is up to date.
platform-update-checked = Last check: { $date }
platform-update-check = Check now
platform-update-check-here = This program: check now
platform-update-install = Install { $version }
platform-update-downloading = Downloading and checking ...
platform-update-installing = Installing ...
platform-update-restarting = Ferrosky restarts on the way. The connection comes back by itself.
platform-update-reopen = Close this program and open it again so that it matches the new version.
platform-update-by-hand = The window with the new version is open. Quit this program and drag Ferrosky into the Applications folder there.
platform-update-last-installed = Updated from { $from } to { $version } on { $date }.
platform-update-last-went-back = Version { $version } did not start on { $date }. { $from } runs again with your settings.
platform-update-last-failed = The update to { $version } failed on { $date }.
platform-update-how-app = Open Ferrosky on the other computer. The program there installs the update.
platform-update-how-command = On the computer with Ferrosky, run this command with administrator rights: ferrosky update
platform-update-how-manual = This Ferrosky was installed by hand. Download the new version and replace the old one.
platform-update-here-unsupported = This program cannot update itself. Download a new version by hand.
platform-update-unsupported = The connected Ferrosky is too old to look for updates itself. Update it on its computer.
platform-update-page = Open the download page
platform-update-changes = What is new
platform-update-channel = Versions
platform-update-channel-stable = Stable
platform-update-channel-beta = Beta
platform-update-channel-hint = Stable offers finished versions only. Beta offers pre-releases too: newer, but less tested.
platform-update-daily = Look for a new version once a day
platform-update-daily-hint = Reads one file from the release page and sends nothing about you or your equipment. Nothing is installed without your confirmation.
platform-update-ask = Install Ferrosky { $version }?
platform-update-ask-daemon = Ferrosky downloads and checks the new version, then restarts. Equipment is disconnected for a moment. If the new version does not start, the old one comes back with your settings.
platform-update-ask-windows = Ferrosky downloads and checks the new version, then closes. Windows asks for your permission. After that Ferrosky opens again.
platform-update-ask-mac = Ferrosky downloads and checks the new version and opens it in the Finder. There you drag it into the Applications folder.
platform-update-ask-appimage = Ferrosky downloads and checks the new version, then restarts. The old file stays beside it.
platform-update-ask-command = The system asks for your password. Then Ferrosky downloads and installs the new version and restarts.
platform-update-news = Ferrosky { $version } is available.
platform-update-view = Show
platform-update-later = Not now
