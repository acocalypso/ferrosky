## Dialogs: diagnostics bundle, About and remote pairing.

## Diagnostics bundle

dialogs-diagnostics-bundle = Diagnostics bundle
dialogs-diagnostics-intro = Creates a zip with the version of Ferrosky and system information, configuration, active profile, equipment and guider state, recent jobs and events, logs and crash reports. Review the bundle before sharing it with a bug report.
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

## Remote connection and pairing

dialogs-remote-connection = Remote connection
dialogs-pairing-saved = Saved connections
dialogs-pairing-connect = Connect
dialogs-pairing-forget = Forget
    .tooltip = Revoke the access of this computer there and remove it here
dialogs-pairing-find = Find computers with Ferrosky on this network
dialogs-pairing-none-found = No Ferrosky found. Enter an address below.
dialogs-pairing-address = Address of the computer
dialogs-pairing-code = Pairing code or link
dialogs-pairing-client-name = Name for this client
dialogs-pairing-client-name-invalid = Use 1 to 25 UTF-8 bytes without control characters. Accented letters can take more than one byte.
dialogs-pairing-remember = Remember this connection on this computer
dialogs-pairing-http-warning = HTTP sends the code and token unencrypted. Anyone who can read the traffic can take over the connection. Use HTTPS or a private tunnel outside your trusted network.
dialogs-pairing-pair = Pair and connect
dialogs-pairing-create-code = Create a code for the connected computer
dialogs-pairing-expires = Expires at { $time }
dialogs-pairing-link = Pairing link
dialogs-pairing-copy = Copy
dialogs-pairing-no-tls = Without TLS, the code and client token travel in plain text.
dialogs-pairing-expired = The pairing code expired.
dialogs-pairing-not-admin = Connect to Ferrosky as an administrator.
dialogs-pairing-unreachable = Could not reach Ferrosky ({ $error }).
dialogs-pairing-not-ferrosky = The address does not answer like Ferrosky.
dialogs-pairing-bad-code = Enter the pairing code shown on the host, or paste its pairing link.
dialogs-pairing-not-paired = Not paired: { $error }.
dialogs-pairing-daemon-changed = Not paired: Ferrosky changed during pairing.
dialogs-pairing-not-revoked = Removed from this computer, but Ferrosky did not revoke the token ({ $error }). Revoke its `pair-` entry in the access list of Ferrosky.
dialogs-pairing-not-remembered = Could not remember the connection. { $error }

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
dialogs-access-confirm = This device or app loses its access at once and has to be paired again.
dialogs-access-confirm-revoke = Revoke access
dialogs-access-keep = Keep
