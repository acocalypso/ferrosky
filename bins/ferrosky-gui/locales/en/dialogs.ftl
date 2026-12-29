## Dialogs: diagnostics bundle, About, remote connection and access password.

## Diagnostics bundle

dialogs-diagnostics-bundle = Diagnostics bundle
dialogs-diagnostics-intro = Creates a zip with the version of Ferrosky and system information, configuration, active profile, equipment and guider state, everything that happened in the last days, the last sequence, session reports, logs and crash reports of Ferrosky and this app. Review the bundle before sharing it with a bug report.
dialogs-diagnostics-privacy = The API token store is excluded. Recognized credentials are masked and the home directory is replaced by ~. Enable exact site location to include it.
dialogs-diagnostics-days = Days of logs
dialogs-diagnostics-guide-logs = Guide logs
dialogs-diagnostics-incidents = Archives of the 3 newest guiding incidents
dialogs-diagnostics-location = Include the exact site location
dialogs-diagnostics-creating = Creating...
dialogs-diagnostics-create = Create
    .tooltip = Saves the zip to your Downloads folder
dialogs-diagnostics-connect-first = Connect to Ferrosky first.
dialogs-diagnostics-saved = Saved to { $path }
dialogs-diagnostics-open-folder = Open folder
dialogs-diagnostics-listing = Listing the contents...
dialogs-diagnostics-contents =
    { $count ->
        [one] Contents: { $count } file, { $size } before compression
       *[other] Contents: { $count } files, { $size } before compression
    }
dialogs-diagnostics-size-estimated = about { $size }
dialogs-diagnostics-redactions = What is redacted
dialogs-diagnostics-write-failed = Could not write { $path }: { $error }
dialogs-diagnostics-open-folder-failed = Could not open the folder: { $error }

## About Ferrosky

dialogs-about-tagline = Astrophotography acquisition suite
dialogs-about-gui-version = GUI version { $version }
dialogs-about-daemon-version = Ferrosky on the connected computer: version { $version } (API { $api }, { $profile } build)
dialogs-about-daemon-version-commit = Ferrosky on the connected computer: version { $version } (API { $api }, { $profile } build, commit { $commit })
dialogs-about-daemon-host = Connected computer: { $os }/{ $arch }, instance { $instance }
dialogs-about-not-connected = Not connected to a computer
dialogs-about-licence = Licence: MPL-2.0

## Remote connection

dialogs-remote-connection = Remote connection
dialogs-remote-saved = Saved connections
dialogs-remote-connect = Connect
dialogs-remote-forget = Forget
    .tooltip = Revoke the access of this computer there and remove it here
dialogs-remote-find = Find computers with Ferrosky on this network
dialogs-remote-none-found = No Ferrosky found. Enter an address below.
dialogs-remote-address = Address of the computer
dialogs-remote-remember = Remember this connection on this computer
dialogs-remote-address-missing = Choose a computer that was found, or enter its address.
dialogs-remote-next = Continue
dialogs-remote-check-again = Check again
dialogs-remote-first-password = No password is set here yet. Choose one now: every further device signs in with it.
dialogs-remote-sign-in = Sign in
dialogs-remote-set-and-connect = Set password and connect
dialogs-remote-not-admin = You have to be connected as an administrator for this.
dialogs-remote-unreachable = Could not reach Ferrosky ({ $error }).
dialogs-remote-not-ferrosky = The address does not answer like Ferrosky.
dialogs-remote-too-old = The Ferrosky at this address is older than this program and does not know passwords yet. Update it.
dialogs-remote-daemon-changed = Not signed in: another Ferrosky answers at this address now.
dialogs-remote-not-revoked = Removed from this computer, but the access is still valid there ({ $error }). Revoke it in the access list of that computer.
dialogs-remote-not-remembered = Could not remember the connection. { $error }

## Access password

dialogs-password = Password
dialogs-password-new = New password
dialogs-password-repeat = Repeat password
dialogs-password-show = Show password
dialogs-password-missing = Enter the password.
dialogs-password-rules = Choose at least 8 characters.
dialogs-password-repeat-missing = Enter the password once more.
dialogs-password-differs = The two entries differ.
dialogs-password-title = Access password
dialogs-password-purpose = Every further device signs in with it, for example your phone.
dialogs-password-set = Set password
dialogs-password-change = Set or change the access password
dialogs-password-saved = The new password is valid. Devices that are signed in stay signed in.

## Access tokens of the connected daemon

dialogs-access-show = Show who has access to this Ferrosky
dialogs-access-title = Access to this Ferrosky
dialogs-access-read = View only
dialogs-access-control = Control
dialogs-access-admin = Administrator
dialogs-access-created = since { $date }
dialogs-access-expires = until { $date }
dialogs-access-expired = expired { $date }
dialogs-access-revoke = Revoke { $name }
dialogs-access-confirm = This device or app loses its access at once and has to sign in again.
dialogs-access-confirm-revoke = Revoke access
dialogs-access-keep = Keep
dialogs-remote-forget-ask = Forget this connection? The access of this computer is revoked there, so the next time you need the password.
dialogs-remote-forget-confirm = Forget and revoke
dialogs-remote-forget-keep = Keep connection
